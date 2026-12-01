//! A computer at the other end of the link cable, speaking the TI link protocol.
//!
//! The "silent" operations work while the calculator waits at the home screen, without anyone
//! touching its keys; TI-OS answers them from its keyboard loop. [`Host::receive`] answers the
//! calculator's own LINK menu.
//!
//! Unlike [`crate::vars::transfer`], everything here goes over the emulated lines, through
//! TI-OS's own link code, at the speed of a real cable.

use crate::vars::{display_name, file::trim_name, VarEntry, VarType};
use crate::{Calc, StopReason, MASTER_HZ};

use super::monitor::{checksum, cmd, has_data, Packet, PacketParser};
use super::{ByteEnd, Remote};

const COMPUTER: u8 = 0x23;
const CALCULATOR: u8 = 0x73;
/// Requesting a variable of this type asks for the directory.
const TYPE_DIRECTORY: u8 = 0x19;
/// How the protocol refers to applications.
const TYPE_APP: u8 = 0x24;
const HEADER_LEN: usize = 13;
/// How long to wait for an answer. Archiving a large variable, or a garbage collection, happens
/// before the calculator replies.
const REPLY_MS: u64 = 10_000;
const SLICE: u64 = MASTER_HZ / 2000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostError {
    /// The calculator did not answer.
    NoAnswer,
    /// It answered with something else.
    Unexpected(String),
    /// It refused the transfer.
    Refused(&'static str),
    /// A checksum was wrong.
    Checksum,
    /// Emulation stopped at a breakpoint or watchpoint.
    Stopped(StopReason),
    /// The variable is too large for the protocol.
    TooLarge,
    /// The link port is already connected to something.
    InUse,
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::NoAnswer => f.write_str("the calculator did not answer (is it at the home screen?)"),
            HostError::Unexpected(p) => write!(f, "unexpected answer: {p}"),
            HostError::Refused(why) => write!(f, "the calculator refused: {why}"),
            HostError::Checksum => f.write_str("a packet arrived with a bad checksum"),
            HostError::Stopped(r) => write!(f, "emulation stopped: {r:?}"),
            HostError::TooLarge => f.write_str("the variable is too large to send"),
            HostError::InUse => f.write_str("the link port is connected to another calculator"),
        }
    }
}
impl std::error::Error for HostError {}

type Result<T> = std::result::Result<T, HostError>;

/// A variable header, as sent in VAR, RTS, REQ and DEL packets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarHeader {
    pub size: u16,
    pub var_type: VarType,
    pub name: Vec<u8>,
    pub version: u8,
    pub archived: bool,
}

impl VarHeader {
    pub fn parse(d: &[u8]) -> Option<Self> {
        if d.len() < 11 {
            return None;
        }
        Some(Self {
            size: u16::from_le_bytes([d[0], d[1]]),
            var_type: if d[2] == TYPE_APP { VarType::APP } else { VarType(d[2] & 0x1F) },
            name: trim_name(&d[3..11]),
            version: d.get(11).copied().unwrap_or(0),
            archived: d.get(12).is_some_and(|a| a & 0x80 != 0),
        })
    }

    pub fn to_bytes(&self) -> [u8; HEADER_LEN] {
        let mut h = [0; HEADER_LEN];
        h[..2].copy_from_slice(&self.size.to_le_bytes());
        h[2] = self.var_type.0;
        let n = self.name.len().min(8);
        h[3..3 + n].copy_from_slice(&self.name[..n]);
        h[11] = self.version;
        h[12] = if self.archived { 0x80 } else { 0 };
        h
    }

    pub fn display_name(&self) -> String {
        display_name(self.var_type, &self.name)
    }

    fn of(v: &VarEntry, size: u16) -> Self {
        Self { size, var_type: v.var_type, name: v.name.clone(), version: v.version, archived: v.archived }
    }

    fn with_data(self, data: Vec<u8>) -> VarEntry {
        VarEntry { var_type: self.var_type, name: self.name, version: self.version, archived: self.archived, data }
    }
}

/// A computer connected to a calculator. Dropping it unplugs the cable.
pub struct Host<'a> {
    calc: &'a mut Calc,
    parser: PacketParser,
}

impl Drop for Host<'_> {
    fn drop(&mut self) {
        self.calc.hw.link.unplug();
    }
}

impl<'a> Host<'a> {
    pub fn connect(calc: &'a mut Calc) -> Result<Self> {
        if !matches!(calc.hw.link.remote(), Remote::None) {
            return Err(HostError::InUse);
        }
        calc.hw.link.plug(Remote::Bytes(ByteEnd::new(usize::MAX)));
        Ok(Self { calc, parser: PacketParser::default() })
    }

    /// The calculator, e.g. to press keys between operations.
    pub fn calc(&mut self) -> &mut Calc {
        self.calc
    }

    /// Unplug, and wait until the calculator is idle. Models with a link assist keep polling
    /// the port for about four seconds after the last byte before they sleep again; until then
    /// they look busy.
    pub fn close(self) -> Result<()> {
        self.calc.hw.link.unplug();
        match crate::script::settle(self.calc, 10_000) {
            Err(crate::script::ScriptError::Stopped(r)) => Err(HostError::Stopped(r)),
            _ => Ok(()),
        }
    }

    fn run(&mut self) -> Result<()> {
        match self.calc.run_ticks(SLICE) {
            StopReason::Completed => Ok(()),
            r => Err(HostError::Stopped(r)),
        }
    }

    fn send(&mut self, command: u8, param: u16, data: &[u8]) {
        let len = if has_data(command) { data.len() as u16 } else { param };
        let mut out = vec![COMPUTER, command];
        out.extend(len.to_le_bytes());
        if !data.is_empty() {
            out.extend_from_slice(data);
            out.extend(checksum(data).to_le_bytes());
        }
        for b in out {
            self.calc.hw.link.send_byte(0, b);
        }
    }

    /// The next packet the calculator sends, or `None` after `ms` of silence.
    fn next(&mut self, ms: u64) -> Result<Option<(u8, Vec<u8>)>> {
        let mut deadline = self.calc.hw.time + ms * (MASTER_HZ / 1000);
        let lost = self.calc.hw.link.bytes().map_or(0, |b| b.lost);
        loop {
            let now = self.calc.hw.time;
            while let Some(b) = self.calc.hw.link.bytes_mut().and_then(ByteEnd::receive) {
                deadline = deadline.max(now + MASTER_HZ);
                // At most one packet can complete per byte, because the calculator waits for
                // an answer to each.
                match self.parser.push(now, b).pop() {
                    Some((_, Packet::Ti { command, data, checksum_ok, .. })) => {
                        if !checksum_ok {
                            return Err(HostError::Checksum);
                        }
                        return Ok(Some((command, data)));
                    }
                    Some((_, p)) => return Err(HostError::Unexpected(p.to_string())),
                    None => {}
                }
            }
            if self.calc.hw.link.bytes().is_none_or(|b| b.lost != lost) || now >= deadline {
                return Ok(None);
            }
            if !self.calc.hw.link.bytes().is_some_and(ByteEnd::tx_idle) {
                // Our own message is still going out.
                deadline = deadline.max(now + ms * (MASTER_HZ / 1000));
            }
            self.run()?;
        }
    }

    fn reply(&mut self) -> Result<(u8, Vec<u8>)> {
        self.next(REPLY_MS)?.ok_or(HostError::NoAnswer)
    }

    /// Wait for a particular packet. A SKIP is acknowledged and reported as a refusal.
    fn expect(&mut self, command: u8) -> Result<Vec<u8>> {
        let (got, data) = self.reply()?;
        if got == command {
            return Ok(data);
        }
        if got == cmd::SKIP {
            self.ack()?;
            return Err(HostError::Refused(match data.first() {
                Some(1) => "cancelled",
                Some(2) => "skipped",
                Some(3) => "not enough memory",
                _ => "no reason given",
            }));
        }
        Err(HostError::Unexpected(
            Packet::Ti { machine: CALCULATOR, command: got, length: 0, data, checksum_ok: true }.to_string(),
        ))
    }

    /// Send an acknowledgement and see it delivered.
    fn ack(&mut self) -> Result<()> {
        self.send(cmd::ACK, 0, &[]);
        self.flush()
    }

    fn flush(&mut self) -> Result<()> {
        while !self.calc.hw.link.bytes().is_some_and(ByteEnd::tx_idle) {
            self.run()?;
        }
        Ok(())
    }

    /// Let the calculator return to its key loop.
    fn finish(&mut self) -> Result<()> {
        self.flush()?;
        for _ in 0..400 {
            self.run()?;
        }
        Ok(())
    }

    /// Check that the calculator is listening.
    pub fn ready(&mut self) -> Result<()> {
        self.send(cmd::READY, 0, &[]);
        self.expect(cmd::ACK)?;
        self.finish()
    }

    /// Send a variable. TI-OS replaces an existing one.
    pub fn send_var(&mut self, v: &VarEntry) -> Result<()> {
        let size = u16::try_from(v.data.len()).map_err(|_| HostError::TooLarge)?;
        self.send(cmd::RTS, 0, &VarHeader::of(v, size).to_bytes());
        self.expect(cmd::ACK)?;
        self.expect(cmd::CTS)?;
        self.ack()?;
        self.send(cmd::DATA, 0, &v.data);
        self.expect(cmd::ACK)?;
        self.send(cmd::EOT, 0, &[]);
        self.finish()
    }

    /// Fetch a variable.
    pub fn get_var(&mut self, var_type: VarType, name: &[u8]) -> Result<VarEntry> {
        let want = VarHeader { size: 0, var_type, name: name.to_vec(), version: 0, archived: false };
        self.send(cmd::REQ, 0, &want.to_bytes());
        self.expect(cmd::ACK)?;
        let header = VarHeader::parse(&self.expect(cmd::VAR)?).ok_or(HostError::Checksum)?;
        self.ack()?;
        self.send(cmd::CTS, 0, &[]);
        self.expect(cmd::ACK)?;
        let data = self.expect(cmd::DATA)?;
        self.ack()?;
        self.finish()?;
        Ok(header.with_data(data))
    }

    /// Free RAM and the list of variables.
    pub fn directory(&mut self) -> Result<(u16, Vec<VarHeader>)> {
        let mut want = [0; HEADER_LEN];
        want[2] = TYPE_DIRECTORY;
        self.send(cmd::REQ, 0, &want);
        self.expect(cmd::ACK)?;
        let free = self.expect(cmd::DATA)?;
        let free = free.get(..2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        self.ack()?;
        let mut vars = Vec::new();
        loop {
            let (command, data) = self.reply()?;
            match command {
                cmd::VAR => vars.extend(VarHeader::parse(&data)),
                cmd::EOT => break,
                c => return Err(HostError::Unexpected(format!("command {c:02X} in the directory"))),
            }
            self.ack()?;
        }
        self.ack()?;
        self.finish()?;
        Ok((free, vars))
    }

    /// The contents of the display, 96x64 pixels, 1 bit each.
    pub fn screen(&mut self) -> Result<Vec<u8>> {
        self.send(cmd::SCREEN, 0, &[]);
        self.expect(cmd::ACK)?;
        let data = self.expect(cmd::DATA)?;
        self.ack()?;
        self.finish()?;
        Ok(data)
    }

    /// Press a key by its TI-OS key code (as returned by `_GetKey`).
    pub fn key(&mut self, code: u16) -> Result<()> {
        self.send(cmd::KEY, code, &[]);
        // Once when it arrives, and again when TI-OS has taken it.
        self.expect(cmd::ACK)?;
        self.expect(cmd::ACK)?;
        self.finish()
    }

    /// Receive variables sent from the calculator's LINK menu. Waits up to `wait_ms` for the
    /// transfer to begin.
    pub fn receive(&mut self, wait_ms: u64) -> Result<Vec<VarEntry>> {
        let mut out = Vec::new();
        let mut first = true;
        loop {
            let next = self.next(if first { wait_ms } else { REPLY_MS })?;
            first = false;
            let Some((command, data)) = next else {
                return if out.is_empty() { Err(HostError::NoAnswer) } else { Ok(out) };
            };
            match command {
                cmd::READY | cmd::VER => self.ack()?,
                cmd::VAR | cmd::RTS => {
                    let header = VarHeader::parse(&data).ok_or(HostError::Checksum)?;
                    self.ack()?;
                    self.send(cmd::CTS, 0, &[]);
                    self.expect(cmd::ACK)?;
                    let data = self.expect(cmd::DATA)?;
                    self.ack()?;
                    out.push(header.with_data(data));
                }
                cmd::EOT => {
                    self.ack()?;
                    self.finish()?;
                    return Ok(out);
                }
                c => return Err(HostError::Unexpected(format!("command {c:02X}"))),
            }
        }
    }
}

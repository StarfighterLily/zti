//! Passive link inspector: records line changes and decodes the bytes and packets they carry.

use std::collections::VecDeque;

use super::{RING, TIP};
use crate::calc::MASTER_HZ;

const MAX_LINES: usize = 4096;
const MAX_BYTES: usize = 4096;
const MAX_PACKETS: usize = 512;
/// A pause this long ends an unfinished byte or packet.
const GAP: u64 = MASTER_HZ * 2;
/// Unrecognised bytes are grouped into chunks of at most this many.
const MAX_RAW: usize = 64;

/// The lines changed. Bit 0 = tip, bit 1 = ring; set bits are pulled low.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LineEvent {
    pub time: u64,
    pub ours: u8,
    pub theirs: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteEvent {
    /// When the byte was complete.
    pub time: u64,
    /// Sent by this calculator (as opposed to received).
    pub outgoing: bool,
    pub value: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketEvent {
    /// When the first byte was complete.
    pub time: u64,
    pub outgoing: bool,
    pub packet: Packet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Packet {
    /// A TI link protocol packet.
    Ti { machine: u8, command: u8, length: u16, data: Vec<u8>, checksum_ok: bool },
    /// Bytes that are not TI packets (games, custom protocols, noise).
    Raw(Vec<u8>),
}

/// Link protocol commands.
pub mod cmd {
    pub const VAR: u8 = 0x06;
    pub const CTS: u8 = 0x09;
    pub const DATA: u8 = 0x15;
    pub const VER: u8 = 0x2D;
    pub const SKIP: u8 = 0x36;
    pub const ACK: u8 = 0x56;
    pub const ERR: u8 = 0x5A;
    pub const READY: u8 = 0x68;
    pub const SCREEN: u8 = 0x6D;
    pub const KEY: u8 = 0x87;
    pub const DEL: u8 = 0x88;
    pub const EOT: u8 = 0x92;
    pub const REQ: u8 = 0xA2;
    pub const RTS: u8 = 0xC9;
}

pub fn command_name(c: u8) -> Option<&'static str> {
    Some(match c {
        cmd::VAR => "VAR",
        cmd::CTS => "CTS",
        cmd::DATA => "DATA",
        cmd::VER => "VER",
        cmd::SKIP => "SKIP",
        cmd::ACK => "ACK",
        cmd::ERR => "ERR",
        cmd::READY => "RDY",
        cmd::SCREEN => "SCR",
        cmd::KEY => "KEY",
        cmd::DEL => "DEL",
        cmd::EOT => "EOT",
        cmd::REQ => "REQ",
        cmd::RTS => "RTS",
        _ => return None,
    })
}

/// Whether a command is followed by data and a checksum. (For the others the length field is
/// unused, or a parameter.)
pub fn has_data(c: u8) -> bool {
    matches!(c, cmd::VAR | cmd::DATA | cmd::SKIP | cmd::DEL | cmd::REQ | cmd::RTS)
}

pub fn machine_name(m: u8) -> Option<&'static str> {
    Some(match m {
        0x02 => "computer (82)",
        0x03 => "computer (83)",
        0x23 => "computer",
        0x73 => "TI-83+/84+",
        0x82 => "TI-82",
        0x83 => "TI-83",
        _ => return None,
    })
}

impl std::fmt::Display for Packet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Packet::Ti { command, length, data, checksum_ok, machine } => {
                let m = machine_name(*machine).unwrap_or("?");
                write!(f, "{} from {m}", command_name(*command).unwrap_or("?"))?;
                if has_data(*command) {
                    write!(f, ", {} bytes", data.len())?;
                    if !checksum_ok {
                        f.write_str(", BAD CHECKSUM")?;
                    }
                    if matches!(*command, cmd::VAR | cmd::RTS | cmd::REQ | cmd::DEL) {
                        if let Some(h) = super::host::VarHeader::parse(data) {
                            write!(f, " ({} {}, size {})", h.var_type, h.display_name(), h.size)?;
                        }
                    }
                } else if *command == cmd::KEY {
                    write!(f, " {length:04X}")?;
                }
                Ok(())
            }
            Packet::Raw(b) => {
                f.write_str("raw")?;
                b.iter().try_for_each(|b| write!(f, " {b:02X}"))
            }
        }
    }
}

/// Reassembles packets from one direction's bytes.
#[derive(Clone, Debug, Default)]
pub struct PacketParser {
    buf: Vec<u8>,
    start: u64,
    last: u64,
}

impl PacketParser {
    /// Add a byte; returns completed packets, oldest first.
    pub fn push(&mut self, time: u64, byte: u8) -> Vec<(u64, Packet)> {
        let mut out = Vec::new();
        if !self.buf.is_empty() && time.saturating_sub(self.last) > GAP {
            out.push((self.start, Packet::Raw(std::mem::take(&mut self.buf))));
        }
        if self.buf.is_empty() {
            self.start = time;
        }
        self.last = time;
        self.buf.push(byte);
        while let Some(&machine) = self.buf.first() {
            // Anything that cannot be the start of a packet is raw.
            if machine_name(machine).is_none() || self.buf.get(1).is_some_and(|&c| command_name(c).is_none()) {
                out.push((self.start, Packet::Raw(vec![self.buf.remove(0)])));
                self.start = time;
                continue;
            }
            if self.buf.len() < 4 {
                break;
            }
            let command = self.buf[1];
            let length = u16::from_le_bytes([self.buf[2], self.buf[3]]);
            let (mut data, mut checksum_ok, mut used) = (Vec::new(), true, 4);
            // A zero length means there is no data block (and no checksum).
            if has_data(command) && length != 0 {
                used = 4 + length as usize + 2;
                if self.buf.len() < used {
                    break;
                }
                data = self.buf[4..used - 2].to_vec();
                checksum_ok = checksum(&data).to_le_bytes() == self.buf[used - 2..used];
            }
            self.buf.drain(..used);
            out.push((self.start, Packet::Ti { machine, command, length, data, checksum_ok }));
            self.start = time;
        }
        out
    }
}

pub fn checksum(data: &[u8]) -> u16 {
    data.iter().fold(0u16, |a, &b| a.wrapping_add(b as u16))
}

/// Decodes bits from line changes.
#[derive(Clone, Debug, Default)]
struct BitDecoder {
    /// Whether we are sending the current bit, and the line it is on.
    bit: Option<(bool, u8)>,
    acked: bool,
    outgoing: bool,
    shift: u8,
    count: u8,
    last: u64,
}

impl BitDecoder {
    fn push(&mut self, now: u64, ours: u8, theirs: u8) -> Option<(bool, u8)> {
        match self.bit {
            None => {
                let (outgoing, line) = match (ours, theirs) {
                    (TIP | RING, 0) => (true, ours),
                    (0, TIP | RING) => (false, theirs),
                    _ => return None,
                };
                if outgoing != self.outgoing || now.saturating_sub(self.last) > GAP {
                    self.count = 0;
                }
                self.outgoing = outgoing;
                self.bit = Some((outgoing, line));
                self.acked = false;
            }
            Some((outgoing, line)) => {
                let rx = if outgoing { theirs } else { ours };
                self.acked |= rx == line ^ 3;
                if ours | theirs == 0 {
                    self.bit = None;
                    self.last = now;
                    if !self.acked {
                        // Abandoned before it was acknowledged.
                        self.count = 0;
                        return None;
                    }
                    self.shift = self.shift >> 1 | if line == RING { 0x80 } else { 0 };
                    self.count += 1;
                    if self.count == 8 {
                        self.count = 0;
                        return Some((outgoing, self.shift));
                    }
                }
            }
        }
        None
    }
}

#[derive(Clone, Debug, Default)]
pub struct Monitor {
    lines: VecDeque<LineEvent>,
    bytes: VecDeque<ByteEvent>,
    packets: VecDeque<PacketEvent>,
    decoder: BitDecoder,
    /// Received, sent.
    parsers: [PacketParser; 2],
    /// Counts since power-on, unaffected by the size limits or `clear`.
    pub total_lines: u64,
    pub total_bytes: u64,
}

fn push<T>(q: &mut VecDeque<T>, v: T, max: usize) {
    if q.len() == max {
        q.pop_front();
    }
    q.push_back(v);
}

impl Monitor {
    pub(super) fn lines(&mut self, time: u64, ours: u8, theirs: u8) {
        self.total_lines += 1;
        push(&mut self.lines, LineEvent { time, ours, theirs }, MAX_LINES);
        if let Some((outgoing, value)) = self.decoder.push(time, ours, theirs) {
            self.total_bytes += 1;
            push(&mut self.bytes, ByteEvent { time, outgoing, value }, MAX_BYTES);
            for (time, packet) in self.parsers[outgoing as usize].push(time, value) {
                self.add(PacketEvent { time, outgoing, packet });
            }
        }
    }

    fn add(&mut self, e: PacketEvent) {
        // Join runs of raw bytes.
        if let (Packet::Raw(b), Some(PacketEvent { outgoing, packet: Packet::Raw(a), .. })) =
            (&e.packet, self.packets.back_mut())
        {
            if *outgoing == e.outgoing && a.len() + b.len() <= MAX_RAW {
                a.extend_from_slice(b);
                return;
            }
        }
        push(&mut self.packets, e, MAX_PACKETS);
    }

    /// Recent line changes, oldest first.
    pub fn line_events(&self) -> impl DoubleEndedIterator<Item = &LineEvent> + ExactSizeIterator {
        self.lines.iter()
    }

    pub fn bytes(&self) -> impl DoubleEndedIterator<Item = &ByteEvent> + ExactSizeIterator {
        self.bytes.iter()
    }

    pub fn packets(&self) -> impl DoubleEndedIterator<Item = &PacketEvent> + ExactSizeIterator {
        self.packets.iter()
    }

    /// Forget the recorded events.
    pub fn clear(&mut self) {
        self.lines.clear();
        self.bytes.clear();
        self.packets.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(bytes: &[u8]) -> Vec<Packet> {
        let mut p = PacketParser::default();
        bytes.iter().flat_map(|&b| p.push(0, b)).map(|(_, p)| p).collect()
    }

    #[test]
    fn packets() {
        assert_eq!(
            parse(&[0x73, 0x56, 0x34, 0x12]),
            [Packet::Ti { machine: 0x73, command: cmd::ACK, length: 0x1234, data: vec![], checksum_ok: true }]
        );
        let p = parse(&[0x23, 0x15, 2, 0, 0xFF, 2, 0x01, 0x01, 0x23, 0x68, 0, 0]);
        assert_eq!(p.len(), 2);
        assert_eq!(
            p[0],
            Packet::Ti { machine: 0x23, command: cmd::DATA, length: 2, data: vec![0xFF, 2], checksum_ok: true }
        );
        assert!(matches!(parse(&[0x23, 0x15, 1, 0, 5, 6, 0])[0], Packet::Ti { checksum_ok: false, .. }));
        // Resynchronises after bytes that are not packets.
        let p = parse(&[0x00, 0x73, 0x00, 0x73, 0x56, 0, 0]);
        assert!(matches!(p.last(), Some(Packet::Ti { command: cmd::ACK, .. })));
        assert!(p[..p.len() - 1].iter().all(|p| matches!(p, Packet::Raw(_))));
    }

    #[test]
    fn a_gap_ends_a_partial_packet() {
        let mut p = PacketParser::default();
        assert!(p.push(0, 0x73).is_empty());
        let mut t = GAP * 2;
        let mut out = Vec::new();
        for b in [0x73, 0x56, 0, 0] {
            out.extend(p.push(t, b));
            t += 1;
        }
        assert_eq!(out[0].1, Packet::Raw(vec![0x73]));
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn unacknowledged_pulses_are_not_bits() {
        let mut m = Monitor::default();
        for t in 0..100 {
            m.lines(t * 2, TIP, 0);
            m.lines(t * 2 + 1, 0, 0);
        }
        assert_eq!(m.bytes().len(), 0);
        assert_eq!(m.total_lines, 200);
    }
}

//! The link port.
//!
//! The port has two lines, tip and ring, each pulled low by either end (a wired AND). Bytes
//! travel least significant bit first. The sender pulls tip for a 0 or ring for a 1, the
//! receiver acknowledges by pulling the other line, the sender releases, the receiver releases.
//!
//! What is at the far end of the cable is a [`Remote`]: nothing, a byte-level device that does
//! the handshake itself ([`ByteEnd`]; used for the host protocol in [`host`] and for fast
//! network links), or a wire whose line changes are exchanged with another calculator
//! ([`cable`], or a network link).

pub mod cable;
pub mod host;
pub mod monitor;

use std::collections::VecDeque;

use serde::{Deserialize, Serialize};

use crate::calc::MASTER_HZ;
pub use monitor::Monitor;

/// Line bits, as in port 00.
pub const TIP: u8 = 1;
pub const RING: u8 = 2;

/// Reaction time of a handshake engine.
const STEP: u64 = MASTER_HZ / 200_000; // 5 us
/// A handshake that makes no progress for this long is abandoned.
const TIMEOUT: u64 = MASTER_HZ * 2;
/// How long the assist must stay disabled before a partly received byte is dropped. TI-OS's
/// timer interrupt switches it off and on again while a byte is arriving and expects the
/// byte to survive.
const ASSIST_OFF_GRACE: u64 = MASTER_HZ / 50_000; // 20 us

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// Between bits.
    #[default]
    Ready,
    /// Sending: our line is down, waiting for the acknowledgement.
    Pulled,
    /// Sending: released, waiting for the receiver to release.
    Released,
    /// Receiving: acknowledging, waiting for the sender to release this line.
    Acking(u8),
}

/// Sends and receives bytes with the two-line handshake.
#[derive(Clone, Debug, Default)]
struct Shifter {
    phase: Phase,
    /// Lines this end pulls low.
    pulls: u8,
    shift: u8,
    bits: u8,
    /// Byte being sent or waiting to be.
    tx: Option<u8>,
    sending: bool,
    /// A received byte nobody has collected yet; no new byte is accepted until it is.
    rx: Option<u8>,
    last_progress: u64,
    wake: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    None,
    Progress,
    Sent,
    Received,
    TimedOut,
}

impl Shifter {
    fn busy(&self) -> bool {
        self.bits != 0 || self.phase != Phase::Ready
    }

    fn receiving(&self) -> bool {
        self.busy() && !self.sending
    }

    /// Drop whatever is in progress and release the lines. A received byte is kept.
    fn abort(&mut self) {
        *self = Shifter { rx: self.rx, shift: self.shift, wake: self.wake, ..Default::default() };
    }

    fn load(&mut self, byte: u8, now: u64) {
        self.tx = Some(byte);
        self.last_progress = now;
        self.wake = now;
    }

    /// React to the lines the other end pulls. `accept`: whether a new byte may begin.
    fn step(&mut self, theirs: u8, now: u64, accept: bool) -> Step {
        let r = match self.phase {
            Phase::Ready => {
                let start_rx = !self.sending && (theirs == TIP || theirs == RING);
                if start_rx && (self.busy() || (accept && self.rx.is_none())) {
                    self.pulls = theirs ^ 3;
                    self.phase = Phase::Acking(theirs);
                    Step::Progress
                } else if let Some(b) = self.tx.filter(|_| theirs == 0 && (self.sending || self.bits == 0)) {
                    self.sending = true;
                    self.pulls = if b >> self.bits & 1 != 0 { RING } else { TIP };
                    self.phase = Phase::Pulled;
                    Step::Progress
                } else {
                    Step::None
                }
            }
            Phase::Pulled if theirs & (self.pulls ^ 3) != 0 => {
                self.pulls = 0;
                self.phase = Phase::Released;
                Step::Progress
            }
            Phase::Released if theirs == 0 => {
                self.phase = Phase::Ready;
                self.bits += 1;
                if self.bits == 8 {
                    self.bits = 0;
                    self.tx = None;
                    self.sending = false;
                    Step::Sent
                } else {
                    Step::Progress
                }
            }
            Phase::Acking(line) if theirs & line == 0 => {
                self.pulls = 0;
                self.phase = Phase::Ready;
                self.shift = self.shift >> 1 | if line == RING { 0x80 } else { 0 };
                self.bits += 1;
                if self.bits == 8 {
                    self.bits = 0;
                    self.rx = Some(self.shift);
                    Step::Received
                } else {
                    Step::Progress
                }
            }
            _ => Step::None,
        };
        if r != Step::None {
            self.last_progress = now;
            self.wake = now + STEP;
            return r;
        }
        if self.busy() || self.tx.is_some() {
            let deadline = self.last_progress + TIMEOUT;
            if now >= deadline {
                self.abort();
                self.wake = now + STEP;
                return Step::TimedOut;
            }
            self.wake = deadline;
        } else {
            self.wake = u64::MAX;
        }
        Step::None
    }
}

/// A device that exchanges whole bytes with the calculator.
#[derive(Clone, Debug, Default)]
pub struct ByteEnd {
    shift: Shifter,
    /// Bytes to send, with the earliest time each may start.
    tx: VecDeque<(u64, u8)>,
    rx: VecDeque<u8>,
    /// How many more bytes to accept from the calculator; it waits once this reaches zero.
    pub room: usize,
    /// Bytes queued with [`LinkPort::send_byte`] so far.
    pub queued: u64,
    /// Bytes the calculator has taken (or that were dropped, see `lost`).
    pub delivered: u64,
    /// Bytes dropped because the calculator did not take them in time.
    pub lost: u64,
}

impl ByteEnd {
    pub fn new(room: usize) -> Self {
        Self { room, ..Default::default() }
    }

    /// Everything queued has been sent.
    pub fn tx_idle(&self) -> bool {
        self.tx.is_empty() && self.shift.tx.is_none()
    }

    pub fn receive(&mut self) -> Option<u8> {
        self.rx.pop_front()
    }

    fn step(&mut self, theirs: u8, now: u64) {
        if self.shift.tx.is_none() {
            if let Some(&(at, b)) = self.tx.front() {
                if at <= now {
                    self.tx.pop_front();
                    self.shift.load(b, now);
                }
            }
        }
        let had_tx = self.shift.tx.is_some();
        match self.shift.step(theirs, now, self.room > 0) {
            Step::Received => {
                self.rx.extend(self.shift.rx.take());
                self.room = self.room.saturating_sub(1);
            }
            Step::Sent => self.delivered += 1,
            Step::TimedOut if had_tx => {
                // Nobody is listening: give up on the rest of the message too.
                let n = self.tx.len() as u64 + 1;
                self.tx.clear();
                self.delivered += n;
                self.lost += n;
            }
            _ => {}
        }
        if self.shift.tx.is_none() {
            if let Some(&(at, _)) = self.tx.front() {
                self.shift.wake = self.shift.wake.min(at.max(now + STEP));
            }
        }
    }
}

/// A connection to another calculator's lines.
#[derive(Clone, Debug, Default)]
pub struct Wire {
    /// Changes of our lines: (time, lines we pull).
    out: Vec<(u64, u8)>,
    /// Scheduled changes of the remote lines, in time order.
    incoming: VecDeque<(u64, u8)>,
}

/// What the cable is plugged into.
#[derive(Clone, Debug, Default)]
pub enum Remote {
    #[default]
    None,
    Bytes(ByteEnd),
    Wire(Wire),
}

/// Assist configuration, from the port registers.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AssistConfig {
    pub enabled: bool,
    /// Port 08 bits 0-2: interrupt on byte received, ready to send, error.
    pub int_enable: u8,
}

/// The link port: the two lines, the link assist, and the far end of the cable.
///
/// Only the line levels are part of a savestate; a loaded state is unplugged.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct LinkPort {
    /// Lines the CPU pulls low through port 00 (bit 0 = tip, bit 1 = ring).
    pub ours: u8,
    /// Lines the remote end pulls low.
    pub theirs: u8,
    #[serde(skip)]
    assist: Shifter,
    #[serde(skip)]
    assist_error: bool,
    /// When the assist was disabled, until that has taken effect.
    #[serde(skip)]
    assist_off: Option<u64>,
    #[serde(skip)]
    remote: Remote,
    /// When [`LinkPort::update`] has something to do next.
    #[serde(skip)]
    next: u64,
    /// Lines (ours, theirs) last reported to the monitor and the other end.
    #[serde(skip)]
    seen: (u8, u8),
    /// A line went down while the link was idle (for the port 03 interrupt).
    #[serde(skip)]
    pub(crate) activity: bool,
    #[serde(skip)]
    pub monitor: Monitor,
}

impl LinkPort {
    /// Actual line levels (1 = high).
    pub fn lines(&self) -> u8 {
        !(self.pulled() | self.theirs) & 3
    }

    /// All lines this calculator pulls low, by the CPU or the assist.
    pub fn pulled(&self) -> u8 {
        self.ours | self.assist.pulls
    }

    pub fn remote(&self) -> &Remote {
        &self.remote
    }

    pub fn bytes(&self) -> Option<&ByteEnd> {
        match &self.remote {
            Remote::Bytes(b) => Some(b),
            _ => None,
        }
    }

    pub fn bytes_mut(&mut self) -> Option<&mut ByteEnd> {
        match &mut self.remote {
            Remote::Bytes(b) => {
                // The caller may change `room` or queue bytes.
                self.next = 0;
                b.shift.wake = 0;
                Some(b)
            }
            _ => None,
        }
    }

    /// Plug the cable into something else (or nothing).
    pub fn plug(&mut self, remote: Remote) {
        self.remote = remote;
        self.theirs = 0;
        if let Remote::Wire(w) = &mut self.remote {
            // The other end assumes that nothing is pulled.
            if self.seen.0 != 0 {
                w.out.push((0, self.seen.0));
            }
        }
        self.next = 0;
        self.assist.wake = 0;
    }

    pub fn unplug(&mut self) {
        self.plug(Remote::None);
    }

    /// Queue a byte for the calculator, to be sent no earlier than `at`.
    pub fn send_byte(&mut self, at: u64, byte: u8) {
        if let Some(b) = self.bytes_mut() {
            b.tx.push_back((at, byte));
            b.queued += 1;
        }
    }

    /// Line changes since the last call, for a wire.
    pub fn take_outgoing(&mut self) -> Vec<(u64, u8)> {
        match &mut self.remote {
            Remote::Wire(w) => std::mem::take(&mut w.out),
            _ => Vec::new(),
        }
    }

    /// Schedule a change of the remote lines. Times never run backwards: a change in the past,
    /// or before one already scheduled, is applied as soon as order allows.
    pub fn schedule(&mut self, at: u64, pulled: u8) {
        if let Remote::Wire(w) = &mut self.remote {
            let at = w.incoming.back().map_or(at, |l| at.max(l.0));
            w.incoming.push_back((at, pulled & 3));
            self.next = self.next.min(at);
        }
    }

    pub(crate) fn reset(&mut self) {
        self.ours = 0;
        self.assist = Shifter::default();
        self.assist_error = false;
        self.assist_off = None;
        self.activity = false;
        self.next = 0;
    }

    /// Time of the next event.
    #[inline]
    pub(crate) fn next_event(&self) -> u64 {
        self.next
    }

    /// Bring the link up to date. Must be called after the CPU touches the port and once
    /// `next_event` is reached.
    pub(crate) fn update(&mut self, now: u64, cfg: AssistConfig) {
        self.note_changes(now);
        while let Remote::Wire(w) = &mut self.remote {
            if w.incoming.front().is_none_or(|e| e.0 > now) {
                break;
            }
            self.theirs = w.incoming.pop_front().unwrap().1;
            self.note_changes(now);
        }
        if let Some(off) = self.assist_off {
            if !cfg.enabled && now >= off + ASSIST_OFF_GRACE {
                self.assist.abort();
                self.assist_off = None;
                self.note_changes(now);
            }
        }
        if cfg.enabled && self.assist.wake <= now {
            if self.assist.step(self.theirs, now, true) == Step::TimedOut {
                self.assist_error = true;
            }
            self.note_changes(now);
        }
        let pulled = self.pulled();
        if let Remote::Bytes(b) = &mut self.remote {
            if b.shift.wake <= now {
                b.step(pulled, now);
                self.theirs = b.shift.pulls;
            }
        }
        self.note_changes(now);

        let mut next = u64::MAX;
        if cfg.enabled {
            next = next.min(self.assist.wake);
        } else if let Some(off) = self.assist_off {
            next = next.min(off + ASSIST_OFF_GRACE);
        }
        match &self.remote {
            Remote::Bytes(b) => next = next.min(b.shift.wake),
            Remote::Wire(w) => next = next.min(w.incoming.front().map_or(u64::MAX, |e| e.0)),
            Remote::None => {}
        }
        self.next = next;
    }

    fn note_changes(&mut self, now: u64) {
        let lines = (self.pulled(), self.theirs);
        if lines == self.seen {
            return;
        }
        let was = self.seen;
        self.seen = lines;
        self.monitor.lines(now, lines.0, lines.1);
        if lines.0 != was.0 {
            match &mut self.remote {
                Remote::Wire(w) => w.out.push((now, lines.0)),
                Remote::Bytes(b) => b.shift.wake = b.shift.wake.min(now + STEP),
                Remote::None => {}
            }
        }
        if lines.1 != was.1 {
            self.assist.wake = self.assist.wake.min(now + STEP);
            if was.0 | was.1 == 0 {
                self.activity = true;
            }
        }
    }

    // ---- link assist, as seen by the CPU ----

    /// The assist was switched on or off (port 08).
    pub(crate) fn assist_enable(&mut self, on: bool, now: u64) {
        if on {
            self.assist_off = None;
        } else {
            // A send is cancelled at once; a receive survives a brief interruption.
            if self.assist.sending || self.assist.tx.is_some() {
                self.assist.abort();
            }
            self.assist_error = false;
            self.assist_off.get_or_insert(now);
        }
        self.assist.wake = 0;
        self.next = 0;
    }

    /// Port 0D was written.
    pub(crate) fn assist_send(&mut self, byte: u8, now: u64) {
        if self.assist.tx.is_none() {
            self.assist.load(byte, now);
            self.next = 0;
        }
    }

    pub(crate) fn assist_byte(&self) -> u8 {
        self.assist.rx.unwrap_or(self.assist.shift)
    }

    /// The received byte was read (port 0A, or port 05 on the TI-83+).
    pub(crate) fn assist_take(&mut self) -> u8 {
        let v = self.assist_byte();
        self.assist.rx = None;
        self.assist.wake = 0;
        self.next = 0;
        v
    }

    /// Port 09 was read: errors are acknowledged.
    pub(crate) fn assist_clear_error(&mut self) {
        self.assist_error = false;
    }

    pub(crate) fn assist_receiving(&self) -> bool {
        self.assist.receiving()
    }

    pub(crate) fn assist_has_byte(&self) -> bool {
        self.assist.rx.is_some()
    }

    /// Interrupt causes currently asserted (port 09 bits 0-2).
    pub(crate) fn assist_interrupts(&self, cfg: AssistConfig) -> u8 {
        if !cfg.enabled || cfg.int_enable == 0 {
            return 0;
        }
        let causes = self.assist.rx.is_some() as u8
            | (self.assist.tx.is_none() as u8) << 1
            | (self.assist_error as u8) << 2;
        causes & cfg.int_enable
    }

    /// Port 09.
    pub(crate) fn assist_status(&self, cfg: AssistConfig) -> u8 {
        let a = &self.assist;
        self.assist_interrupts(cfg)
            | (a.receiving() as u8) << 3
            | (a.rx.is_some() as u8) << 4
            | (a.tx.is_none() as u8) << 5
            | (self.assist_error as u8) << 6
            | (a.tx.is_some() as u8) << 7
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: AssistConfig = AssistConfig { enabled: true, int_enable: 0 };
    const OFF: AssistConfig = AssistConfig { enabled: false, int_enable: 0 };

    /// Run a port until `until`, calling `update` only when it asks to be.
    fn run(p: &mut LinkPort, now: &mut u64, until: u64, cfg: AssistConfig) {
        while p.next_event().max(*now) < until {
            *now = p.next_event().max(*now);
            p.update(*now, cfg);
        }
        *now = until;
    }

    fn port(room: usize) -> LinkPort {
        let mut p = LinkPort::default();
        p.plug(Remote::Bytes(ByteEnd::new(room)));
        p
    }

    #[test]
    fn assist_and_byte_end_exchange_bytes() {
        let (mut p, mut now) = (port(usize::MAX), 0);
        for b in [0x00, 0xFF, 0xA5, 0x01] {
            p.assist_send(b, now);
            assert_eq!(p.assist_status(ON) & 0xA0, 0x80);
            let t = now + MASTER_HZ / 100;
            run(&mut p, &mut now, t, ON);
            assert_eq!(p.assist_status(ON), 0x20);
            assert_eq!(p.bytes_mut().unwrap().receive(), Some(b));
        }
        // Two bytes back: the second waits until the first is read.
        p.send_byte(now, 0x12);
        p.send_byte(now, 0x34);
        for b in [0x12, 0x34] {
            let t = now + MASTER_HZ / 100;
            run(&mut p, &mut now, t, ON);
            assert_eq!(p.assist_status(ON) & 0x10, 0x10);
            assert_eq!(p.assist_take(), b);
        }
        assert_eq!(p.assist_status(ON), 0x20);
        assert!(p.bytes().unwrap().tx_idle());
        assert_eq!((p.bytes().unwrap().delivered, p.bytes().unwrap().lost), (2, 0));
        let bytes: Vec<_> = p.monitor.bytes().map(|b| (b.outgoing, b.value)).collect();
        assert_eq!(
            bytes,
            [(true, 0), (true, 0xFF), (true, 0xA5), (true, 1), (false, 0x12), (false, 0x34)]
        );
        assert_eq!(p.lines(), 3);
    }

    #[test]
    fn flow_control_and_timeout() {
        let (mut p, mut now) = (port(0), 0);
        p.assist_send(0x55, now);
        run(&mut p, &mut now, MASTER_HZ, ON);
        assert_eq!(p.lines(), 1, "held in the first bit (ring low)");
        p.bytes_mut().unwrap().room = 1;
        run(&mut p, &mut now, MASTER_HZ + MASTER_HZ / 100, ON);
        assert_eq!(p.bytes_mut().unwrap().receive(), Some(0x55));
        // Nobody listening.
        p.assist_send(0xAA, now);
        let t = now + TIMEOUT + MASTER_HZ;
        run(&mut p, &mut now, t, ON);
        assert_eq!(p.assist_status(ON), 0x60);
        assert_eq!(p.lines(), 3);
        p.assist_clear_error();
        assert_eq!(p.assist_status(ON), 0x20);
        // The remote end gives up too, dropping its whole message.
        p.assist_enable(false, now);
        p.send_byte(now, 1);
        p.send_byte(now, 2);
        let t = now + TIMEOUT + MASTER_HZ;
        run(&mut p, &mut now, t, OFF);
        assert_eq!(p.bytes().unwrap().lost, 2);
        assert_eq!(p.lines(), 3);
    }

    #[test]
    fn brief_disable_keeps_a_partial_byte() {
        let (mut p, mut now) = (port(1), 0);
        p.send_byte(0, 0x3C);
        run(&mut p, &mut now, STEP * 9, ON);
        assert!(p.assist_receiving());
        p.assist_enable(false, now);
        p.update(now, OFF);
        now += 60;
        p.assist_enable(true, now);
        run(&mut p, &mut now, MASTER_HZ / 100, ON);
        assert_eq!(p.assist_take(), 0x3C);
        // A lasting one drops it and frees the lines for the CPU.
        p.send_byte(now, 0x3C);
        let t = now + STEP * 9;
        run(&mut p, &mut now, t, ON);
        p.assist_enable(false, now);
        let t = now + ASSIST_OFF_GRACE * 2;
        run(&mut p, &mut now, t, OFF);
        assert!(!p.assist_receiving());
        assert_eq!(p.pulled(), 0);
    }

    #[test]
    fn wire_changes_stay_in_order() {
        let mut p = LinkPort::default();
        p.plug(Remote::Wire(Wire::default()));
        p.schedule(100, TIP);
        p.schedule(50, 0); // late: not before the one already queued
        p.update(99, OFF);
        assert_eq!(p.lines(), 3);
        p.update(100, OFF);
        assert_eq!(p.lines(), 3, "both applied");
        assert_eq!(p.monitor.total_lines, 2);
        p.ours = RING;
        p.update(120, OFF);
        assert_eq!(p.take_outgoing(), [(120, RING)]);
        assert!(p.take_outgoing().is_empty());
    }
}

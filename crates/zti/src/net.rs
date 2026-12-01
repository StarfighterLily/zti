//! Link cable over TCP.
//!
//! Two modes, chosen by the listening side:
//!
//! * **Bytes**: each emulator handshakes with its own calculator at cable speed and passes whole
//!   bytes across the network. Fast, and tolerant of any latency a TI-OS timeout tolerates, but
//!   only for programs that use the standard byte protocol.
//! * **Lines**: changes of the two lines are exchanged with timestamps, and the emulators run in
//!   lockstep: neither gets further ahead of the other than the latency of the cable. Every
//!   change takes effect a fixed time (plus simulated jitter) after it was made, so the result
//!   does not depend on network timing. Works for any protocol, at a few tens of bytes per
//!   second; if the network is slower than the configured latency, emulation slows down instead.
//!
//! The link has its own clock that advances only while the machine runs through [`NetLink::run`].
//! Restoring a snapshot, or a tool running the calculator directly, does not move it.

use std::collections::VecDeque;
use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use zti_core::link::{ByteEnd, Remote, Wire};
use zti_core::{Calc, StopReason, MASTER_HZ};

const MAGIC: &[u8; 7] = b"zTILINK";
const VERSION: u8 = 1;
/// Bytes that may be under way in one direction before the calculator has to wait.
const WINDOW: usize = 256;
/// Longest stretch to run between looking at the network.
const SLICE: u64 = MASTER_HZ / 1000;
/// More scheduled line changes than any real program produces within the largest delay.
const MAX_LINE_EVENTS: usize = 1 << 20;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MS: f64 = MASTER_HZ as f64 / 1000.0;
/// Limit for latency and jitter.
pub const MAX_DELAY_MS: f64 = 2000.0;
/// Lockstep needs some latency to run in slices.
pub const MIN_LINES_LATENCY_MS: f64 = 0.1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum Mode {
    Bytes,
    Lines,
}

/// Agreed by both ends; the listening side decides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    pub mode: Mode,
    /// Simulated latency, in addition to the network's own in `Bytes` mode.
    pub latency_ms: f64,
    /// Simulated random extra delay, up to this much.
    pub jitter_ms: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Self { mode: Mode::Bytes, latency_ms: 0.0, jitter_ms: 0.0 }
    }
}

impl Settings {
    /// Bring the delays into range.
    pub fn checked(mut self) -> Result<Self> {
        for v in [self.latency_ms, self.jitter_ms] {
            if !(0.0..=MAX_DELAY_MS).contains(&v) {
                bail!("latency and jitter must be between 0 and {MAX_DELAY_MS} ms");
            }
        }
        if self.mode == Mode::Lines {
            self.latency_ms = self.latency_ms.max(MIN_LINES_LATENCY_MS);
        }
        Ok(self)
    }

    fn encode(&self) -> [u8; HELLO_LEN] {
        let us = |ms: f64| ((ms * 1000.0).round() as u32).to_le_bytes();
        let mut h = [0; HELLO_LEN];
        h[..7].copy_from_slice(MAGIC);
        h[7] = VERSION;
        h[8] = (self.mode == Mode::Lines) as u8;
        h[9..13].copy_from_slice(&us(self.latency_ms));
        h[13..17].copy_from_slice(&us(self.jitter_ms));
        h
    }

    fn decode(h: &[u8; HELLO_LEN]) -> Result<Self> {
        if &h[..7] != MAGIC {
            bail!("the other end is not zTI");
        }
        if h[7] != VERSION {
            bail!("the other end runs an incompatible version of zTI");
        }
        let ms = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap()) as f64 / 1000.0;
        let mode = match h[8] {
            0 => Mode::Bytes,
            1 => Mode::Lines,
            _ => bail!("the other end asked for an unknown link mode"),
        };
        Self { mode, latency_ms: ms(&h[9..13]), jitter_ms: ms(&h[13..17]) }.checked()
    }
}

const HELLO_LEN: usize = 17;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Msg {
    /// Our lines changed at this link time.
    Lines(u64, u8),
    /// Our link clock has reached this time, with no changes since the last `Lines`.
    Time(u64),
    Bytes(Vec<u8>),
    /// This many bytes have left the window.
    Ack(u32),
    Bye,
}

impl Msg {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Msg::Lines(t, v) => {
                out.push(1);
                out.extend(t.to_le_bytes());
                out.push(*v);
            }
            Msg::Time(t) => {
                out.push(2);
                out.extend(t.to_le_bytes());
            }
            Msg::Bytes(b) => {
                out.push(3);
                out.extend((b.len() as u16).to_le_bytes());
                out.extend_from_slice(b);
            }
            Msg::Ack(n) => {
                out.push(4);
                out.extend(n.to_le_bytes());
            }
            Msg::Bye => out.push(5),
        }
    }

    fn read(r: &mut impl Read) -> std::io::Result<Self> {
        fn take<const N: usize>(r: &mut impl Read) -> std::io::Result<[u8; N]> {
            let mut b = [0; N];
            r.read_exact(&mut b)?;
            Ok(b)
        }
        Ok(match take::<1>(r)?[0] {
            1 => {
                let t = u64::from_le_bytes(take(r)?);
                Msg::Lines(t, take::<1>(r)?[0] & 3)
            }
            2 => Msg::Time(u64::from_le_bytes(take(r)?)),
            3 => {
                let n = u16::from_le_bytes(take(r)?) as usize;
                if n > WINDOW {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "too many bytes at once"));
                }
                let mut b = vec![0; n];
                r.read_exact(&mut b)?;
                Msg::Bytes(b)
            }
            4 => Msg::Ack(u32::from_le_bytes(take(r)?)),
            5 => Msg::Bye,
            _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "malformed message")),
        })
    }
}

/// An established connection: a reader and a writer thread.
struct Conn {
    stream: TcpStream,
    peer: String,
    settings: Settings,
    tx: Sender<Msg>,
    rx: Receiver<std::io::Result<Msg>>,
}

impl Conn {
    /// Exchange greetings and start the threads.
    fn start(mut stream: TcpStream, mine: Option<Settings>) -> Result<Self> {
        stream.set_nonblocking(false)?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        stream.write_all(&mine.unwrap_or_default().encode())?;
        let mut hello = [0; HELLO_LEN];
        stream.read_exact(&mut hello).context("no answer from the other end")?;
        let theirs = Settings::decode(&hello)?;
        stream.set_read_timeout(None)?;
        let settings = mine.unwrap_or(theirs);
        let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();

        // Bounded, so that a flood of messages backs up into the socket instead of into memory.
        let (in_tx, rx) = mpsc::sync_channel(4096);
        let mut input = BufReader::new(stream.try_clone()?);
        std::thread::Builder::new().name("zti-link-rx".into()).spawn(move || loop {
            let m = Msg::read(&mut input);
            let end = m.is_err();
            if in_tx.send(m).is_err() || end {
                return;
            }
        })?;
        let (tx, out_rx) = mpsc::channel::<Msg>();
        let mut output = stream.try_clone()?;
        std::thread::Builder::new().name("zti-link-tx".into()).spawn(move || {
            let mut buf = Vec::new();
            while let Ok(m) = out_rx.recv() {
                buf.clear();
                m.encode(&mut buf);
                while let Ok(m) = out_rx.try_recv() {
                    m.encode(&mut buf);
                }
                if output.write_all(&buf).is_err() {
                    return;
                }
            }
            // The connection was closed on our side; everything has been sent.
            let _ = output.shutdown(Shutdown::Both);
        })?;
        Ok(Self { stream, peer, settings, tx, rx })
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Bye);
        // Wakes the reader; the writer finishes once `tx` is gone.
        let _ = self.stream.shutdown(Shutdown::Read);
    }
}

enum State {
    Waiting { rx: Receiver<Result<Conn>>, what: String },
    Up(Box<Conn>),
    Down(String),
}

/// What to show about a link.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub connected: bool,
    /// Neither connected nor trying to.
    pub down: bool,
    pub text: String,
    pub settings: Option<Settings>,
    /// Bytes the calculator did not take in time (bytes mode).
    pub lost: u64,
}

pub struct NetLink {
    state: State,
    cancel: Arc<AtomicBool>,
    /// Address being listened on, with the actual port.
    pub local: Option<std::net::SocketAddr>,
    clock: Clock,
    rng: u64,
    /// Simulated latency and jitter in ticks.
    latency: u64,
    jitter: u64,
    /// How far the other end's link clock is known to have advanced (lines mode).
    peer_time: u64,
    /// Received events, with the link time at which each takes effect.
    incoming: VecDeque<(u64, u8)>,
    /// Sent but not yet acknowledged (bytes mode).
    outstanding: usize,
    /// Passed to the byte end, and how many of those it has dealt with.
    queued: u64,
    acked: u64,
    lost: u64,
    /// The stall is the other end's: it has not advanced far enough.
    stalled: bool,
}

/// The link clock, and the machine time it was last in step with.
#[derive(Default)]
struct Clock {
    link: u64,
    machine: u64,
}

impl NetLink {
    fn new(state: State, cancel: Arc<AtomicBool>, local: Option<std::net::SocketAddr>) -> Self {
        Self {
            state,
            cancel,
            local,
            clock: Clock::default(),
            rng: 0x9E37_79B9_7F4A_7C15,
            latency: 0,
            jitter: 0,
            peer_time: 0,
            incoming: VecDeque::new(),
            outstanding: 0,
            queued: 0,
            acked: 0,
            lost: 0,
            stalled: false,
        }
    }

    /// Wait for another zTI to connect to `address` (e.g. `127.0.0.1:8383`).
    pub fn listen(address: &str, settings: Settings) -> Result<Self> {
        let settings = settings.checked()?;
        let listener = TcpListener::bind(address).with_context(|| format!("cannot listen on {address}"))?;
        listener.set_nonblocking(true)?;
        let local = listener.local_addr()?;
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::channel();
        let stop = cancel.clone();
        std::thread::Builder::new().name("zti-link-listen".into()).spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    // Anything that does not complete the greeting is ignored.
                    Ok((s, _)) => {
                        if let Ok(c) = Conn::start(s, Some(settings)) {
                            let _ = tx.send(Ok(c));
                            return;
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(30)),
                }
            }
        })?;
        let what = format!("Waiting for a connection on {local}");
        Ok(Self::new(State::Waiting { rx, what }, cancel, Some(local)))
    }

    /// Connect to a zTI that is listening.
    pub fn connect(address: &str) -> Result<Self> {
        let (tx, rx) = mpsc::channel();
        let to = address.to_string();
        std::thread::Builder::new().name("zti-link-connect".into()).spawn(move || {
            let r = TcpStream::connect(&to)
                .with_context(|| format!("cannot connect to {to}"))
                .and_then(|s| Conn::start(s, None));
            let _ = tx.send(r);
        })?;
        let what = format!("Connecting to {address}");
        Ok(Self::new(State::Waiting { rx, what }, Arc::default(), None))
    }

    pub fn connected(&self) -> bool {
        matches!(self.state, State::Up(_))
    }

    pub fn status(&self) -> Status {
        let (text, settings) = match &self.state {
            State::Waiting { what, .. } => (what.clone(), None),
            State::Up(c) => {
                let mode = match c.settings.mode {
                    Mode::Bytes => "bytes",
                    Mode::Lines if self.stalled => "lines, waiting for the other calculator",
                    Mode::Lines => "lines",
                };
                (format!("Linked to {} ({mode})", c.peer), Some(c.settings))
            }
            State::Down(why) => (why.clone(), None),
        };
        Status {
            connected: self.connected(),
            down: matches!(self.state, State::Down(_)),
            text,
            settings,
            lost: self.lost,
        }
    }

    /// Run the calculator for up to `ticks`, exchanging link traffic. Returns the ticks actually
    /// run, which are fewer if the other end has fallen behind, and why emulation stopped.
    pub fn run(&mut self, calc: &mut Calc, ticks: u64) -> (u64, StopReason) {
        let start = calc.hw.time;
        let mut stop = StopReason::Completed;
        loop {
            self.poll(calc);
            let ran = calc.hw.time - start;
            if ran >= ticks {
                break;
            }
            let mut slice = (ticks - ran).min(SLICE);
            let lines = matches!(&self.state, State::Up(c) if c.settings.mode == Mode::Lines);
            if lines {
                let allowed = self.peer_time.saturating_add(self.latency).saturating_sub(self.clock.link);
                self.stalled = allowed == 0;
                slice = slice.min(allowed);
                if slice == 0 {
                    break;
                }
            }
            self.before(calc, slice);
            stop = calc.run_ticks(slice);
            self.after(calc);
            if stop != StopReason::Completed {
                break;
            }
        }
        (calc.hw.time - start, stop)
    }

    /// Handle connection changes and received messages. Call regularly even while paused.
    pub fn poll(&mut self, calc: &mut Calc) {
        if let State::Waiting { rx, .. } = &self.state {
            match rx.try_recv() {
                Ok(Ok(c)) => {
                    self.latency = (c.settings.latency_ms * MS) as u64;
                    self.jitter = (c.settings.jitter_ms * MS) as u64;
                    self.state = State::Up(Box::new(c));
                }
                Ok(Err(e)) => self.state = State::Down(format!("{e:#}")),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.state = State::Down("connection failed".into()),
            }
        }
        let State::Up(conn) = &self.state else { return };
        let mode = conn.settings.mode;
        let mut down = None;
        let mut received = Vec::new();
        loop {
            match conn.rx.try_recv() {
                Ok(Ok(Msg::Bye)) => {
                    down = Some("The other calculator disconnected".to_string());
                    break;
                }
                Ok(Ok(m)) => received.push(m),
                Ok(Err(e)) => {
                    down = Some(format!("Link lost: {e}"));
                    break;
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    down = Some("Link lost".to_string());
                    break;
                }
            }
        }
        for m in received {
            match m {
                Msg::Lines(t, v) if mode == Mode::Lines => {
                    // Their clock has reached at least this point.
                    self.peer_time = self.peer_time.max(t);
                    let at = t.saturating_add(self.latency).saturating_add(self.random_delay());
                    self.push_incoming(at, v);
                    if self.incoming.len() > MAX_LINE_EVENTS {
                        down = Some("Link lost: too many line changes".into());
                    }
                }
                Msg::Time(t) if mode == Mode::Lines => self.peer_time = self.peer_time.max(t),
                Msg::Bytes(b) if mode == Mode::Bytes => {
                    for b in b {
                        let at = self.clock.link + self.latency + self.random_delay();
                        self.push_incoming(at, b);
                    }
                    if self.incoming.len() > WINDOW * 2 {
                        down = Some("Link lost: the other end ignores flow control".into());
                    }
                }
                Msg::Ack(n) if mode == Mode::Bytes => {
                    self.outstanding = self.outstanding.saturating_sub(n as usize);
                }
                _ => down = Some("Link lost: unexpected message".into()),
            }
        }
        if let Some(why) = down {
            self.state = State::Down(why);
            self.stalled = false;
            calc.hw.link.unplug();
        }
    }

    fn push_incoming(&mut self, at: u64, v: u8) {
        // Delays never reorder.
        let at = self.incoming.back().map_or(at, |l| at.max(l.0));
        self.incoming.push_back((at, v));
    }

    fn random_delay(&mut self) -> u64 {
        if self.jitter == 0 {
            return 0;
        }
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng % (self.jitter + 1)
    }

    /// Hand the calculator everything that takes effect within the next `slice` ticks.
    fn before(&mut self, calc: &mut Calc, slice: u64) {
        let State::Up(conn) = &self.state else { return };
        // Time that passed outside `run` does not count.
        self.clock.machine = calc.hw.time;
        let end = self.clock.link + slice;
        match conn.settings.mode {
            Mode::Lines => {
                if !matches!(calc.hw.link.remote(), Remote::Wire(_)) {
                    calc.hw.link.plug(Remote::Wire(Wire::default()));
                }
                while let Some(&(at, v)) = self.incoming.front().filter(|e| e.0 <= end) {
                    self.incoming.pop_front();
                    let ahead = at as i128 - self.clock.link as i128;
                    let at = (self.clock.machine as i128 + ahead).max(0) as u64;
                    calc.hw.link.schedule(at, v);
                }
                calc.sync_link();
            }
            Mode::Bytes => {
                // A restored or replaced calculator has forgotten the bytes it was sent.
                if calc.hw.link.bytes().is_none_or(|b| b.queued != self.queued) {
                    calc.hw.link.plug(Remote::Bytes(ByteEnd::new(0)));
                    let dropped = self.queued - self.acked;
                    self.lost += dropped;
                    if dropped > 0 {
                        let _ = conn.tx.send(Msg::Ack(dropped as u32));
                    }
                    (self.queued, self.acked) = (0, 0);
                }
                while let Some(&(at, v)) = self.incoming.front().filter(|e| e.0 <= end) {
                    self.incoming.pop_front();
                    calc.hw.link.send_byte(self.clock.machine + at.saturating_sub(self.clock.link), v);
                    self.queued += 1;
                }
                if let Some(b) = calc.hw.link.bytes_mut() {
                    b.room = WINDOW - self.outstanding.min(WINDOW);
                }
            }
        }
    }

    /// Send on what the calculator has done.
    fn after(&mut self, calc: &mut Calc) {
        let State::Up(conn) = &self.state else { return };
        let from = self.clock.link;
        self.clock.link += calc.hw.time - self.clock.machine;
        match conn.settings.mode {
            Mode::Lines => {
                for (t, v) in calc.hw.link.take_outgoing() {
                    let t = from + t.saturating_sub(self.clock.machine);
                    let _ = conn.tx.send(Msg::Lines(t.min(self.clock.link), v));
                }
                let _ = conn.tx.send(Msg::Time(self.clock.link));
            }
            Mode::Bytes => {
                let Some(b) = calc.hw.link.bytes_mut() else { return };
                let out: Vec<u8> = std::iter::from_fn(|| b.receive()).collect();
                let acks = b.delivered - self.acked;
                self.lost += std::mem::take(&mut b.lost);
                self.acked = b.delivered;
                if acks > 0 {
                    let _ = conn.tx.send(Msg::Ack(acks as u32));
                }
                for chunk in out.chunks(WINDOW) {
                    self.outstanding += chunk.len();
                    let _ = conn.tx.send(Msg::Bytes(chunk.to_vec()));
                }
            }
        }
        self.clock.machine = calc.hw.time;
    }
}

impl Drop for NetLink {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests;

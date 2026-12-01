//! A complete calculator: Z80 + memory + peripherals, and the scheduler that drives them.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::keypad::{Key, Keypad};
use crate::lcd::Lcd;
use crate::link::{AssistConfig, LinkPort};
use crate::memory::{Memory, Page};
use crate::model::Model;
use crate::z80::{Bus, Z80};

/// Master clock rate used for all timekeeping. Both CPU speeds (6 and 15 MHz) divide it.
pub const MASTER_HZ: u64 = 30_000_000;

// Interrupt status bits (port 04 read / internal latch).
pub const INT_ON: u8 = 0x01;
pub const INT_TIMER1: u8 = 0x02;
pub const INT_TIMER2: u8 = 0x04;
pub const INT_LINK: u8 = 0x10;
pub const INT_CRYSTAL1: u8 = 0x20;
pub const INT_CRYSTAL2: u8 = 0x40;
pub const INT_CRYSTAL3: u8 = 0x80;

/// Hardware timer rates selected by port 04 bits 1-2.
const TIMER_HZ: [u64; 4] = [560, 248, 170, 118];

/// One of the three crystal timers on SE-class hardware (ports 30h-38h).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CrystalTimer {
    pub freq: u8,
    pub ctrl: u8,
    pub reload: u8,
    pub count: u8,
    pub running: bool,
    pub next: u64,
    pub period: u64,
}

impl CrystalTimer {
    fn period_for(freq: u8, cpu_hz: u64) -> Option<u64> {
        let hz = match freq {
            0x40 => 10_922, // 32768 / 3
            0x41 => 1_560,  // 32768 / 21
            0x42 => 512,    // 32768 / 64
            0x43 => 16,     // 32768 / 2048
            0x44 => 32_768,
            0x45 => 2_048,
            0x46 => 128,
            0x47 => 4,
            0x80..=0x87 => cpu_hz >> (freq & 7),
            0x88..=0x8F => (cpu_hz / 3) >> (freq & 7), // not exact, rarely used
            _ => return None,
        };
        (hz > 0).then(|| MASTER_HZ / hz)
    }
}

/// Everything on the CPU's bus.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Hardware {
    pub model: Model,
    pub mem: Memory,
    pub lcd: Lcd,
    pub keypad: Keypad,
    pub link: LinkPort,
    /// Port 03: interrupt enable mask.
    pub int_mask: u8,
    /// Latched interrupt status (see `INT_*`).
    pub int_status: u8,
    /// Port 04 bits 1-2.
    pub timer_speed: u8,
    /// Port 20h (SE-class): CPU speed.
    pub cpu_speed: u8,
    /// Storage for ports that are latched but not otherwise emulated.
    pub regs: Vec<u8>,
    pub crystal: [CrystalTimer; 3],
    /// Master-clock time (see [`MASTER_HZ`]).
    pub time: u64,
    pub next_timer1: u64,
    pub next_timer2: u64,
    /// 84+ real-time clock: seconds counter and the master time it was last latched.
    pub clock_base: u32,
    pub clock_set_time: u64,
    /// Logical PC of the instruction being executed (for privileged-port checks / tooling).
    pub last_pc: u16,
    /// I/O watchpoints hit during the current step.
    #[serde(skip)]
    pub io_hits: Vec<IoAccess>,
    #[serde(skip)]
    pub io_watch: BTreeSet<u8>,
    #[serde(skip)]
    pub mem_watch: Vec<MemWatch>,
    #[serde(skip)]
    pub mem_hits: Vec<MemAccess>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IoAccess {
    pub port: u8,
    pub value: u8,
    pub write: bool,
    pub pc: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemWatch {
    pub start: u16,
    pub end: u16,
    pub read: bool,
    pub write: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemAccess {
    pub addr: u16,
    pub page: Page,
    pub value: u8,
    pub write: bool,
    pub pc: u16,
}

impl Hardware {
    fn new(model: Model, rom: Vec<u8>) -> Self {
        let mut hw = Self {
            model,
            mem: Memory::new(model, rom),
            lcd: Lcd::new(),
            keypad: Keypad::default(),
            link: LinkPort::default(),
            int_mask: 0,
            int_status: 0,
            timer_speed: 0,
            cpu_speed: 0,
            regs: vec![0; 256],
            crystal: Default::default(),
            time: 0,
            next_timer1: 0,
            next_timer2: 0,
            clock_base: 0,
            clock_set_time: 0,
            last_pc: 0,
            io_hits: Vec::new(),
            io_watch: BTreeSet::new(),
            mem_watch: Vec::new(),
            mem_hits: Vec::new(),
        };
        hw.reset();
        hw
    }

    fn reset(&mut self) {
        self.mem.reset();
        self.lcd.reset();
        self.keypad.mask = 0xFF;
        self.link.reset();
        self.int_mask = 0;
        self.int_status = 0;
        self.timer_speed = 0;
        if self.model == Model::Ti83p {
            // Boot ROM resets port 04 to 0x77: map mode 1, timer speed 3.
            self.timer_speed = 3;
        }
        self.cpu_speed = 0;
        self.regs = vec![0; 256];
        self.crystal = Default::default();
        if self.model.is_se_class() {
            self.regs[0x21] = if self.model == Model::Ti84p { 0x00 } else { 0x01 };
        }
        let p = self.timer_period();
        self.next_timer1 = self.time + p;
        self.next_timer2 = self.time + p + p / 2;
    }

    pub fn cpu_hz(&self) -> u64 {
        if self.model.is_se_class() && self.cpu_speed & 3 != 0 {
            15_000_000
        } else {
            6_000_000
        }
    }

    /// Master ticks per T-state at the current CPU speed.
    #[inline]
    pub fn ticks_per_tstate(&self) -> u64 {
        MASTER_HZ / self.cpu_hz()
    }

    fn timer_period(&self) -> u64 {
        MASTER_HZ / TIMER_HZ[(self.timer_speed & 3) as usize]
    }

    /// Interrupt sources currently able to assert the IRQ line.
    fn pending(&self) -> u8 {
        let mut s = self.int_status;
        if s & 0xE0 != 0 {
            for (i, c) in self.crystal.iter().enumerate() {
                if c.ctrl & 0x02 == 0 {
                    s &= !(INT_CRYSTAL1 << i);
                }
            }
        }
        s | self.link.assist_interrupts(self.assist_config())
    }

    /// Link assist settings. They live in the port registers, so that savestates keep them.
    fn assist_config(&self) -> AssistConfig {
        if self.model.is_se_class() {
            let v = self.regs[0x08];
            AssistConfig { enabled: v & 0x80 == 0, int_enable: v & 7 }
        } else {
            // The TI-83+ can only receive, and has no assist interrupts.
            AssistConfig { enabled: self.regs[0] & 4 != 0, int_enable: 0 }
        }
    }

    /// Let the link port react to what has changed.
    fn update_link(&mut self) {
        self.link.update(self.time, self.assist_config());
        if std::mem::take(&mut self.link.activity) && self.int_mask & 0x10 != 0 {
            self.int_status |= INT_LINK;
        }
    }

    /// The earliest master time at which a scheduled event happens.
    pub fn next_event(&self) -> u64 {
        let mut t = self.next_timer1.min(self.next_timer2).min(self.link.next_event());
        for c in &self.crystal {
            if c.running {
                t = t.min(c.next);
            }
        }
        t
    }

    /// Advance the clock by `ticks` master ticks, firing any timer events.
    pub fn advance(&mut self, ticks: u64) {
        self.time += ticks;
        if self.time >= self.link.next_event() {
            self.update_link();
        }
        if self.time >= self.next_timer1 {
            let p = self.timer_period();
            while self.next_timer1 <= self.time {
                self.next_timer1 += p;
            }
            if self.int_mask & 0x02 != 0 {
                self.int_status |= INT_TIMER1;
            }
        }
        if self.time >= self.next_timer2 {
            let p = self.timer_period();
            while self.next_timer2 <= self.time {
                self.next_timer2 += p;
            }
            if self.int_mask & 0x04 != 0 {
                self.int_status |= INT_TIMER2;
            }
        }
        if self.model.is_se_class() {
            for i in 0..3 {
                let c = &mut self.crystal[i];
                if !c.running {
                    continue;
                }
                while c.running && c.next <= self.time {
                    c.count = c.count.wrapping_sub(1);
                    c.next += c.period;
                    if c.count == 0 {
                        // Port 04 reports expiry whether or not it interrupts (see `pending`).
                        if self.int_status & (INT_CRYSTAL1 << i) != 0 {
                            c.ctrl |= 0x04; // expired again before being acknowledged
                        }
                        self.int_status |= INT_CRYSTAL1 << i;
                        if c.ctrl & 0x01 != 0 {
                            c.count = c.reload;
                        } else {
                            c.running = false;
                        }
                    }
                }
            }
        }
    }

    /// Press or release a key; the ON key can raise an interrupt.
    pub fn set_key(&mut self, key: Key, down: bool) {
        if key == Key::On && down && !self.keypad.on && self.int_mask & 0x01 != 0 {
            self.int_status |= INT_ON;
        }
        self.keypad.set(key, down);
    }

    fn clock_seconds(&self) -> u32 {
        if self.regs[0x40] & 1 == 0 {
            return self.clock_base;
        }
        self.clock_base.wrapping_add(((self.time - self.clock_set_time) / MASTER_HZ) as u32)
    }

    /// Port read without side effects (for debuggers).
    pub fn peek_port(&self, port: u8) -> u8 {
        let p = self.decode_port(port);
        match p {
            0x00 if self.model.is_se_class() => self.link.lines() | (self.link.ours << 4),
            0x00 => {
                self.link.lines()
                    | (self.regs[0] & 4)
                    | (self.link.assist_has_byte() as u8) << 3
                    | (self.link.ours << 4)
                    | (self.link.assist_receiving() as u8) << 6
            }
            0x01 => self.keypad.read(),
            0x02 => self.status_port(),
            0x03 => self.int_mask,
            0x04 => (self.int_status & !0x08) | if self.keypad.on { 0 } else { 0x08 },
            0x05 if self.model.is_se_class() => self.mem.bank_c,
            0x05 => self.link.assist_byte(),
            0x06 => self.mem.bank_a,
            0x07 => self.mem.bank_b,
            0x10 | 0x12 => self.lcd.status(),
            0x14 => self.mem.flash_unlocked as u8,
            0x15 => match self.model {
                Model::Ti83p => 0xFF,
                Model::Ti83pSe => 0x33,
                Model::Ti84p => 0x44,
                Model::Ti84pSe => 0x55,
            },
            // SE-class link assist. Port 09: bits 0-2 interrupt causes, 3 receiving, 4 byte
            // received (in port 0A), 5 ready to send (port 0D), 6 error, 7 sending.
            0x09 if self.model.is_se_class() => self.link.assist_status(self.assist_config()),
            0x0A if self.model.is_se_class() => self.link.assist_byte(),
            0x20 => self.cpu_speed,
            0x30 | 0x33 | 0x36 => self.crystal[(p as usize - 0x30) / 3].freq,
            0x31 | 0x34 | 0x37 => self.crystal[(p as usize - 0x31) / 3].ctrl,
            0x32 | 0x35 | 0x38 => self.crystal[(p as usize - 0x32) / 3].count,
            0x45..=0x48 if self.model.is_84() => {
                (self.clock_seconds() >> (8 * (p - 0x45))) as u8
            }
            // USB controller: report "no cable, idle".
            0x4C if self.model.is_84() => 0x22,
            0x4D if self.model.is_84() => 0xA5,
            0x55 if self.model.is_84() => 0x1F,
            0x56 | 0x57 if self.model.is_84() => 0x00,
            _ if self.model.is_se_class() => self.regs[p as usize],
            _ => 0xFF,
        }
    }

    fn status_port(&self) -> u8 {
        let base = 0x01 /* batteries good */ | 0x02 /* LCD ready */;
        match self.model {
            Model::Ti83p => base,
            Model::Ti83pSe => 0x80 | base | if self.mem.flash_unlocked { 0x04 } else { 0 },
            Model::Ti84p | Model::Ti84pSe => {
                0x80 | 0x20 | base | if self.mem.flash_unlocked { 0x04 } else { 0 }
            }
        }
    }

    /// Fold mirrored port addresses onto their canonical numbers.
    #[inline]
    fn decode_port(&self, port: u8) -> u8 {
        if self.model.is_se_class() {
            port
        } else {
            port & 0x17
        }
    }

    fn port_write(&mut self, port: u8, v: u8) {
        let p = self.decode_port(port);
        match p {
            0x00 => {
                self.link.ours = v & 3;
                if !self.model.is_se_class() && (v ^ self.regs[0]) & 4 != 0 {
                    self.regs[0] = v & 4;
                    self.link.assist_enable(v & 4 != 0, self.time);
                }
                self.update_link();
            }
            0x08 if self.model.is_se_class() => {
                self.regs[0x08] = v;
                self.link.assist_enable(v & 0x80 == 0, self.time);
                self.update_link();
            }
            0x0D if self.model.is_se_class() => {
                if self.regs[0x08] & 0x80 == 0 {
                    self.link.assist_send(v, self.time);
                    self.update_link();
                }
            }
            0x01 => self.keypad.write(v),
            0x03 => {
                self.int_mask = v;
                // Clearing an enable bit acknowledges that interrupt.
                let keep = (v & 0x07) | if v & 0x10 != 0 { INT_LINK } else { 0 } | 0xE0;
                self.int_status &= keep;
            }
            0x04 => {
                self.mem.set_map_mode(v & 1);
                let speed = (v >> 1) & 3;
                if speed != self.timer_speed {
                    self.timer_speed = speed;
                    let per = self.timer_period();
                    self.next_timer1 = self.time + per;
                    self.next_timer2 = self.time + per + per / 2;
                }
            }
            0x05 if self.model.is_se_class() => self.mem.set_bank_c(v & 7),
            0x06 => self.mem.set_bank_a(v),
            0x07 => self.mem.set_bank_b(v),
            0x10 | 0x12 => self.lcd.command(v),
            0x11 | 0x13 => self.lcd.write_data(v),
            0x14 => self.mem.flash_unlocked = v & 1 != 0,
            0x20 if self.model.is_se_class() => self.cpu_speed = v & 3,
            0x30 | 0x33 | 0x36 if self.model.is_se_class() => {
                let cpu = self.cpu_hz();
                let c = &mut self.crystal[(p as usize - 0x30) / 3];
                c.freq = v;
                match CrystalTimer::period_for(v, cpu) {
                    Some(per) => c.period = per,
                    None => c.running = false,
                }
            }
            0x31 | 0x34 | 0x37 if self.model.is_se_class() => {
                let c = &mut self.crystal[(p as usize - 0x31) / 3];
                c.ctrl = v & 0x03;
                self.int_status &= !(INT_CRYSTAL1 << ((p as usize - 0x31) / 3));
            }
            0x32 | 0x35 | 0x38 if self.model.is_se_class() => {
                let i = (p as usize - 0x32) / 3;
                let now = self.time;
                let c = &mut self.crystal[i];
                c.count = v;
                c.reload = v;
                c.ctrl &= !0x04;
                self.int_status &= !(INT_CRYSTAL1 << i);
                if v != 0 && c.period != 0 {
                    c.running = true;
                    c.next = now + c.period;
                } else {
                    c.running = false;
                }
            }
            0x40 if self.model.is_84() => {
                let old = self.regs[0x40];
                if v & 2 != 0 && old & 2 == 0 {
                    // latch the value in 41h-44h
                    self.clock_base = u32::from_le_bytes([
                        self.regs[0x41],
                        self.regs[0x42],
                        self.regs[0x43],
                        self.regs[0x44],
                    ]);
                    self.clock_set_time = self.time;
                } else if v & 1 != 0 && old & 1 == 0 {
                    self.clock_set_time = self.time;
                } else if v & 1 == 0 && old & 1 != 0 {
                    self.clock_base = self.clock_seconds();
                }
                self.regs[0x40] = v;
            }
            _ => {
                if self.model.is_se_class() {
                    self.regs[p as usize] = v;
                }
            }
        }
    }
}

impl Bus for Hardware {
    #[inline]
    fn read(&mut self, addr: u16) -> u8 {
        let v = self.mem.read(addr);
        if !self.mem_watch.is_empty() {
            self.check_mem(addr, v, false);
        }
        v
    }
    #[inline]
    fn write(&mut self, addr: u16, val: u8) {
        if !self.mem_watch.is_empty() {
            self.check_mem(addr, val, true);
        }
        self.mem.write(addr, val);
    }
    fn port_in(&mut self, port: u16) -> u8 {
        let port = port as u8;
        let p = self.decode_port(port);
        let v = match p {
            0x11 | 0x13 => self.lcd.read_data(),
            _ => self.peek_port(port),
        };
        match p {
            0x05 if !self.model.is_se_class() => drop(self.link.assist_take()),
            0x09 if self.model.is_se_class() => self.link.assist_clear_error(),
            0x0A if self.model.is_se_class() => drop(self.link.assist_take()),
            _ => {}
        }
        if self.io_watch.contains(&p) {
            self.io_hits.push(IoAccess { port: p, value: v, write: false, pc: self.last_pc });
        }
        v
    }
    fn port_out(&mut self, port: u16, val: u8) {
        let port = port as u8;
        if self.io_watch.contains(&self.decode_port(port)) {
            self.io_hits.push(IoAccess { port: self.decode_port(port), value: val, write: true, pc: self.last_pc });
        }
        self.port_write(port, val);
    }
    #[inline]
    fn irq(&self) -> bool {
        self.pending() != 0
    }
    fn undefined_ed(&mut self, op: u8, hl: u16) {
        self.mem.emulator_trap(op, hl);
    }
}

impl Hardware {
    fn check_mem(&mut self, addr: u16, value: u8, write: bool) {
        let hit = self
            .mem_watch
            .iter()
            .any(|w| addr >= w.start && addr <= w.end && if write { w.write } else { w.read });
        if hit {
            let (page, _) = self.mem.resolve(addr);
            self.mem_hits.push(MemAccess { addr, page, value, write, pc: self.last_pc });
        }
    }
}

/// Why `run_*` returned before its budget was used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StopReason {
    /// The requested amount of time elapsed.
    Completed,
    /// PC reached a breakpoint (logical address).
    Breakpoint(u16),
    IoWatch(IoAccess),
    MemWatch(MemAccess),
}

/// Which part of a snapshot to restore.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreScope {
    All,
    /// RAM, CPU and peripherals; flash is kept.
    Ram,
    /// Flash only.
    Flash,
}

/// A snapshot belongs to a different calculator model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RestoreError {
    pub have: Model,
    pub snapshot: Model,
}

impl std::fmt::Display for RestoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the snapshot is of a {}, but this is a {}", self.snapshot, self.have)
    }
}
impl std::error::Error for RestoreError {}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Calc {
    pub cpu: Z80,
    pub hw: Hardware,
    #[serde(skip)]
    pub breakpoints: BTreeSet<u16>,
}

#[derive(Debug)]
pub enum RomError {
    UnknownSize(usize),
}

impl std::fmt::Display for RomError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RomError::UnknownSize(n) => write!(
                f,
                "unrecognised ROM size {n} bytes (expected 512 KiB, 1 MiB or 2 MiB)"
            ),
        }
    }
}
impl std::error::Error for RomError {}

impl Calc {
    /// Build a calculator from a raw ROM dump, detecting the model from its contents.
    pub fn from_rom(rom: Vec<u8>) -> Result<Self, RomError> {
        let model = Model::detect(&rom).ok_or(RomError::UnknownSize(rom.len()))?;
        Ok(Self::with_model(model, rom))
    }

    pub fn with_model(model: Model, rom: Vec<u8>) -> Self {
        let mut c = Self { cpu: Z80::new(), hw: Hardware::new(model, rom), breakpoints: BTreeSet::new() };
        c.reset();
        c
    }

    pub fn model(&self) -> Model {
        self.hw.model
    }

    /// Hardware reset (like pulling a battery): RAM is kept, peripherals reset.
    pub fn reset(&mut self) {
        self.cpu.reset();
        self.hw.reset();
        // The CPU begins executing the boot ROM at a model-specific address.
        self.cpu.pc = self.hw.model.reset_pc();
    }

    /// Return to `snapshot`, keeping breakpoints and watchpoints. The scope can be limited to
    /// flash (OS, apps, archive) or to everything else (RAM, CPU, peripherals).
    ///
    /// With a limited scope the variable table (in RAM) and the archive (in flash) can end up
    /// disagreeing if archived variables changed since the snapshot.
    ///
    /// Unless only flash is restored, the link cable is unplugged: whatever is at the other
    /// end did not go back in time.
    pub fn restore(&mut self, snapshot: &Calc, scope: RestoreScope) -> Result<(), RestoreError> {
        if snapshot.model() != self.model() {
            return Err(RestoreError { have: self.model(), snapshot: snapshot.model() });
        }
        if scope == RestoreScope::Flash {
            self.hw.mem.flash = snapshot.hw.mem.flash.clone();
            return Ok(());
        }
        let mut new = snapshot.clone();
        new.hw.link.unplug();
        new.breakpoints = std::mem::take(&mut self.breakpoints);
        new.hw.io_watch = std::mem::take(&mut self.hw.io_watch);
        new.hw.mem_watch = std::mem::take(&mut self.hw.mem_watch);
        if scope == RestoreScope::Ram {
            new.hw.mem.flash = std::mem::take(&mut self.hw.mem.flash);
        }
        *self = new;
        Ok(())
    }

    /// Apply link events that are already due.
    ///
    /// A run overshoots its deadline by up to one instruction, so a line change scheduled
    /// afterwards may lie in the past. Had it been known, it would have taken effect before the
    /// next instruction; this makes sure that it does, so that results do not depend on how
    /// running was divided up.
    pub fn sync_link(&mut self) {
        if self.hw.time >= self.hw.link.next_event() {
            self.hw.update_link();
        }
    }

    /// Check that a deserialised machine is internally consistent (buffer sizes match the model).
    pub fn is_consistent(&self) -> bool {
        let m = self.hw.model;
        let mem = &self.hw.mem;
        mem.model == m
            && mem.flash.len() == m.flash_size()
            && mem.ram.len() == m.ram_size()
            && self.hw.regs.len() == 256
            && self.hw.lcd.is_consistent()
    }

    pub fn key(&mut self, key: Key, down: bool) {
        self.hw.set_key(key, down);
    }

    /// Execute a single instruction (or interrupt acknowledge). Returns T-states.
    pub fn step(&mut self) -> u32 {
        self.hw.last_pc = self.cpu.pc;
        let t = self.cpu.step(&mut self.hw);
        let tpt = self.hw.ticks_per_tstate();
        self.hw.advance(t as u64 * tpt);
        t
    }

    /// Run for `ticks` of master-clock time, stopping early on a breakpoint or watchpoint.
    pub fn run_ticks(&mut self, ticks: u64) -> StopReason {
        let deadline = self.hw.time + ticks;
        let check_bp = !self.breakpoints.is_empty();
        let mut first = true;
        while self.hw.time < deadline {
            if check_bp && !first && !self.cpu.halted && self.breakpoints.contains(&self.cpu.pc) {
                return StopReason::Breakpoint(self.cpu.pc);
            }
            first = false;
            // Fast-forward through HALT when no interrupt can wake the CPU before the next event.
            if self.cpu.halted && !(self.cpu.iff1 && self.hw.irq()) {
                let target = self.hw.next_event().min(deadline);
                if target > self.hw.time {
                    let tpt = self.hw.ticks_per_tstate();
                    let tstates = (target - self.hw.time).div_ceil(tpt).max(4) / 4 * 4;
                    let n = tstates / 4;
                    self.cpu.r = (self.cpu.r & 0x80) | (self.cpu.r.wrapping_add(n as u8) & 0x7F);
                    self.cpu.cycles += tstates;
                    self.hw.advance(tstates.max(4) * tpt);
                    continue;
                }
            }
            self.step();
            if let Some(hit) = self.hw.io_hits.pop() {
                self.hw.io_hits.clear();
                return StopReason::IoWatch(hit);
            }
            if let Some(hit) = self.hw.mem_hits.pop() {
                self.hw.mem_hits.clear();
                return StopReason::MemWatch(hit);
            }
        }
        StopReason::Completed
    }

    /// Run for one 60 Hz video frame.
    pub fn run_frame(&mut self) -> StopReason {
        self.run_ticks(MASTER_HZ / 60)
    }

    /// Run for the given number of emulated milliseconds.
    pub fn run_ms(&mut self, ms: u64) -> StopReason {
        self.run_ticks(MASTER_HZ / 1000 * ms)
    }

    /// Emulated time in seconds since power-on.
    pub fn seconds(&self) -> f64 {
        self.hw.time as f64 / MASTER_HZ as f64
    }

    /// Read memory through the current mapping without side effects.
    pub fn peek(&self, addr: u16) -> u8 {
        self.hw.mem.peek(addr)
    }

    pub fn peek16(&self, addr: u16) -> u16 {
        u16::from_le_bytes([self.peek(addr), self.peek(addr.wrapping_add(1))])
    }

    /// Disassemble at a logical address using the current mapping.
    pub fn disassemble(&self, addr: u16) -> crate::z80::disasm::Instruction {
        crate::z80::disasm::disassemble(addr, |a| self.peek(a))
    }
}

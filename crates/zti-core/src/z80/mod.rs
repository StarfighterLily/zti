//! Zilog Z80 CPU core.
//!
//! Instruction-stepped (not micro-cycle) emulation with exact T-state counts,
//! undocumented opcodes, undocumented X/Y flag behaviour (including MEMPTR/WZ),
//! interrupt modes 0/1/2 and the one-instruction EI shadow.

pub mod disasm;

use serde::{Deserialize, Serialize};

pub const FLAG_C: u8 = 0x01;
pub const FLAG_N: u8 = 0x02;
pub const FLAG_PV: u8 = 0x04;
pub const FLAG_X: u8 = 0x08;
pub const FLAG_H: u8 = 0x10;
pub const FLAG_Y: u8 = 0x20;
pub const FLAG_Z: u8 = 0x40;
pub const FLAG_S: u8 = 0x80;

const C: u8 = FLAG_C;
const N: u8 = FLAG_N;
const PV: u8 = FLAG_PV;
const X: u8 = FLAG_X;
const H: u8 = FLAG_H;
const Y: u8 = FLAG_Y;
const Z: u8 = FLAG_Z;
const S: u8 = FLAG_S;

/// The CPU's view of the outside world.
pub trait Bus {
    /// Memory read (data access).
    fn read(&mut self, addr: u16) -> u8;
    /// Memory write.
    fn write(&mut self, addr: u16, val: u8);
    /// Opcode fetch (M1 cycle). Defaults to a plain read; hardware may hook it
    /// for execution protection or breakpoints.
    fn fetch(&mut self, addr: u16) -> u8 {
        self.read(addr)
    }
    /// I/O read. The full 16-bit port address is passed; TI hardware only decodes the low byte.
    fn port_in(&mut self, port: u16) -> u8;
    /// I/O write.
    fn port_out(&mut self, port: u16, val: u8);
    /// Level of the maskable interrupt line.
    fn irq(&self) -> bool;
    /// Byte placed on the data bus during an interrupt acknowledge (IM 0 opcode / IM 2 vector low byte).
    fn irq_vector(&self) -> u8 {
        0xFF
    }
    /// An undefined `ED xx` opcode was executed (a real Z80 treats it as an 8 T-state NOP).
    /// `hl` is the HL register at the time. Hardware may use it for emulator traps.
    fn undefined_ed(&mut self, _op: u8, _hl: u16) {}
}

const fn build_sz53p() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let v = i as u8;
        let mut f = v & (S | X | Y);
        if v == 0 {
            f |= Z;
        }
        if v.count_ones() % 2 == 0 {
            f |= PV;
        }
        t[i] = f;
        i += 1;
    }
    t
}

/// Sign, zero, X/Y and parity flags for a byte result.
static SZ53P: [u8; 256] = build_sz53p();

#[inline]
fn sz53(v: u8) -> u8 {
    SZ53P[v as usize] & !PV
}
#[inline]
fn sz53p(v: u8) -> u8 {
    SZ53P[v as usize]
}
#[inline]
fn parity(v: u8) -> u8 {
    SZ53P[v as usize] & PV
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Idx {
    Hl,
    Ix,
    Iy,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Z80 {
    pub a: u8,
    pub f: u8,
    pub b: u8,
    pub c: u8,
    pub d: u8,
    pub e: u8,
    pub h: u8,
    pub l: u8,
    pub af_: u16,
    pub bc_: u16,
    pub de_: u16,
    pub hl_: u16,
    pub ix: u16,
    pub iy: u16,
    pub sp: u16,
    pub pc: u16,
    pub i: u8,
    pub r: u8,
    /// Internal MEMPTR register; leaks into X/Y flags of `BIT n,(HL)`.
    pub wz: u16,
    pub iff1: bool,
    pub iff2: bool,
    pub im: u8,
    pub halted: bool,
    /// Set for exactly one instruction after `EI` (interrupts are not accepted).
    pub ei_shadow: bool,
    /// Total T-states executed since reset.
    pub cycles: u64,
}

impl Z80 {
    pub fn new() -> Self {
        let mut z = Self::default();
        z.reset();
        z
    }

    pub fn reset(&mut self) {
        self.pc = 0;
        self.i = 0;
        self.r = 0;
        self.iff1 = false;
        self.iff2 = false;
        self.im = 0;
        self.halted = false;
        self.ei_shadow = false;
        self.sp = 0xFFFF;
        self.a = 0xFF;
        self.f = 0xFF;
        self.wz = 0;
    }

    // ---- register pair accessors ----
    #[inline]
    pub fn af(&self) -> u16 {
        u16::from_be_bytes([self.a, self.f])
    }
    #[inline]
    pub fn bc(&self) -> u16 {
        u16::from_be_bytes([self.b, self.c])
    }
    #[inline]
    pub fn de(&self) -> u16 {
        u16::from_be_bytes([self.d, self.e])
    }
    #[inline]
    pub fn hl(&self) -> u16 {
        u16::from_be_bytes([self.h, self.l])
    }
    #[inline]
    pub fn set_af(&mut self, v: u16) {
        [self.a, self.f] = v.to_be_bytes();
    }
    #[inline]
    pub fn set_bc(&mut self, v: u16) {
        [self.b, self.c] = v.to_be_bytes();
    }
    #[inline]
    pub fn set_de(&mut self, v: u16) {
        [self.d, self.e] = v.to_be_bytes();
    }
    #[inline]
    pub fn set_hl(&mut self, v: u16) {
        [self.h, self.l] = v.to_be_bytes();
    }

    #[inline]
    fn inc_r(&mut self) {
        self.r = (self.r & 0x80) | (self.r.wrapping_add(1) & 0x7F);
    }

    #[inline]
    fn hlx(&self, idx: Idx) -> u16 {
        match idx {
            Idx::Hl => self.hl(),
            Idx::Ix => self.ix,
            Idx::Iy => self.iy,
        }
    }
    #[inline]
    fn set_hlx(&mut self, idx: Idx, v: u16) {
        match idx {
            Idx::Hl => self.set_hl(v),
            Idx::Ix => self.ix = v,
            Idx::Iy => self.iy = v,
        }
    }

    /// Register by 3-bit code (6 = (HL) is not handled here). H/L map to IXH/IXL etc. under a prefix.
    #[inline]
    fn get_r(&self, r: u8, idx: Idx) -> u8 {
        match r {
            0 => self.b,
            1 => self.c,
            2 => self.d,
            3 => self.e,
            4 => (self.hlx(idx) >> 8) as u8,
            5 => self.hlx(idx) as u8,
            7 => self.a,
            _ => unreachable!(),
        }
    }
    #[inline]
    fn set_r(&mut self, r: u8, idx: Idx, v: u8) {
        match r {
            0 => self.b = v,
            1 => self.c = v,
            2 => self.d = v,
            3 => self.e = v,
            4 => {
                let x = self.hlx(idx);
                self.set_hlx(idx, (x & 0x00FF) | ((v as u16) << 8));
            }
            5 => {
                let x = self.hlx(idx);
                self.set_hlx(idx, (x & 0xFF00) | v as u16);
            }
            7 => self.a = v,
            _ => unreachable!(),
        }
    }

    #[inline]
    fn get_rp(&self, p: u8, idx: Idx) -> u16 {
        match p {
            0 => self.bc(),
            1 => self.de(),
            2 => self.hlx(idx),
            _ => self.sp,
        }
    }
    #[inline]
    fn set_rp(&mut self, p: u8, idx: Idx, v: u16) {
        match p {
            0 => self.set_bc(v),
            1 => self.set_de(v),
            2 => self.set_hlx(idx, v),
            _ => self.sp = v,
        }
    }
    #[inline]
    fn get_rp2(&self, p: u8, idx: Idx) -> u16 {
        if p == 3 {
            self.af()
        } else {
            self.get_rp(p, idx)
        }
    }
    #[inline]
    fn set_rp2(&mut self, p: u8, idx: Idx, v: u16) {
        if p == 3 {
            self.set_af(v)
        } else {
            self.set_rp(p, idx, v)
        }
    }

    #[inline]
    fn cond(&self, y: u8) -> bool {
        match y {
            0 => self.f & Z == 0,
            1 => self.f & Z != 0,
            2 => self.f & C == 0,
            3 => self.f & C != 0,
            4 => self.f & PV == 0,
            5 => self.f & PV != 0,
            6 => self.f & S == 0,
            _ => self.f & S != 0,
        }
    }

    // ---- memory helpers ----
    #[inline]
    fn imm8<B: Bus>(&mut self, bus: &mut B) -> u8 {
        let v = bus.read(self.pc);
        self.pc = self.pc.wrapping_add(1);
        v
    }
    #[inline]
    fn imm16<B: Bus>(&mut self, bus: &mut B) -> u16 {
        let lo = self.imm8(bus);
        let hi = self.imm8(bus);
        u16::from_le_bytes([lo, hi])
    }
    #[inline]
    fn read16<B: Bus>(bus: &mut B, addr: u16) -> u16 {
        u16::from_le_bytes([bus.read(addr), bus.read(addr.wrapping_add(1))])
    }
    #[inline]
    fn write16<B: Bus>(bus: &mut B, addr: u16, v: u16) {
        let [lo, hi] = v.to_le_bytes();
        bus.write(addr, lo);
        bus.write(addr.wrapping_add(1), hi);
    }
    #[inline]
    fn push<B: Bus>(&mut self, bus: &mut B, v: u16) {
        let [lo, hi] = v.to_le_bytes();
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, hi);
        self.sp = self.sp.wrapping_sub(1);
        bus.write(self.sp, lo);
    }
    #[inline]
    fn pop<B: Bus>(&mut self, bus: &mut B) -> u16 {
        let lo = bus.read(self.sp);
        self.sp = self.sp.wrapping_add(1);
        let hi = bus.read(self.sp);
        self.sp = self.sp.wrapping_add(1);
        u16::from_le_bytes([lo, hi])
    }
    #[inline]
    fn fetch_op<B: Bus>(&mut self, bus: &mut B) -> u8 {
        let op = bus.fetch(self.pc);
        self.pc = self.pc.wrapping_add(1);
        self.inc_r();
        op
    }

    /// Effective address of the `(HL)` operand, reading a displacement for `(IX+d)` / `(IY+d)`.
    #[inline]
    fn mem_operand<B: Bus>(&mut self, bus: &mut B, idx: Idx) -> u16 {
        match idx {
            Idx::Hl => self.hl(),
            _ => {
                let d = self.imm8(bus) as i8;
                let a = self.hlx(idx).wrapping_add(d as i16 as u16);
                self.wz = a;
                a
            }
        }
    }

    // ---- ALU ----
    fn add8(&mut self, v: u8, carry: u8) {
        let a = self.a;
        let r = a as u16 + v as u16 + carry as u16;
        let res = r as u8;
        self.f = sz53(res)
            | if r > 0xFF { C } else { 0 }
            | ((a ^ v ^ res) & H)
            | if (a ^ v ^ 0x80) & (a ^ res) & 0x80 != 0 { PV } else { 0 };
        self.a = res;
    }
    fn sub8(&mut self, v: u8, carry: u8) -> u8 {
        let a = self.a;
        let r = (a as u16).wrapping_sub(v as u16).wrapping_sub(carry as u16);
        let res = r as u8;
        self.f = sz53(res)
            | N
            | if r > 0xFF { C } else { 0 }
            | ((a ^ v ^ res) & H)
            | if (a ^ v) & (a ^ res) & 0x80 != 0 { PV } else { 0 };
        res
    }
    fn alu(&mut self, op: u8, v: u8) {
        match op {
            0 => self.add8(v, 0),
            1 => self.add8(v, self.f & C),
            2 => self.a = self.sub8(v, 0),
            3 => self.a = self.sub8(v, self.f & C),
            4 => {
                self.a &= v;
                self.f = sz53p(self.a) | H;
            }
            5 => {
                self.a ^= v;
                self.f = sz53p(self.a);
            }
            6 => {
                self.a |= v;
                self.f = sz53p(self.a);
            }
            _ => {
                self.sub8(v, 0);
                // CP takes X/Y from the operand, not the result.
                self.f = (self.f & !(X | Y)) | (v & (X | Y));
            }
        }
    }
    fn inc8(&mut self, v: u8) -> u8 {
        let r = v.wrapping_add(1);
        self.f = (self.f & C)
            | sz53(r)
            | if v == 0x7F { PV } else { 0 }
            | if v & 0x0F == 0x0F { H } else { 0 };
        r
    }
    fn dec8(&mut self, v: u8) -> u8 {
        let r = v.wrapping_sub(1);
        self.f = (self.f & C)
            | N
            | sz53(r)
            | if v == 0x80 { PV } else { 0 }
            | if v & 0x0F == 0 { H } else { 0 };
        r
    }
    fn add16(&mut self, a: u16, b: u16) -> u16 {
        let r = a as u32 + b as u32;
        let res = r as u16;
        self.wz = a.wrapping_add(1);
        self.f = (self.f & (S | Z | PV))
            | if r > 0xFFFF { C } else { 0 }
            | (((a ^ b ^ res) >> 8) as u8 & H)
            | ((res >> 8) as u8 & (X | Y));
        res
    }
    fn adc16(&mut self, v: u16) {
        let hl = self.hl();
        let r = hl as u32 + v as u32 + (self.f & C) as u32;
        let res = r as u16;
        self.wz = hl.wrapping_add(1);
        self.f = if r > 0xFFFF { C } else { 0 }
            | (((hl ^ v ^ res) >> 8) as u8 & H)
            | if (hl ^ v ^ 0x8000) & (hl ^ res) & 0x8000 != 0 { PV } else { 0 }
            | ((res >> 8) as u8 & (S | X | Y))
            | if res == 0 { Z } else { 0 };
        self.set_hl(res);
    }
    fn sbc16(&mut self, v: u16) {
        let hl = self.hl();
        let r = (hl as u32).wrapping_sub(v as u32).wrapping_sub((self.f & C) as u32);
        let res = r as u16;
        self.wz = hl.wrapping_add(1);
        self.f = N
            | if r > 0xFFFF { C } else { 0 }
            | (((hl ^ v ^ res) >> 8) as u8 & H)
            | if (hl ^ v) & (hl ^ res) & 0x8000 != 0 { PV } else { 0 }
            | ((res >> 8) as u8 & (S | X | Y))
            | if res == 0 { Z } else { 0 };
        self.set_hl(res);
    }
    fn rot(&mut self, op: u8, v: u8) -> u8 {
        let fc = self.f & C;
        let (res, c) = match op {
            0 => (v.rotate_left(1), v >> 7),
            1 => (v.rotate_right(1), v & 1),
            2 => ((v << 1) | fc, v >> 7),
            3 => ((v >> 1) | (fc << 7), v & 1),
            4 => (v << 1, v >> 7),
            5 => ((v >> 1) | (v & 0x80), v & 1),
            6 => ((v << 1) | 1, v >> 7),
            _ => (v >> 1, v & 1),
        };
        self.f = sz53p(res) | c;
        res
    }
    fn bit(&mut self, n: u8, v: u8, xy_src: u8) {
        let b = v & (1 << n);
        self.f = (self.f & C)
            | H
            | (xy_src & (X | Y))
            | if b == 0 { Z | PV } else { 0 }
            | if n == 7 && b != 0 { S } else { 0 };
    }
    fn daa(&mut self) {
        let a = self.a;
        let mut diff = 0u8;
        let mut carry = self.f & C;
        if self.f & H != 0 || a & 0x0F > 9 {
            diff |= 0x06;
        }
        if carry != 0 || a > 0x99 {
            diff |= 0x60;
            carry = C;
        }
        let (res, half) = if self.f & N != 0 {
            (a.wrapping_sub(diff), self.f & H != 0 && a & 0x0F < 6)
        } else {
            (a.wrapping_add(diff), a & 0x0F > 9)
        };
        self.f = sz53p(res) | carry | (self.f & N) | if half { H } else { 0 };
        self.a = res;
    }

    fn take_interrupt<B: Bus>(&mut self, bus: &mut B) -> u32 {
        self.halted = false;
        self.iff1 = false;
        self.iff2 = false;
        self.inc_r();
        let pc = self.pc;
        self.push(bus, pc);
        let t = match self.im {
            2 => {
                let vec = ((self.i as u16) << 8) | bus.irq_vector() as u16;
                self.pc = Self::read16(bus, vec);
                19
            }
            // IM 0 with 0xFF on the bus executes RST 38h; IM 1 always does.
            _ => {
                self.pc = 0x0038;
                13
            }
        };
        self.wz = self.pc;
        t
    }

    /// Execute one instruction (or accept one interrupt). Returns the T-states consumed.
    pub fn step<B: Bus>(&mut self, bus: &mut B) -> u32 {
        let shadow = self.ei_shadow;
        self.ei_shadow = false;
        let t = if !shadow && self.iff1 && bus.irq() {
            self.take_interrupt(bus)
        } else if self.halted {
            self.inc_r();
            4
        } else {
            let op = self.fetch_op(bus);
            self.exec(bus, op)
        };
        self.cycles += t as u64;
        t
    }

    fn exec<B: Bus>(&mut self, bus: &mut B, mut op: u8) -> u32 {
        let mut idx = Idx::Hl;
        let mut t = 0u32;
        loop {
            match op {
                0xDD => idx = Idx::Ix,
                0xFD => idx = Idx::Iy,
                _ => break,
            }
            t += 4;
            op = self.fetch_op(bus);
        }
        match op {
            0xCB => t + self.exec_cb(bus, idx),
            0xED => t + self.exec_ed(bus),
            _ => t + self.exec_main(bus, op, idx),
        }
    }

    fn exec_main<B: Bus>(&mut self, bus: &mut B, op: u8, idx: Idx) -> u32 {
        let x = op >> 6;
        let y = (op >> 3) & 7;
        let z = op & 7;
        let p = y >> 1;
        let q = y & 1;
        match x {
            0 => match z {
                0 => match y {
                    0 => 4,
                    1 => {
                        let af = self.af();
                        self.set_af(self.af_);
                        self.af_ = af;
                        4
                    }
                    2 => {
                        let d = self.imm8(bus) as i8;
                        self.b = self.b.wrapping_sub(1);
                        if self.b != 0 {
                            self.pc = self.pc.wrapping_add(d as i16 as u16);
                            self.wz = self.pc;
                            13
                        } else {
                            8
                        }
                    }
                    3 => {
                        let d = self.imm8(bus) as i8;
                        self.pc = self.pc.wrapping_add(d as i16 as u16);
                        self.wz = self.pc;
                        12
                    }
                    _ => {
                        let d = self.imm8(bus) as i8;
                        if self.cond(y - 4) {
                            self.pc = self.pc.wrapping_add(d as i16 as u16);
                            self.wz = self.pc;
                            12
                        } else {
                            7
                        }
                    }
                },
                1 => {
                    if q == 0 {
                        let v = self.imm16(bus);
                        self.set_rp(p, idx, v);
                        10
                    } else {
                        let a = self.hlx(idx);
                        let b = self.get_rp(p, idx);
                        let r = self.add16(a, b);
                        self.set_hlx(idx, r);
                        11
                    }
                }
                2 => match (q, p) {
                    (0, 0) => {
                        let a = self.bc();
                        bus.write(a, self.a);
                        self.wz = ((self.a as u16) << 8) | (a.wrapping_add(1) & 0xFF);
                        7
                    }
                    (0, 1) => {
                        let a = self.de();
                        bus.write(a, self.a);
                        self.wz = ((self.a as u16) << 8) | (a.wrapping_add(1) & 0xFF);
                        7
                    }
                    (0, 2) => {
                        let a = self.imm16(bus);
                        Self::write16(bus, a, self.hlx(idx));
                        self.wz = a.wrapping_add(1);
                        16
                    }
                    (0, _) => {
                        let a = self.imm16(bus);
                        bus.write(a, self.a);
                        self.wz = ((self.a as u16) << 8) | (a.wrapping_add(1) & 0xFF);
                        13
                    }
                    (_, 0) => {
                        let a = self.bc();
                        self.a = bus.read(a);
                        self.wz = a.wrapping_add(1);
                        7
                    }
                    (_, 1) => {
                        let a = self.de();
                        self.a = bus.read(a);
                        self.wz = a.wrapping_add(1);
                        7
                    }
                    (_, 2) => {
                        let a = self.imm16(bus);
                        let v = Self::read16(bus, a);
                        self.set_hlx(idx, v);
                        self.wz = a.wrapping_add(1);
                        16
                    }
                    (_, _) => {
                        let a = self.imm16(bus);
                        self.a = bus.read(a);
                        self.wz = a.wrapping_add(1);
                        13
                    }
                },
                3 => {
                    let v = self.get_rp(p, idx);
                    let v = if q == 0 { v.wrapping_add(1) } else { v.wrapping_sub(1) };
                    self.set_rp(p, idx, v);
                    6
                }
                4 | 5 => {
                    let inc = z == 4;
                    if y == 6 {
                        let a = self.mem_operand(bus, idx);
                        let v = bus.read(a);
                        let r = if inc { self.inc8(v) } else { self.dec8(v) };
                        bus.write(a, r);
                        if idx == Idx::Hl { 11 } else { 19 }
                    } else {
                        let v = self.get_r(y, idx);
                        let r = if inc { self.inc8(v) } else { self.dec8(v) };
                        self.set_r(y, idx, r);
                        4
                    }
                }
                6 => {
                    if y == 6 {
                        let a = self.mem_operand(bus, idx);
                        let n = self.imm8(bus);
                        bus.write(a, n);
                        if idx == Idx::Hl { 10 } else { 15 }
                    } else {
                        let n = self.imm8(bus);
                        self.set_r(y, idx, n);
                        7
                    }
                }
                _ => {
                    match y {
                        0 => {
                            self.a = self.a.rotate_left(1);
                            self.f = (self.f & (S | Z | PV)) | (self.a & (X | Y | C));
                        }
                        1 => {
                            let c = self.a & 1;
                            self.a = self.a.rotate_right(1);
                            self.f = (self.f & (S | Z | PV)) | (self.a & (X | Y)) | c;
                        }
                        2 => {
                            let c = self.a >> 7;
                            self.a = (self.a << 1) | (self.f & C);
                            self.f = (self.f & (S | Z | PV)) | (self.a & (X | Y)) | c;
                        }
                        3 => {
                            let c = self.a & 1;
                            self.a = (self.a >> 1) | ((self.f & C) << 7);
                            self.f = (self.f & (S | Z | PV)) | (self.a & (X | Y)) | c;
                        }
                        4 => self.daa(),
                        5 => {
                            self.a = !self.a;
                            self.f = (self.f & (S | Z | PV | C)) | H | N | (self.a & (X | Y));
                        }
                        6 => {
                            self.f = (self.f & (S | Z | PV)) | C | (self.a & (X | Y));
                        }
                        _ => {
                            let h = if self.f & C != 0 { H } else { 0 };
                            self.f = ((self.f & (S | Z | PV | C)) | h | (self.a & (X | Y))) ^ C;
                        }
                    }
                    4
                }
            },
            1 => {
                if op == 0x76 {
                    self.halted = true;
                    4
                } else if y == 6 {
                    let a = self.mem_operand(bus, idx);
                    let v = self.get_r(z, Idx::Hl);
                    bus.write(a, v);
                    if idx == Idx::Hl { 7 } else { 15 }
                } else if z == 6 {
                    let a = self.mem_operand(bus, idx);
                    let v = bus.read(a);
                    self.set_r(y, Idx::Hl, v);
                    if idx == Idx::Hl { 7 } else { 15 }
                } else {
                    let v = self.get_r(z, idx);
                    self.set_r(y, idx, v);
                    4
                }
            }
            2 => {
                if z == 6 {
                    let a = self.mem_operand(bus, idx);
                    let v = bus.read(a);
                    self.alu(y, v);
                    if idx == Idx::Hl { 7 } else { 15 }
                } else {
                    let v = self.get_r(z, idx);
                    self.alu(y, v);
                    4
                }
            }
            _ => match z {
                0 => {
                    if self.cond(y) {
                        self.pc = self.pop(bus);
                        self.wz = self.pc;
                        11
                    } else {
                        5
                    }
                }
                1 => {
                    if q == 0 {
                        let v = self.pop(bus);
                        self.set_rp2(p, idx, v);
                        10
                    } else {
                        match p {
                            0 => {
                                self.pc = self.pop(bus);
                                self.wz = self.pc;
                                10
                            }
                            1 => {
                                let (bc, de, hl) = (self.bc(), self.de(), self.hl());
                                self.set_bc(self.bc_);
                                self.set_de(self.de_);
                                self.set_hl(self.hl_);
                                self.bc_ = bc;
                                self.de_ = de;
                                self.hl_ = hl;
                                4
                            }
                            2 => {
                                self.pc = self.hlx(idx);
                                4
                            }
                            _ => {
                                self.sp = self.hlx(idx);
                                6
                            }
                        }
                    }
                }
                2 => {
                    let a = self.imm16(bus);
                    self.wz = a;
                    if self.cond(y) {
                        self.pc = a;
                    }
                    10
                }
                3 => match y {
                    0 => {
                        self.pc = self.imm16(bus);
                        self.wz = self.pc;
                        10
                    }
                    1 => unreachable!("CB handled by exec"),
                    2 => {
                        let n = self.imm8(bus);
                        let port = ((self.a as u16) << 8) | n as u16;
                        bus.port_out(port, self.a);
                        self.wz = ((self.a as u16) << 8) | (n.wrapping_add(1) as u16);
                        11
                    }
                    3 => {
                        let n = self.imm8(bus);
                        let port = ((self.a as u16) << 8) | n as u16;
                        self.wz = port.wrapping_add(1);
                        self.a = bus.port_in(port);
                        11
                    }
                    4 => {
                        let v = Self::read16(bus, self.sp);
                        Self::write16(bus, self.sp, self.hlx(idx));
                        self.set_hlx(idx, v);
                        self.wz = v;
                        19
                    }
                    5 => {
                        let de = self.de();
                        self.set_de(self.hl());
                        self.set_hl(de);
                        4
                    }
                    6 => {
                        self.iff1 = false;
                        self.iff2 = false;
                        4
                    }
                    _ => {
                        self.iff1 = true;
                        self.iff2 = true;
                        self.ei_shadow = true;
                        4
                    }
                },
                4 => {
                    let a = self.imm16(bus);
                    self.wz = a;
                    if self.cond(y) {
                        let pc = self.pc;
                        self.push(bus, pc);
                        self.pc = a;
                        17
                    } else {
                        10
                    }
                }
                5 => {
                    if q == 0 {
                        let v = self.get_rp2(p, idx);
                        self.push(bus, v);
                        11
                    } else {
                        // p == 0: CALL nn (prefixes DD/ED/FD never reach here)
                        let a = self.imm16(bus);
                        self.wz = a;
                        let pc = self.pc;
                        self.push(bus, pc);
                        self.pc = a;
                        17
                    }
                }
                6 => {
                    let n = self.imm8(bus);
                    self.alu(y, n);
                    7
                }
                _ => {
                    let pc = self.pc;
                    self.push(bus, pc);
                    self.pc = (y as u16) * 8;
                    self.wz = self.pc;
                    11
                }
            },
        }
    }

    fn exec_cb<B: Bus>(&mut self, bus: &mut B, idx: Idx) -> u32 {
        if idx != Idx::Hl {
            // DD CB d op: displacement precedes the opcode, which is not an M1 fetch.
            let addr = self.mem_operand(bus, idx);
            let op = self.imm8(bus);
            let x = op >> 6;
            let y = (op >> 3) & 7;
            let z = op & 7;
            let v = bus.read(addr);
            if x == 1 {
                self.bit(y, v, (addr >> 8) as u8);
                return 16;
            }
            let r = match x {
                0 => self.rot(y, v),
                2 => v & !(1 << y),
                _ => v | (1 << y),
            };
            bus.write(addr, r);
            if z != 6 {
                // Undocumented: result is also copied to a register.
                self.set_r(z, Idx::Hl, r);
            }
            return 19;
        }
        let op = self.fetch_op(bus);
        let x = op >> 6;
        let y = (op >> 3) & 7;
        let z = op & 7;
        if z == 6 {
            let addr = self.hl();
            let v = bus.read(addr);
            if x == 1 {
                let wzh = (self.wz >> 8) as u8;
                self.bit(y, v, wzh);
                return 12;
            }
            let r = match x {
                0 => self.rot(y, v),
                2 => v & !(1 << y),
                _ => v | (1 << y),
            };
            bus.write(addr, r);
            15
        } else {
            let v = self.get_r(z, Idx::Hl);
            match x {
                0 => {
                    let r = self.rot(y, v);
                    self.set_r(z, Idx::Hl, r);
                }
                1 => self.bit(y, v, v),
                2 => self.set_r(z, Idx::Hl, v & !(1 << y)),
                _ => self.set_r(z, Idx::Hl, v | (1 << y)),
            }
            8
        }
    }

    fn exec_ed<B: Bus>(&mut self, bus: &mut B) -> u32 {
        let op = self.fetch_op(bus);
        let x = op >> 6;
        let y = (op >> 3) & 7;
        let z = op & 7;
        let p = y >> 1;
        let q = y & 1;
        match x {
            1 => match z {
                0 => {
                    let port = self.bc();
                    let v = bus.port_in(port);
                    self.wz = port.wrapping_add(1);
                    self.f = (self.f & C) | sz53p(v);
                    if y != 6 {
                        self.set_r(y, Idx::Hl, v);
                    }
                    12
                }
                1 => {
                    let port = self.bc();
                    let v = if y == 6 { 0 } else { self.get_r(y, Idx::Hl) };
                    bus.port_out(port, v);
                    self.wz = port.wrapping_add(1);
                    12
                }
                2 => {
                    let v = self.get_rp(p, Idx::Hl);
                    if q == 0 {
                        self.sbc16(v)
                    } else {
                        self.adc16(v)
                    }
                    15
                }
                3 => {
                    let a = self.imm16(bus);
                    if q == 0 {
                        Self::write16(bus, a, self.get_rp(p, Idx::Hl));
                    } else {
                        let v = Self::read16(bus, a);
                        self.set_rp(p, Idx::Hl, v);
                    }
                    self.wz = a.wrapping_add(1);
                    20
                }
                4 => {
                    let v = self.a;
                    self.a = 0;
                    self.a = self.sub8(v, 0);
                    8
                }
                5 => {
                    self.iff1 = self.iff2;
                    self.pc = self.pop(bus);
                    self.wz = self.pc;
                    14
                }
                6 => {
                    self.im = match y & 3 {
                        0 | 1 => 0,
                        2 => 1,
                        _ => 2,
                    };
                    8
                }
                _ => match y {
                    0 => {
                        self.i = self.a;
                        9
                    }
                    1 => {
                        self.r = self.a;
                        9
                    }
                    2 | 3 => {
                        self.a = if y == 2 { self.i } else { self.r };
                        self.f = (self.f & C) | sz53(self.a) | if self.iff2 { PV } else { 0 };
                        9
                    }
                    4 | 5 => {
                        let addr = self.hl();
                        let v = bus.read(addr);
                        let nv = if y == 4 {
                            let nv = (self.a << 4) | (v >> 4);
                            self.a = (self.a & 0xF0) | (v & 0x0F);
                            nv
                        } else {
                            let nv = (v << 4) | (self.a & 0x0F);
                            self.a = (self.a & 0xF0) | (v >> 4);
                            nv
                        };
                        bus.write(addr, nv);
                        self.wz = addr.wrapping_add(1);
                        self.f = (self.f & C) | sz53p(self.a);
                        18
                    }
                    _ => 8,
                },
            },
            2 if z <= 3 && y >= 4 => self.exec_block(bus, y, z),
            _ => {
                bus.undefined_ed(op, self.hl());
                8
            }
        }
    }

    fn exec_block<B: Bus>(&mut self, bus: &mut B, y: u8, z: u8) -> u32 {
        let dec = y & 1 != 0;
        let repeat = y >= 6;
        let step = |v: u16| if dec { v.wrapping_sub(1) } else { v.wrapping_add(1) };
        match z {
            0 => {
                // LDI / LDD / LDIR / LDDR
                let v = bus.read(self.hl());
                bus.write(self.de(), v);
                self.set_hl(step(self.hl()));
                self.set_de(step(self.de()));
                let bc = self.bc().wrapping_sub(1);
                self.set_bc(bc);
                let n = v.wrapping_add(self.a);
                self.f = (self.f & (S | Z | C))
                    | if bc != 0 { PV } else { 0 }
                    | (n & X)
                    | ((n << 4) & Y);
                if repeat && bc != 0 {
                    self.pc = self.pc.wrapping_sub(2);
                    self.wz = self.pc.wrapping_add(1);
                    self.f = (self.f & !(X | Y)) | ((self.pc >> 8) as u8 & (X | Y));
                    21
                } else {
                    16
                }
            }
            1 => {
                // CPI / CPD / CPIR / CPDR
                let v = bus.read(self.hl());
                let res = self.a.wrapping_sub(v);
                self.set_hl(step(self.hl()));
                let bc = self.bc().wrapping_sub(1);
                self.set_bc(bc);
                let h = (self.a ^ v ^ res) & H;
                let n = res.wrapping_sub(if h != 0 { 1 } else { 0 });
                self.f = (self.f & C)
                    | N
                    | (res & S)
                    | if res == 0 { Z } else { 0 }
                    | h
                    | if bc != 0 { PV } else { 0 }
                    | (n & X)
                    | ((n << 4) & Y);
                self.wz = step(self.wz);
                if repeat && bc != 0 && res != 0 {
                    self.pc = self.pc.wrapping_sub(2);
                    self.wz = self.pc.wrapping_add(1);
                    self.f = (self.f & !(X | Y)) | ((self.pc >> 8) as u8 & (X | Y));
                    21
                } else {
                    16
                }
            }
            2 => {
                // INI / IND / INIR / INDR
                let v = bus.port_in(self.bc());
                self.wz = step(self.bc());
                bus.write(self.hl(), v);
                self.set_hl(step(self.hl()));
                self.b = self.b.wrapping_sub(1);
                let c2 = if dec { self.c.wrapping_sub(1) } else { self.c.wrapping_add(1) };
                let k = v as u16 + c2 as u16;
                self.io_block_flags(v, k);
                if repeat && self.b != 0 {
                    self.pc = self.pc.wrapping_sub(2);
                    21
                } else {
                    16
                }
            }
            _ => {
                // OUTI / OUTD / OTIR / OTDR
                let v = bus.read(self.hl());
                self.b = self.b.wrapping_sub(1);
                bus.port_out(self.bc(), v);
                self.wz = step(self.bc());
                self.set_hl(step(self.hl()));
                let k = v as u16 + self.l as u16;
                self.io_block_flags(v, k);
                if repeat && self.b != 0 {
                    self.pc = self.pc.wrapping_sub(2);
                    21
                } else {
                    16
                }
            }
        }
    }

    fn io_block_flags(&mut self, v: u8, k: u16) {
        self.f = sz53(self.b)
            | if v & 0x80 != 0 { N } else { 0 }
            | if k > 0xFF { H | C } else { 0 }
            | parity((k as u8 & 7) ^ self.b);
    }
}

#[cfg(test)]
mod tests;

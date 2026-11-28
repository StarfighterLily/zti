//! Z80 disassembler (documented + undocumented opcodes).

const R: [&str; 8] = ["b", "c", "d", "e", "h", "l", "(hl)", "a"];
const RP: [&str; 4] = ["bc", "de", "hl", "sp"];
const RP2: [&str; 4] = ["bc", "de", "hl", "af"];
const CC: [&str; 8] = ["nz", "z", "nc", "c", "po", "pe", "p", "m"];
const ALU: [&str; 8] = ["add a,", "adc a,", "sub ", "sbc a,", "and ", "xor ", "or ", "cp "];
const ROT: [&str; 8] = ["rlc", "rrc", "rl", "rr", "sla", "sra", "sll", "srl"];
const BLOCK: [[&str; 4]; 4] = [
    ["ldi", "cpi", "ini", "outi"],
    ["ldd", "cpd", "ind", "outd"],
    ["ldir", "cpir", "inir", "otir"],
    ["lddr", "cpdr", "indr", "otdr"],
];

/// One decoded instruction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Instruction {
    pub addr: u16,
    pub len: u8,
    pub text: String,
}

struct Reader<'a, F: FnMut(u16) -> u8> {
    read: &'a mut F,
    addr: u16,
    pos: u16,
}

impl<F: FnMut(u16) -> u8> Reader<'_, F> {
    fn u8(&mut self) -> u8 {
        let v = (self.read)(self.addr.wrapping_add(self.pos));
        self.pos += 1;
        v
    }
    fn u16(&mut self) -> u16 {
        let lo = self.u8();
        let hi = self.u8();
        u16::from_le_bytes([lo, hi])
    }
}

/// Disassemble the instruction at `addr`, reading bytes through `read`.
pub fn disassemble(addr: u16, mut read: impl FnMut(u16) -> u8) -> Instruction {
    let mut rd = Reader { read: &mut read, addr, pos: 0 };
    let text = decode(&mut rd);
    Instruction { addr, len: rd.pos as u8, text }
}

fn decode<F: FnMut(u16) -> u8>(rd: &mut Reader<F>) -> String {
    let mut op = rd.u8();
    let mut ix: Option<&str> = None;
    while op == 0xDD || op == 0xFD {
        ix = Some(if op == 0xDD { "ix" } else { "iy" });
        op = rd.u8();
    }
    match op {
        0xCB => decode_cb(rd, ix),
        0xED => decode_ed(rd),
        _ => decode_main(rd, op, ix),
    }
}

fn disp(d: u8) -> String {
    let d = d as i8;
    if d < 0 {
        format!("-${:02x}", -(d as i16))
    } else {
        format!("+${:02x}", d)
    }
}

fn decode_main<F: FnMut(u16) -> u8>(rd: &mut Reader<F>, op: u8, ix: Option<&str>) -> String {
    let x = op >> 6;
    let y = (op >> 3) & 7;
    let z = op & 7;
    let p = (y >> 1) as usize;
    let q = y & 1;
    let hl = ix.unwrap_or("hl");
    // register name with index substitution; `mem` is the resolved (hl)/(ix+d) operand
    let mut mem_cache: Option<String> = None;
    let mut mem = |rd: &mut Reader<F>| -> String {
        if let Some(m) = &mem_cache {
            return m.clone();
        }
        let m = match ix {
            None => "(hl)".to_string(),
            Some(i) => format!("({}{})", i, disp(rd.u8())),
        };
        mem_cache = Some(m.clone());
        m
    };
    let reg = |r: u8, sub: bool| -> String {
        match (r, ix, sub) {
            (4, Some(i), true) => format!("{}h", i),
            (5, Some(i), true) => format!("{}l", i),
            _ => R[r as usize].to_string(),
        }
    };
    let rp = |p: usize| -> String { if p == 2 { hl.to_string() } else { RP[p].to_string() } };
    let rp2 = |p: usize| -> String { if p == 2 { hl.to_string() } else { RP2[p].to_string() } };
    let rel = |rd: &mut Reader<F>| -> String {
        let d = rd.u8() as i8;
        let target = rd.addr.wrapping_add(rd.pos).wrapping_add(d as i16 as u16);
        format!("${:04x}", target)
    };
    match x {
        0 => match z {
            0 => match y {
                0 => "nop".into(),
                1 => "ex af,af'".into(),
                2 => format!("djnz {}", rel(rd)),
                3 => format!("jr {}", rel(rd)),
                _ => format!("jr {},{}", CC[(y - 4) as usize], rel(rd)),
            },
            1 => {
                if q == 0 {
                    format!("ld {},${:04x}", rp(p), rd.u16())
                } else {
                    format!("add {},{}", hl, rp(p))
                }
            }
            2 => match (q, p) {
                (0, 0) => "ld (bc),a".into(),
                (0, 1) => "ld (de),a".into(),
                (0, 2) => format!("ld (${:04x}),{}", rd.u16(), hl),
                (0, _) => format!("ld (${:04x}),a", rd.u16()),
                (_, 0) => "ld a,(bc)".into(),
                (_, 1) => "ld a,(de)".into(),
                (_, 2) => format!("ld {},(${:04x})", hl, rd.u16()),
                (_, _) => format!("ld a,(${:04x})", rd.u16()),
            },
            3 => format!("{} {}", if q == 0 { "inc" } else { "dec" }, rp(p)),
            4 | 5 => {
                let o = if y == 6 { mem(rd) } else { reg(y, true) };
                format!("{} {}", if z == 4 { "inc" } else { "dec" }, o)
            }
            6 => {
                let o = if y == 6 { mem(rd) } else { reg(y, true) };
                format!("ld {},${:02x}", o, rd.u8())
            }
            _ => ["rlca", "rrca", "rla", "rra", "daa", "cpl", "scf", "ccf"][y as usize].into(),
        },
        1 => {
            if op == 0x76 {
                "halt".into()
            } else if y == 6 {
                format!("ld {},{}", mem(rd), reg(z, false))
            } else if z == 6 {
                format!("ld {},{}", reg(y, false), mem(rd))
            } else {
                format!("ld {},{}", reg(y, true), reg(z, true))
            }
        }
        2 => {
            let o = if z == 6 { mem(rd) } else { reg(z, true) };
            format!("{}{}", ALU[y as usize], o)
        }
        _ => match z {
            0 => format!("ret {}", CC[y as usize]),
            1 => {
                if q == 0 {
                    format!("pop {}", rp2(p))
                } else {
                    match p {
                        0 => "ret".into(),
                        1 => "exx".into(),
                        2 => format!("jp ({})", hl),
                        _ => format!("ld sp,{}", hl),
                    }
                }
            }
            2 => format!("jp {},${:04x}", CC[y as usize], rd.u16()),
            3 => match y {
                0 => format!("jp ${:04x}", rd.u16()),
                2 => format!("out (${:02x}),a", rd.u8()),
                3 => format!("in a,(${:02x})", rd.u8()),
                4 => format!("ex (sp),{}", hl),
                5 => "ex de,hl".into(),
                6 => "di".into(),
                7 => "ei".into(),
                _ => unreachable!(),
            },
            4 => format!("call {},${:04x}", CC[y as usize], rd.u16()),
            5 => {
                if q == 0 {
                    format!("push {}", rp2(p))
                } else {
                    format!("call ${:04x}", rd.u16())
                }
            }
            6 => format!("{}${:02x}", ALU[y as usize], rd.u8()),
            _ => format!("rst ${:02x}", y * 8),
        },
    }
}

fn decode_cb<F: FnMut(u16) -> u8>(rd: &mut Reader<F>, ix: Option<&str>) -> String {
    let (op, operand) = match ix {
        Some(i) => {
            let d = rd.u8();
            (rd.u8(), format!("({}{})", i, disp(d)))
        }
        None => {
            let op = rd.u8();
            (op, R[(op & 7) as usize].to_string())
        }
    };
    let x = op >> 6;
    let y = (op >> 3) & 7;
    let z = op & 7;
    let copy = if ix.is_some() && z != 6 && x != 1 {
        format!(" ; ->{}", R[z as usize])
    } else {
        String::new()
    };
    match x {
        0 => format!("{} {}{}", ROT[y as usize], operand, copy),
        1 => format!("bit {},{}", y, operand),
        2 => format!("res {},{}{}", y, operand, copy),
        _ => format!("set {},{}{}", y, operand, copy),
    }
}

fn decode_ed<F: FnMut(u16) -> u8>(rd: &mut Reader<F>) -> String {
    let op = rd.u8();
    let x = op >> 6;
    let y = (op >> 3) & 7;
    let z = op & 7;
    let p = (y >> 1) as usize;
    let q = y & 1;
    match x {
        1 => match z {
            0 => {
                if y == 6 {
                    "in (c)".into()
                } else {
                    format!("in {},(c)", R[y as usize])
                }
            }
            1 => {
                if y == 6 {
                    "out (c),0".into()
                } else {
                    format!("out (c),{}", R[y as usize])
                }
            }
            2 => format!("{} hl,{}", if q == 0 { "sbc" } else { "adc" }, RP[p]),
            3 => {
                let a = rd.u16();
                if q == 0 {
                    format!("ld (${:04x}),{}", a, RP[p])
                } else {
                    format!("ld {},(${:04x})", RP[p], a)
                }
            }
            4 => "neg".into(),
            5 => if y == 1 { "reti" } else { "retn" }.into(),
            6 => format!("im {}", [0, 0, 1, 2][(y & 3) as usize]),
            _ => ["ld i,a", "ld r,a", "ld a,i", "ld a,r", "rrd", "rld", "nop*", "nop*"][y as usize].into(),
        },
        2 if z <= 3 && y >= 4 => BLOCK[(y - 4) as usize][z as usize].into(),
        _ => format!("db $ed,${:02x}", op),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dis(bytes: &[u8]) -> (String, u8) {
        let i = disassemble(0x100, |a| *bytes.get((a - 0x100) as usize).unwrap_or(&0));
        (i.text, i.len)
    }

    #[test]
    fn basic() {
        assert_eq!(dis(&[0x3E, 0x1F]), ("ld a,$1f".into(), 2));
        assert_eq!(dis(&[0xD3, 0x06]), ("out ($06),a".into(), 2));
        assert_eq!(dis(&[0xC3, 0x95, 0x01]), ("jp $0195".into(), 3));
        assert_eq!(dis(&[0xDD, 0x36, 0xFE, 0x12]), ("ld (ix-$02),$12".into(), 4));
        assert_eq!(dis(&[0xFD, 0xCB, 0x03, 0x46]), ("bit 0,(iy+$03)".into(), 4));
        assert_eq!(dis(&[0xED, 0xB0]), ("ldir".into(), 2));
        assert_eq!(dis(&[0x18, 0xFE]), ("jr $0100".into(), 2));
        assert_eq!(dis(&[0xDD, 0x7C]), ("ld a,ixh".into(), 2));
        assert_eq!(dis(&[0xDD, 0x66, 0x01]), ("ld h,(ix+$01)".into(), 3));
    }
}

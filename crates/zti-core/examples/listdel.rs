//! Trace DelVarArc (0x4FC6) deleting the boot-time L1 stat list, keeping a ring buffer of the
//! instructions run right up to the OS error, to pinpoint where ERR:BAD ADDRESS is raised.
use std::collections::BTreeSet;
use zti_core::vars::transfer::{self, Regs};
use zti_core::vars::vat::{self, addr, ram_write};
use zti_core::{Calc, Key, MASTER_HZ};

fn tap(c: &mut Calc, k: Key) {
    c.key(k, true);
    c.run_ms(80);
    c.key(k, false);
    c.run_ms(80);
}

fn set_op1(c: &mut Calc, t: u8, name: &[u8]) {
    let mut op1 = [0u8; 9];
    op1[0] = t;
    let n = name.len().min(8);
    op1[1..1 + n].copy_from_slice(&name[..n]);
    for (i, b) in op1.iter().enumerate() {
        ram_write(c, addr::OP1 + i as u16, *b);
    }
}

/// Faithful copy of transfer::run_bcall, plus an instruction ring buffer.
fn run_bcall_trace(
    calc: &mut Calc,
    base: &zti_core::z80::Z80,
    id: u16,
    input: Regs,
) -> Result<Regs, transfer::TransferError> {
    let fps = vat::ram_word(calc, addr::FPS);
    let ops = vat::ram_word(calc, addr::OPS);
    if ops < fps.saturating_add(0x200) {
        return Err(transfer::TransferError::Os(14));
    }
    let at = ops - 0x100;
    let expect = if at >= 0xC000 { 0 } else { 1 };
    let slot_ok = |a: u16| calc.hw.mem.resolve(a).0 == zti_core::memory::Page::Ram(expect);
    if at < 0x8000 || !slot_ok(at) || !slot_ok(at + 0x20) {
        return Err(transfer::TransferError::NotReady("mapping".into()));
    }
    let save = at + 22;
    let after = at + 15;
    let done = at + 18;
    let err = at + 20;
    let [sl, sh] = save.to_le_bytes();
    let [el, eh] = err.to_le_bytes();
    let [il, ih] = id.to_le_bytes();
    let [pl, ph] = 0x0059u16.to_le_bytes();
    let [ql, qh] = 0x005Cu16.to_le_bytes();
    let code = [
        0x22, sl, sh,
        0x21, el, eh,
        0xCD, pl, ph,
        0x2A, sl, sh,
        0xEF, il, ih,
        0xCD, ql, qh,
        0x18, 0xFE,
        0x18, 0xFE,
        0x00, 0x00,
    ];
    for (i, &b) in code.iter().enumerate() {
        ram_write(calc, at + i as u16, b);
    }
    let mut cpu = base.clone();
    cpu.pc = at;
    cpu.halted = false;
    cpu.iy = addr::FLAGS;
    cpu.set_af(input.af);
    cpu.set_bc(input.bc);
    cpu.set_de(input.de);
    cpu.set_hl(input.hl);
    cpu.cycles = calc.cpu.cycles;
    calc.cpu = cpu;
    calc.breakpoints = BTreeSet::from([after, done, err]);

    let mut ring: Vec<String> = Vec::with_capacity(1200);
    let mut err_hit = false;
    let mut out: Option<Regs> = None;
    let mut steps = 0u64;
    loop {
        let pc = calc.cpu.pc;
        let (page, _) = calc.hw.mem.resolve(pc);
        let hl = calc.cpu.hl();
        let de = calc.cpu.de();
        let bc = calc.cpu.bc();
        let a = calc.cpu.a;
        let ins = format!("{page} {pc:04X} A={a:02X} HL={hl:04X} DE={de:04X} BC={bc:04X} SP={:04X}: {}", calc.cpu.sp, calc.disassemble(pc).text);
        if ring.len() == 1200 { ring.remove(0); }
        ring.push(ins);

        calc.step();
        steps += 1;

        let c = &calc.cpu;
        if c.pc == after && out.is_none() {
            out = Some(Regs { af: c.af(), bc: c.bc(), de: c.de(), hl: c.hl() });
        } else if c.pc == err {
            err_hit = true;
            break;
        } else if c.pc == done {
            break;
        }
        if steps > 300_000 {
            break;
        }
    }
    calc.breakpoints.clear();
    if err_hit {
        println!("--- ERROR after {steps} steps (A={:02X}); last {} instructions ---", calc.cpu.a, ring.len());
        for l in ring.iter().rev().take(1200).rev() {
            println!("   {l}");
        }
        return Err(transfer::TransferError::Os(calc.cpu.a & 0x7F));
    }
    out.ok_or(transfer::TransferError::NotReady("unexpected".into()))
}

fn main() {
    let rom_path = std::env::args().nth(1).unwrap_or_else(|| {
        format!("{}/../../TI Files/OSs/ti83pv116.bin", env!("CARGO_MANIFEST_DIR"))
    });
    let rom = std::fs::read(rom_path).unwrap();
    let mut c = Calc::from_rom(rom).unwrap();
    c.run_ms(1500);
    tap(&mut c, Key::On);
    c.run_ms(2000);
    tap(&mut c, Key::Clear);

    // Close the edit session exactly like with_os does.
    tap(&mut c, Key::Mode);
    // wait for is_editing == false and idle
    for _ in 0..2000 {
        if !vat::is_editing(&c) && c.cpu.halted && c.cpu.iff1 { break; }
        c.run_ticks(MASTER_HZ / 1000);
    }
    println!("after close: editing={} idle={}", vat::is_editing(&c), c.cpu.halted && c.cpu.iff1);
    let base = c.cpu.clone();

    set_op1(&mut c, 0x01, &[0x5D, 0x00]);
    let found = run_bcall_trace(&mut c, &base, transfer::bcall::CHK_FIND_SYM, Regs::default())
        .map_err(|e| { println!("chkfind err: {e}"); () }).unwrap_or_else(|()| Regs::default());
    println!("ChkFindSym(L1): carry={} af={:04X} hl={:04X} de={:04X} a={:02X}",
        found.carry(), found.af, found.hl, found.de, (found.af >> 8) as u8);

    set_op1(&mut c, 0x01, &[0x5D, 0x00]);
    let r = run_bcall_trace(&mut c, &base, transfer::bcall::DEL_VAR_ARC, found);
    match r {
        Ok(r) => println!("DelVarArc OK: af={:04X} hl={:04X} de={:04X}", r.af, r.hl, r.de),
        Err(e) => println!("DelVarArc FAIL: {e}"),
    }
}
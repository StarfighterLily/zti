use super::*;

struct FlatBus {
    mem: Vec<u8>,
    irq: bool,
    out: Vec<(u16, u8)>,
}

impl FlatBus {
    fn new(program: &[u8], at: u16) -> Self {
        let mut mem = vec![0u8; 0x10000];
        mem[at as usize..at as usize + program.len()].copy_from_slice(program);
        Self { mem, irq: false, out: Vec::new() }
    }
}

impl Bus for FlatBus {
    fn read(&mut self, addr: u16) -> u8 {
        self.mem[addr as usize]
    }
    fn write(&mut self, addr: u16, val: u8) {
        self.mem[addr as usize] = val;
    }
    fn port_in(&mut self, port: u16) -> u8 {
        port as u8
    }
    fn port_out(&mut self, port: u16, val: u8) {
        self.out.push((port, val));
    }
    fn irq(&self) -> bool {
        self.irq
    }
}

fn run(program: &[u8], steps: usize) -> (Z80, FlatBus) {
    let mut cpu = Z80::new();
    let mut bus = FlatBus::new(program, 0);
    for _ in 0..steps {
        cpu.step(&mut bus);
    }
    (cpu, bus)
}

#[test]
fn load_and_add() {
    // ld a,$7f ; add a,$01 -> overflow, half carry, sign
    let (cpu, _) = run(&[0x3E, 0x7F, 0xC6, 0x01], 2);
    assert_eq!(cpu.a, 0x80);
    assert_eq!(cpu.f & (S | Z | H | PV | N | C), S | H | PV);
    assert_eq!(cpu.cycles, 14);
}

#[test]
fn daa_after_add() {
    // ld a,$15 ; add a,$27 ; daa -> $42
    let (cpu, _) = run(&[0x3E, 0x15, 0xC6, 0x27, 0x27], 3);
    assert_eq!(cpu.a, 0x42);
}

#[test]
fn indexed_ops_and_timing() {
    // ld ix,$1000 ; ld (ix+5),$aa ; ld a,(ix+5) ; inc (ix+5)
    let prog = [0xDD, 0x21, 0x00, 0x10, 0xDD, 0x36, 0x05, 0xAA, 0xDD, 0x7E, 0x05, 0xDD, 0x34, 0x05];
    let (cpu, bus) = run(&prog, 4);
    assert_eq!(cpu.a, 0xAA);
    assert_eq!(bus.mem[0x1005], 0xAB);
    assert_eq!(cpu.cycles, 14 + 19 + 19 + 23);
}

#[test]
fn ldir_copies_and_counts() {
    // ld hl,$100 ; ld de,$200 ; ld bc,3 ; ldir
    let mut prog = vec![0x21, 0x00, 0x01, 0x11, 0x00, 0x02, 0x01, 0x03, 0x00, 0xED, 0xB0];
    prog.resize(0x103, 0);
    prog[0x100..0x103].copy_from_slice(&[1, 2, 3]);
    let (cpu, bus) = run(&prog, 6);
    assert_eq!(&bus.mem[0x200..0x203], &[1, 2, 3]);
    assert_eq!(cpu.bc(), 0);
    assert_eq!(cpu.cycles, 30 + 21 + 21 + 16);
}

#[test]
fn im1_interrupt_after_ei_shadow() {
    // ei ; nop ; nop  -- irq asserted throughout
    let mut prog = vec![0xFB, 0x00, 0x00];
    prog.resize(0x40, 0);
    let mut cpu = Z80::new();
    cpu.im = 1;
    cpu.sp = 0x8000;
    let mut bus = FlatBus::new(&prog, 0);
    bus.irq = true;
    cpu.step(&mut bus); // ei
    assert_eq!(cpu.pc, 1);
    cpu.step(&mut bus); // nop executes inside the EI shadow
    assert_eq!(cpu.pc, 2);
    let t = cpu.step(&mut bus); // interrupt accepted
    assert_eq!(t, 13);
    assert_eq!(cpu.pc, 0x38);
    assert_eq!(bus.mem[0x7FFE], 2);
    assert!(!cpu.iff1);
}

#[test]
fn halt_wakes_on_interrupt() {
    let mut prog = vec![0xFB, 0x76, 0x00];
    prog.resize(0x40, 0);
    let mut cpu = Z80::new();
    cpu.im = 1;
    cpu.sp = 0x8000;
    let mut bus = FlatBus::new(&prog, 0);
    cpu.step(&mut bus);
    cpu.step(&mut bus);
    assert!(cpu.halted);
    cpu.step(&mut bus);
    assert!(cpu.halted);
    bus.irq = true;
    cpu.step(&mut bus);
    assert!(!cpu.halted);
    assert_eq!(cpu.pc, 0x38);
    assert_eq!(bus.mem[0x7FFE], 2, "return address is the instruction after HALT");
}

#[test]
fn im2_vector() {
    let mut cpu = Z80::new();
    cpu.im = 2;
    cpu.i = 0x80;
    cpu.iff1 = true;
    cpu.sp = 0x9000;
    let mut bus = FlatBus::new(&[], 0);
    bus.mem[0x80FF] = 0x34;
    bus.mem[0x8100] = 0x12;
    bus.irq = true;
    assert_eq!(cpu.step(&mut bus), 19);
    assert_eq!(cpu.pc, 0x1234);
}

#[test]
fn out_and_in_ports() {
    // ld a,$12 ; out ($34),a ; ld bc,$5678 ; in d,(c)
    let (cpu, bus) = run(&[0x3E, 0x12, 0xD3, 0x34, 0x01, 0x78, 0x56, 0xED, 0x50], 4);
    assert_eq!(bus.out, vec![(0x1234, 0x12)]);
    assert_eq!(cpu.d, 0x78);
}

/// Runs a CP/M .COM instruction exerciser, returning its console output.
fn run_cpm(path: &str) -> String {
    let data = std::fs::read(path).expect("read test binary");
    let mut bus = FlatBus::new(&data, 0x100);
    bus.mem[5] = 0xC9; // BDOS entry: ret
    bus.mem[6] = 0x00; // top of TPA
    bus.mem[7] = 0xF0;
    let mut cpu = Z80::new();
    cpu.pc = 0x100;
    cpu.sp = 0xF000;
    let mut out = String::new();
    loop {
        match cpu.pc {
            0x0000 => break,
            0x0005 => match cpu.c {
                2 => {
                    out.push(cpu.e as char);
                    print!("{}", cpu.e as char);
                }
                9 => {
                    let mut a = cpu.de();
                    while bus.mem[a as usize] != b'$' {
                        out.push(bus.mem[a as usize] as char);
                        print!("{}", bus.mem[a as usize] as char);
                        a = a.wrapping_add(1);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        cpu.step(&mut bus);
    }
    out
}

fn exerciser(name: &str) {
    let path = format!("{}/testdata/{}.com", env!("CARGO_MANIFEST_DIR"), name);
    if !std::path::Path::new(&path).exists() {
        eprintln!("skipping: {path} not present");
        return;
    }
    let out = run_cpm(&path);
    assert!(!out.contains("ERROR"), "{name} reported errors:\n{out}");
    assert!(out.contains("Tests complete"));
}

#[test]
#[ignore = "slow; run with `cargo test --release -- --ignored`"]
fn zexdoc() {
    exerciser("zexdoc");
}

#[test]
#[ignore = "slow; run with `cargo test --release -- --ignored`"]
fn zexall() {
    exerciser("zexall");
}

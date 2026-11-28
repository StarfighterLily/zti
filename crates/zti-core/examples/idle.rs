use zti_core::{Calc, Key, MASTER_HZ};
fn main() {
    let rom = std::fs::read(std::env::args().nth(1).unwrap()).unwrap();
    let mut c = Calc::from_rom(rom).unwrap();
    c.run_ms(1500);
    c.key(Key::On, true); c.run_ms(80); c.key(Key::On, false); c.run_ms(3000);
    println!("port08={:02X} port09={:02X} port0A={:02X}", c.hw.peek_port(8), c.hw.peek_port(9), c.hw.peek_port(0xA));
    let mut halted = 0; let mut iff = 0; let mut pcs = std::collections::BTreeMap::<String,u32>::new();
    for _ in 0..2000 { c.run_ticks(MASTER_HZ/2000 + 7); if c.cpu.halted { halted += 1; } if c.cpu.iff1 { iff += 1; }
        *pcs.entry(format!("{} {:04X} h={}", c.hw.mem.resolve(c.cpu.pc).0, c.cpu.pc, c.cpu.halted as u8)).or_default() += 1; }
    println!("halted {halted}/2000 iff1 {iff}/2000 lcd_on={} mask={:02X}", c.hw.lcd.on, c.hw.int_mask);
    let mut v: Vec<_> = pcs.into_iter().collect(); v.sort_by(|a,b| b.1.cmp(&a.1));
    for (k,n) in v.iter().take(12) { println!("{n:5} {k}  {}", c.disassemble(u16::from_str_radix(&k[7..11],16).unwrap()).text); }
}

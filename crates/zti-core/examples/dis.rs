use zti_core::{Calc, Key};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let rom = std::fs::read(&a[1]).unwrap();
    let mut c = Calc::from_rom(rom).unwrap();
    c.run_ms(1500); c.key(Key::On, true); c.run_ms(80); c.key(Key::On, false); c.run_ms(3000);
    for spec in &a[2..] { // page:start:count
        let p: Vec<&str> = spec.split(':').collect();
        let page = u8::from_str_radix(p[0],16).unwrap(); let mut addr = u16::from_str_radix(p[1],16).unwrap(); let n: usize = p[2].parse().unwrap();
        if addr >= 0x4000 { c.hw.mem.set_bank_a(page); }
        println!("-- page {page:02X}");
        for _ in 0..n { let i = c.disassemble(addr); println!("{:04X}: {}", addr, i.text); addr = addr.wrapping_add(i.len as u16); }
    }
}

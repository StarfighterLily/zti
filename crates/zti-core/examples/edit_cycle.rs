//! Verify the OS home-screen edit-session cycle: at idle the home screen keeps an
//! edit buffer open with ALL free RAM inserted into it (fpBase/FPS parked above OPS);
//! executing a command closes it (FPS drops back below OPS), runs, and reopens it.
//! Typed `5→A` must then appear in the VAT with value 5, plus Ans.
use zti_core::{Calc, Key};
use zti_core::vars::vat::{ram_byte, ram_word};

fn tap(c: &mut Calc, k: Key) {
    c.key(k, true);
    c.run_ms(80);
    c.key(k, false);
    c.run_ms(80);
}

fn state(c: &Calc) -> String {
    format!(
        "FPS={:04X} fpB={:04X} OPS={:04X} opB={:04X} pTemp={:04X} progPtr={:04X} \
eTop={:04X} eCur={:04X} eTail={:04X} eBtm={:04X} fl+1={:02X}",
        ram_word(c, 0x9824),
        ram_word(c, 0x9822),
        ram_word(c, 0x9828),
        ram_word(c, 0x9826),
        ram_word(c, 0x982E),
        ram_word(c, 0x9830),
        ram_word(c, 0x96F4),
        ram_word(c, 0x96F6),
        ram_word(c, 0x96F8),
        ram_word(c, 0x96FA),
        ram_byte(c, 0x89F1)
    )
}

/// Print a line whenever FPS or the flags byte at 89F1 changes.
fn trace(c: &mut Calc, ms: u64) {
    let mut last = (u16::MAX, u8::MAX);
    let deadline = c.hw.time + ms * (zti_core::MASTER_HZ / 1000);
    while c.hw.time < deadline {
        let k = (ram_word(c, 0x9824), ram_byte(c, 0x89F1));
        if k != last {
            println!("{:7.3}s  {}", c.seconds(), state(c));
            last = k;
        }
        c.run_ticks(zti_core::MASTER_HZ / 1000);
    }
}

/// Raw VAT walk, independent of vat.rs's invariants: fixed-name entries from
/// symTable down to progPtr, then length-prefixed entries down to pTemp (missing on
/// older OSes: treat progPtr as the floor).
fn vat_raw(c: &Calc) {
    let prog = ram_word(c, 0x9830);
    let ptemp = ram_word(c, 0x982E).min(prog);
    println!("-- raw VAT: progPtr={prog:04X} pTemp={ptemp:04X}");
    let b = |a: u16| ram_byte(c, a);
    let mut p = 0xFE66u16;
    let mut n = 0;
    while p > prog && n < 64 {
        let t = b(p);
        let (alo, ahi) = (b(p - 3), b(p - 4));
        let page = b(p - 5);
        let name = [b(p - 6), b(p - 7), b(p - 8)];
        println!(
            "  fix @{:04X}: type={:02X} addr={:02X}{:02X}h page={:02X} name={:02X?}",
            p, t, ahi, alo, page, name
        );
        p -= 9;
        n += 1;
    }
    let mut p = prog;
    let mut n = 0;
    while p > ptemp && n < 64 {
        let t = b(p);
        let (alo, ahi) = (b(p - 3), b(p - 4));
        let page = b(p - 5);
        let nl = b(p - 6) as usize;
        let name: Vec<u8> = (0..nl).map(|i| b(p - 7 - i as u16)).collect();
        println!(
            "  len @{:04X}: type={:02X} addr={:02X}{:02X}h page={:02X} name={:02X?}",
            p, t, ahi, alo, page, name
        );
        p -= (7 + nl) as u16;
        n += 1;
    }
}

fn main() {
    let rom_path = std::env::args().nth(1).unwrap_or_else(|| {
        format!("{}/../../TI Files/OSs/ti83pv116.bin", env!("CARGO_MANIFEST_DIR"))
    });
    let rom = std::fs::read(rom_path).unwrap();
    let mut c = Calc::from_rom(rom).unwrap();

    println!("-- power on");
    c.run_ms(1500);
    tap(&mut c, Key::On);
    c.run_ms(2000);
    println!("{:7.3}s  {}", c.seconds(), state(&c));
    println!(
        "edit-open buffer size = editBtm-editTop = {} bytes",
        ram_word(&c, 0x96FA) as usize - ram_word(&c, 0x96F4) as usize
    );

    println!("-- ENTER on the empty home line (command executes, session close/open cycle)");
    trace(&mut c, 100);
    tap(&mut c, Key::Enter);
    trace(&mut c, 1500);

    println!("-- type 5 STO A then ENTER");
    tap(&mut c, Key::K5);
    tap(&mut c, Key::Sto);
    println!("   (typing, mid-session)");
    trace(&mut c, 100);
    tap(&mut c, Key::Alpha);
    tap(&mut c, Key::Math); // ALPHA+MATH = A
    tap(&mut c, Key::Enter);
    trace(&mut c, 2000);
    println!("{:7.3}s  {}", c.seconds(), state(&c));
    vat_raw(&c);

    let five = zti_core::vars::float::parse("5").unwrap();
    let found = c.hw.mem.ram.windows(five.len()).any(|w| w == five);
    println!("-- float '5' found in RAM: {found}");

    println!("-- CLEAR key pressed on the now-cleared home line");
    tap(&mut c, Key::Clear);
    trace(&mut c, 800);
    println!("{:7.3}s  {}", c.seconds(), state(&c));

    // Whatever the state, run one more command to reopen any closed session.
    tap(&mut c, Key::Enter);
    trace(&mut c, 800);
}
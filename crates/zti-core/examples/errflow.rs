//! Trace the instruction flow from the ENTER keypress of the failing `{1,2,3}->L2` command
//! until TI-OS leaves the home context (cxCurApp != 0x0040, e.g. to show the error dialog),
//! keeping a ring of the last instructions so the failure path can be read end-to-end.
use zti_core::{Calc, Key, StopReason};
use zti_core::vars::vat::ram_word;

fn tap(c: &mut Calc, k: Key) {
    c.key(k, true);
    c.run_ms(80);
    c.key(k, false);
    c.run_ms(80);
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
    // The command under test: the failing list store by default, or "5->A" (works) with arg 2.
    // Arg 3 optionally overrides the ENTER press length (experiment with key delivery).
    let control = std::env::args().nth(2).map_or(false, |a| a == "5");
    let short = std::env::args().nth(2).map_or(false, |a| a == "1");
    let enter_ms: u64 = std::env::args().nth(3).map_or(80, |a| a.parse().unwrap_or(80));
    let line: &[Key] = if control {
        &[Key::K5, Key::Sto, Key::Alpha, Key::Math] // 5 STO-> (ALPHA MATH = A)
    } else if short {
        &[Key::Second, Key::LParen, Key::K1, Key::Second, Key::RParen, Key::Sto, Key::Second, Key::K2]
    } else {
        &[
            Key::Second, Key::LParen, Key::K1, Key::Comma, Key::K2, Key::Comma, Key::K3,
            Key::Second, Key::RParen, Key::Sto, Key::Second, Key::K2,
        ]
    };
    for k in line {
        tap(&mut c, *k);
    }
    println!("{:7.3}s line typed; pressing ENTER for {enter_ms} ms and tracing", c.seconds());
    // Install the InsertMem breakpoint *before* ENTER so the command's own allocation is caught.
    c.breakpoints.insert(0x4FE2);
    c.key(Key::Enter, true);
    c.run_ms(enter_ms);
    c.key(Key::Enter, false);

    let mut catches = 0;
    let deadline = c.hw.time + 3000 * zti_core::MASTER_HZ / 1000;
    while c.hw.time < deadline && catches < 10 {
        match c.run_ticks(zti_core::MASTER_HZ / 100) {
            StopReason::Breakpoint(_) => {
                catches += 1;
                let sp = c.cpu.sp;
                print!(
                    "{:7.3}s INSERT@4FE2 #{}: DE={:04X} HL={:04X} BC={:04X} A={:02X} FPS={:04X} OPS={:04X} eCur={:04X} word@DE={:04X} stack:",
                    c.seconds(), catches, c.cpu.de(), c.cpu.hl(), c.cpu.bc(), c.cpu.a,
                    ram_word(&c, 0x9824), ram_word(&c, 0x9828), ram_word(&c, 0x96F6),
                    ram_word(&c, c.cpu.de())
                );
                for i in 0..8 {
                    print!(" {:04X}", ram_word(&c, sp + i * 2));
                }
                println!();
            }
            _ => {}
        }
    }
    c.breakpoints.clear();
    println!("stopped after {catches} insert calls");
    c.run_ms(2000);
    let l2 = zti_core::vars::vat::list(&c)
        .ok()
        .and_then(|l| l.iter().find(|e| e.var_type.0 == 0x01 && e.name == [0x5D, 0x01]).cloned());
    let val = l2.and_then(|e| zti_core::vars::vat::read(&c, &e).ok()).map(|v| v.describe());
    println!("settled: editing={} L2={val:?}", zti_core::vars::vat::is_editing(&c));
}
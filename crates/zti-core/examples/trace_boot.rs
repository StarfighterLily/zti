//! Press ON and watch the FPS pointer (0x9824) for every change, to find where the
//! OS cold-boot's variable creation diverges from a healthy boot.
use zti_core::{Calc, Key};
use zti_core::vars::vat::ram_word;

fn main() {
    let rom_path = std::env::args().nth(1).expect("usage: watch_fps <rom>");
    let rom = std::fs::read(&rom_path).unwrap();
    let mut c = Calc::from_rom(rom).unwrap();

    // Let the boot ROM run and the OS settle into its ON-key wait.
    c.run_ms(600);
    c.key(Key::On, true);

    let mut last_fps = 0xFFFFu16;
    let mut last_fpbase = 0xFFFFu16;
    let mut steps = 0u64;
    let start = c.hw.time;
    loop {
        let fps = ram_word(&c, 0x9824);
        let fpbase = ram_word(&c, 0x9822);
        if fps != last_fps || fpbase != last_fpbase {
            println!(
                "{:>8.4}s step={steps:7} pc={:04X} FPS={:04X} fpBase={:04X}  HL={:04X} DE={:04X} BC={:04X} A={:02X}",
                c.seconds(), c.cpu.pc, fps, fpbase, c.cpu.hl(), c.cpu.de(), c.cpu.bc(), c.cpu.a
            );
            last_fps = fps;
            last_fpbase = fpbase;
        }
        c.step();
        steps += 1;
        if c.hw.time - start > 2000 * zti_core::MASTER_HZ / 1000 || steps > 3_000_000 {
            break;
        }
    }
    println!("done after {steps} steps, pc={:04X}", c.cpu.pc);
}
//! Trace the instruction sequence leading INTO the insert-mem region 0x4FE0-0x5025,
//! keeping a ring buffer of the last N (pc, instr) to see the caller chain (including
//! the `call 2b71` bank-switch trampoline).
use zti_core::{Calc, Key};
use zti_core::vars::vat::ram_word;

const RING: usize = 400;

fn main() {
    let rom_path = std::env::args().nth(1).expect("usage: trace_boot2 <rom>");
    let rom = std::fs::read(&rom_path).unwrap();
    let mut c = Calc::from_rom(rom).unwrap();

    c.run_ms(600);
    c.key(Key::On, true);

    let mut steps = 0u64;
    let start = c.hw.time;
    let mut ring: Vec<(u16, String)> = Vec::with_capacity(RING);
    let mut in_region = false;

    while steps < 5_000_000 && c.hw.time - start < 3000 * zti_core::MASTER_HZ / 1000 {
        // Once inside the paged insert-mem routine, stop and report at the page-0 finalize adjuster.
        if in_region && c.cpu.pc == 0x2028 {
            println!(
                "=== FINALIZE pc=2028 step={steps} BC={:04X} DE={:04X} HL={:04X} FPS={:04X} fpBase={:04X} OPS={:04X} ===",
                c.cpu.bc(), c.cpu.de(), c.cpu.hl(),
                ram_word(&c, 0x9824), ram_word(&c, 0x9822), ram_word(&c, 0x9828)
            );
            println!("--- last {} instructions before finalize ---", RING);
            for (p, ins) in &ring {
                println!("    {:04X}: {}", p, ins);
            }
            break;
        }
        let pc = c.cpu.pc;
        let inside = pc >= 0x4FE0 && pc <= 0x5025;
        if inside && !in_region {
            in_region = true;
            println!(
                "=== ENTER region step={steps} pc={pc:04X} A={:02X} HL={:04X} DE={:04X} BC={:04X} SP={:04X} ===",
                c.cpu.a, c.cpu.hl(), c.cpu.de(), c.cpu.bc(), c.cpu.sp
            );
            println!(
                "    word@DE={:04X} word@0x84D5={:04X} word@0x84D7={:04X} FPS={:04X} fpBase={:04X} OPS={:04X} PSV={}",
                ram_word(&c, c.cpu.de()), ram_word(&c, 0x84D5), ram_word(&c, 0x84D7),
                ram_word(&c, 0x9824), ram_word(&c, 0x9822), ram_word(&c, 0x9828),
                zti_core::vars::vat::ram_byte(&c, 0x9DB5)
            );
            println!("--- last {} instructions before entry ---", RING);
            for (p, ins) in &ring {
                println!("    {:04X}: {}", p, ins);
            }
            println!("--- entry instruction ---");
            println!("    {:04X}: {}", pc, c.disassemble(pc).text);
            // Swim on to the finalize at 0x2028, but keep tracing to it.
        }
        ring.push((pc, c.disassemble(pc).text));
        if ring.len() > RING {
            ring.remove(0);
        }
        c.step();
        steps += 1;
    }
    if !in_region {
        println!("never entered region, total steps={steps}");
    }
}
//! Boots real ROM images (if present locally) and checks that TI-OS evaluates an expression.
//!
//! ROMs are not distributed with zTI; these tests look in `$ZTI_ROM_DIR`, falling back to
//! `<workspace>/TI Files/OSs`, and skip any image that is missing.

use std::path::PathBuf;

use zti_core::{Calc, Key, Model};

fn rom_dir() -> PathBuf {
    std::env::var_os("ZTI_ROM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../TI Files/OSs"))
}

fn tap(c: &mut Calc, k: Key) {
    c.key(k, true);
    c.run_ms(80);
    c.key(k, false);
    c.run_ms(80);
}

/// TI floating point 42: type 00, exponent 81h, BCD mantissa 42 00 00 00 00 00 00.
const FP_42: [u8; 9] = [0x00, 0x81, 0x42, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];

fn ram_contains(c: &Calc, needle: &[u8]) -> bool {
    c.hw.mem.ram.windows(needle.len()).any(|w| w == needle)
}

fn boot_and_compute(file: &str, model: Model) {
    let path = rom_dir().join(file);
    let Ok(rom) = std::fs::read(&path) else {
        eprintln!("skipping: {} not found", path.display());
        return;
    };
    let mut c = Calc::from_rom(rom).expect("valid ROM");
    assert_eq!(c.model(), model);
    c.run_ms(1500);
    tap(&mut c, Key::On);
    c.run_ms(3000);
    assert!(c.hw.lcd.on, "LCD should be on after boot");
    tap(&mut c, Key::Clear);
    assert!(!ram_contains(&c, &FP_42));
    for k in [Key::K7, Key::Mul, Key::K6, Key::Enter] {
        tap(&mut c, k);
    }
    c.run_ms(500);
    assert!(ram_contains(&c, &FP_42), "7*6 should have produced 42 in RAM");
}

#[test]
fn ti83p_os116() {
    boot_and_compute("ti83pv116.bin", Model::Ti83p);
}

#[test]
fn ti83pse() {
    boot_and_compute("ti83se.rom", Model::Ti83pSe);
}

#[test]
fn ti84pse_os255() {
    boot_and_compute("84PSE_v255.rom", Model::Ti84pSe);
}

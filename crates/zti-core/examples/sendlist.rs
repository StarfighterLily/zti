//! Verify the list delete/replace fix through the real `transfer` API (which uses the
//! register-preserving bcall stub), on a fresh boot each time.
use zti_core::vars::transfer;
use zti_core::vars::{float, SendOptions, VarEntry, VarType};
use zti_core::{Calc, Key};

fn tap(c: &mut Calc, k: Key) {
    c.key(k, true);
    c.run_ms(80);
    c.key(k, false);
    c.run_ms(80);
}

fn boot(rom: &[u8]) -> Calc {
    let mut c = Calc::from_rom(rom.to_vec()).unwrap();
    c.run_ms(1500);
    tap(&mut c, Key::On);
    c.run_ms(2000);
    tap(&mut c, Key::Clear);
    c
}

fn main() {
    let rom_path = std::env::args().nth(1).unwrap_or_else(|| {
        format!("{}/../../TI Files/OSs/ti83pv116.bin", env!("CARGO_MANIFEST_DIR"))
    });
    let rom = std::fs::read(rom_path).unwrap();

    let mut data = vec![2, 0];
    data.extend(float::parse("3.5").unwrap());
    data.extend(float::parse("-1E-7").unwrap());

    // Delete the boot-time L1 stat list.
    let mut c = boot(&rom);
    println!("BOOT: find(L1) = {:?}", zti_core::vars::vat::find(&c, VarType::LIST, &[0x5D, 0x00]).map(|e| e.map(|x| (x.name, x.vat_addr))));
    match transfer::delete_var(&mut c, VarType::LIST, &[0x5D, 0x00]) {
        Ok(()) => println!("delete_var (L1)   : OK"),
        Err(e) => println!("delete_var (L1)   : FAIL: {e}"),
    }

    // Replace (delete + recreate) the existing L1.
    let mut c = boot(&rom);
    let l1 = VarEntry { var_type: VarType::LIST, name: vec![0x5D, 0x00], version: 0, archived: false, data: data.clone() };
    match transfer::send_var(&mut c, &l1, &SendOptions::default()) {
        Ok(()) => {
            println!("send_var (L1 rpl) : returned Ok");
            println!("  free_ram = {:?}  editing = {}", zti_core::vars::vat::free_ram(&c), zti_core::vars::vat::is_editing(&c));
            match zti_core::vars::vat::list(&c) {
                Ok(v) => {
                    println!("  progPtr={:04X} pTemp={:04X} OPS={:04X}", zti_core::vars::vat::ram_word(&c, 0x9830), zti_core::vars::vat::ram_word(&c, 0x982E), zti_core::vars::vat::ram_word(&c, 0x9828));
                    println!("  VAT ({} entries):", v.len());
                    for e in v.iter().filter(|e| matches!(e.var_type, VarType::LIST)) {
                        println!("    list \"{}\" name={:02X?} addr={:04X} page={} vat={:04X}", e.display_name(), e.name, e.address, e.page, e.vat_addr);
                    }
                }
                Err(e) => println!("  vat::list FAILED: {e}"),
            }
            println!("  find(LIST, [5D 00]) = {:?}", zti_core::vars::vat::find(&c, VarType::LIST, &[0x5D, 0x00]).map(|e| e.map(|x| (x.name, x.address, x.vat_addr))));
        }
        Err(e) => println!("send_var (L1 rpl) : FAIL: {e}"),
    }

    // Archive then delete an existing list (exercises the archive path too).
    let mut c = boot(&rom);
    let arc = VarEntry { var_type: VarType::LIST, name: vec![0x5D, 0x00], version: 0, archived: true, data };
    match transfer::send_var(&mut c, &arc, &SendOptions::default()) {
        Ok(()) => println!("send_var (L1 arc) : OK"),
        Err(e) => println!("send_var (L1 arc) : FAIL: {e}"),
    }
    match transfer::delete_var(&mut c, VarType::LIST, &[0x5D, 0x00]) {
        Ok(()) => println!("delete_var (L1 arc): OK"),
        Err(e) => println!("delete_var (L1 arc): FAIL: {e}"),
    }
}
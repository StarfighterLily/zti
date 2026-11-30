//! Variable/file round trips against real ROMs and real files (skipped when absent).

use std::path::{Path, PathBuf};

use zti_core::vars::transfer::{self, Regs};
use zti_core::vars::{float, tokens, vat, SendOptions, TiFile, VarEntry, VarFile, VarType};
use zti_core::{Calc, Key};

fn ti_files() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../TI Files")
}

fn rom_dir() -> PathBuf {
    std::env::var_os("ZTI_ROM_DIR").map(PathBuf::from).unwrap_or_else(|| ti_files().join("OSs"))
}

fn tap(c: &mut Calc, k: Key) {
    c.key(k, true);
    c.run_ms(80);
    c.key(k, false);
    c.run_ms(80);
}

fn boot(file: &str) -> Option<Calc> {
    let path = rom_dir().join(file);
    let Ok(rom) = std::fs::read(&path) else {
        eprintln!("skipping: {} not found", path.display());
        return None;
    };
    let mut c = Calc::from_rom(rom).expect("valid ROM");
    c.run_ms(1500);
    tap(&mut c, Key::On);
    c.run_ms(2000);
    tap(&mut c, Key::Clear);
    Some(c)
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else if p.extension().and_then(|x| x.to_str()).is_some_and(|x| {
            let x = x.to_ascii_lowercase();
            x.starts_with("8x") || x.starts_with("83")
        }) {
            out.push(p);
        }
    }
}

#[test]
fn parse_all_sample_files() {
    let mut files = Vec::new();
    walk(&ti_files(), &mut files);
    if files.is_empty() {
        eprintln!("skipping: no sample files");
        return;
    }
    let mut vars = 0;
    for f in &files {
        let data = std::fs::read(f).unwrap();
        match TiFile::parse(&data) {
            Ok(TiFile::Vars(v)) => {
                vars += v.entries.len();
                let back = VarFile::parse(&v.to_bytes()).unwrap();
                assert_eq!(back.entries, v.entries, "{}", f.display());
                for e in &v.entries {
                    let _ = e.describe();
                }
            }
            Ok(TiFile::Flash(fl)) => {
                assert!(!fl.sections.is_empty(), "{}", f.display());
            }
            Err(e) => panic!("{}: {e}", f.display()),
        }
    }
    eprintln!("parsed {} files, {vars} variables", files.len());
}

fn real(s: &str) -> Vec<u8> {
    float::parse(s).unwrap().to_vec()
}

fn exercise_vars(rom: &str) {
    let Some(mut c) = boot(rom) else { return };
    let before = vat::list(&c).expect("VAT readable after boot");

    // A BASIC program that computes into a variable.
    let prog = VarEntry::program(b"ZTITEST", &tokens::tokenize("6*7→A\n{1,2,3}→L₁").unwrap());
    transfer::send_var(&mut c, &prog, &SendOptions::default()).expect("send program");
    let e = vat::find(&c, VarType::PROGRAM, b"ZTITEST").unwrap().expect("program in VAT");
    assert!(!e.archived());
    assert_eq!(vat::read(&c, &e).unwrap().data, prog.data);
    assert_eq!(vat::list(&c).unwrap().len(), before.len() + 1);

    // Run it: PRGM → first entry → ENTER → ENTER.
    tap(&mut c, Key::Prgm);
    c.run_ms(300);
    tap(&mut c, Key::Enter);
    c.run_ms(300);
    tap(&mut c, Key::Enter);
    c.run_ms(1500);
    let a = vat::find(&c, VarType::REAL, b"A").unwrap().expect("A created by program");
    assert_eq!(vat::read(&c, &a).unwrap().describe(), "42");
    let l1 = vat::find(&c, VarType::LIST, &[0x5D, 0x00]).unwrap().expect("L1 created by program");
    assert_eq!(vat::read(&c, &l1).unwrap().describe(), "{1,2,3}");

    // Data variables of several types, replaced and read back.
    let mut list = vec![2, 0];
    list.extend(real("3.5"));
    list.extend(real("-1E-7"));
    let mut mat = vec![2, 2];
    for v in ["1", "2", "3", "4"] {
        mat.extend(real(v));
    }
    let s = tokens::tokenize("HELLO").unwrap();
    let mut string = (s.len() as u16).to_le_bytes().to_vec();
    string.extend(&s);
    let sent = [
        VarEntry { var_type: VarType::REAL, name: b"B".to_vec(), version: 0, archived: false, data: real("-12.25") },
        VarEntry { var_type: VarType::LIST, name: vec![0x5D, 0x00], version: 0, archived: false, data: list },
        VarEntry { var_type: VarType::MATRIX, name: vec![0x5C, 0x00], version: 0, archived: false, data: mat },
        VarEntry { var_type: VarType::STRING, name: vec![0xAA, 0x00], version: 0, archived: false, data: string },
        VarEntry { var_type: VarType::APPVAR, name: b"ZDATA".to_vec(), version: 0, archived: false, data: vec![3, 0, 1, 2, 3] },
    ];
    for v in &sent {
        transfer::send_var(&mut c, v, &SendOptions::default()).unwrap_or_else(|e| panic!("send {}: {e}", v.display_name()));
        let e = vat::find(&c, v.var_type, &v.name).unwrap().unwrap_or_else(|| panic!("{} missing", v.display_name()));
        assert_eq!(vat::read(&c, &e).unwrap().data, v.data, "{}", v.display_name());
    }
    assert_eq!(vat::read(&c, &vat::find(&c, VarType::LIST, &[0x5D, 0]).unwrap().unwrap()).unwrap().describe(), "{3.5,-1E-7}");

    // Replacing can be refused.
    let no_replace = SendOptions { replace: false, ..SendOptions::default() };
    assert!(matches!(transfer::send_var(&mut c, &sent[0], &no_replace), Err(transfer::TransferError::Exists(_))));

    // Archive: send straight to archive, read back from flash, unarchive, delete.
    let mut arc = VarEntry::program(b"ZARC", &tokens::tokenize("Disp \"ARCHIVED\"").unwrap());
    arc.archived = true;
    transfer::send_var(&mut c, &arc, &SendOptions::default()).expect("send archived");
    let e = vat::find(&c, VarType::PROGRAM, b"ZARC").unwrap().unwrap();
    assert!(e.archived(), "should be in archive: {e:?}");
    let back = vat::read(&c, &e).unwrap();
    assert_eq!(back.data, arc.data);
    assert!(back.archived);
    transfer::set_archived(&mut c, VarType::PROGRAM, b"ZARC", false).unwrap();
    assert!(!vat::find(&c, VarType::PROGRAM, b"ZARC").unwrap().unwrap().archived());
    transfer::delete_var(&mut c, VarType::PROGRAM, b"ZARC").unwrap();
    assert!(vat::find(&c, VarType::PROGRAM, b"ZARC").unwrap().is_none());
    assert!(matches!(
        transfer::delete_var(&mut c, VarType::PROGRAM, b"ZARC"),
        Err(transfer::TransferError::NotFound(_))
    ));

    // The calculator still works afterwards.
    tap(&mut c, Key::Clear);
    for k in [Key::K2, Key::Add, Key::K3, Key::Enter] {
        tap(&mut c, k);
    }
    c.run_ms(500);
    let five = float::parse("5").unwrap();
    assert!(c.hw.mem.ram.windows(9).any(|w| w == five), "2+3 should still evaluate");
}

/// Variables may use almost all of RAM, whether they stay there or go on to the archive.
fn exercise_large(rom: &str) {
    let Some(mut c) = boot(rom) else { return };
    let free = vat::free_ram(&c).unwrap();
    let body = vec![0x3F; free - 200];
    let mut big = VarEntry::program(b"ZBIG", &body);
    transfer::send_var(&mut c, &big, &SendOptions::default()).expect("send to RAM");
    let e = vat::find(&c, VarType::PROGRAM, b"ZBIG").unwrap().unwrap();
    assert_eq!(vat::read(&c, &e).unwrap().data, big.data);
    let left = vat::free_ram(&c).unwrap();
    assert!(left < 300, "{left} bytes left");
    // With RAM full, small changes still work and too-large ones are refused by the OS.
    let no = transfer::send_var(&mut c, &VarEntry::program(b"ZNO", &[0x3F; 500]), &SendOptions::default());
    assert_eq!(no, Err(transfer::TransferError::Os(14)));
    transfer::send_var(&mut c, &VarEntry::program(b"ZOK", &[0x3F; 20]), &SendOptions::default()).expect("small");
    transfer::delete_var(&mut c, VarType::PROGRAM, b"ZOK").unwrap();
    // Replacing it with an archived copy of the same size.
    big.archived = true;
    transfer::send_var(&mut c, &big, &SendOptions::default()).expect("send to archive");
    let e = vat::find(&c, VarType::PROGRAM, b"ZBIG").unwrap().unwrap();
    assert!(e.archived());
    assert_eq!(vat::read(&c, &e).unwrap().data, big.data);
    assert!(vat::free_ram(&c).unwrap() > free - 100);
    transfer::delete_var(&mut c, VarType::PROGRAM, b"ZBIG").unwrap();
}

#[test]
fn large_ti83p_os116() {
    exercise_large("ti83pv116.bin");
}

#[test]
fn large_ti83pse() {
    exercise_large("ti83se.rom");
}

#[test]
fn large_ti84pse_os255() {
    exercise_large("84PSE_v255.rom");
}

/// The bcall stub used to clobber the archive-page register (`B`) across `APP_PUSH_ERRORH`,
/// so deleting or replacing one of the boot-time L₁–L₆ stat lists raised ERR:BAD ADDRESS.
/// Also checks that L₁ is found by its canonical name `5D 00` (the VAT stores it zero-padded).
fn exercise_lists(rom: &str) {
    let mut data = vec![2, 0];
    data.extend(real("3.5"));
    data.extend(real("-1E-7"));

    // Delete the pre-existing boot-time stat list L1 (used to raise ERR:BAD ADDRESS).
    {
        let Some(mut c) = boot(rom) else { return };
        transfer::delete_var(&mut c, VarType::LIST, &[0x5D, 0x00]).expect("delete L1");
    }

    // Replace (delete + recreate) L1 (same ERR:BAD ADDRESS before the fix).
    {
        let Some(mut c) = boot(rom) else { return };
        let l1 = VarEntry { var_type: VarType::LIST, name: vec![0x5D, 0x00], version: 0, archived: false, data: data.clone() };
        transfer::send_var(&mut c, &l1, &SendOptions::default()).expect("replace L1");
        let e = vat::find(&c, VarType::LIST, &[0x5D, 0x00]).unwrap().expect("L1 in VAT");
        assert_eq!(e.display_name(), "L₁");
        assert_eq!(vat::read(&c, &e).unwrap().data, data, "replaced list data");
    }

    // A fresh list name (no delete step) also works.
    {
        let Some(mut c) = boot(rom) else { return };
        let fresh = VarEntry { var_type: VarType::LIST, name: vec![0x5D, b'A', b'B'], version: 0, archived: false, data };
        transfer::send_var(&mut c, &fresh, &SendOptions::default()).expect("send fresh list");
        assert!(c.hw.mem.ram.windows(fresh.data.len()).any(|w| w == fresh.data), "fresh list data should be in RAM");
    }
}

#[test]
fn lists_ti83p_os116() {
    exercise_lists("ti83pv116.bin");
}

#[test]
fn lists_ti83pse() {
    exercise_lists("ti83se.rom");
}

#[test]
fn lists_ti84pse_os255() {
    exercise_lists("84PSE_v255.rom");
}

#[test]
fn vars_ti83p_os116() {
    exercise_vars("ti83pv116.bin");
}

#[test]
fn vars_ti84pse_os255() {
    exercise_vars("84PSE_v255.rom");
}

#[test]
fn vars_ti83pse() {
    exercise_vars("ti83se.rom");
}

fn install_calcsys(rom: &str) {
    let app_path = ti_files().join("apps/calcsys/calcsys.8xk");
    let (Some(mut c), Ok(data)) = (boot(rom), std::fs::read(&app_path)) else { return };
    let TiFile::Flash(f) = TiFile::parse(&data).unwrap() else { panic!("not a flash file") };
    let before = transfer::list_apps(&c);
    let info = transfer::install_app(&mut c, &f.sections[0]).expect("install app");
    assert_eq!(info.name, "Calcsys");
    let after = transfer::list_apps(&c);
    assert_eq!(after.len(), before.len() + 1, "{after:?}");
    // Installing again overwrites in place.
    assert_eq!(transfer::install_app(&mut c, &f.sections[0]).unwrap(), info);
    // TI-OS itself can find it.
    let mut op1 = [0u8; 9];
    op1[0] = 0x14;
    op1[1..9].copy_from_slice(b"Calcsys ");
    let r = transfer::call(&mut c, transfer::bcall::FIND_APP, Regs::default(), Some(op1)).unwrap();
    assert!(!r.carry(), "FindApp should find Calcsys");
    assert_eq!((r.af >> 8) as u8, info.page);
}

#[test]
fn app_ti83p_os116() {
    install_calcsys("ti83pv116.bin");
}

#[test]
fn app_ti84pse_os255() {
    install_calcsys("84PSE_v255.rom");
}

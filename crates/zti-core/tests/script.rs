//! Scripting helpers and screen reading against real ROMs (skipped when absent).

use std::path::PathBuf;

use zti_core::screen::ScreenText;
use zti_core::script::{self, ScriptError};
use zti_core::vars::{tokens, transfer, vat, SendOptions, VarEntry, VarType};
use zti_core::{Calc, Key};

fn boot(file: &str) -> Option<Calc> {
    let dir = std::env::var_os("ZTI_ROM_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../TI Files/OSs"));
    let Ok(rom) = std::fs::read(dir.join(file)) else {
        eprintln!("skipping: {file} not found");
        return None;
    };
    let mut c = Calc::from_rom(rom).expect("valid ROM");
    script::boot(&mut c).unwrap_or_else(|e| panic!("{file}: {e}"));
    Some(c)
}

fn tok(s: &str) -> Vec<u8> {
    tokens::tokenize(s).unwrap()
}

fn screen(c: &Calc) -> ScreenText {
    ScreenText::read(c).expect("ROM font")
}

fn send_and_run(c: &mut Calc, name: &[u8], tokens: &[u8], ms: u64) -> script::CommandResult {
    transfer::send_var(c, &VarEntry::program(name, tokens), &SendOptions::default()).expect("send program");
    let cmd = script::program_command(c, name).expect("program in VAT");
    script::run_command(c, &cmd, true, ms).expect("run program")
}

fn exercise(rom: &str) {
    let Some(mut c) = boot(rom) else { return };
    assert!(script::at_home(&c), "{rom}: at home after boot");
    assert!(script::is_waiting(&c));

    // Expressions, including ones that cannot be typed with single keys.
    let r = script::run_command(&mut c, &tok("6*7→A:A+1"), true, 5000).unwrap();
    assert!(r.idle);
    assert_eq!(r.error, None);
    assert_eq!(r.ans.unwrap().describe(), "43");
    assert!(screen(&c).lines.iter().any(|l| l.trim() == "43"), "{rom}: {:?}", screen(&c));
    let r = script::run_command(&mut c, &tok("sum(seq(X²,X,1,10"), true, 10_000).unwrap();
    assert_eq!(r.ans.unwrap().describe(), "385");

    // Errors are recognised, and the next command works from the error menu.
    let r = script::run_command(&mut c, &tok("1/0"), true, 5000).unwrap();
    assert_eq!(r.error.as_deref(), Some("DIVIDE BY 0"), "{rom}: {:?}", screen(&c));
    let hl = screen(&c).highlights;
    assert!(hl.iter().any(|h| h.row == 1), "{rom}: first menu entry is highlighted: {hl:?}");
    let r = script::run_command(&mut c, &tok("{1,2}+3"), true, 5000).unwrap();
    assert_eq!((r.error, r.ans.unwrap().describe()), (None, "{4,5}".into()));

    // A program, by name.
    let r = send_and_run(&mut c, b"ZTIHI", &tok("ClrHome\nDisp \"HELLO, WORLD\"\n9→B"), 5000);
    assert_eq!(r.error, None);
    assert_eq!(screen(&c).lines[0], "HELLO, WORLD", "{rom}");
    assert!(script::program_command(&c, b"NOPE").is_none());

    // Compiled assembly runs through Asm(: ld a,5 / ld (appBackUpScreen),a / ret
    let r = send_and_run(&mut c, b"ZTIASM", &[0xBB, 0x6D, 0x3E, 0x05, 0x32, 0x72, 0x98, 0xC9], 5000);
    assert_eq!((r.idle, r.error), (true, None));
    assert_eq!(script::program_command(&c, b"ZTIASM").unwrap()[..2], [0xBB, 0x6A]);
    assert_eq!(vat::ram_byte(&c, 0x9872), 5, "{rom}: assembly program ran");

    // From inside a menu, with a half-typed entry and a pending 2ND.
    script::tap(&mut c, Key::K9).unwrap();
    script::tap(&mut c, Key::Math).unwrap();
    script::settle(&mut c, 1000).unwrap();
    assert!(screen(&c).text().contains("Frac"), "{rom}: {:?}", screen(&c));
    script::tap(&mut c, Key::Second).unwrap();
    let r = script::run_command(&mut c, &tok("2+3"), true, 5000).unwrap();
    assert_eq!((r.error, r.ans.unwrap().describe()), (None, "5".into()), "{rom}");

    // A transfer with the cursor in the middle of a half-typed entry.
    for k in [Key::K1, Key::K2, Key::Left] {
        script::tap(&mut c, k).unwrap();
    }
    script::settle(&mut c, 1000).unwrap();
    assert!(vat::is_editing(&c), "{rom}: cursor inside the entry");
    let r = send_and_run(&mut c, b"ZTIMID", &tok("7→C"), 5000);
    assert_eq!((r.error, r.ans.unwrap().describe()), (None, "7".into()), "{rom}");

    // A running program is never interrupted or typed into.
    let r = send_and_run(&mut c, b"ZTILOOP", &tok("While 1\nEnd"), 1000);
    assert!(!r.idle);
    assert!(!script::is_waiting(&c));
    assert_eq!(script::run_command(&mut c, &tok("1+1"), true, 1000), Err(ScriptError::Busy));

    // ON breaks it; the calculator recovers.
    script::tap(&mut c, Key::On).unwrap();
    script::settle(&mut c, 3000).unwrap();
    assert_eq!(script::os_error(&c).as_deref(), Some("BREAK"), "{rom}");
    let r = script::run_command(&mut c, &tok("1+1"), true, 1000).unwrap();
    assert_eq!(r.ans.unwrap().describe(), "2");

    // Paused programs count as idle but not as the home screen.
    let r = send_and_run(&mut c, b"ZTIPAUSE", &tok("Pause \n"), 2000);
    assert!(r.idle);
    assert!(!script::at_home(&c));
    assert_eq!(script::run_command(&mut c, &tok("1+1"), true, 1000), Err(ScriptError::NoHomeScreen));
    script::tap(&mut c, Key::Enter).unwrap();
    script::settle(&mut c, 2000).unwrap();
    assert!(script::at_home(&c), "{rom}: {:?}", screen(&c));

    assert!(matches!(script::enter_command(&mut c, &tok("1\n2"), true), Err(ScriptError::BadCommand(_))));
    assert!(vat::find(&c, VarType::PROGRAM, b"ZTIPAUSE").unwrap().is_some());
}

#[test]
fn script_ti83p_os103() {
    exercise("ti83pv103.bin");
}

#[test]
fn script_ti83p_os116() {
    exercise("ti83pv116.bin");
}

#[test]
fn script_ti83pse() {
    exercise("ti83se.rom");
}

#[test]
fn script_ti84pse_os241() {
    exercise("ti84sev241.rom");
}

#[test]
fn script_ti84pse_os255() {
    exercise("84PSE_v255.rom");
}

/// Breakpoints set by a debugging frontend must not disturb variable transfers.
#[test]
fn transfer_ignores_breakpoints() {
    let Some(mut c) = boot("ti83pv116.bin") else { return };
    c.breakpoints.insert(0x0038);
    let p = VarEntry::program(b"ZTIBP", &tok("1→A"));
    transfer::send_var(&mut c, &p, &SendOptions::default()).expect("send with a breakpoint set");
    assert!(c.breakpoints.contains(&0x0038), "breakpoints are kept");
    c.breakpoints.clear();
    assert!(script::at_home(&c));
    let r = script::run_command(&mut c, &tok("2+2"), true, 2000).unwrap();
    assert_eq!(r.ans.unwrap().describe(), "4");
}

//! The link port against real ROMs (skipped when absent): the silent protocol, the LINK menu,
//! and calculators connected to each other.

use std::path::PathBuf;

use zti_core::link::cable::{Cable, DEFAULT_DELAY};
use zti_core::link::host::{Host, HostError};
use zti_core::link::monitor::{cmd, Packet};
use zti_core::screen::ScreenText;
use zti_core::vars::{tokens, transfer, vat, VarEntry, VarType};
use zti_core::{script, Calc, Key, StopReason, MASTER_HZ};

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

fn program(lines: usize) -> VarEntry {
    VarEntry::program(b"ZTILINK", &tok(&"Disp \"LINKED\"\n5→A\n".repeat(lines)))
}

fn text(c: &Calc) -> String {
    ScreenText::read(c).expect("ROM font").text()
}

fn read(c: &Calc, t: VarType, name: &[u8]) -> Option<VarEntry> {
    vat::find(c, t, name).unwrap().map(|e| vat::read(c, &e).unwrap())
}

fn taps(c: &mut Calc, keys: &[Key]) {
    for &k in keys {
        script::tap(c, k).unwrap();
        script::settle(c, 1000).unwrap();
    }
}

fn silent(rom: &str) {
    let Some(mut c) = boot(rom) else { return };
    let p = program(1);
    let mut h = Host::connect(&mut c).unwrap();
    h.ready().unwrap_or_else(|e| panic!("{rom}: {e}"));
    let (free, before) = h.directory().unwrap();
    assert!(free > 20_000, "{rom}: {free}");
    assert!(!before.iter().any(|v| v.name == p.name));

    h.send_var(&p).unwrap();
    assert_eq!(h.get_var(p.var_type, &p.name).unwrap(), p, "{rom}");
    let (after, vars) = h.directory().unwrap();
    assert!(after < free);
    let v = vars.iter().find(|v| v.name == p.name).unwrap();
    assert_eq!((v.var_type, v.size as usize, v.archived), (p.var_type, p.data.len(), false));

    // Replacing, with a size that takes several timer interrupts to transfer.
    let big = program(200);
    h.send_var(&big).unwrap();
    assert_eq!(h.get_var(p.var_type, &p.name).unwrap(), big);

    // Straight into the archive.
    let mut arc = VarEntry { var_type: VarType::APPVAR, name: b"ZTIARC".to_vec(), ..program(1) };
    arc.archived = true;
    h.send_var(&arc).unwrap();
    assert_eq!(h.get_var(arc.var_type, &arc.name).unwrap(), arc, "{rom}");

    assert_eq!(h.screen().unwrap().len(), 768);
    h.key(0x8F).unwrap(); // k1
    h.close().unwrap();
    assert!(script::is_waiting(&c), "{rom}: idle after the link is closed");
    assert!(text(&c).starts_with('1'), "{rom}: {}", text(&c));
    assert_eq!(read(&c, p.var_type, &p.name), Some(big));
    let r = script::run_command(&mut c, &tok("prgmZTILINK"), true, 20_000).unwrap();
    assert_eq!((r.error, r.ans.unwrap().describe()), (None, "5".into()), "{rom}");

    // Nothing was garbled on the way.
    for e in c.hw.link.monitor.packets() {
        assert!(matches!(e.packet, Packet::Ti { checksum_ok: true, .. }), "{rom}: {}", e.packet);
    }
}

#[test]
fn silent_ti83p_os103() {
    silent("ti83pv103.bin");
}

#[test]
fn silent_ti83p_os116() {
    silent("ti83pv116.bin");
}

#[test]
fn silent_ti83pse() {
    silent("ti83se.rom");
}

#[test]
fn silent_ti84pse_os241() {
    silent("ti84sev241.rom");
}

#[test]
fn silent_ti84pse_os255() {
    silent("84PSE_v255.rom");
}

#[test]
fn silent_failures() {
    let Some(mut c) = boot("ti83pv116.bin") else { return };
    // Not enough RAM: refused, and the calculator keeps answering.
    let mut h = Host::connect(&mut c).unwrap();
    let huge = VarEntry::program(b"HUGE", &vec![0x3F; 40_000]);
    assert!(matches!(h.send_var(&huge), Err(HostError::Refused(_))));
    h.close().unwrap();
    let mut h = Host::connect(&mut c).unwrap();
    h.ready().unwrap();
    drop(h);

    // A breakpoint interrupts the transfer and is reported.
    c.breakpoints.insert(0x0038);
    let mut h = Host::connect(&mut c).unwrap();
    assert_eq!(h.ready(), Err(HostError::Stopped(StopReason::Breakpoint(0x0038))));
    drop(h);
    c.breakpoints.clear();

    // A program that is not listening.
    script::settle(&mut c, 20_000).unwrap();
    let busy = VarEntry::program(b"BUSY", &tok("While 1
End"));
    transfer::send_var(&mut c, &busy, &Default::default()).unwrap();
    assert!(!script::run_command(&mut c, &tok("prgmBUSY"), true, 500).unwrap().idle);
    let mut h = Host::connect(&mut c).unwrap();
    assert_eq!(h.ready(), Err(HostError::NoAnswer));
    drop(h);
    assert_eq!(c.hw.link.lines(), 3, "the lines are released");

    // The port cannot be used twice.
    let mut d = c.clone();
    let _cable = Cable::connect(&mut c, &mut d);
    assert_eq!(Host::connect(&mut c).err(), Some(HostError::InUse));
}

/// Open the LINK menu and select the test program for sending; ENTER then transmits.
fn prepare_send(c: &mut Calc, p: &VarEntry) {
    transfer::send_var(c, p, &Default::default()).unwrap();
    taps(c, &[Key::Second, Key::XtThetaN, Key::K3, Key::Enter, Key::Right]);
    assert!(text(c).contains("Transmit"), "{}", text(c));
}

fn prepare_receive(c: &mut Calc) {
    taps(c, &[Key::Second, Key::XtThetaN, Key::Right, Key::Enter]);
    assert!(text(c).contains("Waiting"), "{}", text(c));
}

#[test]
fn link_menu_to_computer() {
    for rom in ["ti83pv116.bin", "ti83se.rom", "ti84sev241.rom"] {
        let Some(mut c) = boot(rom) else { continue };
        let p = program(5);
        prepare_send(&mut c, &p);
        script::tap(&mut c, Key::Enter).unwrap();
        let mut h = Host::connect(&mut c).unwrap();
        assert_eq!(h.receive(5000).unwrap_or_else(|e| panic!("{rom}: {e}")), [p]);
        h.calc().run_ms(500);
        assert!(text(h.calc()).contains("Done"), "{rom}: {}", text(h.calc()));
    }
}

/// Send between two calculators with their LINK menus; returns the emulated time it took.
fn menu_transfer(from: &str, to: &str, delay: u64) -> Option<u64> {
    let (mut a, mut b) = (boot(from)?, boot(to)?);
    let p = program(20);
    prepare_send(&mut a, &p);
    prepare_receive(&mut b);
    let cable = Cable::with_delay(&mut a, &mut b, delay);
    let start = a.hw.time;
    a.key(Key::Enter, true);
    cable.run_ms(&mut a, &mut b, 80);
    a.key(Key::Enter, false);
    while !(text(&a).contains("Done") && text(&b).contains("Done")) {
        assert!(a.hw.time - start < 120 * MASTER_HZ, "{from} -> {to}: {}\n{}", text(&a), text(&b));
        assert_eq!(cable.run_ms(&mut a, &mut b, 50), None);
    }
    let took = a.hw.time - start;
    cable.disconnect(&mut a, &mut b);
    assert_eq!(read(&b, p.var_type, &p.name), Some(p), "{from} -> {to}");
    // Both ends saw the same packets.
    let seen = |c: &Calc, out: bool| -> Vec<Packet> {
        c.hw.link.monitor.packets().filter(|e| e.outgoing == out).map(|e| e.packet.clone()).collect()
    };
    assert_eq!(seen(&a, true), seen(&b, false));
    assert_eq!(seen(&a, false), seen(&b, true));
    assert!(seen(&a, true).iter().any(|p| matches!(p, Packet::Ti { command: cmd::DATA, .. })));
    Some(took)
}

#[test]
fn menu_transfers_between_models() {
    let roms = ["ti83pv103.bin", "ti83pv116.bin", "ti83se.rom", "ti84sev241.rom", "84PSE_v255.rom"];
    for (i, from) in roms.iter().enumerate() {
        let to = roms[(i + 1) % roms.len()];
        menu_transfer(from, to, DEFAULT_DELAY);
        menu_transfer(to, from, DEFAULT_DELAY);
    }
}

#[test]
fn menu_transfer_with_latency() {
    // The protocol waits for every edge, so a slow cable only makes it slower.
    let ms = MASTER_HZ / 1000;
    let Some(fast) = menu_transfer("ti83pv116.bin", "ti84sev241.rom", DEFAULT_DELAY) else { return };
    let slow = menu_transfer("ti83pv116.bin", "ti84sev241.rom", ms / 2).unwrap();
    assert!(slow > fast * 3, "{fast} {slow}");
}

#[test]
fn getcalc_between_models() {
    for (ra, rb) in [("ti83pv116.bin", "ti84sev241.rom"), ("84PSE_v255.rom", "ti83se.rom")] {
        let (Some(mut a), Some(mut b)) = (boot(ra), boot(rb)) else { continue };
        script::run_command(&mut b, &tok("42→X"), true, 2000).unwrap();
        let cable = Cable::connect(&mut a, &mut b);
        script::enter_command(&mut a, &tok("GetCalc(X"), true).unwrap();
        // `a` has run ahead while entering the command; let `b` catch up.
        cable.run_ms(&mut a, &mut b, 10_000);
        assert_eq!(script::os_error(&a), None, "{ra}: {}", text(&a));
        let x = read(&a, VarType::REAL, b"X").unwrap_or_else(|| panic!("{ra} <- {rb}: {}", text(&a)));
        assert_eq!(x.describe(), "42", "{ra} <- {rb}");
    }
}

#[test]
fn a_linked_pair_is_deterministic() {
    let Some(mut a) = boot("ti84sev241.rom") else { return };
    let Some(mut b) = boot("ti83pv116.bin") else { return };
    prepare_send(&mut a, &program(3));
    prepare_receive(&mut b);
    let run = |swap: bool| {
        let (mut a, mut b) = (a.clone(), b.clone());
        a.key(Key::Enter, true);
        if swap {
            let cable = Cable::connect(&mut b, &mut a);
            cable.run_ms(&mut b, &mut a, 3000);
        } else {
            let cable = Cable::connect(&mut a, &mut b);
            cable.run_ms(&mut a, &mut b, 3000);
        }
        let events: Vec<_> = a.hw.link.monitor.line_events().copied().collect();
        (events, a.cpu.cycles, b.cpu.cycles, b.hw.mem.ram.clone())
    };
    let first = run(false);
    assert!(first.0.len() > 100);
    assert!(first == run(true), "the same whichever machine is emulated first");
}

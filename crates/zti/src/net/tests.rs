use super::*;
use std::path::Path;
use std::time::Instant;
use zti_core::vars::{tokens, transfer, vat, VarEntry};
use zti_core::{script, Key};

fn boot(file: &str) -> Option<Calc> {
    let dir = std::env::var_os("ZTI_ROM_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../TI Files/OSs"));
    let Ok(rom) = std::fs::read(dir.join(file)) else {
        eprintln!("skipping: {file} not found");
        return None;
    };
    let mut c = Calc::from_rom(rom).unwrap();
    script::boot(&mut c).unwrap();
    Some(c)
}

/// A linked pair; `a` listens.
fn pair(settings: Settings, a: &mut Calc, b: &mut Calc) -> (NetLink, NetLink) {
    let mut la = NetLink::listen("127.0.0.1:0", settings).unwrap();
    let mut lb = NetLink::connect(&la.local.unwrap().to_string()).unwrap();
    let start = Instant::now();
    while !(la.connected() && lb.connected()) {
        assert!(start.elapsed().as_secs() < 10, "{} / {}", la.status().text, lb.status().text);
        la.poll(a);
        lb.poll(b);
        std::thread::sleep(Duration::from_millis(1));
    }
    (la, lb)
}

fn until(what: &str, mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed().as_secs() < 60, "timed out: {what}");
    }
}

fn program() -> VarEntry {
    VarEntry::program(b"NET", &tokens::tokenize(&"Disp \"HELLO\"\n".repeat(20)).unwrap())
}

/// Both calculators with their LINK menus open, ready for ENTER on `a`.
fn menus(a: &mut Calc, b: &mut Calc) {
    transfer::send_var(a, &program(), &Default::default()).unwrap();
    let taps = |c: &mut Calc, keys: &[Key]| {
        for &k in keys {
            script::tap(c, k).unwrap();
            script::settle(c, 1000).unwrap();
        }
    };
    taps(a, &[Key::Second, Key::XtThetaN, Key::K3, Key::Enter, Key::Right]);
    taps(b, &[Key::Second, Key::XtThetaN, Key::Right, Key::Enter]);
}

fn received(c: &Calc) -> bool {
    // Not readable while the OS is half way through creating it.
    let Ok(Some(e)) = vat::find(c, program().var_type, b"NET") else { return false };
    vat::read(c, &e).is_ok_and(|v| v == program())
}

fn transfer_over(settings: Settings) -> Option<Status> {
    let (mut a, mut b) = (boot("ti84sev241.rom")?, boot("ti83pv116.bin")?);
    menus(&mut a, &mut b);
    let (mut la, mut lb) = pair(settings, &mut a, &mut b);
    a.key(Key::Enter, true);
    let start = a.hw.time;
    until("transfer", || {
        la.run(&mut a, SLICE * 2);
        lb.run(&mut b, SLICE * 2);
        if a.hw.time - start > MASTER_HZ / 10 {
            a.key(Key::Enter, false);
        }
        received(&b)
    });
    assert_eq!(lb.status().settings.unwrap().mode, settings.mode);
    Some(la.status())
}

#[test]
fn bytes_mode_transfer() {
    let s = transfer_over(Settings { mode: Mode::Bytes, latency_ms: 5.0, jitter_ms: 10.0 });
    assert!(s.is_none_or(|s| s.lost == 0));
}

#[test]
fn lines_mode_transfer() {
    transfer_over(Settings { mode: Mode::Lines, latency_ms: 0.2, jitter_ms: 0.1 });
}

/// In lines mode neither end outruns the other, and network timing has no effect.
#[test]
fn lines_mode_is_deterministic() {
    let (Some(mut a), Some(mut b)) = (boot("ti84sev241.rom"), boot("ti83pv116.bin")) else { return };
    menus(&mut a, &mut b);
    let settings = Settings { mode: Mode::Lines, latency_ms: 0.5, jitter_ms: 0.3 };
    let run = |nap: &[u64], slice: u64| {
        let (mut a, mut b) = (a.clone(), b.clone());
        let (mut la, mut lb) = pair(settings, &mut a, &mut b);
        let (ta, tb) = (a.hw.time, b.hw.time);
        a.key(Key::Enter, true);
        let mut i = 0;
        until("one second", || {
            let left = |c: &Calc, t: u64| (t + MASTER_HZ).saturating_sub(c.hw.time);
            let (da, db) = (left(&a, ta), left(&b, tb));
            la.run(&mut a, da.min(slice));
            lb.run(&mut b, db.min(slice));
            let lead = (a.hw.time - ta).abs_diff(b.hw.time - tb);
            assert!(lead <= la.latency + 1000, "lead {lead}");
            if !nap.is_empty() {
                std::thread::sleep(Duration::from_micros(nap[i % nap.len()]));
            }
            i += 1;
            da == 0 && db == 0
        });
        let log: Vec<_> = a.hw.link.monitor.line_events().map(|e| (e.time, e.ours, e.theirs)).collect();
        (log, b.hw.mem.ram.clone())
    };
    let first = run(&[], MASTER_HZ);
    assert!(first.0.len() > 50);
    for (nap, slice) in [(&[900, 0, 0, 300][..], MASTER_HZ), (&[], 997), (&[0, 0, 0, 500], 4001)] {
        let again = run(nap, slice);
        let differs = again.0.iter().zip(&first.0).position(|(x, y)| x != y);
        if let Some(i) = differs {
            panic!("slice {slice}, event {i}: {:?} instead of {:?}", again.0[i], first.0[i]);
        }
        assert!(again == first);
    }
}

#[test]
fn restoring_a_snapshot_keeps_the_link_usable() {
    for settings in [Settings::default(), Settings { mode: Mode::Lines, latency_ms: 0.2, jitter_ms: 0.0 }] {
        let (Some(mut a), Some(mut b)) = (boot("ti83pv116.bin"), boot("ti83pv103.bin")) else { return };
        let snap = a.clone();
        let (mut la, mut lb) = pair(settings, &mut a, &mut b);
        for _ in 0..200 {
            la.run(&mut a, SLICE);
            lb.run(&mut b, SLICE);
        }
        a.restore(&snap, zti_core::RestoreScope::All).unwrap();
        // Also, time passes outside the link.
        menus(&mut a, &mut b);
        a.key(Key::Enter, true);
        let start = a.hw.time;
        until("transfer after restoring", || {
            la.run(&mut a, SLICE);
            lb.run(&mut b, SLICE);
            if a.hw.time - start > MASTER_HZ / 10 {
                a.key(Key::Enter, false);
            }
            received(&b)
        });
    }
}

#[test]
fn connections() {
    let Some(mut c) = boot("ti83pv103.bin") else { return };
    // Nothing listening there.
    let mut l = NetLink::connect("127.0.0.1:1").unwrap();
    until("refusal", || {
        l.poll(&mut c);
        l.status().down
    });
    assert!(l.status().text.contains("cannot connect"), "{}", l.status().text);

    // A stranger does not use up the listener.
    let mut l = NetLink::listen("127.0.0.1:0", Settings::default()).unwrap();
    let addr = l.local.unwrap();
    let mut stranger = TcpStream::connect(addr).unwrap();
    stranger.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
    let mut d = c.clone();
    let mut peer = NetLink::connect(&addr.to_string()).unwrap();
    until("connection", || {
        l.run(&mut c, SLICE);
        peer.run(&mut d, SLICE);
        l.connected() && peer.connected()
    });
    l.run(&mut c, SLICE);
    assert!(c.hw.link.bytes().is_some());
    drop(peer);
    until("disconnect", || {
        l.run(&mut c, SLICE);
        l.status().down
    });
    assert!(l.status().text.contains("disconnected"), "{}", l.status().text);
    assert!(matches!(c.hw.link.remote(), Remote::None));

    assert!(NetLink::listen("127.0.0.1:0", Settings { latency_ms: -1.0, ..Default::default() }).is_err());
    assert!(NetLink::listen("nonsense", Settings::default()).is_err());
}

#[test]
fn messages() {
    let all = [Msg::Lines(u64::MAX, 2), Msg::Time(5), Msg::Bytes(vec![1, 2, 3]), Msg::Ack(7), Msg::Bye];
    let mut buf = Vec::new();
    all.iter().for_each(|m| m.encode(&mut buf));
    let mut r = &buf[..];
    for m in &all {
        assert_eq!(&Msg::read(&mut r).unwrap(), m);
    }
    assert!(Msg::read(&mut r).is_err());
    assert!(Msg::read(&mut &[9u8][..]).is_err());
    assert!(Msg::read(&mut &[3u8, 0xFF, 0xFF][..]).is_err());
    let s = Settings { mode: Mode::Lines, latency_ms: 12.5, jitter_ms: 0.25 };
    assert_eq!(Settings::decode(&s.encode()).unwrap(), s);
    assert!(Settings::decode(&[0; HELLO_LEN]).is_err());
}

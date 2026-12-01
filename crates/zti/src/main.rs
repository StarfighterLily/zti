use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use zti_core::{Calc, Key, StopReason};

mod gui;
mod mcp;
mod net;
mod ops;
mod session;
mod testrun;

#[derive(Parser)]
#[command(name = "zti", version, about = "TI-83+/84+ emulator")]
struct Cli {
    #[command(subcommand)]
    cmd: Option<Cmd>,
    /// ROM image to open in the GUI.
    rom: Option<PathBuf>,
    #[command(flatten)]
    link: LinkArgs,
}

#[derive(clap::Args)]
struct LinkArgs {
    /// Wait for another zTI to link to this address, e.g. 127.0.0.1:8383 (or 0.0.0.0:8383 to
    /// accept connections from other computers).
    #[arg(long, value_name = "ADDRESS", conflicts_with = "link_connect", requires = "rom")]
    link_listen: Option<String>,
    /// Link to a zTI that is listening.
    #[arg(long, value_name = "ADDRESS", requires = "rom")]
    link_connect: Option<String>,
    /// What to exchange: whole bytes (fast), or line changes in lockstep (any protocol).
    #[arg(long, value_enum, default_value = "bytes", requires = "link_listen")]
    link_mode: net::Mode,
    /// Simulated latency in milliseconds.
    #[arg(long, value_name = "MS", default_value_t = 0.0, requires = "link_listen")]
    link_latency: f64,
    /// Simulated random extra delay, up to this many milliseconds.
    #[arg(long, value_name = "MS", default_value_t = 0.0, requires = "link_listen")]
    link_jitter: f64,
}

impl LinkArgs {
    fn open(&self) -> Result<Option<net::NetLink>> {
        if let Some(a) = &self.link_listen {
            let s = net::Settings { mode: self.link_mode, latency_ms: self.link_latency, jitter_ms: self.link_jitter };
            return net::NetLink::listen(a, s).map(Some);
        }
        self.link_connect.as_deref().map(net::NetLink::connect).transpose()
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// Identify a ROM image.
    Info { rom: PathBuf },
    /// Serve the Model Context Protocol on stdin/stdout.
    Mcp {
        /// ROM image to load and boot (a client can also load one).
        rom: Option<PathBuf>,
        /// Also open a window on the same calculator, running in real time.
        #[arg(long)]
        gui: bool,
    },
    /// Run program tests described in a JSON file; exits with status 1 if any fails.
    Test {
        rom: PathBuf,
        /// One test object or an array of them (see the README).
        spec: PathBuf,
        /// Print the full results as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Run without a window and print the screen.
    Headless {
        rom: PathBuf,
        /// Emulated seconds to run before (and between) key presses.
        #[arg(long, default_value_t = 3.0)]
        seconds: f64,
        /// Space-separated key names to press after booting, e.g. "2 add 2 enter".
        #[arg(long)]
        keys: Option<String>,
        /// Print the first N executed instructions.
        #[arg(long)]
        trace: Option<u64>,
        /// Emulated seconds to run after the last key press.
        #[arg(long, default_value_t = 1.0)]
        after: f64,
        /// After running, sample N instructions and print the hottest PCs.
        #[arg(long)]
        profile: Option<u64>,
        /// Single-step until a flash program fails, then print the last N instructions.
        #[arg(long)]
        until_flash_fail: Option<usize>,
        /// Stop at this logical PC (hex) and dump registers.
        #[arg(long, value_parser = parse_hex)]
        break_at: Option<u16>,
    },
}

fn parse_hex(s: &str) -> Result<u16, String> {
    u16::from_str_radix(s.trim_start_matches("0x").trim_start_matches('$'), 16).map_err(|e| e.to_string())
}

fn load(rom: &PathBuf) -> Result<Calc> {
    let data = std::fs::read(rom).with_context(|| format!("reading {}", rom.display()))?;
    Ok(Calc::from_rom(data)?)
}

fn dump_regs(c: &Calc) {
    let z = &c.cpu;
    let s = c.hw.mem.slots();
    println!(
        "PC={:04X} SP={:04X} AF={:04X} BC={:04X} DE={:04X} HL={:04X} IX={:04X} IY={:04X} I={:02X} IM{} IFF1={} halted={}",
        z.pc, z.sp, z.af(), z.bc(), z.de(), z.hl(), z.ix, z.iy, z.i, z.im, z.iff1 as u8, z.halted
    );
    println!(
        "map: 0000={} 4000={} 8000={} C000={}  mask={:02X} status={:02X}  t={:.3}s",
        s[0], s[1], s[2], s[3], c.hw.int_mask, c.hw.int_status, c.seconds()
    );
    println!(
        "flash: unlocked={} ops={} last={:?}",
        c.hw.mem.flash_unlocked,
        c.hw.mem.flash_log.len(),
        c.hw.mem.flash_log.iter().rev().take(3).collect::<Vec<_>>()
    );
    let erases: Vec<_> = c.hw.mem.flash_log.iter().filter(|e| !matches!(e, zti_core::memory::FlashEvent::Program { .. })).collect();
    println!("erases/failures: {erases:X?}");
    let mut pages = std::collections::BTreeMap::<u32, u32>::new();
    for e in &c.hw.mem.flash_log { if let zti_core::memory::FlashEvent::Program { addr, .. } = e { *pages.entry(addr >> 14).or_default() += 1; } }
    println!("programmed bytes per page: {pages:02X?}");
    let i = c.disassemble(z.pc);
    println!("  {:04X}: {}", i.addr, i.text);
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let Some(cmd) = cli.cmd else {
        let slot = session::Slot::new(true);
        if let Some(rom) = cli.rom {
            let session = slot.open(load(&rom)?, Some(rom));
            let link = cli.link.open()?;
            session.lock().set_net(link);
        }
        return gui::run(slot);
    };
    match cmd {
        Cmd::Info { rom } => {
            let c = load(&rom)?;
            println!("model: {}", c.model());
        }
        Cmd::Mcp { rom, gui } => {
            let slot = session::Slot::new(gui);
            if let Some(rom) = rom {
                let mut calc = load(&rom)?;
                zti_core::script::boot(&mut calc)?;
                slot.open(calc, Some(rom));
            }
            let mut server = mcp::Server::new(slot.clone());
            if gui {
                std::thread::Builder::new().name("zti-mcp".into()).spawn(move || {
                    if let Err(e) = server.serve(std::io::stdin().lock(), std::io::stdout()) {
                        eprintln!("MCP connection failed: {e}");
                    }
                })?;
                return gui::run(slot);
            }
            server.serve(std::io::stdin().lock(), std::io::stdout())?;
        }
        Cmd::Test { rom, spec, json } => {
            let mut calc = load(&rom)?;
            zti_core::script::boot(&mut calc)?;
            let text = std::fs::read_to_string(&spec).with_context(|| format!("reading {}", spec.display()))?;
            let dir = spec.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            let reports = testrun::run_all(&calc, &testrun::parse(&text)?, &dir);
            if json {
                println!("{}", serde_json::to_string_pretty(&reports)?);
            } else {
                for r in &reports {
                    print!("{r}");
                }
            }
            if reports.iter().any(|r| !r.passed) {
                std::process::exit(1);
            }
        }
        Cmd::Headless { rom, seconds, keys, after, trace, profile, until_flash_fail, break_at } => {
            let mut c = load(&rom)?;
            println!("model: {}", c.model());
            if let Some(n) = trace {
                for _ in 0..n {
                    let pc = c.cpu.pc;
                    let page = c.hw.mem.resolve(pc).0;
                    let i = c.disassemble(pc);
                    println!("{} {:04X}: {:<20} A={:02X} F={:02X} HL={:04X} SP={:04X}", page, pc, i.text, c.cpu.a, c.cpu.f, c.cpu.hl(), c.cpu.sp);
                    c.step();
                }
            }
            if let Some(bp) = break_at {
                c.breakpoints.insert(bp);
            }
            let run = |c: &mut Calc, secs: f64| -> Result<bool> {
                match c.run_ms((secs * 1000.0) as u64) {
                    StopReason::Completed => Ok(true),
                    other => {
                        println!("stopped: {other:?}");
                        dump_regs(c);
                        Ok(false)
                    }
                }
            };
            if run(&mut c, seconds)? {
                for name in keys.iter().flat_map(|k| k.split_whitespace()) {
                    let Some(k) = Key::from_name(name) else { bail!("unknown key {name:?}") };
                    c.key(k, true);
                    run(&mut c, 0.1)?;
                    c.key(k, false);
                    run(&mut c, 0.2)?;
                }
                run(&mut c, after)?;
            }
            if let Some(n) = until_flash_fail {
                let mut ring = std::collections::VecDeque::<String>::with_capacity(n);
                let start = std::time::Instant::now();
                loop {
                    let pc = c.cpu.pc;
                    let line = format!(
                        "{} {:04X}: {:<22} A={:02X} F={:02X} BC={:04X} DE={:04X} HL={:04X} SP={:04X}",
                        c.hw.mem.resolve(pc).0, pc, c.disassemble(pc).text, c.cpu.a, c.cpu.f, c.cpu.bc(), c.cpu.de(), c.cpu.hl(), c.cpu.sp
                    );
                    if ring.len() == n { ring.pop_front(); }
                    ring.push_back(line);
                    let before = c.hw.mem.flash_log.len();
                    c.step();
                    if c.hw.mem.flash_log[before..].iter().any(|e| matches!(e, zti_core::memory::FlashEvent::ProgramFailed { .. })) {
                        break;
                    }
                    if start.elapsed().as_secs() > 60 { println!("no failure"); break; }
                }
                for l in &ring { println!("{l}"); }
            }
            if let Some(n) = profile {
                let mut hist = std::collections::HashMap::<(String, u16), u64>::new();
                let mut ports = std::collections::BTreeMap::<u8, u64>::new();
                for p in 0..=255u8 { c.hw.io_watch.insert(p); }
                for _ in 0..n {
                    let pc = c.cpu.pc;
                    *hist.entry((c.hw.mem.resolve(pc).0.to_string(), pc)).or_default() += 1;
                    c.step();
                    for h in c.hw.io_hits.drain(..) { *ports.entry(h.port).or_default() += 1; }
                }
                c.hw.io_watch.clear();
                let mut v: Vec<_> = hist.into_iter().collect();
                v.sort_by(|a, b| b.1.cmp(&a.1));
                for ((page, pc), count) in v.iter().take(25) {
                    println!("{count:>8}  {page} {pc:04X}: {}", c.disassemble(*pc).text);
                }
                println!("ports touched: {ports:02X?}");
            }
            dump_regs(&c);
            println!("lcd on={} contrast={} writes={}", c.hw.lcd.on, c.hw.lcd.contrast, c.hw.lcd.writes);
            let ascii = c.hw.lcd.to_ascii();
            println!("+{}+", "-".repeat(96));
            for line in ascii.lines() {
                println!("|{line}|");
            }
            println!("+{}+", "-".repeat(96));
        }
    }
    Ok(())
}

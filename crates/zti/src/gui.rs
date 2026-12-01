//! Minimal egui frontend: LCD, clickable keypad, keyboard mapping, debugger panel.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Color32, ColorImage, Key as EKey, RichText, TextureHandle, TextureOptions, Vec2};
use zti_core::keypad::keys_for_char;
use zti_core::lcd::{LCD_HEIGHT, LCD_WIDTH};
use zti_core::{Calc, Key};

use crate::net::{Mode, NetLink, Settings, MAX_DELAY_MS, MIN_LINES_LATENCY_MS};
use crate::ops;
use crate::session::{Session, Slot};

const LCD_OFF: [f32; 3] = [0.78, 0.82, 0.72];
const LCD_ON: [f32; 3] = [0.10, 0.13, 0.12];

/// Physical-keyboard bindings for keys that are held (press/release tracked).
const HELD_KEYS: &[(EKey, Key)] = &[
    (EKey::ArrowUp, Key::Up),
    (EKey::ArrowDown, Key::Down),
    (EKey::ArrowLeft, Key::Left),
    (EKey::ArrowRight, Key::Right),
    (EKey::Enter, Key::Enter),
    (EKey::Backspace, Key::Del),
    (EKey::Delete, Key::Del),
    (EKey::Escape, Key::Clear),
    (EKey::Num0, Key::K0),
    (EKey::Num1, Key::K1),
    (EKey::Num2, Key::K2),
    (EKey::Num3, Key::K3),
    (EKey::Num4, Key::K4),
    (EKey::Num5, Key::K5),
    (EKey::Num6, Key::K6),
    (EKey::Num7, Key::K7),
    (EKey::Num8, Key::K8),
    (EKey::Num9, Key::K9),
    (EKey::F1, Key::YEqu),
    (EKey::F2, Key::Window),
    (EKey::F3, Key::Zoom),
    (EKey::F4, Key::Trace),
    (EKey::F5, Key::Graph),
    (EKey::F12, Key::On),
    (EKey::Home, Key::Mode),
    (EKey::Insert, Key::Sto),
];

/// On-screen keypad, row by row: (label, key). `None` leaves a gap.
const PAD: &[&[Option<(&str, Key)>]] = &[
    &[Some(("Y=", Key::YEqu)), Some(("WINDOW", Key::Window)), Some(("ZOOM", Key::Zoom)), Some(("TRACE", Key::Trace)), Some(("GRAPH", Key::Graph))],
    &[Some(("2ND", Key::Second)), Some(("MODE", Key::Mode)), Some(("DEL", Key::Del)), Some(("◀", Key::Left)), Some(("▲", Key::Up))],
    &[Some(("ALPHA", Key::Alpha)), Some(("X,T,θ,n", Key::XtThetaN)), Some(("STAT", Key::Stat)), Some(("▶", Key::Right)), Some(("▼", Key::Down))],
    &[Some(("MATH", Key::Math)), Some(("APPS", Key::Apps)), Some(("PRGM", Key::Prgm)), Some(("VARS", Key::Vars)), Some(("CLEAR", Key::Clear))],
    &[Some(("x⁻¹", Key::Recip)), Some(("SIN", Key::Sin)), Some(("COS", Key::Cos)), Some(("TAN", Key::Tan)), Some(("^", Key::Power))],
    &[Some(("x²", Key::Square)), Some((",", Key::Comma)), Some(("(", Key::LParen)), Some((")", Key::RParen)), Some(("÷", Key::Div))],
    &[Some(("LOG", Key::Log)), Some(("7", Key::K7)), Some(("8", Key::K8)), Some(("9", Key::K9)), Some(("×", Key::Mul))],
    &[Some(("LN", Key::Ln)), Some(("4", Key::K4)), Some(("5", Key::K5)), Some(("6", Key::K6)), Some(("−", Key::Sub))],
    &[Some(("STO→", Key::Sto)), Some(("1", Key::K1)), Some(("2", Key::K2)), Some(("3", Key::K3)), Some(("+", Key::Add))],
    &[Some(("ON", Key::On)), Some(("0", Key::K0)), Some((".", Key::Dot)), Some(("(−)", Key::Neg)), Some(("ENTER", Key::Enter))],
];

pub struct App {
    slot: Slot,
    lcd_tex: Option<TextureHandle>,
    last_seq: u64,
    held_kbd: HashSet<Key>,
    held_pad: HashSet<Key>,
    applied: HashSet<Key>,
    show_keypad: bool,
    show_debugger: bool,
    status: String,
    scale: f32,
    link: LinkUi,
}

#[derive(Clone, Copy, PartialEq)]
enum LogView {
    Packets,
    Bytes,
    Lines,
}

/// State of the link windows.
struct LinkUi {
    show_setup: bool,
    show_log: bool,
    address: String,
    settings: Settings,
    view: LogView,
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, slot: Slot) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        Self {
            slot,
            lcd_tex: None,
            last_seq: u64::MAX,
            held_kbd: HashSet::new(),
            held_pad: HashSet::new(),
            applied: HashSet::new(),
            show_keypad: true,
            show_debugger: false,
            status: String::new(),
            scale: 4.0,
            link: LinkUi {
                show_setup: false,
                show_log: false,
                address: "127.0.0.1:8383".into(),
                settings: Settings::default(),
                view: LogView::Packets,
            },
        }
    }

    fn load_rom(&mut self, path: PathBuf, data: Vec<u8>) {
        match Calc::from_rom(data) {
            Ok(calc) => {
                self.status = format!("Loaded {} ({})", path.display(), calc.model());
                self.slot.open(calc, Some(path));
                self.last_seq = u64::MAX;
                self.applied.clear();
            }
            Err(e) => self.status = format!("{}: {e}", path.display()),
        }
    }

    fn session(&self) -> Option<Arc<Session>> {
        self.slot.get()
    }

    /// A file was dropped on the window: a variable/application, a savestate, or a ROM.
    fn open_file(&mut self, path: PathBuf, data: Vec<u8>) {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
        if ops::is_ti_file(&data) {
            self.send_file(&path, &data);
        } else if ext == "zts" {
            let Some(s) = self.session() else {
                self.status = "Load a ROM before loading a state".into();
                return;
            };
            let r = s.lock().load_state(&data);
            self.status = match r {
                Ok(()) => format!("State loaded from {}", path.display()),
                Err(e) => format!("{}: {e:#}", path.display()),
            };
        } else {
            self.load_rom(path, data);
        }
    }

    fn send_file(&mut self, path: &Path, data: &[u8]) {
        let Some(s) = self.session() else {
            self.status = "Load a ROM before sending files".into();
            return;
        };
        let mut s = s.lock();
        let r = ops::send_file(&mut s.calc, data, &Default::default());
        s.time_changed();
        self.status = match r {
            Ok(sent) => sent.iter().map(|r| r.to_string()).collect::<Vec<_>>().join("; "),
            Err(e) => format!("{}: {e:#}", path.display()),
        };
    }

    fn state_path(&self) -> Option<PathBuf> {
        let s = self.session()?;
        let rom = s.lock().rom_path.clone()?;
        Some(rom.with_extension("zts"))
    }

    fn save_state(&mut self) {
        let (Some(s), Some(path)) = (self.session(), self.state_path()) else { return };
        let r = s.lock().save_state().and_then(|d| Ok(std::fs::write(&path, d)?));
        self.status = match r {
            Ok(()) => format!("State saved to {}", path.display()),
            Err(e) => format!("Save failed: {e}"),
        };
    }

    fn load_state(&mut self) {
        let (Some(s), Some(path)) = (self.session(), self.state_path()) else { return };
        let r = std::fs::read(&path).map_err(anyhow::Error::from).and_then(|d| s.lock().load_state(&d));
        self.status = match r {
            Ok(()) => format!("State loaded from {}", path.display()),
            Err(e) => format!("Load failed: {e}"),
        };
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        let (events, modifiers, focused, dropped) = ctx.input(|i| {
            (i.events.clone(), i.modifiers, i.viewport().focused.unwrap_or(true), i.raw.dropped_files.clone())
        });
        for f in dropped {
            let path = f.path().to_path_buf();
            match f.bytes() {
                Ok(data) => self.open_file(path, data.to_vec()),
                Err(e) => self.status = format!("{}: {e}", path.display()),
            }
        }
        if !focused {
            self.held_kbd.clear();
            return;
        }
        let mut taps = Vec::new();
        for ev in &events {
            match ev {
                egui::Event::Key { key, pressed, repeat, .. } => {
                    if *repeat {
                        continue;
                    }
                    if let Some((_, k)) = HELD_KEYS.iter().find(|(e, _)| e == key) {
                        if *pressed {
                            self.held_kbd.insert(*k);
                        } else {
                            self.held_kbd.remove(k);
                        }
                        continue;
                    }
                    if *pressed {
                        match key {
                            EKey::F6 => self.save_state(),
                            EKey::F7 => self.load_state(),
                            EKey::F8 => {
                                if let Some(s) = self.session() {
                                    let mut s = s.lock();
                                    s.running = !s.running;
                                    s.stop = None;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                egui::Event::Text(t) => {
                    for c in t.chars() {
                        if c.is_ascii_digit() {
                            continue; // handled as held keys
                        }
                        if let Some(seq) = keys_for_char(c) {
                            taps.extend(seq);
                        }
                    }
                }
                _ => {}
            }
        }
        // Shift = 2ND, Ctrl = ALPHA (as held modifiers)
        for (on, k) in [(modifiers.shift, Key::Second), (modifiers.ctrl, Key::Alpha)] {
            if on {
                self.held_kbd.insert(k);
            } else {
                self.held_kbd.remove(&k);
            }
        }
        if let Some(s) = self.session() {
            let mut s = s.lock();
            if !taps.is_empty() {
                s.tap(taps);
            }
        }
    }

    fn apply_keys(&mut self) {
        let Some(s) = self.session() else { return };
        let want: HashSet<Key> = self.held_kbd.union(&self.held_pad).copied().collect();
        if want == self.applied {
            return;
        }
        let mut s = s.lock();
        for k in self.applied.difference(&want) {
            s.calc.key(*k, false);
        }
        for k in want.difference(&self.applied) {
            s.calc.key(*k, true);
        }
        self.applied = want;
    }

    fn update_texture(&mut self, ctx: &egui::Context) {
        let Some(s) = self.session() else { return };
        let s = s.lock();
        if s.frame_seq == self.last_seq && self.lcd_tex.is_some() {
            return;
        }
        self.last_seq = s.frame_seq;
        // Contrast: TI-OS default is ~0x30; darker settings deepen "on" pixels and tint "off" ones.
        let c = (s.calc.hw.lcd.contrast as f32 / 63.0).clamp(0.0, 1.0);
        let on_strength = (0.35 + c * 0.9).min(1.0);
        let off_tint = ((c - 0.75) * 1.6).max(0.0);
        let mut img = ColorImage::new([LCD_WIDTH, LCD_HEIGHT], vec![Color32::BLACK; LCD_WIDTH * LCD_HEIGHT]);
        for (px, v) in img.pixels.iter_mut().zip(s.frame.iter()) {
            let a = (v * on_strength + off_tint).min(1.0);
            let ch = |i: usize| ((LCD_OFF[i] + (LCD_ON[i] - LCD_OFF[i]) * a) * 255.0) as u8;
            *px = Color32::from_rgb(ch(0), ch(1), ch(2));
        }
        drop(s);
        match &mut self.lcd_tex {
            Some(t) => t.set(img, TextureOptions::NEAREST),
            None => self.lcd_tex = Some(ctx.load_texture("lcd", img, TextureOptions::NEAREST)),
        }
    }

    fn keypad(&mut self, ui: &mut egui::Ui) {
        self.held_pad.clear();
        let w = (LCD_WIDTH as f32 * self.scale - 4.0 * 4.0) / 5.0;
        egui::Grid::new("keypad").spacing([4.0, 4.0]).show(ui, |ui| {
            for row in PAD {
                for cell in *row {
                    if let Some((label, key)) = cell {
                        let color = match key {
                            Key::Second => Color32::from_rgb(70, 110, 170),
                            Key::Alpha => Color32::from_rgb(70, 140, 90),
                            Key::Enter | Key::On => Color32::from_rgb(90, 90, 100),
                            _ => Color32::from_gray(45),
                        };
                        let b = egui::Button::new(RichText::new(*label).size(13.0)).fill(color).min_size(Vec2::new(w, 26.0));
                        let r = ui.add(b);
                        if r.is_pointer_button_down_on() {
                            self.held_pad.insert(*key);
                        }
                    } else {
                        ui.label("");
                    }
                }
                ui.end_row();
            }
        });
    }

    fn link_setup(&mut self, ui: &mut egui::Ui) {
        let Some(sess) = self.session() else { return };
        let status = sess.lock().net.as_ref().map(NetLink::status);
        if let Some(st) = status.as_ref().filter(|s| !s.down) {
            ui.label(&st.text);
            if let Some(s) = st.settings {
                ui.label(format!("Latency {} ms, jitter {} ms", s.latency_ms, s.jitter_ms));
            }
            if st.lost > 0 {
                ui.label(format!("{} bytes were not taken by this calculator in time", st.lost));
            }
            if ui.button("Disconnect").clicked() {
                sess.lock().set_net(None);
            }
            return;
        }
        if let Some(st) = &status {
            ui.colored_label(Color32::YELLOW, &st.text);
        }
        let l = &mut self.link;
        ui.horizontal(|ui| {
            ui.label("Address");
            ui.text_edit_singleline(&mut l.address);
        });
        ui.separator();
        ui.label("When listening:");
        ui.radio_value(&mut l.settings.mode, Mode::Bytes, "Bytes: fast, for TI-OS and most games");
        ui.radio_value(&mut l.settings.mode, Mode::Lines, "Lines: lockstep, slow, for any protocol");
        let min = if l.settings.mode == Mode::Lines { MIN_LINES_LATENCY_MS } else { 0.0 };
        let delay = |v, min, name| egui::Slider::new(v, min..=MAX_DELAY_MS).logarithmic(true).smallest_positive(0.1).text(name);
        ui.add(delay(&mut l.settings.latency_ms, min, "latency (ms)"));
        ui.add(delay(&mut l.settings.jitter_ms, 0.0, "jitter (ms)"));
        ui.separator();
        ui.horizontal(|ui| {
            let opened = if ui.button("Listen").on_hover_text("Use 0.0.0.0 as the address to accept other computers").clicked() {
                Some(NetLink::listen(l.address.trim(), l.settings))
            } else if ui.button("Connect").clicked() {
                Some(NetLink::connect(l.address.trim()))
            } else {
                None
            };
            match opened {
                Some(Ok(net)) => sess.lock().set_net(Some(net)),
                Some(Err(e)) => self.status = format!("{e:#}"),
                None => {}
            }
        });
    }

    fn link_log(&mut self, ui: &mut egui::Ui) {
        let Some(sess) = self.session() else { return };
        let mut s = sess.lock();
        let link = &mut s.calc.hw.link;
        let level = |pulled: u8, line: u8| if pulled & line != 0 { "low" } else { "high" };
        ui.monospace(format!(
            "we pull     tip {:4}  ring {:4}\nthey pull   tip {:4}  ring {:4}",
            level(link.pulled(), 1), level(link.pulled(), 2), level(link.theirs, 1), level(link.theirs, 2)
        ));
        let m = &mut link.monitor;
        ui.label(format!("{} line changes, {} bytes", m.total_lines, m.total_bytes));
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.link.view, LogView::Packets, "Packets");
            ui.selectable_value(&mut self.link.view, LogView::Bytes, "Bytes");
            ui.selectable_value(&mut self.link.view, LogView::Lines, "Lines");
            if ui.button("Clear").clicked() {
                m.clear();
            }
        });
        ui.separator();
        let lines = ops::link_log(m, match self.link.view {
            LogView::Packets => ops::LinkLog::Packets,
            LogView::Bytes => ops::LinkLog::Bytes,
            LogView::Lines => ops::LinkLog::Lines,
        }, 500);
        drop(s);
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both().auto_shrink([false, false]).stick_to_bottom(true).show_rows(ui, height, lines.len(), |ui, rows| {
            for line in &lines[rows] {
                ui.add(egui::Label::new(RichText::new(line).monospace()).wrap_mode(egui::TextWrapMode::Extend));
            }
        });
    }

    fn debugger(&mut self, ui: &mut egui::Ui) {
        let Some(sess) = self.session() else { return };
        let mut s = sess.lock();
        ui.horizontal(|ui| {
            if ui.button(if s.running { "⏸ Pause" } else { "▶ Run" }).clicked() {
                s.running = !s.running;
                s.stop = None;
            }
            ui.add_enabled_ui(!s.running, |ui| {
                if ui.button("Step").clicked() {
                    s.calc.step();
                    s.refresh_frame();
                }
                if ui.button("Step over").clicked() {
                    let pc = s.calc.cpu.pc;
                    let len = s.calc.disassemble(pc).len as u16;
                    let text = s.calc.disassemble(pc).text;
                    if text.starts_with("call") || text.starts_with("rst") || text.ends_with("ir") || text.ends_with("dr") {
                        let target = pc.wrapping_add(len);
                        let inserted = s.calc.breakpoints.insert(target);
                        s.calc.run_ms(5000);
                        if inserted {
                            s.calc.breakpoints.remove(&target);
                        }
                    } else {
                        s.calc.step();
                    }
                    s.refresh_frame();
                }
            });
        });
        if let Some(stop) = &s.stop {
            ui.colored_label(Color32::YELLOW, format!("Stopped: {stop:?}"));
        }
        let c = &s.calc;
        let z = &c.cpu;
        ui.separator();
        ui.monospace(format!(
            "AF {:04X}  BC {:04X}  DE {:04X}  HL {:04X}\nAF'{:04X}  BC'{:04X}  DE'{:04X}  HL'{:04X}\nIX {:04X}  IY {:04X}  SP {:04X}  PC {:04X}\nI {:02X}  R {:02X}  IM {}  IFF1 {}  {}",
            z.af(), z.bc(), z.de(), z.hl(), z.af_, z.bc_, z.de_, z.hl_, z.ix, z.iy, z.sp, z.pc, z.i, z.r, z.im,
            z.iff1 as u8, if z.halted { "HALT" } else { "" }
        ));
        let f = z.f;
        let flag = |b: u8, n: &str| if f & b != 0 { n.to_string() } else { "-".repeat(n.len()) };
        ui.monospace(format!(
            "Flags {} {} {} {} {} {}",
            flag(0x80, "S"), flag(0x40, "Z"), flag(0x10, "H"), flag(0x04, "P"), flag(0x02, "N"), flag(0x01, "C")
        ));
        ui.separator();
        let slots = c.hw.mem.slots();
        ui.monospace(format!(
            "0000 {}  4000 {}\n8000 {}  C000 {}\nmode {}  flash {}  {:.0} MHz",
            slots[0], slots[1], slots[2], slots[3], c.hw.mem.map_mode,
            if c.hw.mem.flash_unlocked { "unlocked" } else { "locked" },
            c.hw.cpu_hz() as f64 / 1e6
        ));
        ui.monospace(format!("int mask {:02X}  status {:02X}  t={:.2}s", c.hw.int_mask, c.hw.int_status, c.seconds()));
        ui.separator();
        let mut addr = z.pc;
        for _ in 0..16 {
            let ins = c.disassemble(addr);
            let page = c.hw.mem.resolve(addr).0;
            let marker = if addr == z.pc { "▶" } else if c.breakpoints.contains(&addr) { "●" } else { " " };
            ui.monospace(format!("{marker}{page} {:04X}  {}", addr, ins.text));
            addr = addr.wrapping_add(ins.len as u16);
        }
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle_input(&ctx);

        egui::Panel::top("menu").show(ui, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui.button("Save state (F6)").clicked() {
                        self.save_state();
                    }
                    if ui.button("Load state (F7)").clicked() {
                        self.load_state();
                    }
                    ui.separator();
                    if ui.button("Quit").clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                });
                ui.menu_button("Emulation", |ui| {
                    if let Some(s) = self.session() {
                        let mut s = s.lock();
                        let label = if s.running { "Pause (F8)" } else { "Resume (F8)" };
                        if ui.button(label).clicked() {
                            s.running = !s.running;
                            s.stop = None;
                        }
                        if ui.button("Reset").clicked() {
                            s.calc.reset();
                        }
                        ui.separator();
                        for (name, sp) in [("1×", 1.0), ("2×", 2.0), ("4×", 4.0), ("Unthrottled", 0.0)] {
                            if ui.radio(s.speed == sp, name).clicked() {
                                s.speed = sp;
                            }
                        }
                    } else {
                        ui.label("No ROM loaded");
                    }
                });
                ui.menu_button("Link", |ui| {
                    ui.checkbox(&mut self.link.show_setup, "Connect over the network…");
                    ui.checkbox(&mut self.link.show_log, "Inspector");
                });
                ui.menu_button("View", |ui| {
                    ui.checkbox(&mut self.show_keypad, "Keypad");
                    ui.checkbox(&mut self.show_debugger, "Debugger");
                    ui.add(egui::Slider::new(&mut self.scale, 2.0..=8.0).text("LCD scale").step_by(1.0));
                });
            });
        });

        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(s) = self.session() {
                    let s = s.lock();
                    ui.label(format!(
                        "{}  |  {:.0}%{}",
                        s.calc.model(),
                        s.measured_speed * 100.0,
                        if s.running { "" } else { "  (paused)" }
                    ));
                    if let Some(net) = &s.net {
                        ui.label(format!("|  {}", net.status().text));
                    }
                }
                ui.label(&self.status);
            });
        });

        if self.show_debugger && self.session().is_some() {
            egui::Panel::right("debugger").default_size(330.0).show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| self.debugger(ui));
            });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            if self.session().is_none() {
                ui.centered_and_justified(|ui| {
                    ui.heading("Drop a TI-83+/84+ ROM image here\n(or pass its path on the command line)");
                });
                return;
            }
            self.update_texture(&ctx);
            ui.vertical_centered(|ui| {
                if let Some(t) = &self.lcd_tex {
                    let size = Vec2::new(LCD_WIDTH as f32, LCD_HEIGHT as f32) * self.scale;
                    ui.add(egui::Image::new(t).fit_to_exact_size(size));
                }
                if self.show_keypad {
                    ui.add_space(8.0);
                    self.keypad(ui);
                }
            });
        });

        if self.session().is_some() {
            let mut open = self.link.show_setup;
            egui::Window::new("Link").open(&mut open).resizable(false).show(&ctx, |ui| self.link_setup(ui));
            self.link.show_setup = open;
            let mut open = self.link.show_log;
            egui::Window::new("Link inspector").open(&mut open).default_size([400.0, 300.0]).show(&ctx, |ui| self.link_log(ui));
            self.link.show_log = open;
        }

        self.apply_keys();
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

pub fn run(slot: Slot) -> anyhow::Result<()> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("zTI")
            .with_inner_size([440.0, 720.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };
    eframe::run_native("zTI", options, Box::new(move |cc| Ok(Box::new(App::new(cc, slot)))))
        .map_err(|e| anyhow::anyhow!("{e}"))
}

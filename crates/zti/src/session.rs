//! A running emulator shared between frontends (GUI, MCP server, scripts).
//!
//! The emulation thread owns timing; frontends lock [`Shared`] briefly to read the
//! screen, press keys, or inspect/modify state.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use zti_core::lcd::{LCD_HEIGHT, LCD_WIDTH};
use zti_core::{Calc, Key, StopReason, MASTER_HZ};

/// LCD samples per 60 Hz frame; averaging them reproduces flicker-based grayscale.
const SUBFRAMES: u64 = 4;

/// How long a scripted key tap is held down, then how long to wait before the next one.
const TAP_HOLD: u64 = MASTER_HZ / 1000 * 60;
const TAP_GAP: u64 = MASTER_HZ / 1000 * 60;

pub struct Shared {
    pub calc: Calc,
    pub running: bool,
    /// Emulation speed multiplier (1.0 = real time).
    pub speed: f64,
    /// Averaged LCD intensity per pixel, 0.0 (off) ..= 1.0 (on), row-major 96x64.
    pub frame: Vec<f32>,
    /// Incremented whenever `frame` is updated.
    pub frame_seq: u64,
    /// Why emulation last stopped on its own (breakpoint / watchpoint).
    pub stop: Option<StopReason>,
    pub rom_path: Option<PathBuf>,
    /// Pending scripted key taps.
    pub taps: VecDeque<Key>,
    tap_down: Option<(Key, u64)>,
    tap_ready_at: u64,
    /// Measured emulation speed relative to real time.
    pub measured_speed: f64,
}

impl Shared {
    fn new(calc: Calc, rom_path: Option<PathBuf>) -> Self {
        Self {
            calc,
            running: true,
            speed: 1.0,
            frame: vec![0.0; LCD_WIDTH * LCD_HEIGHT],
            frame_seq: 0,
            stop: None,
            rom_path,
            taps: VecDeque::new(),
            tap_down: None,
            tap_ready_at: 0,
            measured_speed: 0.0,
        }
    }

    /// Queue key taps (press + release) to be played back in emulated time.
    pub fn tap(&mut self, keys: impl IntoIterator<Item = Key>) {
        self.taps.extend(keys);
    }

    fn service_taps(&mut self) {
        let now = self.calc.hw.time;
        if let Some((k, until)) = self.tap_down {
            if now >= until {
                self.calc.key(k, false);
                self.tap_down = None;
                self.tap_ready_at = now + TAP_GAP;
            }
        } else if now >= self.tap_ready_at {
            if let Some(k) = self.taps.pop_front() {
                self.calc.key(k, true);
                self.tap_down = Some((k, now + TAP_HOLD));
            }
        }
    }

    /// Run one 60 Hz frame of emulated time (scaled by nothing; callers control speed).
    /// Returns false if emulation stopped on a breakpoint/watchpoint.
    pub fn run_frame(&mut self) -> bool {
        let mut acc = vec![0u16; LCD_WIDTH * LCD_HEIGHT];
        let chunk = MASTER_HZ / 60 / SUBFRAMES;
        for _ in 0..SUBFRAMES {
            self.service_taps();
            let r = self.calc.run_ticks(chunk);
            let f = self.calc.hw.lcd.frame();
            for (a, p) in acc.iter_mut().zip(f) {
                *a += p as u16;
            }
            if r != StopReason::Completed {
                self.stop = Some(r);
                self.running = false;
                self.publish(&acc, 1);
                return false;
            }
        }
        self.publish(&acc, SUBFRAMES as u16);
        true
    }

    fn publish(&mut self, acc: &[u16], n: u16) {
        for (o, a) in self.frame.iter_mut().zip(acc) {
            *o = *a as f32 / n as f32;
        }
        self.frame_seq += 1;
    }

    /// Re-render `frame` from the current LCD contents (e.g. while paused).
    pub fn refresh_frame(&mut self) {
        let f = self.calc.hw.lcd.frame();
        let acc: Vec<u16> = f.into_iter().map(u16::from).collect();
        self.publish(&acc, 1);
    }

    pub fn save_state(&self) -> Result<Vec<u8>> {
        Ok(postcard::to_stdvec(&self.calc)?)
    }

    pub fn load_state(&mut self, data: &[u8]) -> Result<()> {
        let calc: Calc = postcard::from_bytes(data).context("not a valid zTI savestate")?;
        if !calc.is_consistent() {
            bail!("the savestate is damaged");
        }
        // The state may be of another model (or ROM), so this replaces the whole machine.
        self.replace_calc(calc);
        Ok(())
    }

    /// Swap in another machine (a loaded state), keeping the debugger's breakpoints.
    pub fn replace_calc(&mut self, calc: Calc) {
        let old = std::mem::replace(&mut self.calc, calc);
        self.calc.breakpoints = old.breakpoints;
        self.calc.hw.io_watch = old.hw.io_watch;
        self.calc.hw.mem_watch = old.hw.mem_watch;
        self.time_changed();
    }

    /// Call after the machine was changed from outside `run_frame`.
    pub fn time_changed(&mut self) {
        // Emulated time may have jumped in either direction.
        self.tap_ready_at = self.tap_ready_at.min(self.calc.hw.time);
        if let Some((_, until)) = &mut self.tap_down {
            *until = (*until).min(self.calc.hw.time + TAP_HOLD);
        }
        self.refresh_frame();
    }
}

/// Where frontends find the current session. Loading another ROM replaces it for everyone.
#[derive(Clone)]
pub struct Slot {
    current: Arc<Mutex<Option<Arc<Session>>>>,
    /// Whether new sessions run by themselves, or only advance when driven by a frontend.
    run: bool,
}

impl Slot {
    pub fn new(run: bool) -> Self {
        Self { current: Arc::new(Mutex::new(None)), run }
    }

    pub fn get(&self) -> Option<Arc<Session>> {
        self.current.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn open(&self, calc: Calc, rom_path: Option<PathBuf>) -> Arc<Session> {
        let s = Arc::new(Session::new(calc, rom_path, self.run));
        *self.current.lock().unwrap_or_else(|e| e.into_inner()) = Some(s.clone());
        s
    }
}

pub struct Session {
    pub shared: Arc<Mutex<Shared>>,
    quit: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Session {
    pub fn new(calc: Calc, rom_path: Option<PathBuf>, running: bool) -> Self {
        let shared = Arc::new(Mutex::new(Shared { running, ..Shared::new(calc, rom_path) }));
        let quit = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = {
            let shared = shared.clone();
            let quit = quit.clone();
            std::thread::Builder::new()
                .name("zti-emu".into())
                .spawn(move || emu_thread(shared, quit))
                .expect("spawn emulation thread")
        };
        Self { shared, quit, thread: Some(thread) }
    }

    pub fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.quit.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn emu_thread(shared: Arc<Mutex<Shared>>, quit: Arc<std::sync::atomic::AtomicBool>) {
    let frame_time = Duration::from_secs_f64(1.0 / 60.0);
    let mut next = Instant::now();
    // emulated frames owed (fractional, for non-integer speeds)
    let mut owed = 0.0f64;
    let mut window_start = Instant::now();
    let mut window_frames = 0u32;
    while !quit.load(std::sync::atomic::Ordering::Relaxed) {
        {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            if s.running {
                if s.speed <= 0.0 {
                    // unthrottled: run as many frames as fit in one wall frame
                    let start = Instant::now();
                    while s.running && start.elapsed() < frame_time {
                        s.run_frame();
                        window_frames += 1;
                    }
                } else {
                    owed += s.speed;
                    // never try to catch up more than a few frames at once
                    owed = owed.min(8.0);
                    while owed >= 1.0 && s.running {
                        s.run_frame();
                        window_frames += 1;
                        owed -= 1.0;
                    }
                }
            } else {
                owed = 0.0;
            }
            let el = window_start.elapsed().as_secs_f64();
            if el >= 0.5 {
                s.measured_speed = window_frames as f64 / 60.0 / el;
                window_start = Instant::now();
                window_frames = 0;
            }
        }
        next += frame_time;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
}

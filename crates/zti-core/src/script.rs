//! Driving a calculator from scripts: booting, key presses, waiting for it to finish, and
//! running home-screen commands.
//!
//! Everything here runs in emulated time, so a script's outcome depends only on the starting
//! state. Breakpoints and watchpoints are honoured: helpers interrupted by one return
//! [`ScriptError::Stopped`].

use crate::screen::ScreenText;
use crate::vars::transfer;
use crate::vars::vat::{self, addr, ram_byte, ram_word, ram_write};
use crate::vars::{VarEntry, VarType};
use crate::{Calc, Key, StopReason, MASTER_HZ};

/// How long a scripted key is held down.
pub const KEY_HOLD_MS: u64 = 80;
/// Pause after releasing a key; long enough for TI-OS to see it released (about 70 ms).
pub const KEY_GAP_MS: u64 = 120;

/// `cxCurApp` while the home screen is the active context.
const CX_HOME: u8 = 0x40;
const CX_CUR_APP: u16 = 0x859A;
/// VAT name of the Ans variable.
const ANS: &[u8] = &[0x72];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScriptError {
    /// Emulation stopped at a breakpoint or watchpoint.
    Stopped(StopReason),
    /// The calculator is running something and not waiting for input.
    Busy,
    /// The home screen could not be reached.
    NoHomeScreen,
    /// The command cannot be put on the entry line.
    BadCommand(&'static str),
    /// The calculator did not boot to a usable state.
    BootFailed(String),
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScriptError::Stopped(r) => write!(f, "emulation stopped: {r:?}"),
            ScriptError::Busy => f.write_str("the calculator is busy (running, not waiting for input)"),
            ScriptError::NoHomeScreen => {
                f.write_str("could not get to the home screen (a program or application may be active)")
            }
            ScriptError::BadCommand(why) => write!(f, "cannot enter this command: {why}"),
            ScriptError::BootFailed(why) => write!(f, "the calculator did not boot: {why}"),
        }
    }
}
impl std::error::Error for ScriptError {}

fn run(calc: &mut Calc, ms: u64) -> Result<(), ScriptError> {
    match calc.run_ms(ms) {
        StopReason::Completed => Ok(()),
        r => Err(ScriptError::Stopped(r)),
    }
}

/// Run until the calculator is waiting for input (or is off), for at most `max_ms`.
/// Returns whether it became idle. A program polling `getKey` never does.
pub fn settle(calc: &mut Calc, max_ms: u64) -> Result<bool, ScriptError> {
    const WINDOW: u64 = 60;
    let deadline = calc.hw.time + max_ms * (MASTER_HZ / 1000);
    while calc.hw.time < deadline {
        // A waiting calculator still takes short timer interrupts, so look for a window that
        // is almost entirely spent halted rather than for an unbroken one.
        let mut halted = 0;
        for _ in 0..WINDOW {
            run(calc, 1)?;
            halted += transfer::is_idle(calc) as u64;
        }
        if halted * 10 >= WINDOW * 9 {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the calculator is waiting for input. Looks ahead on a copy; `calc` is unchanged.
pub fn is_waiting(calc: &Calc) -> bool {
    let mut probe = calc.clone();
    probe.breakpoints.clear();
    probe.hw.io_watch.clear();
    probe.hw.mem_watch.clear();
    settle(&mut probe, 120).unwrap_or(false)
}

/// Press and release one key.
pub fn tap(calc: &mut Calc, key: Key) -> Result<(), ScriptError> {
    tap_timed(calc, key, KEY_HOLD_MS, KEY_GAP_MS)
}

pub fn tap_timed(calc: &mut Calc, key: Key, hold_ms: u64, gap_ms: u64) -> Result<(), ScriptError> {
    calc.key(key, true);
    let held = run(calc, hold_ms);
    // Release even if a breakpoint interrupted the hold, so the key is not left stuck.
    calc.key(key, false);
    held?;
    run(calc, gap_ms)
}

/// Switch on and wait for the home screen. Meant for a freshly reset calculator; one that is
/// already on just gets a CLEAR.
pub fn boot(calc: &mut Calc) -> Result<(), ScriptError> {
    if !calc.hw.lcd.on {
        run(calc, 1500)?;
        if !calc.hw.lcd.on {
            tap(calc, Key::On)?;
            run(calc, 500)?;
        }
    }
    if !settle(calc, 15_000)? {
        return Err(ScriptError::BootFailed("the OS never started waiting for input".into()));
    }
    if !calc.hw.lcd.on {
        return Err(ScriptError::BootFailed("the display stayed off".into()));
    }
    // Dismisses a "RAM cleared" message.
    tap(calc, Key::Clear)?;
    settle(calc, 2000)?;
    vat::list(calc).map_err(|e| ScriptError::BootFailed(e.to_string()))?;
    Ok(())
}

/// True when the calculator is showing the home screen with an entry line open.
pub fn at_home(calc: &Calc) -> bool {
    calc.hw.lcd.on && ram_byte(calc, CX_CUR_APP) == CX_HOME && vat::is_editing(calc)
}

/// Get to the home screen (as a user would, with 2ND+QUIT) and empty the entry line.
/// With `clear`, the screen contents are cleared too.
///
/// This never interrupts a running program: a paused program, or an application that ignores
/// QUIT, gives `NoHomeScreen`.
pub fn go_home(calc: &mut Calc, clear: bool) -> Result<(), ScriptError> {
    if !calc.hw.lcd.on {
        tap(calc, Key::On)?;
        run(calc, 300)?;
    }
    if !settle(calc, 1000)? {
        return Err(ScriptError::Busy);
    }
    for _ in 0..3 {
        // Quit even from the home screen: it closes any menu open on top of it.
        tap(calc, Key::Second)?;
        tap(calc, Key::Mode)?;
        settle(calc, 1000)?;
        if at_home(calc) {
            let empty = |c: &Calc| {
                ram_word(c, addr::EDIT_TOP) == ram_word(c, addr::EDIT_CURSOR)
                    && ram_word(c, addr::EDIT_TAIL) == ram_word(c, addr::EDIT_BTM)
            };
            // The first CLEAR empties the entry line, the second clears the screen.
            for _ in 0..2 {
                if clear || !empty(calc) {
                    tap(calc, Key::Clear)?;
                    settle(calc, 1000)?;
                }
            }
            return if empty(calc) { Ok(()) } else { Err(ScriptError::NoHomeScreen) };
        }
    }
    Err(ScriptError::NoHomeScreen)
}

/// Enter a command (token bytes) on the home screen and press ENTER. Returns as soon as ENTER
/// has been released; use [`settle`] to wait for the command to finish.
///
/// The tokens are placed directly in the OS's entry-line buffer, so anything that can be
/// tokenized can be run, but most OS versions do not echo the command on the screen.
pub fn enter_command(calc: &mut Calc, command: &[u8], clear: bool) -> Result<(), ScriptError> {
    if command.is_empty() {
        return Err(ScriptError::BadCommand("it is empty"));
    }
    if command.contains(&0x3F) {
        return Err(ScriptError::BadCommand("it contains a line break (separate statements with ':')"));
    }
    go_home(calc, clear)?;
    let cursor = ram_word(calc, addr::EDIT_CURSOR);
    let end = cursor as usize + command.len();
    if end + 16 > ram_word(calc, addr::EDIT_TAIL) as usize {
        return Err(ScriptError::BadCommand("it does not fit in free RAM"));
    }
    for (i, &b) in command.iter().enumerate() {
        ram_write(calc, cursor + i as u16, b);
    }
    for (i, b) in (end as u16).to_le_bytes().into_iter().enumerate() {
        ram_write(calc, addr::EDIT_CURSOR + i as u16, b);
    }
    tap(calc, Key::Enter)
}

/// Outcome of a home-screen command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandResult {
    /// The calculator is waiting for input again (the command finished, paused, or prompts).
    pub idle: bool,
    /// Name of the TI-OS error the command raised, e.g. `SYNTAX`.
    pub error: Option<String>,
    /// The value of Ans after the command. Unchanged by commands that do not set it.
    pub ans: Option<VarEntry>,
    pub elapsed_ms: u64,
}

/// Run a home-screen command and wait up to `max_ms` for it to finish.
pub fn run_command(calc: &mut Calc, command: &[u8], clear: bool, max_ms: u64) -> Result<CommandResult, ScriptError> {
    enter_command(calc, command, clear)?;
    let start = calc.hw.time;
    let idle = settle(calc, max_ms)?;
    Ok(CommandResult {
        idle,
        error: os_error(calc),
        ans: ans(calc),
        elapsed_ms: (calc.hw.time - start) / (MASTER_HZ / 1000),
    })
}

/// The TI-OS error screen currently showing, if any.
pub fn os_error(calc: &Calc) -> Option<String> {
    Some(ScreenText::read(calc)?.os_error()?.to_string())
}

/// The current value of Ans.
pub fn ans(calc: &Calc) -> Option<VarEntry> {
    let e = vat::list(calc).ok()?.into_iter().find(|e| e.name == ANS)?;
    vat::read(calc, &e).ok()
}

/// The home-screen command that runs a program, using `Asm(` for compiled assembly.
pub fn program_command(calc: &Calc, name: &[u8]) -> Option<Vec<u8>> {
    let e = vat::list(calc)
        .ok()?
        .into_iter()
        .find(|e| matches!(e.var_type, VarType::PROGRAM | VarType::PROT_PROGRAM) && e.name == name)?;
    let asm = vat::read(calc, &e).ok()?.data.get(2..4) == Some(&[0xBB, 0x6D]);
    let mut cmd = if asm { vec![0xBB, 0x6A] } else { vec![] };
    cmd.push(0x5F);
    cmd.extend_from_slice(name);
    Some(cmd)
}

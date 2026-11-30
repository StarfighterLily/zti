//! Putting variables and applications into a running calculator.
//!
//! Variables are created by TI-OS itself: zTI writes a tiny stub into scratch RAM that installs
//! an OS error handler and makes one system call (`bcall`), runs the emulator until the stub
//! finishes, then restores the scratch RAM and the interrupted CPU state. Using the OS's own routines keeps the VAT,
//! memory pointers and archive consistent on every OS version. If any step fails (an OS error
//! such as ERR:MEMORY, a timeout, a prompt the OS waits on), the whole calculator is rolled back
//! to its state before the operation.
//!
//! Applications are written straight into the flash app area, where TI-OS finds them by
//! scanning page headers.
//!
//! While the calculator sits on the home screen, TI-OS keeps an edit session open with all free
//! RAM inserted into it (see `vat::is_editing`), so `with_os` first puts that session away — by
//! pressing a menu key, exactly as the OS does for itself when an application starts — and
//! afterwards quits back to the home screen. Callers therefore always observe the calculator
//! parked at the home screen, with or without an edit session running.

use std::collections::BTreeSet;

use super::file::{flash_type, FlashSection};
use super::vat::{self, addr, ram_write};
use super::{VarEntry, VarType};
use crate::model::Model;
use crate::z80::Z80;
use crate::{Calc, Key, MASTER_HZ};

/// System call addresses (stable across TI-83+/84+ OS versions).
pub mod bcall {
    pub const CHK_FIND_SYM: u16 = 0x42F1;
    pub const DEL_VAR_ARC: u16 = 0x4FC6;
    pub const ARC_UNARC: u16 = 0x4FD8;
    pub const CREATE_REAL: u16 = 0x430F;
    pub const CREATE_CPLX: u16 = 0x430C;
    pub const CREATE_RLIST: u16 = 0x4315;
    pub const CREATE_CLIST: u16 = 0x431B;
    pub const CREATE_RMAT: u16 = 0x4321;
    pub const CREATE_STRNG: u16 = 0x4327;
    pub const CREATE_EQU: u16 = 0x4330;
    pub const CREATE_PICT: u16 = 0x4333;
    pub const CREATE_PROG: u16 = 0x4339;
    pub const CREATE_PROT_PROG: u16 = 0x4E6D;
    pub const CREATE_APPVAR: u16 = 0x4E6A;
    pub const FIND_APP: u16 = 0x4C4E;
}

const APP_PUSH_ERRORH: u16 = 0x0059;
const APP_POP_ERRORH: u16 = 0x005C;

/// Picture variables created by TI-OS hold 63 rows of 12 bytes.
const PICT_BYTES: usize = 756;

/// Register values passed to / returned from a system call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Regs {
    pub af: u16,
    pub bc: u16,
    pub de: u16,
    pub hl: u16,
}

impl Regs {
    pub fn carry(&self) -> bool {
        self.af & 1 != 0
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TransferError {
    /// The OS is not running or its RAM is not initialised.
    NotReady(String),
    /// The calculator did not reach an idle state (e.g. a program is running).
    Busy,
    /// The variable already exists and replacing was not allowed.
    Exists(String),
    NotFound(String),
    /// TI-OS raised an error (code without the "edit" bit).
    Os(u8),
    /// The system call did not finish in time (the OS may be waiting for a key press).
    Timeout,
    Unsupported(VarType),
    BadData(String),
    /// No room in the flash app area.
    NoAppSpace,
}

/// Name of a TI-OS error code (as shown in `ERR:` screens).
pub fn os_error_name(code: u8) -> &'static str {
    match code & 0x7F {
        1 => "OVERFLOW",
        2 => "DIVIDE BY 0",
        3 => "SINGULAR MAT",
        4 => "DOMAIN",
        5 => "INCREMENT",
        6 => "BREAK",
        7 => "NONREAL ANS",
        8 => "SYNTAX",
        9 => "DATA TYPE",
        10 => "ARGUMENT",
        11 => "DIM MISMATCH",
        12 => "INVALID DIM",
        13 => "UNDEFINED",
        14 => "MEMORY",
        15 => "INVALID",
        16 => "ILLEGAL NEST",
        17 => "BOUND",
        18 => "WINDOW RANGE",
        19 => "ZOOM",
        20 => "LABEL",
        21 => "STAT",
        22 => "SOLVER",
        23 => "SINGULARITY",
        24 => "NO SIGN CHNG",
        25 => "ITERATIONS",
        26 => "BAD GUESS",
        27 => "STAT PLOT",
        28 => "TOL NOT MET",
        29 => "RESERVED",
        30 => "MODE",
        31..=35 => "LINK",
        36 => "UNKNOWN",
        38 => "ID NOT FOUND",
        40 => "VALIDATION",
        41 => "LENGTH",
        42 => "APPLICATION",
        44 => "ACKNOWLEDGEMENT",
        45 => "EXPIRED APP",
        46 => "BAD ADDRESS",
        47 => "ARCHIVED",
        48 => "VERSION",
        49 => "ARCHIVE FULL",
        50 => "VARIABLE",
        51 => "DUPLICATE",
        _ => "?",
    }
}

impl std::fmt::Display for TransferError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TransferError::NotReady(why) => write!(f, "calculator not ready: {why}"),
            TransferError::Busy => f.write_str("calculator is busy (not waiting for input); try again from the home screen"),
            TransferError::Exists(n) => write!(f, "{n} already exists"),
            TransferError::NotFound(n) => write!(f, "{n} not found"),
            TransferError::Os(c) => write!(f, "TI-OS error: ERR:{} ({c})", os_error_name(*c)),
            TransferError::Timeout => f.write_str("TI-OS did not finish the operation (it may be showing a prompt)"),
            TransferError::Unsupported(t) => write!(f, "sending {t} variables is not supported"),
            TransferError::BadData(why) => write!(f, "invalid variable data: {why}"),
            TransferError::NoAppSpace => f.write_str("not enough free flash pages for the application"),
        }
    }
}
impl std::error::Error for TransferError {}

#[derive(Clone, Debug)]
pub struct SendOptions {
    /// Archive the variable after sending. `None` follows the file's archive flag.
    pub archive: Option<bool>,
    /// Replace an existing variable of the same name (otherwise fail with `Exists`).
    pub replace: bool,
    /// How long (emulated ms) to wait for the calculator to become idle first.
    pub wait_idle_ms: u64,
}

impl Default for SendOptions {
    fn default() -> Self {
        Self { archive: None, replace: true, wait_idle_ms: 2000 }
    }
}

/// True when the CPU is halted with interrupts enabled — TI-OS waiting for a key or powered off.
pub fn is_idle(calc: &Calc) -> bool {
    calc.cpu.halted && calc.cpu.iff1
}

fn wait_idle(calc: &mut Calc, ms: u64) -> Result<(), TransferError> {
    let deadline = calc.hw.time + ms * (MASTER_HZ / 1000);
    while !is_idle(calc) {
        if calc.hw.time >= deadline {
            return Err(TransferError::Busy);
        }
        calc.run_ticks(MASTER_HZ / 1000);
    }
    Ok(())
}

/// Run the calculator (1 ms ticks) until the edit-session state matches `want` and the
/// machine is idle again. `Timeout` if it never gets there.
fn wait_edit(calc: &mut Calc, want: bool, ms: u64) -> Result<(), TransferError> {
    let deadline = calc.hw.time + ms * (MASTER_HZ / 1000);
    while vat::is_editing(calc) != want || !is_idle(calc) {
        if calc.hw.time >= deadline {
            return Err(TransferError::Timeout);
        }
        calc.run_ticks(MASTER_HZ / 1000);
    }
    Ok(())
}

/// Run until the OS's keyboard scanner has seen all keys released (best effort, up to `ms`).
///
/// TI-OS only reports a key when it differs from the last *debounced* one (`kbdLGSC`), which
/// clears roughly 70 ms after release. Pressing the same key again before that — e.g. MODE
/// right after a 2ND+MODE QUIT — is taken as the old key still being held and is ignored.
fn wait_keys_released(calc: &mut Calc, ms: u64) {
    let deadline = calc.hw.time + ms * (MASTER_HZ / 1000);
    while (vat::ram_byte(calc, addr::KBD_LGSC) != 0 || vat::ram_byte(calc, addr::KBD_PSC) != 0)
        && calc.hw.time < deadline
    {
        calc.run_ticks(MASTER_HZ / 1000);
    }
}

fn press(calc: &mut Calc, k: Key) {
    wait_keys_released(calc, 500);
    calc.key(k, true);
    calc.run_ms(80);
    calc.key(k, false);
    calc.run_ms(80);
}

/// Put an open home-screen edit session away by starting an ordinary menu, the way the
/// OS itself starts applications: the context switch calls the current context's
/// put-away hook, which closes the edit buffer and restores the real free RAM.
fn close_edit_session(calc: &mut Calc) -> Result<(), TransferError> {
    press(calc, Key::Mode);
    wait_edit(calc, false, 2000)
}

/// Return to the home screen, letting the OS re-open its edit session there.
fn reopen_edit_session(calc: &mut Calc) -> Result<(), TransferError> {
    press(calc, Key::Second);
    press(calc, Key::Mode); // 2ND+MODE = QUIT, back to the home screen
    wait_edit(calc, true, 2000)?;
    // Leave the keyboard scanner settled, so the caller's (or the next transfer's) first
    // key press is not swallowed as a repeat of MODE.
    wait_keys_released(calc, 500);
    wait_idle(calc, 500)
}

/// Run `f` with OS calls available. On error the calculator is restored to its prior state;
/// on success the machine is always left parked at the home screen (edit session re-opened
/// if `f` closed one), with only the CPU registers rolled back to the interrupted state.
fn with_os<T>(
    calc: &mut Calc,
    wait_ms: u64,
    f: impl FnOnce(&mut Calc, &Z80) -> Result<T, TransferError>,
) -> Result<T, TransferError> {
    wait_idle(calc, wait_ms)?;
    vat::list(calc).map_err(|e| TransferError::NotReady(e.to_string()))?;
    let snapshot = calc.clone();
    // Taken for the whole operation: the key presses around `f` must not be cut short either.
    let breakpoints = std::mem::take(&mut calc.breakpoints);
    let io_watch = std::mem::take(&mut calc.hw.io_watch);
    let mem_watch = std::mem::take(&mut calc.hw.mem_watch);
    let r = with_os_unwatched(calc, f);
    match &r {
        Ok(_) => {
            calc.breakpoints = breakpoints;
            calc.hw.io_watch = io_watch;
            calc.hw.mem_watch = mem_watch;
        }
        Err(_) => *calc = snapshot,
    }
    r
}

fn with_os_unwatched<T>(
    calc: &mut Calc,
    f: impl FnOnce(&mut Calc, &Z80) -> Result<T, TransferError>,
) -> Result<T, TransferError> {
    let mut was_editing = false;
    if vat::is_editing(calc) {
        close_edit_session(calc).map_err(|_| TransferError::NotReady("cannot put the edit session away".into()))?;
        was_editing = true;
        wait_idle(calc, 500)?;
    }
    let base = calc.cpu.clone();
    let out = f(calc, &base)?;
    let cycles = calc.cpu.cycles;
    calc.cpu = base;
    calc.cpu.cycles = cycles;
    if was_editing {
        // Best effort: the operation itself already succeeded.
        let _ = reopen_edit_session(calc);
    }
    Ok(out)
}

/// Where the bcall stub runs: `statVars`, which only statistics commands use. (Free user RAM
/// will not do: there may be none left once a large variable has been created.)
const STUB: u16 = 0x8A3A;
const STUB_LEN: u16 = 44;

/// Make one system call from a stub in scratch RAM, starting from the CPU state `base`.
fn run_bcall(calc: &mut Calc, base: &Z80, id: u16, input: Regs, budget_ms: u64) -> Result<Regs, TransferError> {
    let saved: Vec<u8> = (0..STUB_LEN).map(|i| vat::ram_byte(calc, STUB + i)).collect();
    let r = run_stub(calc, base, id, input, budget_ms);
    for (i, &b) in saved.iter().enumerate() {
        ram_write(calc, STUB + i as u16, b);
    }
    r
}

/// The stub must hand the bcall its input registers intact. `APP_PUSH_ERRORH` (and the
/// `rst 28h` bcall trampoline) clobber several of them, so the stub saves `HL`, `BC` and `DE`
/// to a scratch word each and restores them before the actual `bcall`. (`A` is preserved by
/// `APP_PUSH_ERRORH` itself; the flags register is irrelevant on input.) `HL`/`BC`/`DE` carry
/// the arguments for the routines that take them — most importantly `_DelVarArc`, which reads
/// the variable's archive page from `B` (0 = RAM).
fn run_stub(calc: &mut Calc, base: &Z80, id: u16, input: Regs, budget_ms: u64) -> Result<Regs, TransferError> {
    let at = STUB;
    if calc.hw.mem.resolve(at).0 != crate::memory::Page::Ram(1) {
        return Err(TransferError::NotReady("unexpected memory mapping".into()));
    }
    // Byte offsets of the control points / scratch words in the stub below.
    let after = at + 31; // `call APP_POP_ERRORH` right after the bcall returns
    let done = at + 34; // success spin loop
    let err = at + 36; // OS error handler lands here
    let save_hl = at + 38;
    let save_bc = at + 40;
    let save_de = at + 42;
    let [hl_l, hl_h] = save_hl.to_le_bytes();
    let [bc_l, bc_h] = save_bc.to_le_bytes();
    let [de_l, de_h] = save_de.to_le_bytes();
    let [el, eh] = err.to_le_bytes();
    let [il, ih] = id.to_le_bytes();
    let [pl, ph] = APP_PUSH_ERRORH.to_le_bytes();
    let [ql, qh] = APP_POP_ERRORH.to_le_bytes();
    #[rustfmt::skip]
    let code = [
        0xED, 0x43, bc_l, bc_h, // ld (save_bc),bc
        0xED, 0x53, de_l, de_h, // ld (save_de),de
        0x22, hl_l, hl_h,       // ld (save_hl),hl
        0x21, el, eh,           // ld hl,err
        0xCD, pl, ph,           // call APP_PUSH_ERRORH
        0x2A, hl_l, hl_h,       // ld hl,(save_hl)
        0xED, 0x4B, bc_l, bc_h, // ld bc,(save_bc)
        0xED, 0x5B, de_l, de_h, // ld de,(save_de)
        0xEF, il, ih,           // bcall id
        0xCD, ql, qh,           // after: call APP_POP_ERRORH
        0x18, 0xFE,             // done:  jr done
        0x18, 0xFE,             // err:   jr err
        0x00, 0x00,             // save_hl
        0x00, 0x00,             // save_bc
        0x00, 0x00,             // save_de
    ];
    debug_assert_eq!(code.len(), STUB_LEN as usize);
    for (i, &b) in code.iter().enumerate() {
        ram_write(calc, at + i as u16, b);
    }
    let mut cpu = base.clone();
    cpu.pc = at;
    cpu.halted = false;
    cpu.iy = addr::FLAGS;
    cpu.set_af(input.af);
    cpu.set_bc(input.bc);
    cpu.set_de(input.de);
    cpu.set_hl(input.hl);
    cpu.cycles = calc.cpu.cycles;
    calc.cpu = cpu;
    calc.breakpoints = BTreeSet::from([after, done, err]);

    let deadline = calc.hw.time + budget_ms * (MASTER_HZ / 1000);
    let mut out: Option<Regs> = None;
    loop {
        calc.run_ticks(MASTER_HZ / 200);
        let c = &calc.cpu;
        if c.pc == after && out.is_none() {
            out = Some(Regs { af: c.af(), bc: c.bc(), de: c.de(), hl: c.hl() });
        } else if c.pc == done {
            break;
        } else if c.pc == err {
            calc.breakpoints.clear();
            return Err(TransferError::Os(c.a & 0x7F));
        }
        if calc.hw.time >= deadline {
            calc.breakpoints.clear();
            return Err(TransferError::Timeout);
        }
    }
    calc.breakpoints.clear();
    out.ok_or(TransferError::NotReady("system call returned unexpectedly".into()))
}

fn set_op1(calc: &mut Calc, t: VarType, name: &[u8]) {
    let mut op1 = [0u8; 9];
    op1[0] = t.0;
    let n = name.len().min(8);
    op1[1..1 + n].copy_from_slice(&name[..n]);
    for (i, b) in op1.iter().enumerate() {
        ram_write(calc, addr::OP1 + i as u16, *b);
    }
}

/// Make an arbitrary system call (with OP1 set to `op1` if given), e.g. for tooling.
/// The CPU state is restored afterwards; memory effects are kept.
pub fn call(calc: &mut Calc, id: u16, input: Regs, op1: Option<[u8; 9]>) -> Result<Regs, TransferError> {
    with_os(calc, 2000, |calc, base| {
        if let Some(op1) = op1 {
            for (i, b) in op1.iter().enumerate() {
                ram_write(calc, addr::OP1 + i as u16, *b);
            }
        }
        run_bcall(calc, base, id, input, 30_000)
    })
}

/// The system call that creates a variable of this type, its HL argument, and the data size
/// it allocates.
fn create_call(v: &VarEntry) -> Result<(u16, u16, usize), TransferError> {
    let d = &v.data;
    let bad = |why: &str| TransferError::BadData(why.to_string());
    if d.len() < 2 && !matches!(v.var_type, VarType::REAL | VarType::COMPLEX) {
        return Err(bad("data too short"));
    }
    let w = || u16::from_le_bytes([d[0], d[1]]);
    let r = match v.var_type {
        VarType::REAL => (bcall::CREATE_REAL, 0, 9),
        VarType::COMPLEX => (bcall::CREATE_CPLX, 0, 18),
        VarType::LIST => (bcall::CREATE_RLIST, w(), 2 + 9 * w() as usize),
        VarType::COMPLEX_LIST => (bcall::CREATE_CLIST, w(), 2 + 18 * w() as usize),
        VarType::MATRIX => (bcall::CREATE_RMAT, w(), 2 + 9 * d[0] as usize * d[1] as usize),
        VarType::EQUATION => (bcall::CREATE_EQU, w(), 2 + w() as usize),
        VarType::STRING => (bcall::CREATE_STRNG, w(), 2 + w() as usize),
        VarType::PROGRAM => (bcall::CREATE_PROG, w(), 2 + w() as usize),
        VarType::PROT_PROGRAM => (bcall::CREATE_PROT_PROG, w(), 2 + w() as usize),
        VarType::APPVAR => (bcall::CREATE_APPVAR, w(), 2 + w() as usize),
        VarType::PICTURE => (bcall::CREATE_PICT, 0, 2 + PICT_BYTES),
        t => return Err(TransferError::Unsupported(t)),
    };
    if v.var_type != VarType::PICTURE && d.len() != r.2 {
        return Err(bad(&format!("{} bytes of data, header says {}", d.len(), r.2)));
    }
    Ok(r)
}

/// Data to store for a variable (pictures are normalised to the OS's 756-byte size).
fn stored_data(v: &VarEntry) -> Vec<u8> {
    if v.var_type == VarType::PICTURE {
        let mut pix = v.data.get(2..).unwrap_or(&[]).to_vec();
        pix.resize(PICT_BYTES, 0);
        let mut out = (PICT_BYTES as u16).to_le_bytes().to_vec();
        out.extend(pix);
        out
    } else {
        v.data.clone()
    }
}

/// Create (or replace) a variable in the calculator, optionally archiving it.
pub fn send_var(calc: &mut Calc, v: &VarEntry, opts: &SendOptions) -> Result<(), TransferError> {
    let (create, hl, _) = create_call(v)?;
    if v.name.is_empty() || v.name.len() > 8 {
        return Err(TransferError::BadData("bad name".into()));
    }
    let data = stored_data(v);
    let archive = opts.archive.unwrap_or(v.archived);
    let label = v.display_name();
    with_os(calc, opts.wait_idle_ms, |calc, base| {
        set_op1(calc, v.var_type, &v.name);
        let found = run_bcall(calc, base, bcall::CHK_FIND_SYM, Regs::default(), 2000)?;
        if !found.carry() {
            if !opts.replace {
                return Err(TransferError::Exists(label.clone()));
            }
            run_bcall(calc, base, bcall::DEL_VAR_ARC, found, 30_000)?;
        }
        set_op1(calc, v.var_type, &v.name);
        let created = run_bcall(calc, base, create, Regs { hl, ..Regs::default() }, 5000)?;
        for (i, &b) in data.iter().enumerate() {
            ram_write(calc, created.de.wrapping_add(i as u16), b);
        }
        if archive {
            set_op1(calc, v.var_type, &v.name);
            run_bcall(calc, base, bcall::ARC_UNARC, Regs::default(), 60_000)?;
        }
        Ok(())
    })
}

/// Delete a variable (from RAM or archive).
pub fn delete_var(calc: &mut Calc, t: VarType, name: &[u8]) -> Result<(), TransferError> {
    let label = super::display_name(t, name);
    with_os(calc, 2000, |calc, base| {
        set_op1(calc, t, name);
        let found = run_bcall(calc, base, bcall::CHK_FIND_SYM, Regs::default(), 2000)?;
        if found.carry() {
            return Err(TransferError::NotFound(label));
        }
        run_bcall(calc, base, bcall::DEL_VAR_ARC, found, 30_000)?;
        Ok(())
    })
}

/// Move a variable to archive (`true`) or RAM (`false`). Does nothing if it is already there.
pub fn set_archived(calc: &mut Calc, t: VarType, name: &[u8], archived: bool) -> Result<(), TransferError> {
    let label = super::display_name(t, name);
    with_os(calc, 2000, |calc, base| {
        set_op1(calc, t, name);
        let found = run_bcall(calc, base, bcall::CHK_FIND_SYM, Regs::default(), 2000)?;
        if found.carry() {
            return Err(TransferError::NotFound(label));
        }
        let is_archived = found.bc >> 8 != 0;
        if is_archived != archived {
            set_op1(calc, t, name);
            run_bcall(calc, base, bcall::ARC_UNARC, Regs::default(), 60_000)?;
        }
        Ok(())
    })
}

// ---------------------------------------------------------------------------------------------
// Applications

/// An application installed in flash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub name: String,
    /// First (highest-numbered) flash page of the app.
    pub page: u8,
    pub pages: u8,
}

/// Highest flash page the OS searches for applications; apps are stored downwards from here.
pub fn app_top_page(model: Model) -> u8 {
    match model {
        Model::Ti83p => 0x15,
        Model::Ti84p => 0x29,
        Model::Ti83pSe | Model::Ti84pSe => 0x69,
    }
}

/// Lowest page of the user archive area; apps never go below this.
const ARCHIVE_BOTTOM: u8 = 0x08;

/// Parse an app header (the start of its first page): returns (name, page count).
pub fn parse_app_header(h: &[u8]) -> Option<(String, u8)> {
    if h.len() < 6 || h[0] != 0x80 || h[1] != 0x0F {
        return None;
    }
    let mut i = 6;
    let (mut name, mut pages) = (None, None);
    while i + 2 <= h.len().min(0x100) {
        let id = u16::from_be_bytes([h[i], h[i + 1] & 0xF0]);
        let (len, skip) = match h[i + 1] & 0x0F {
            n @ 0..=0x0C => (n as usize, 2),
            0x0D => (*h.get(i + 2)? as usize, 3),
            0x0E => (u16::from_be_bytes([*h.get(i + 2)?, *h.get(i + 3)?]) as usize, 4),
            _ => (u32::from_be_bytes([*h.get(i + 2)?, *h.get(i + 3)?, *h.get(i + 4)?, *h.get(i + 5)?]) as usize, 6),
        };
        let field = h.get(i + skip..i + skip + len)?;
        match id {
            0x8040 => name = Some(String::from_utf8_lossy(field).trim_end().to_string()),
            0x8080 => pages = field.first().copied(),
            0x8070 => break, // start of the program image
            _ => {}
        }
        i += skip + len;
    }
    Some((name?, pages.unwrap_or(1).max(1)))
}

/// Applications installed in flash, in the order the OS finds them.
pub fn list_apps(calc: &Calc) -> Vec<AppInfo> {
    let flash = &calc.hw.mem.flash;
    let mut out = Vec::new();
    let mut p = app_top_page(calc.model()) as i32;
    while p >= ARCHIVE_BOTTOM as i32 {
        let base = p as usize * 0x4000;
        let Some((name, pages)) = parse_app_header(&flash[base..base + 0x100]) else { break };
        out.push(AppInfo { name, page: p as u8, pages });
        p -= pages as i32;
    }
    out
}

/// Install an application (`.8xk` section) by writing its pages into the flash app area.
/// An installed app with the same name and size is overwritten in place.
pub fn install_app(calc: &mut Calc, app: &FlashSection) -> Result<AppInfo, TransferError> {
    if app.data_type != flash_type::APP {
        return Err(TransferError::BadData(format!("not an application ({})", app.type_name())));
    }
    let mut pages: Vec<_> = app.pages.iter().collect();
    pages.sort_by_key(|p| p.page);
    if pages.is_empty() || pages.iter().enumerate().any(|(i, p)| p.page as usize != i) {
        return Err(TransferError::BadData("application pages are not numbered 0..n".into()));
    }
    let (name, _) = parse_app_header(&pages[0].data).ok_or_else(|| TransferError::BadData("missing app header".into()))?;
    let n = pages.len() as u8;
    let apps = list_apps(calc);
    let start = match apps.iter().find(|a| a.name == name) {
        Some(a) if a.pages == n => a.page,
        Some(_) => return Err(TransferError::Exists(format!("{name} (different size; delete it first)"))),
        None => {
            let next = apps.last().map_or(app_top_page(calc.model()) as i32, |a| a.page as i32 - a.pages as i32);
            if next - (n as i32 - 1) < ARCHIVE_BOTTOM as i32 {
                return Err(TransferError::NoAppSpace);
            }
            let flash = &calc.hw.mem.flash;
            for k in 0..n as i32 {
                let base = (next - k) as usize * 0x4000;
                if flash[base..base + 0x4000].iter().any(|&b| b != 0xFF) {
                    return Err(TransferError::NoAppSpace);
                }
            }
            next as u8
        }
    };
    for (k, p) in pages.iter().enumerate() {
        let base = (start as usize - k) * 0x4000;
        calc.hw.mem.flash[base..base + 0x4000].copy_from_slice(&p.data);
    }
    calc.hw.mem.flash_dirty = true;
    Ok(AppInfo { name, page: start, pages: n })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_header() {
        let mut h = vec![0x80, 0x0F, 0, 0, 0x3E, 0xD6, 0x80, 0x12, 0x01, 0x04, 0x80, 0x21, 0x01];
        h.extend_from_slice(&[0x80, 0x48]);
        h.extend_from_slice(b"Calcsys ");
        h.extend_from_slice(&[0x80, 0x81, 0x02, 0x80, 0x7F, 0, 0, 0, 0]);
        assert_eq!(parse_app_header(&h), Some(("Calcsys".to_string(), 2)));
        assert_eq!(parse_app_header(&[0xFF; 16]), None);
    }

    #[test]
    fn create_calls_validate_sizes() {
        let p = VarEntry::program(b"A", &[0x41]);
        assert_eq!(create_call(&p).unwrap(), (bcall::CREATE_PROG, 1, 3));
        let mut bad = p.clone();
        bad.data.push(0);
        assert!(matches!(create_call(&bad), Err(TransferError::BadData(_))));
        let gdb = VarEntry { var_type: VarType::GDB, ..p };
        assert_eq!(create_call(&gdb), Err(TransferError::Unsupported(VarType::GDB)));
    }
}

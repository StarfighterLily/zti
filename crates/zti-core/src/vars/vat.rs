//! Reading TI-OS's Variable Allocation Table (VAT) from emulated memory.
//!
//! The VAT grows downwards from `symTable`. Entries are stored backwards; reading down from the
//! entry's first byte: type, T2, version, data address (low, high), data page (0 = RAM), then
//! for programs/appvars/groups a name length and the name, or a fixed 3-byte name otherwise.
//! Fixed-name variables sit between `symTable` and `(progPtr)`, long-named ones between
//! `(progPtr)` and `(pTemp)`.
//!
//! Archived variables point into flash at a header: status byte (FCh = valid), 2-byte size,
//! a copy of the VAT entry (type, T2, version, address, page, name length, name), then the data.

use serde::{Deserialize, Serialize};

use super::{display_name, VarEntry, VarType};
use crate::Calc;

/// TI-OS RAM addresses (identical across all TI-83+/84+ OS versions).
pub mod addr {
    pub const OP1: u16 = 0x8478;
    pub const FLAGS: u16 = 0x89F0;
    pub const FPS: u16 = 0x9824;
    pub const OPS: u16 = 0x9828;
    pub const PTEMP: u16 = 0x982E;
    pub const PROG_PTR: u16 = 0x9830;
    pub const USER_MEM: u16 = 0x9D95;
    pub const SYM_TABLE: u16 = 0xFE66;
    /// Home-screen edit session pointers (the structure the OS fills when it opens an
    /// edit buffer, see `is_editing`).
    pub const EDIT_TOP: u16 = 0x96F4;
    pub const EDIT_CURSOR: u16 = 0x96F6;
    pub const EDIT_TAIL: u16 = 0x96F8;
    pub const EDIT_BTM: u16 = 0x96FA;
    /// Keyboard scanner state (`kbdLGSC` = last good scan code, `kbdPSC` = previous scan
    /// code). Both are zero once the OS has seen every key released and debounced.
    pub const KBD_LGSC: u16 = 0x8440;
    pub const KBD_PSC: u16 = 0x8441;
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VatEntry {
    pub var_type: VarType,
    /// High 3 bits of the type byte (e.g. graph-selected equations).
    pub type_flags: u8,
    pub version: u8,
    /// RAM: address of the data. Archive: address (4000h-7FFFh) of the archive header.
    pub address: u16,
    /// Flash page holding the variable, or 0 when it is in RAM.
    pub page: u8,
    pub name: Vec<u8>,
    /// Address of the entry's type byte in the VAT.
    pub vat_addr: u16,
}

impl VatEntry {
    pub fn archived(&self) -> bool {
        self.page != 0
    }

    pub fn display_name(&self) -> String {
        display_name(self.var_type, &self.name)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VatError {
    /// The OS's RAM pointers are not set up (not booted, or RAM cleared).
    NotReady,
    Corrupt(u16),
    Unsupported(VarType),
    BadArchive(u8, u16),
}

impl std::fmt::Display for VatError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VatError::NotReady => f.write_str("TI-OS has not initialised RAM (boot the calculator first)"),
            VatError::Corrupt(a) => write!(f, "VAT entry at {a:04X} is malformed"),
            VatError::Unsupported(t) => write!(f, "reading {t} variables is not supported"),
            VatError::BadArchive(p, a) => write!(f, "no valid archive entry at page {p:02X} address {a:04X}"),
        }
    }
}
impl std::error::Error for VatError {}

/// Read RAM at a logical address using the standard TI-OS mapping (8000h = RAM page 1,
/// C000h = RAM page 0), independent of the current bank registers.
pub fn ram_byte(calc: &Calc, a: u16) -> u8 {
    let ram = &calc.hw.mem.ram;
    match a {
        0x8000..=0xBFFF => ram[0x4000 + (a as usize - 0x8000)],
        0xC000..=0xFFFF => ram[a as usize - 0xC000],
        _ => 0xFF,
    }
}

pub fn ram_word(calc: &Calc, a: u16) -> u16 {
    u16::from_le_bytes([ram_byte(calc, a), ram_byte(calc, a.wrapping_add(1))])
}

/// Write RAM at a logical address using the standard TI-OS mapping.
pub fn ram_write(calc: &mut Calc, a: u16, v: u8) {
    let ram = &mut calc.hw.mem.ram;
    match a {
        0x8000..=0xBFFF => ram[0x4000 + (a as usize - 0x8000)] = v,
        0xC000..=0xFFFF => ram[a as usize - 0xC000] = v,
        _ => {}
    }
}

/// Bytes of free user RAM (between the floating-point and operator stacks).
///
/// While the OS is at the home screen it keeps an *edit session* open: all free RAM is
/// inserted into the home-screen edit buffer and the FP-stack pointers are parked at
/// `OPS + 1`, so "free RAM" in the closed-session sense is not available (TI-OS itself
/// cannot allocate either until the session closes). In that state this returns the
/// space the edit session can still absorb — the same number the Mem menu shows after
/// it puts the edit buffer away (`editTail - editCursor`). With no edit session open it
/// is the classic `OPS - FPS + 1` gap, matching the OS's own `ChkMem`.
pub fn free_ram(calc: &Calc) -> Option<usize> {
    let fps = ram_word(calc, addr::FPS);
    let ops = ram_word(calc, addr::OPS);
    if is_editing(calc) {
        let cursor = ram_word(calc, addr::EDIT_CURSOR);
        let tail = ram_word(calc, addr::EDIT_TAIL);
        (cursor <= tail).then(|| (tail - cursor) as usize)
    } else {
        (ops >= fps).then(|| (ops - fps + 1) as usize)
    }
}

/// True while TI-OS holds an edit session open with all free RAM inserted into it —
/// the calculator's normal state while waiting for a command on the home screen.
///
/// An open edit session is the OS's way to make typing cheap: the memory between the
/// edited variable's tail and the operator stack is all inserted into the buffer, and
/// the floating-point stack (`fpBase`/`FPS`) is parked immediately above `OPS` because
/// no allocation is allowed during an edit session anyway. While a command executes,
/// the OS removes the inserted memory first, so variable creation works normally
/// mid-command; the session then reopens afterwards. The detection is structural
/// (no flag bits) so it is stable across OS versions: the FP stack sits exactly one
/// above the op-stack base, and the edit pointers describe inserted, ordered ranges.
pub fn is_editing(calc: &Calc) -> bool {
    let fps = ram_word(calc, addr::FPS);
    let ops = ram_word(calc, addr::OPS);
    let top = ram_word(calc, addr::EDIT_TOP);
    let cursor = ram_word(calc, addr::EDIT_CURSOR);
    let tail = ram_word(calc, addr::EDIT_TAIL);
    let btm = ram_word(calc, addr::EDIT_BTM);
    // The FP stack is parked above OPS, and the edit buffer spans what would be free. Text to
    // the right of the cursor sits between tail and btm.
    fps == ops.wrapping_add(1) && top >= addr::USER_MEM && top <= cursor && cursor <= tail && tail <= btm
}

fn pointers(calc: &Calc) -> Result<(u16, u16), VatError> {
    let prog = ram_word(calc, addr::PROG_PTR);
    let ptemp = ram_word(calc, addr::PTEMP);
    let ops = ram_word(calc, addr::OPS);
    // The order of the VAT region itself is what matters for walking it. `FPS <= OPS`
    // does *not* hold while a home-screen edit session is open (the FP stack is parked
    // one above OPS by design), so only require all pointers to sit inside user RAM.
    let ok = ptemp >= addr::USER_MEM
        && ptemp <= prog
        && prog <= addr::SYM_TABLE
        && matches!(ops, addr::USER_MEM..=addr::SYM_TABLE);
    if ok {
        Ok((prog, ptemp))
    } else {
        Err(VatError::NotReady)
    }
}

/// List every variable in the VAT.
pub fn list(calc: &Calc) -> Result<Vec<VatEntry>, VatError> {
    let (prog, ptemp) = pointers(calc)?;
    let b = |a: u16| ram_byte(calc, a);
    let mut out = Vec::new();
    let header = |p: u16| {
        let t = b(p);
        (VarType(t & 0x1F), t & 0xE0, b(p - 2), u16::from_le_bytes([b(p - 3), b(p - 4)]), b(p - 5))
    };
    let mut p = addr::SYM_TABLE;
    while p > prog {
        if p < prog + 9 {
            return Err(VatError::Corrupt(p));
        }
        let (var_type, type_flags, version, address, page) = header(p);
        let name = super::file::trim_name(&[b(p - 6), b(p - 7), b(p - 8)]);
        out.push(VatEntry { var_type, type_flags, version, address, page, name, vat_addr: p });
        p -= 9;
    }
    let mut p = prog;
    while p > ptemp {
        if p < ptemp + 7 {
            return Err(VatError::Corrupt(p));
        }
        let (var_type, type_flags, version, address, page) = header(p);
        let nl = b(p - 6) as u16;
        if nl == 0 || nl > 8 || p < ptemp + 7 + nl {
            return Err(VatError::Corrupt(p));
        }
        // Lists live here too, and the OS stores their names zero-padded (L₁ is `5D 00 00`,
        // length 3): normalise to the same form as fixed names and files.
        let name = super::file::trim_name(&(0..nl).map(|i| b(p - 7 - i)).collect::<Vec<_>>());
        out.push(VatEntry { var_type, type_flags, version, address, page, name, vat_addr: p });
        p -= 7 + nl;
    }
    Ok(out)
}

/// Find a variable by type and name.
pub fn find(calc: &Calc, var_type: VarType, name: &[u8]) -> Result<Option<VatEntry>, VatError> {
    Ok(list(calc)?.into_iter().find(|e| e.var_type == var_type && e.name == name))
}

/// Length of a variable's data given a reader for its first bytes.
fn data_len(t: VarType, first: [u8; 2]) -> Option<usize> {
    let w = u16::from_le_bytes(first) as usize;
    Some(match t {
        VarType::REAL => 9,
        VarType::COMPLEX => 18,
        VarType::LIST => 2 + 9 * w,
        VarType::COMPLEX_LIST => 2 + 18 * w,
        VarType::MATRIX => 2 + 9 * first[0] as usize * first[1] as usize,
        VarType::EQUATION
        | VarType::NEW_EQUATION
        | VarType::STRING
        | VarType::PROGRAM
        | VarType::PROT_PROGRAM
        | VarType::PICTURE
        | VarType::GDB
        | VarType::APPVAR
        | VarType::TEMP_PROGRAM
        | VarType::GROUP => 2 + w,
        _ => return None,
    })
}

/// Read a variable's contents (from RAM or archive).
pub fn read(calc: &Calc, e: &VatEntry) -> Result<VarEntry, VatError> {
    let data = if e.page == 0 {
        let first = [ram_byte(calc, e.address), ram_byte(calc, e.address.wrapping_add(1))];
        let len = data_len(e.var_type, first).ok_or(VatError::Unsupported(e.var_type))?;
        if e.address as usize + len > 0x10000 {
            return Err(VatError::Corrupt(e.vat_addr));
        }
        (0..len).map(|i| ram_byte(calc, e.address + i as u16)).collect()
    } else {
        let flash = &calc.hw.mem.flash;
        let base = e.page as usize * 0x4000 + (e.address as usize & 0x3FFF);
        let bad = || VatError::BadArchive(e.page, e.address);
        let hdr = flash.get(base..base + 10).ok_or_else(bad)?;
        if hdr[0] != 0xFC || hdr[3] & 0x1F != e.var_type.0 {
            return Err(bad());
        }
        let start = base + 10 + hdr[9] as usize;
        let first = flash.get(start..start + 2).ok_or_else(bad)?;
        let len = data_len(e.var_type, [first[0], first[1]]).ok_or(VatError::Unsupported(e.var_type))?;
        flash.get(start..start + len).ok_or_else(bad)?.to_vec()
    };
    Ok(VarEntry { var_type: e.var_type, name: e.name.clone(), version: e.version, archived: e.archived(), data })
}

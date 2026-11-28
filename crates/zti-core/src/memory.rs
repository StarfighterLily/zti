//! Banked memory: flash + RAM behind four 16 KiB slots, with the AMD-style flash
//! command interface used by TI-OS to program and erase sectors.

use serde::{Deserialize, Serialize};

use crate::model::Model;

pub const PAGE_SIZE: usize = 0x4000;

/// What a 16 KiB address-space slot is mapped to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Page {
    Flash(u8),
    Ram(u8),
}

impl std::fmt::Display for Page {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Page::Flash(p) => write!(f, "ROM {:02X}", p),
            Page::Ram(p) => write!(f, "RAM {:02X}", p),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum FlashCmd {
    Read,
    Unlock1,
    Unlock2,
    Program,
    EraseSetup,
    EraseUnlock1,
    EraseUnlock2,
    Autoselect,
    /// A program operation tried to set a 0 bit to 1. The real chip times out
    /// and reports status (DQ5 set, DQ7 inverted, DQ6 toggling) until reset.
    ProgramError { value: u8, toggle: bool },
}

/// A record of a completed flash operation (for diagnostics / tooling).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FlashEvent {
    Program { addr: u32, value: u8 },
    /// Programming failed because it required changing a 0 bit to 1.
    ProgramFailed { addr: u32, old: u8, value: u8 },
    EraseSector { start: u32, len: u32 },
    EraseChip,
    /// A program or erase command aimed at the protected boot sector was ignored.
    Protected { addr: u32 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Memory {
    pub model: Model,
    pub flash: Vec<u8>,
    pub ram: Vec<u8>,
    /// Port 04 bit 0: memory map mode.
    pub map_mode: u8,
    /// Port 06 raw value.
    pub bank_a: u8,
    /// Port 07 raw value.
    pub bank_b: u8,
    /// Port 05 raw value (RAM page at C000h on SE-class hardware).
    pub bank_c: u8,
    /// Port 14 bit 0: flash write enable.
    pub flash_unlocked: bool,
    /// Resolved mapping for each slot.
    slots: [Page; 4],
    cmd: FlashCmd,
    /// Set whenever flash contents change (useful for Flash-only snapshots).
    pub flash_dirty: bool,
    #[serde(skip)]
    pub flash_log: Vec<FlashEvent>,
}

impl Memory {
    pub fn new(model: Model, rom: Vec<u8>) -> Self {
        assert_eq!(rom.len(), model.flash_size(), "ROM size does not match model");
        let mut m = Self {
            model,
            flash: rom,
            ram: vec![0; model.ram_size()],
            map_mode: 0,
            bank_a: 0,
            bank_b: 0,
            bank_c: 0,
            flash_unlocked: false,
            slots: [Page::Flash(0); 4],
            cmd: FlashCmd::Read,
            flash_dirty: false,
            flash_log: Vec::new(),
        };
        m.reset();
        m
    }

    pub fn reset(&mut self) {
        self.flash_unlocked = false;
        self.cmd = FlashCmd::Read;
        // Hardware-reset memory map. The original TI-83+ boots from a boot ROM
        // held in the last two flash pages (0x1E/0x1F), which it maps into the
        // 0x4000..0xFFFF slots in map mode 1 and runs from 0x8000. The SE-class
        // family instead maps the single boot page at 0x0000 (handled by
        // `Hardware::reset`), so it starts with the normal OS mapping.
        match self.model {
            Model::Ti83p => {
                self.map_mode = 1;
                self.bank_a = 0x1F;
                self.bank_b = 0x1F;
                self.bank_c = 0;
            }
            _ => {
                self.map_mode = 0;
                self.bank_a = 0;
                self.bank_b = 0;
                self.bank_c = 0;
            }
        }
        self.remap();
    }

    /// Decode a bank port value (port 06/07) into a page.
    pub fn decode_bank(&self, v: u8) -> Page {
        if self.model.is_se_class() {
            if v & 0x80 != 0 {
                Page::Ram(v & (self.model.ram_pages() as u8 - 1))
            } else {
                Page::Flash(v & (self.model.flash_pages() as u8 - 1))
            }
        } else if v & 0x40 != 0 {
            Page::Ram(v & 1)
        } else {
            Page::Flash(v & 0x1F)
        }
    }

    pub fn remap(&mut self) {
        let a = self.decode_bank(self.bank_a);
        let b = self.decode_bank(self.bank_b);
        let c = if self.model.is_se_class() {
            Page::Ram(self.bank_c & (self.model.ram_pages() as u8 - 1))
        } else {
            Page::Ram(0)
        };
        self.slots = if self.map_mode & 1 == 0 {
            [Page::Flash(0), a, b, c]
        } else {
            // Mode 1: 4000h = bank A with bit 0 cleared, 8000h = bank A, C000h = bank B.
            let even = |p: Page| match p {
                Page::Flash(n) => Page::Flash(n & !1),
                Page::Ram(n) => Page::Ram(n & !1),
            };
            [Page::Flash(0), even(a), a, b]
        };
    }

    pub fn slots(&self) -> [Page; 4] {
        self.slots
    }

    pub fn set_bank_a(&mut self, v: u8) {
        self.bank_a = v;
        self.remap();
    }
    pub fn set_bank_b(&mut self, v: u8) {
        self.bank_b = v;
        self.remap();
    }
    pub fn set_bank_c(&mut self, v: u8) {
        self.bank_c = v;
        self.remap();
    }
    pub fn set_map_mode(&mut self, v: u8) {
        self.map_mode = v & 1;
        self.remap();
    }

    /// Resolve a logical address to (page, offset-in-page).
    #[inline]
    pub fn resolve(&self, addr: u16) -> (Page, usize) {
        (self.slots[(addr >> 14) as usize], (addr as usize) & (PAGE_SIZE - 1))
    }

    /// Read through the current mapping without side effects.
    #[inline]
    pub fn peek(&self, addr: u16) -> u8 {
        let (page, off) = self.resolve(addr);
        self.peek_page(page, off)
    }

    #[inline]
    pub fn peek_page(&self, page: Page, off: usize) -> u8 {
        match page {
            Page::Flash(p) => self.flash[p as usize * PAGE_SIZE + off],
            Page::Ram(p) => self.ram[p as usize * PAGE_SIZE + off],
        }
    }

    #[inline]
    pub fn read(&mut self, addr: u16) -> u8 {
        let (page, off) = self.resolve(addr);
        match page {
            Page::Ram(p) => self.ram[p as usize * PAGE_SIZE + off],
            Page::Flash(p) => {
                if let FlashCmd::ProgramError { value, toggle } = self.cmd {
                    self.cmd = FlashCmd::ProgramError { value, toggle: !toggle };
                    return (!value & 0x80) | 0x20 | if toggle { 0x40 } else { 0 };
                }
                if self.cmd == FlashCmd::Autoselect {
                    return match off & 0xFF {
                        0 => 0x01, // AMD
                        2 => match self.model {
                            Model::Ti83p => 0x23,
                            Model::Ti84p => 0xDA,
                            _ => 0xC4,
                        },
                        _ => self.flash[p as usize * PAGE_SIZE + off],
                    };
                }
                self.flash[p as usize * PAGE_SIZE + off]
            }
        }
    }

    #[inline]
    pub fn write(&mut self, addr: u16, val: u8) {
        let (page, off) = self.resolve(addr);
        match page {
            Page::Ram(p) => self.ram[p as usize * PAGE_SIZE + off] = val,
            Page::Flash(p) => self.flash_write(p as usize * PAGE_SIZE + off, val),
        }
    }

    /// Write directly to RAM/flash bypassing the flash command interface (debugger use).
    pub fn poke_page(&mut self, page: Page, off: usize, val: u8) {
        match page {
            Page::Flash(p) => {
                self.flash[p as usize * PAGE_SIZE + off] = val;
                self.flash_dirty = true;
            }
            Page::Ram(p) => self.ram[p as usize * PAGE_SIZE + off] = val,
        }
    }

    /// The sector containing flash address `a`, as (start, length).
    pub fn sector_of(&self, a: usize) -> (usize, usize) {
        let size = self.flash.len();
        let top = size - 0x10000;
        if a < top {
            (a & !0xFFFF, 0x10000)
        } else {
            let rel = a - top;
            let (s, l) = match rel {
                0x0000..=0x7FFF => (0x0000, 0x8000),
                0x8000..=0x9FFF => (0x8000, 0x2000),
                0xA000..=0xBFFF => (0xA000, 0x2000),
                _ => (0xC000, 0x4000),
            };
            (top + s, l)
        }
    }

    /// Flash traps used by some TI-84+SE ROM images whose boot page (7Fh) has been patched
    /// for an emulator: the byte-program and sector-erase routines have their AMD command
    /// sequences replaced by undefined `ED` opcodes (a NOP on a real Z80, so such images
    /// cannot archive on real hardware). Genuine ROMs never execute these.
    ///
    /// - `ED EF`: the next flash write programs a byte (it is followed by `ldi`).
    /// - `ED EE`: erase the sector containing the flash address in HL.
    ///
    /// Both still require flash to be write-enabled (port 14h).
    pub fn emulator_trap(&mut self, op: u8, hl: u16) {
        if !self.flash_unlocked {
            return;
        }
        match op {
            0xEF => self.cmd = FlashCmd::Program,
            0xEE => {
                if let (Page::Flash(p), off) = self.resolve(hl) {
                    self.erase_sector(p as usize * PAGE_SIZE + off);
                    self.cmd = FlashCmd::Read;
                }
            }
            _ => {}
        }
    }

    /// True for flash addresses in the boot sector (the last 16 KiB, i.e. the boot page).
    /// TI protects that sector in the flash chip itself: program and erase commands aimed
    /// at it are ignored, whatever the OS or port 14h say.
    pub fn is_protected(&self, a: usize) -> bool {
        a >= self.flash.len() - PAGE_SIZE
    }

    fn erase_sector(&mut self, a: usize) {
        let (start, len) = self.sector_of(a);
        if self.is_protected(start) {
            self.flash_log.push(FlashEvent::Protected { addr: a as u32 });
            return;
        }
        self.flash[start..start + len].fill(0xFF);
        self.flash_dirty = true;
        self.flash_log.push(FlashEvent::EraseSector { start: start as u32, len: len as u32 });
    }

    fn flash_write(&mut self, a: usize, val: u8) {
        if !self.flash_unlocked {
            return;
        }
        let low = a & 0xFFF;
        use FlashCmd::*;
        self.cmd = match self.cmd {
            _ if val == 0xF0 && self.cmd != Program => Read,
            ProgramError { .. } => self.cmd,
            Read | Autoselect if low == 0xAAA && val == 0xAA => Unlock1,
            Read | Autoselect => self.cmd,
            Unlock1 if low == 0x555 && val == 0x55 => Unlock2,
            Unlock2 if low == 0xAAA => match val {
                0xA0 => Program,
                0x80 => EraseSetup,
                0x90 => Autoselect,
                _ => Read,
            },
            Program if self.is_protected(a) => {
                // A protected sector drops the command and returns to reading the array.
                self.flash_log.push(FlashEvent::Protected { addr: a as u32 });
                Read
            }
            Program => {
                // Programming can only clear bits.
                let old = self.flash[a];
                self.flash[a] = old & val;
                self.flash_dirty = true;
                if old & val != val {
                    self.flash_log.push(FlashEvent::ProgramFailed { addr: a as u32, old, value: val });
                    ProgramError { value: val, toggle: false }
                } else {
                    self.flash_log.push(FlashEvent::Program { addr: a as u32, value: val });
                    Read
                }
            }
            EraseSetup if low == 0xAAA && val == 0xAA => EraseUnlock1,
            EraseUnlock1 if low == 0x555 && val == 0x55 => EraseUnlock2,
            EraseUnlock2 if val == 0x30 => {
                self.erase_sector(a);
                Read
            }
            EraseUnlock2 if val == 0x10 && low == 0xAAA => {
                // Chip erase skips protected sectors.
                let boot = self.flash.len() - PAGE_SIZE;
                self.flash[..boot].fill(0xFF);
                self.flash_dirty = true;
                self.flash_log.push(FlashEvent::EraseChip);
                Read
            }
            _ => Read,
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Memory {
        let mut m = Memory::new(Model::Ti83p, vec![0xFF; Model::Ti83p.flash_size()]);
        m.flash_unlocked = true;
        m
    }

    #[test]
    fn mapping_mode0() {
        let mut m = mem();
        m.set_map_mode(0);
        m.set_bank_a(0x1F);
        m.set_bank_b(0x41);
        assert_eq!(m.slots(), [Page::Flash(0), Page::Flash(0x1F), Page::Ram(1), Page::Ram(0)]);
        m.write(0x8000, 0x12);
        assert_eq!(m.ram[0x4000], 0x12);
        m.write(0xC000, 0x34);
        assert_eq!(m.ram[0], 0x34);
    }

    #[test]
    fn mapping_mode1() {
        let mut m = mem();
        m.set_bank_a(0x1F);
        m.set_bank_b(0x41);
        m.set_map_mode(1);
        assert_eq!(m.slots(), [Page::Flash(0), Page::Flash(0x1E), Page::Flash(0x1F), Page::Ram(1)]);
        m.set_bank_a(0x1E);
        assert_eq!(m.slots(), [Page::Flash(0), Page::Flash(0x1E), Page::Flash(0x1E), Page::Ram(1)]);
    }

    #[test]
    fn program_and_erase() {
        let mut m = mem();
        m.set_bank_a(0x02);
        // program 0x5A at 0x4010 (flash 0x8010)
        for (a, v) in [(0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0xA0), (0x4010, 0x5A)] {
            m.write(a, v);
        }
        assert_eq!(m.flash[0x8010], 0x5A);
        // programming cannot set bits
        for (a, v) in [(0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0xA0), (0x4010, 0xA5)] {
            m.write(a, v);
        }
        assert_eq!(m.flash[0x8010], 0x00);
        // ...and the chip reports a timeout (DQ5) until reset
        assert_eq!(m.read(0x4010) & 0x20, 0x20);
        m.write(0x4000, 0xF0);
        assert_eq!(m.read(0x4010), 0x00);
        // sector erase (sector 0x00000-0x0FFFF contains page 2)
        for (a, v) in [(0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0x80), (0x4AAA, 0xAA), (0x4555, 0x55), (0x4000, 0x30)] {
            m.write(a, v);
        }
        assert_eq!(m.flash[0x8010], 0xFF);
    }

    #[test]
    fn boot_sector_is_protected() {
        let mut m = mem();
        m.set_map_mode(0);
        m.set_bank_a(0x1F);
        for (a, v) in [(0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0xA0), (0x4010, 0x00)] {
            m.write(a, v);
        }
        assert_eq!(m.flash[0x7C010], 0xFF, "program ignored");
        assert_eq!(m.read(0x4010), 0xFF, "back in read mode, no error status");
        m.flash[0x7C010] = 0x12;
        for (a, v) in [(0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0x80), (0x4AAA, 0xAA), (0x4555, 0x55), (0x4000, 0x30)] {
            m.write(a, v);
        }
        assert_eq!(m.flash[0x7C010], 0x12, "erase ignored");
        // Chip erase spares the boot sector.
        m.flash[0x10] = 0x00;
        for (a, v) in [(0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0x80), (0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0x10)] {
            m.write(a, v);
        }
        assert_eq!((m.flash[0x10], m.flash[0x7C010]), (0xFF, 0x12));
    }

    #[test]
    fn emulator_traps() {
        let mut m = mem();
        m.set_map_mode(0);
        m.set_bank_a(0x02);
        // ED EF: the next write programs (can only clear bits), then back to read mode.
        m.emulator_trap(0xEF, 0);
        m.write(0x4010, 0x5A);
        assert_eq!(m.flash[0x8010], 0x5A);
        m.write(0x4011, 0x00);
        assert_eq!(m.flash[0x8011], 0xFF, "one write only");
        // ED EE: erase the sector holding HL.
        m.emulator_trap(0xEE, 0x4010);
        assert_eq!(m.flash[0x8010], 0xFF);
        // Both need flash unlocked.
        m.flash_unlocked = false;
        m.emulator_trap(0xEF, 0);
        m.flash_unlocked = true;
        m.write(0x4010, 0x00);
        assert_eq!(m.flash[0x8010], 0xFF);
    }

    #[test]
    fn locked_flash_ignores_writes() {
        let mut m = mem();
        m.flash_unlocked = false;
        m.set_bank_a(0x02);
        for (a, v) in [(0x4AAA, 0xAA), (0x4555, 0x55), (0x4AAA, 0xA0), (0x4010, 0x00)] {
            m.write(a, v);
        }
        assert_eq!(m.flash[0x8010], 0xFF);
    }

    #[test]
    fn sectors() {
        let m = mem();
        assert_eq!(m.sector_of(0x12345), (0x10000, 0x10000));
        assert_eq!(m.sector_of(0x7C123), (0x7C000, 0x4000));
        assert_eq!(m.sector_of(0x79000), (0x78000, 0x2000));
    }
}

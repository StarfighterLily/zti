//! Calculator models and ROM identification.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Model {
    /// TI-83 Plus (512 KiB flash, 32 KiB RAM, 6 MHz only).
    Ti83p,
    /// TI-83 Plus Silver Edition (2 MiB flash, 128 KiB RAM, 6/15 MHz).
    Ti83pSe,
    /// TI-84 Plus (1 MiB flash, 128 KiB RAM, USB, clock).
    Ti84p,
    /// TI-84 Plus Silver Edition (2 MiB flash, 128 KiB RAM, USB, clock).
    Ti84pSe,
}

impl Model {
    pub fn name(self) -> &'static str {
        match self {
            Model::Ti83p => "TI-83 Plus",
            Model::Ti83pSe => "TI-83 Plus Silver Edition",
            Model::Ti84p => "TI-84 Plus",
            Model::Ti84pSe => "TI-84 Plus Silver Edition",
        }
    }

    pub fn flash_size(self) -> usize {
        match self {
            Model::Ti83p => 512 * 1024,
            Model::Ti84p => 1024 * 1024,
            Model::Ti83pSe | Model::Ti84pSe => 2048 * 1024,
        }
    }

    pub fn ram_size(self) -> usize {
        match self {
            Model::Ti83p => 32 * 1024,
            _ => 128 * 1024,
        }
    }

    pub fn flash_pages(self) -> usize {
        self.flash_size() / 0x4000
    }

    pub fn ram_pages(self) -> usize {
        self.ram_size() / 0x4000
    }

    /// The page holding the boot code (always the last flash page).
    pub fn boot_page(self) -> u8 {
        (self.flash_pages() - 1) as u8
    }

    /// Program counter the CPU starts at after a hardware reset.
    ///
    /// The original TI-83+ (non-SE) maps its boot ROM (flash pages 0x1E/0x1F)
    /// into the 0x4000..0xFFFF slots and begins execution at 0x8000. The
    /// SE-class hardware (TI-83+SE / TI-84+ family) maps the boot page at
    /// 0x0000 and begins at 0x0000.
    pub fn reset_pc(self) -> u16 {
        match self {
            Model::Ti83p => 0x8000,
            _ => 0x0000,
        }
    }

    /// Whether the model has the second-generation ASIC (SE/84 feature set).
    pub fn is_se_class(self) -> bool {
        self != Model::Ti83p
    }

    pub fn is_84(self) -> bool {
        matches!(self, Model::Ti84p | Model::Ti84pSe)
    }

    /// Guess the model from a raw ROM image.
    ///
    /// 512 KiB images are always TI-83+, 1 MiB images TI-84+. For 2 MiB images
    /// the boot code is inspected for TI-84-specific strings; failing that the
    /// image is treated as TI-83+SE.
    pub fn detect(rom: &[u8]) -> Option<Model> {
        match rom.len() {
            0x80000 => Some(Model::Ti83p),
            0x100000 => Some(Model::Ti84p),
            0x200000 => {
                let boot = &rom[0x1F_C000..];
                let has = |needle: &[u8]| boot.windows(needle.len()).any(|w| w == needle);
                if has(b"TI-84") || has(b"TI84") || has(b"84 Plus") {
                    Some(Model::Ti84pSe)
                } else {
                    // Boot code versions 1.02+ appear on 84+SE units; 83+SE boot is 1.00-1.01.
                    // Fall back on the OS: 84+ OSes (2.x) contain USB strings.
                    let os = &rom[..0x4000 * 4];
                    let os_has = |n: &[u8]| os.windows(n.len()).any(|w| w == n);
                    if os_has(b"USB") || rom_version_major(rom) >= Some(2) {
                        Some(Model::Ti84pSe)
                    } else {
                        Some(Model::Ti83pSe)
                    }
                }
            }
            _ => None,
        }
    }
}

/// Major OS version, if the OS header on page 0 can be located (`0x80 0x2x` fields are not
/// standardised in dumps, so this looks for the ASCII version string used by TI-OS).
fn rom_version_major(rom: &[u8]) -> Option<u8> {
    // TI-OS stores its version string (e.g. "2.55MP") on page 0; search a bounded window.
    let page0 = &rom[..0x4000];
    for i in 0..page0.len().saturating_sub(4) {
        let w = &page0[i..i + 4];
        if w[0].is_ascii_digit() && w[1] == b'.' && w[2].is_ascii_digit() && w[3].is_ascii_digit() {
            // require a NUL or letters after, to avoid matching random data
            let next = page0.get(i + 4).copied().unwrap_or(0);
            if next == 0 || next.is_ascii_uppercase() {
                return Some(w[0] - b'0');
            }
        }
    }
    None
}

impl std::fmt::Display for Model {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

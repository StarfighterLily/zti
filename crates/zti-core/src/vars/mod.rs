//! Calculator variables: file formats, value decoding, the VAT, and sending/receiving.

pub mod file;
pub mod float;
pub mod tokens;
pub mod transfer;
pub mod vat;

use serde::{Deserialize, Serialize};

pub use file::{FlashFile, FlashSection, TiFile, VarFile};
pub use transfer::{SendOptions, TransferError};
pub use vat::VatEntry;

/// A TI object type (low 5 bits of the type byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct VarType(pub u8);

impl VarType {
    pub const REAL: Self = Self(0x00);
    pub const LIST: Self = Self(0x01);
    pub const MATRIX: Self = Self(0x02);
    pub const EQUATION: Self = Self(0x03);
    pub const STRING: Self = Self(0x04);
    pub const PROGRAM: Self = Self(0x05);
    pub const PROT_PROGRAM: Self = Self(0x06);
    pub const PICTURE: Self = Self(0x07);
    pub const GDB: Self = Self(0x08);
    pub const NEW_EQUATION: Self = Self(0x0B);
    pub const COMPLEX: Self = Self(0x0C);
    pub const COMPLEX_LIST: Self = Self(0x0D);
    pub const WINDOW: Self = Self(0x0F);
    pub const ZSTO: Self = Self(0x10);
    pub const TABLE_RANGE: Self = Self(0x11);
    pub const APP: Self = Self(0x14);
    pub const APPVAR: Self = Self(0x15);
    pub const TEMP_PROGRAM: Self = Self(0x16);
    pub const GROUP: Self = Self(0x17);

    pub fn name(self) -> &'static str {
        match self.0 {
            0x00 => "real",
            0x01 => "list",
            0x02 => "matrix",
            0x03 => "equation",
            0x04 => "string",
            0x05 => "program",
            0x06 => "protected program",
            0x07 => "picture",
            0x08 => "GDB",
            0x0B => "equation",
            0x0C => "complex",
            0x0D => "complex list",
            0x0F => "window settings",
            0x10 => "saved window",
            0x11 => "table range",
            0x14 => "application",
            0x15 => "appvar",
            0x16 => "temp program",
            0x17 => "group",
            _ => "unknown",
        }
    }

    /// File extension used for this type on the TI-83+/84+ (without the dot).
    pub fn extension(self) -> &'static str {
        match self.0 {
            0x00 => "8xn",
            0x01 | 0x0D => "8xl",
            0x02 => "8xm",
            0x03 | 0x0B => "8xy",
            0x04 => "8xs",
            0x05 | 0x06 | 0x16 => "8xp",
            0x07 => "8xi",
            0x08 => "8xd",
            0x0C => "8xc",
            0x0F => "8xw",
            0x10 => "8xz",
            0x11 => "8xt",
            0x15 => "8xv",
            0x17 => "8xg",
            _ => "8xv",
        }
    }

    /// Types stored in the program part of the VAT, with a length-prefixed name.
    pub fn has_long_name(self) -> bool {
        matches!(self.0, 0x05 | 0x06 | 0x15 | 0x16 | 0x17)
    }
}

impl std::fmt::Display for VarType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// One variable: type, name and the exact bytes the OS stores for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VarEntry {
    pub var_type: VarType,
    /// Name bytes, without NUL padding (tokens for system-named vars, e.g. `5D 00` = L₁).
    pub name: Vec<u8>,
    /// Minimum OS feature version needed (0 for most variables).
    pub version: u8,
    /// Whether the variable is (or should be) stored in archive.
    pub archived: bool,
    /// Variable data as stored by the OS (including size words / element counts).
    pub data: Vec<u8>,
}

impl VarEntry {
    /// A TI-BASIC program from token bytes.
    pub fn program(name: &[u8], tokens: &[u8]) -> Self {
        let mut data = (tokens.len() as u16).to_le_bytes().to_vec();
        data.extend_from_slice(tokens);
        Self { var_type: VarType::PROGRAM, name: name.to_vec(), version: 0, archived: false, data }
    }

    pub fn display_name(&self) -> String {
        display_name(self.var_type, &self.name)
    }

    /// A file name for exporting this variable (`NAME.8xp`).
    pub fn file_name(&self) -> String {
        let mut stem: String = self
            .display_name()
            .chars()
            .filter_map(|c| match c {
                'A'..='Z' | 'a'..='z' | '0'..='9' => Some(c),
                '₀'..='₉' => char::from_digit(c as u32 - '₀' as u32, 10),
                'θ' => Some('0'),
                _ => None,
            })
            .collect();
        if stem.is_empty() {
            stem = "VAR".into();
        }
        format!("{stem}.{}", self.var_type.extension())
    }

    /// Size in bytes the variable occupies in user memory (data only).
    pub fn size(&self) -> usize {
        self.data.len()
    }

    /// Human-readable rendering of the contents.
    pub fn describe(&self) -> String {
        describe(self.var_type, &self.data)
    }
}

/// TI font characters used in program/appvar names.
fn name_char(b: u8) -> String {
    match b {
        0x5B => "θ".into(),
        0x20..=0x7E => (b as char).to_string(),
        _ => format!("\\x{b:02X}"),
    }
}

/// Display a variable name as the calculator shows it.
pub fn display_name(t: VarType, name: &[u8]) -> String {
    if t.has_long_name() || t == VarType::APP {
        return name.iter().map(|&b| name_char(b)).collect();
    }
    if matches!(t, VarType::LIST | VarType::COMPLEX_LIST) && name.first() == Some(&0x5D) {
        return match name.get(1) {
            Some(&n) if n < 6 => tokens::detokenize(&name[..2]),
            _ => format!("∟{}", name[1..].iter().map(|&b| name_char(b)).collect::<String>()),
        };
    }
    tokens::detokenize(name)
}

/// Parse a user-typed variable name for the given type (e.g. `HELLO`, `L1`, `∟ABC`, `Str1`, `A`).
pub fn parse_name(t: VarType, text: &str) -> Option<Vec<u8>> {
    let text = text.trim();
    if t.has_long_name() {
        let mut out = Vec::new();
        for c in text.chars() {
            match c {
                'θ' => out.push(0x5B),
                c if c.is_ascii_graphic() => out.push(c as u8),
                _ => return None,
            }
        }
        return (!out.is_empty() && out.len() <= 8).then_some(out);
    }
    if matches!(t, VarType::LIST | VarType::COMPLEX_LIST) {
        if let Some(rest) = text.strip_prefix('∟').or_else(|| text.strip_prefix("|L")) {
            let mut out = vec![0x5D];
            for c in rest.chars() {
                match c {
                    'θ' => out.push(0x5B),
                    'A'..='Z' | '0'..='9' => out.push(c as u8),
                    _ => return None,
                }
            }
            return (out.len() >= 2 && out.len() <= 6).then_some(out);
        }
    }
    let toks = tokens::tokenize(text).ok()?;
    (!toks.is_empty() && toks.len() <= 8).then_some(toks)
}

/// Render variable data for display.
pub fn describe(t: VarType, d: &[u8]) -> String {
    let word = |i: usize| d.get(i..i + 2).map(|w| u16::from_le_bytes([w[0], w[1]]) as usize);
    let short = || format!("<{} bytes, truncated>", d.len());
    match t {
        VarType::REAL if d.len() >= 9 => float::format(d),
        VarType::COMPLEX if d.len() >= 18 => float::format_complex(d),
        VarType::LIST | VarType::COMPLEX_LIST => {
            let Some(n) = word(0) else { return short() };
            let w = if t == VarType::LIST { 9 } else { 18 };
            if d.len() < 2 + n * w {
                return short();
            }
            let items: Vec<String> = (0..n)
                .map(|i| {
                    let e = &d[2 + i * w..2 + (i + 1) * w];
                    if w == 9 { float::format(e) } else { float::format_complex(e) }
                })
                .collect();
            format!("{{{}}}", items.join(","))
        }
        VarType::MATRIX => {
            if d.len() < 2 {
                return short();
            }
            let (cols, rows) = (d[0] as usize, d[1] as usize);
            if d.len() < 2 + rows * cols * 9 {
                return short();
            }
            let rows: Vec<String> = (0..rows)
                .map(|r| {
                    let cells: Vec<String> =
                        (0..cols).map(|c| float::format(&d[2 + (r * cols + c) * 9..])).collect();
                    format!("[{}]", cells.join(","))
                })
                .collect();
            format!("[{}]", rows.join(""))
        }
        VarType::EQUATION | VarType::NEW_EQUATION | VarType::STRING => match word(0) {
            Some(n) if d.len() >= 2 + n => tokens::detokenize(&d[2..2 + n]),
            _ => short(),
        },
        VarType::PROGRAM | VarType::PROT_PROGRAM | VarType::TEMP_PROGRAM => match word(0) {
            Some(n) if d.len() >= 2 + n => {
                let body = &d[2..2 + n];
                match body {
                    [0xBB, 0x6D, ..] => format!("<compiled assembly, {} bytes>", n - 2),
                    _ => tokens::detokenize(body),
                }
            }
            _ => short(),
        },
        VarType::PICTURE => match word(0) {
            Some(n) if d.len() >= 2 + n => picture_ascii(&d[2..2 + n]),
            _ => short(),
        },
        _ => match word(0) {
            Some(n) if d.len() >= 2 + n => format!("<{n} bytes>"),
            _ => format!("<{} bytes>", d.len()),
        },
    }
}

/// Render picture data (12 bytes per row, MSB = leftmost pixel) as text.
pub fn picture_ascii(pix: &[u8]) -> String {
    let mut s = String::new();
    for row in pix.chunks(12) {
        for &b in row {
            for bit in (0..8).rev() {
                s.push(if b >> bit & 1 != 0 { '#' } else { '.' });
            }
        }
        s.push('\n');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(display_name(VarType::PROGRAM, b"HELLO"), "HELLO");
        assert_eq!(display_name(VarType::APPVAR, &[0x5B, b'A']), "θA");
        assert_eq!(display_name(VarType::LIST, &[0x5D, 0x01]), "L₂");
        assert_eq!(display_name(VarType::LIST, &[0x5D, b'A', b'B']), "∟AB");
        assert_eq!(display_name(VarType::STRING, &[0xAA, 0x09]), "Str0");
        assert_eq!(display_name(VarType::REAL, b"A"), "A");
        assert_eq!(display_name(VarType::MATRIX, &[0x5C, 0x02]), "[C]");
        assert_eq!(parse_name(VarType::LIST, "L1").unwrap(), [0x5D, 0x00]);
        assert_eq!(parse_name(VarType::LIST, "∟AB").unwrap(), [0x5D, b'A', b'B']);
        assert_eq!(parse_name(VarType::STRING, "Str1").unwrap(), [0xAA, 0x00]);
        assert_eq!(parse_name(VarType::PROGRAM, "ZELDA").unwrap(), b"ZELDA");
        assert!(parse_name(VarType::PROGRAM, "TOOLONGNAME").is_none());
    }

    #[test]
    fn describe_values() {
        let mut list = vec![2, 0];
        list.extend_from_slice(&float::parse("1.5").unwrap());
        list.extend_from_slice(&float::parse("-2").unwrap());
        assert_eq!(describe(VarType::LIST, &list), "{1.5,-2}");
        let mut m = vec![2, 1];
        m.extend_from_slice(&float::parse("1").unwrap());
        m.extend_from_slice(&float::parse("2").unwrap());
        assert_eq!(describe(VarType::MATRIX, &m), "[[1,2]]");
        let p = VarEntry::program(b"P", &[0xDE, 0x2A, 0x48, 0x49, 0x2A]);
        assert_eq!(p.describe(), "Disp \"HI\"");
        assert_eq!(p.file_name(), "P.8xp");
    }
}

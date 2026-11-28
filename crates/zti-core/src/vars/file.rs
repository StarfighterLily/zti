//! TI link file formats.
//!
//! * Variable files (`.8xp`, `.8xl`, `.8xv`, `.8xg`, ...): `**TI83F*` signature, 42-byte comment,
//!   a list of variable entries and a 16-bit checksum. Legacy `**TI83**` files (11-byte entry
//!   headers, no version/archive bytes) are read too.
//! * Flash files (`.8xk` apps, `.8xu` OSes, certificates): one or more `**TIFL**` sections, each
//!   holding Intel HEX records grouped into 16 KiB pages.

use super::{VarEntry, VarType};

pub const SIG_83F: &[u8; 8] = b"**TI83F*";
pub const SIG_83: &[u8; 8] = b"**TI83**";
pub const SIG_FLASH: &[u8; 8] = b"**TIFL**";

/// Offset of the data section in a variable file.
const VAR_DATA: usize = 55;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileError {
    Truncated(&'static str),
    BadSignature,
    BadHex(usize),
    Empty,
}

impl std::fmt::Display for FileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FileError::Truncated(what) => write!(f, "file is truncated ({what})"),
            FileError::BadSignature => f.write_str("not a TI-83+/84+ variable or flash file"),
            FileError::BadHex(line) => write!(f, "malformed Intel HEX record on line {line}"),
            FileError::Empty => f.write_str("file contains no variables"),
        }
    }
}
impl std::error::Error for FileError {}

/// Any TI file zTI understands.
#[derive(Clone, Debug)]
pub enum TiFile {
    Vars(VarFile),
    Flash(FlashFile),
}

impl TiFile {
    pub fn parse(data: &[u8]) -> Result<Self, FileError> {
        if data.starts_with(SIG_FLASH) {
            FlashFile::parse(data).map(TiFile::Flash)
        } else {
            VarFile::parse(data).map(TiFile::Vars)
        }
    }
}

/// A variable file: one or more variables.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VarFile {
    /// Comment field (up to 42 bytes, NUL-trimmed).
    pub comment: String,
    pub entries: Vec<VarEntry>,
    /// False if the stored checksum did not match (the file is still usable).
    pub checksum_ok: bool,
}

fn u16_at(d: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*d.get(i)?, *d.get(i + 1)?]))
}

impl VarFile {
    pub fn new(entries: Vec<VarEntry>) -> Self {
        Self { comment: "Created by zTI".into(), entries, checksum_ok: true }
    }

    pub fn parse(d: &[u8]) -> Result<Self, FileError> {
        let legacy = if d.starts_with(SIG_83F) {
            false
        } else if d.starts_with(SIG_83) {
            true
        } else {
            return Err(FileError::BadSignature);
        };
        if d.len() < VAR_DATA {
            return Err(FileError::Truncated("header"));
        }
        let comment_raw = &d[11..53];
        let end = comment_raw.iter().position(|&b| b == 0).unwrap_or(comment_raw.len());
        let comment = String::from_utf8_lossy(&comment_raw[..end]).into_owned();
        let declared = u16_at(d, 53).unwrap() as usize;
        // Tolerate a length field that overruns the file.
        let len = declared.min(d.len() - VAR_DATA);
        let body = &d[VAR_DATA..VAR_DATA + len];
        let checksum_ok = match u16_at(d, VAR_DATA + declared) {
            Some(sum) => body.iter().fold(0u16, |a, &b| a.wrapping_add(b as u16)) == sum,
            None => false,
        };

        let mut entries = Vec::new();
        let mut i = 0;
        while i + 2 <= body.len() {
            let hlen = u16_at(body, i).unwrap() as usize;
            if hlen < 11 || i + 2 + hlen > body.len() {
                if entries.is_empty() {
                    return Err(FileError::Truncated("entry header"));
                }
                break;
            }
            let h = &body[i + 2..i + 2 + hlen];
            let dlen = u16_at(h, 0).unwrap() as usize;
            let var_type = h[2];
            let name = trim_name(&h[3..11]);
            let (version, archived) =
                if hlen >= 13 && !legacy { (h[11], h[12] & 0x80 != 0) } else { (0, false) };
            let dstart = i + 2 + hlen + 2;
            if dstart + dlen > body.len() {
                return Err(FileError::Truncated("entry data"));
            }
            entries.push(VarEntry {
                var_type: VarType(var_type & 0x1F),
                name,
                version,
                archived,
                data: body[dstart..dstart + dlen].to_vec(),
            });
            i = dstart + dlen;
        }
        if entries.is_empty() {
            return Err(FileError::Empty);
        }
        Ok(Self { comment, entries, checksum_ok })
    }

    /// Serialise as a `**TI83F*` file.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for e in &self.entries {
            let mut name = [0u8; 8];
            let n = e.name.len().min(8);
            name[..n].copy_from_slice(&e.name[..n]);
            body.extend_from_slice(&13u16.to_le_bytes());
            body.extend_from_slice(&(e.data.len() as u16).to_le_bytes());
            body.push(e.var_type.0);
            body.extend_from_slice(&name);
            body.push(e.version);
            body.push(if e.archived { 0x80 } else { 0x00 });
            body.extend_from_slice(&(e.data.len() as u16).to_le_bytes());
            body.extend_from_slice(&e.data);
        }
        let mut out = Vec::with_capacity(VAR_DATA + body.len() + 2);
        out.extend_from_slice(SIG_83F);
        out.extend_from_slice(&[0x1A, 0x0A, 0x00]);
        let mut comment = [0u8; 42];
        let c = self.comment.as_bytes();
        comment[..c.len().min(42)].copy_from_slice(&c[..c.len().min(42)]);
        out.extend_from_slice(&comment);
        out.extend_from_slice(&(body.len() as u16).to_le_bytes());
        let sum = body.iter().fold(0u16, |a, &b| a.wrapping_add(b as u16));
        out.extend_from_slice(&body);
        out.extend_from_slice(&sum.to_le_bytes());
        out
    }
}

/// Strip trailing NUL padding from a name field (8 bytes in files, 3 in the VAT).
///
/// Names that start with a two-byte token prefix keep their second byte even when it is
/// zero: L₁ is `5D 00`, [A] `5C 00`, Y₁ `5E 10`, Pic1 `60 00`, GDB1 `61 00`, Str1 `AA 00`.
pub(crate) fn trim_name(n: &[u8]) -> Vec<u8> {
    let end = n.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
    let two_byte = matches!(n.first(), Some(0x5C | 0x5D | 0x5E | 0x60 | 0x61 | 0xAA));
    let end = if two_byte { end.max(2.min(n.len())) } else { end };
    n[..end].to_vec()
}

/// Flash object data types (header byte 49).
pub mod flash_type {
    pub const OS: u8 = 0x23;
    pub const APP: u8 = 0x24;
    pub const CERT: u8 = 0x25;
    pub const LICENSE: u8 = 0x3E;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashFile {
    pub sections: Vec<FlashSection>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashSection {
    pub name: String,
    pub version: (u8, u8),
    /// Target device (73h = TI-83+/84+ family).
    pub device: u8,
    /// See [`flash_type`].
    pub data_type: u8,
    /// Pages in file order. Apps number them from 0; OS images use absolute page numbers.
    pub pages: Vec<FlashPage>,
    /// Raw payload for sections that are not Intel HEX (licenses).
    pub raw: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlashPage {
    pub page: u16,
    /// 16 KiB, 0xFF where the file has no data.
    pub data: Vec<u8>,
    /// Number of bytes up to and including the last one the file sets.
    pub used: usize,
}

impl FlashSection {
    pub fn type_name(&self) -> &'static str {
        match self.data_type {
            flash_type::OS => "OS",
            flash_type::APP => "application",
            flash_type::CERT => "certificate",
            flash_type::LICENSE => "license",
            _ => "unknown",
        }
    }

    /// Total bytes covered by page data.
    pub fn size(&self) -> usize {
        self.pages.iter().map(|p| p.used).sum()
    }
}

impl FlashFile {
    pub fn parse(d: &[u8]) -> Result<Self, FileError> {
        let mut sections = Vec::new();
        let mut i = 0;
        while i + 78 <= d.len() && d[i..].starts_with(SIG_FLASH) {
            let h = &d[i..i + 78];
            let name_len = (h[16] as usize).min(8);
            let name = String::from_utf8_lossy(&h[17..17 + name_len]).trim_end_matches('\0').to_string();
            let size = u32::from_le_bytes([h[74], h[75], h[76], h[77]]) as usize;
            let start = i + 78;
            let end = (start + size).min(d.len());
            let payload = &d[start..end];
            let data_type = h[49];
            let (pages, raw) = if payload.first() == Some(&b':') {
                (parse_hex(payload)?, Vec::new())
            } else {
                (Vec::new(), payload.to_vec())
            };
            sections.push(FlashSection { name, version: (h[8], h[9]), device: h[48], data_type, pages, raw });
            i = end;
        }
        if sections.is_empty() {
            return Err(if d.starts_with(SIG_FLASH) { FileError::Truncated("flash header") } else { FileError::BadSignature });
        }
        Ok(Self { sections })
    }
}

fn parse_hex(text: &[u8]) -> Result<Vec<FlashPage>, FileError> {
    let mut pages: Vec<FlashPage> = Vec::new();
    let mut page: u16 = 0;
    for (n, line) in text.split(|&b| b == b'\n').enumerate() {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let bad = || FileError::BadHex(n + 1);
        let hex = line.strip_prefix(b":").ok_or_else(bad)?;
        if hex.len() < 10 || hex.len() % 2 != 0 {
            return Err(bad());
        }
        let bytes: Vec<u8> = hex
            .chunks(2)
            .map(|c| std::str::from_utf8(c).ok().and_then(|s| u8::from_str_radix(s, 16).ok()))
            .collect::<Option<_>>()
            .ok_or_else(bad)?;
        let count = bytes[0] as usize;
        if bytes.len() != count + 5 {
            return Err(bad());
        }
        let addr = u16::from_be_bytes([bytes[1], bytes[2]]) as usize;
        let data = &bytes[4..4 + count];
        match bytes[3] {
            0x00 => {
                let off = addr & 0x3FFF;
                let p = match pages.iter_mut().position(|p| p.page == page) {
                    Some(ix) => &mut pages[ix],
                    None => {
                        pages.push(FlashPage { page, data: vec![0xFF; 0x4000], used: 0 });
                        pages.last_mut().unwrap()
                    }
                };
                let end = (off + count).min(0x4000);
                p.data[off..end].copy_from_slice(&data[..end - off]);
                p.used = p.used.max(end);
            }
            0x01 => break,
            0x02 if count == 2 => page = u16::from_be_bytes([data[0], data[1]]),
            _ => {}
        }
    }
    Ok(pages)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> VarFile {
        VarFile::new(vec![
            VarEntry { var_type: VarType::PROGRAM, name: b"HELLO".to_vec(), version: 0, archived: false, data: vec![3, 0, 0xDE, 0x2A, 0x48] },
            VarEntry { var_type: VarType::APPVAR, name: b"SAVE".to_vec(), version: 0, archived: true, data: vec![1, 0, 0x99] },
        ])
    }

    #[test]
    fn var_file_roundtrip() {
        let f = sample();
        let bytes = f.to_bytes();
        assert_eq!(&bytes[..8], SIG_83F);
        let back = VarFile::parse(&bytes).unwrap();
        assert!(back.checksum_ok);
        assert_eq!(back, f);
    }

    #[test]
    fn trim_keeps_two_byte_token_names() {
        assert_eq!(trim_name(b"HELLO\0\0\0"), b"HELLO");
        assert_eq!(trim_name(&[b'A', 0, 0]), [b'A']);
        assert_eq!(trim_name(&[0x5D, 0, 0, 0, 0, 0, 0, 0]), [0x5D, 0]); // L₁
        assert_eq!(trim_name(&[0x5D, 0, 0]), [0x5D, 0]); // L₁ as the VAT stores it
        assert_eq!(trim_name(&[0x5D, b'A', b'B', 0]), [0x5D, b'A', b'B']);
        assert_eq!(trim_name(&[0x5C, 0, 0]), [0x5C, 0]); // [A]
        assert_eq!(trim_name(&[0xAA, 0, 0]), [0xAA, 0]); // Str1
        assert_eq!(trim_name(&[0x5E, 0x10, 0]), [0x5E, 0x10]); // Y₁
    }

    #[test]
    fn bad_checksum_still_parses() {
        let mut bytes = sample().to_bytes();
        let n = bytes.len();
        bytes[n - 1] ^= 0xFF;
        let back = VarFile::parse(&bytes).unwrap();
        assert!(!back.checksum_ok);
        assert_eq!(back.entries.len(), 2);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(TiFile::parse(b"hello world").unwrap_err(), FileError::BadSignature);
        assert!(VarFile::parse(&sample().to_bytes()[..60]).is_err());
    }

    #[test]
    fn intel_hex_pages() {
        let hex = b":0200000200001C\r\n:04400000800F0000AD\r\n:0200000200017B\r\n:02400000AABBDF\r\n:00000001FF\r\n";
        let pages = parse_hex(hex).unwrap();
        assert_eq!(pages.len(), 2);
        assert_eq!(pages[0].page, 0);
        assert_eq!(&pages[0].data[..4], &[0x80, 0x0F, 0x00, 0x00]);
        assert_eq!(pages[0].used, 4);
        assert_eq!(pages[1].page, 1);
        assert_eq!(&pages[1].data[..3], &[0xAA, 0xBB, 0xFF]);
    }
}

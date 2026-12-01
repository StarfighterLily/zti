//! Operations on a calculator shared by the GUI, the MCP server and the test runner.

use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use zti_core::keypad::keys_for_char;
use zti_core::lcd::{LCD_HEIGHT, LCD_WIDTH};
use zti_core::link::host::{Host, HostError};
use zti_core::link::monitor::Monitor;
use zti_core::vars::file::flash_type;
use zti_core::vars::{parse_name, tokens, transfer, vat, SendOptions, TiFile, VarEntry, VarType, VatEntry};
use zti_core::{Calc, Key, MASTER_HZ};

/// Whether `data` looks like a TI variable or flash file (as opposed to a ROM or savestate).
pub fn is_ti_file(data: &[u8]) -> bool {
    data.starts_with(b"**TI83") || data.starts_with(b"**TIFL")
}

/// Outcome of sending one object from a file.
#[derive(Clone, Debug, Serialize)]
pub struct Sent {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl std::fmt::Display for Sent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.error {
            None => write!(f, "Sent {} ({})", self.name, self.kind),
            Some(e) => write!(f, "{} ({}): {e}", self.name, self.kind),
        }
    }
}

/// Send every object in a `.8x*` file. An object that cannot be sent is reported in its
/// [`Sent::error`]; the others are still sent.
pub fn send_file(calc: &mut Calc, data: &[u8], opts: &SendOptions) -> Result<Vec<Sent>> {
    let mut out = Vec::new();
    match TiFile::parse(data)? {
        TiFile::Vars(f) => {
            for v in &f.entries {
                let error = transfer::send_var(calc, v, opts).err().map(|e| e.to_string());
                out.push(Sent { name: v.display_name(), kind: v.var_type.to_string(), error });
            }
        }
        TiFile::Flash(f) => {
            for s in &f.sections {
                let (name, error) = match s.data_type {
                    flash_type::APP => match transfer::install_app(calc, s) {
                        Ok(app) => (app.name, None),
                        Err(e) => (s.name.clone(), Some(e.to_string())),
                    },
                    _ => (s.name.clone(), Some("only applications can be installed from flash files".into())),
                };
                out.push(Sent { name, kind: s.type_name().to_string(), error });
            }
        }
    }
    if out.is_empty() {
        bail!("the file contains no variables or applications");
    }
    Ok(out)
}

/// Send the variables in a file through the link port, with TI-OS's own silent-link code.
pub fn send_file_by_link(calc: &mut Calc, data: &[u8]) -> Result<Vec<Sent>> {
    let TiFile::Vars(f) = TiFile::parse(data)? else {
        bail!("only variables can be sent through the link port");
    };
    let mut host = Host::connect(calc)?;
    let mut out = Vec::new();
    for v in &f.entries {
        let r = host.send_var(v);
        out.push(Sent {
            name: v.display_name(),
            kind: v.var_type.to_string(),
            error: r.as_ref().err().map(|e| e.to_string()),
        });
        // After a refusal the calculator still listens; after anything else there is no point.
        if r.is_err_and(|e| !matches!(e, HostError::Refused(_) | HostError::TooLarge)) {
            break;
        }
    }
    host.close()?;
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkLog {
    Packets,
    Bytes,
    Lines,
}

/// The last `max` events of a link, oldest first. `>` is sent by this calculator.
pub fn link_log(m: &Monitor, what: LinkLog, max: usize) -> Vec<String> {
    let ms = |t: u64| t as f64 / (MASTER_HZ as f64 / 1000.0);
    let dir = |outgoing| if outgoing { '>' } else { '<' };
    let mut out: Vec<String> = match what {
        LinkLog::Packets => m
            .packets()
            .rev()
            .take(max)
            .map(|e| format!("{:>11.3} ms {} {}", ms(e.time), dir(e.outgoing), e.packet))
            .collect(),
        LinkLog::Bytes => m
            .bytes()
            .rev()
            .take(max)
            .map(|e| format!("{:>11.3} ms {} {:02X}", ms(e.time), dir(e.outgoing), e.value))
            .collect(),
        LinkLog::Lines => {
            let pulls = |v: u8| ["-", "tip", "ring", "both"][v as usize & 3];
            m.line_events()
                .rev()
                .take(max)
                .map(|e| format!("{:>11.3} ms  we pull {:4}  they pull {:4}", ms(e.time), pulls(e.ours), pulls(e.theirs)))
                .collect()
        }
    };
    out.reverse();
    out
}

/// Variable types matching a user-supplied type name. `program` includes protected programs,
/// `list` complex lists, and so on.
pub fn types_named(name: &str) -> Result<Vec<VarType>> {
    let n = name.trim().to_ascii_lowercase();
    let types: &[VarType] = match n.as_str() {
        "program" | "prgm" => &[VarType::PROGRAM, VarType::PROT_PROGRAM],
        "real" | "number" | "complex" => &[VarType::REAL, VarType::COMPLEX],
        "list" => &[VarType::LIST, VarType::COMPLEX_LIST],
        "equation" => &[VarType::EQUATION, VarType::NEW_EQUATION],
        "matrix" => &[VarType::MATRIX],
        "string" => &[VarType::STRING],
        "picture" => &[VarType::PICTURE],
        "gdb" => &[VarType::GDB],
        "appvar" => &[VarType::APPVAR],
        "group" => &[VarType::GROUP],
        "window" => &[VarType::WINDOW, VarType::ZSTO, VarType::TABLE_RANGE],
        _ => bail!(
            "unknown variable type {name:?} (use program, real, list, matrix, string, equation, picture, gdb, appvar, group or window)"
        ),
    };
    Ok(types.to_vec())
}

/// Find a variable by the name a user would write: `A`, `L1`, `∟DATA`, `[A]`, `Str1`, `Y₁`,
/// `Ans`, `prgmGAME`, or `GAME` for programs and appvars.
pub fn find_var(calc: &Calc, name: &str, type_name: Option<&str>) -> Result<VatEntry> {
    lookup_var(calc, name, type_name)?.ok_or_else(|| anyhow!("there is no variable called {name}"))
}

pub fn lookup_var(calc: &Calc, name: &str, type_name: Option<&str>) -> Result<Option<VatEntry>> {
    let name = name.trim();
    let mut types = type_name.map(types_named).transpose()?;
    let bare = match name.strip_prefix("prgm") {
        Some(rest) if types.is_none() => {
            types = Some(types_named("program")?);
            rest
        }
        _ => name,
    };
    let matches: Vec<VatEntry> = vat::list(calc)?
        .into_iter()
        .filter(|e| types.as_ref().is_none_or(|t| t.contains(&e.var_type)))
        .filter(|e| e.display_name() == bare || parse_name(e.var_type, bare).as_ref() == Some(&e.name))
        .collect();
    if matches.len() > 1 {
        let kinds: Vec<String> = matches.iter().map(|e| e.var_type.to_string()).collect();
        bail!("{name} is ambiguous ({}); give its type", kinds.join(", "));
    }
    Ok(matches.into_iter().next())
}

/// Program text as tokens, accepting Windows line endings and one trailing line break.
pub fn tokenize_source(source: &str) -> Result<Vec<u8>> {
    let text = source.replace("\r\n", "\n");
    Ok(tokens::tokenize(text.strip_suffix('\n').unwrap_or(&text))?)
}

pub fn build_program(name: &str, source: &str, protected: bool, archived: bool) -> Result<VarEntry> {
    let valid = name.chars().next().is_some_and(|c| c.is_ascii_uppercase() || c == 'θ')
        && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == 'θ');
    let bytes = parse_name(VarType::PROGRAM, name)
        .filter(|_| valid)
        .with_context(|| format!("{name:?} is not a program name (1-8 of A-Z, 0-9, θ, not starting with a digit)"))?;
    let mut v = VarEntry::program(&bytes, &tokenize_source(source)?);
    if v.data.len() > 0xFFFF {
        bail!("the program is too large");
    }
    v.archived = archived;
    if protected {
        v.var_type = VarType::PROT_PROGRAM;
    }
    Ok(v)
}

/// Parse a space-separated key script such as `2nd mode 5 add 3 enter`. `5*down` repeats a key.
pub fn parse_keys(script: &str) -> Result<Vec<Key>> {
    let mut out = Vec::new();
    for word in script.split_whitespace() {
        let (count, name) = match word.split_once('*') {
            Some((n, k)) if !n.is_empty() && !k.is_empty() => {
                (n.parse::<usize>().with_context(|| format!("bad repeat count in {word:?}"))?, k)
            }
            _ => (1, word),
        };
        let key = Key::from_name(name).with_context(|| {
            let names: Vec<_> = Key::ALL.iter().map(|k| k.name()).collect();
            format!("unknown key {name:?}; keys are: {}", names.join(" "))
        })?;
        if out.len() + count > 1000 {
            bail!("too many keys (at most 1000 at a time)");
        }
        out.extend(std::iter::repeat_n(key, count));
    }
    if out.is_empty() {
        bail!("no keys given");
    }
    Ok(out)
}

/// The keys that type `text` into the calculator.
pub fn parse_text(text: &str) -> Result<Vec<Key>> {
    let mut out = Vec::new();
    for c in text.chars() {
        out.extend(keys_for_char(c).with_context(|| format!("{c:?} cannot be typed on the keypad"))?);
    }
    if out.is_empty() || out.len() > 1000 {
        bail!("the text must need between 1 and 1000 key presses");
    }
    Ok(out)
}

/// Parse an address or byte given as a JSON-ish string: `9D95`, `0x9D95`, `$9D95` or `9D95h`.
pub fn parse_hex_u16(s: &str) -> Result<u16> {
    let t = s.trim();
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix('$')).unwrap_or(t);
    let t = t.strip_suffix(['h', 'H']).unwrap_or(t);
    u16::from_str_radix(t, 16).with_context(|| format!("{s:?} is not a hexadecimal address"))
}

/// Parse bytes such as `3E05 32 72 98`.
pub fn parse_hex_bytes(s: &str) -> Result<Vec<u8>> {
    let digits: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    if digits.is_empty() || !digits.len().is_multiple_of(2) || !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{s:?} is not a sequence of hexadecimal bytes");
    }
    Ok((0..digits.len()).step_by(2).map(|i| u8::from_str_radix(&digits[i..i + 2], 16).unwrap()).collect())
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
}

/// Encode an LCD image (intensity 0..=1 per pixel) as an enlarged grayscale PNG.
pub fn png(frame: &[f32], scale: usize) -> Result<Vec<u8>> {
    let mut pixels = Vec::with_capacity(LCD_WIDTH * LCD_HEIGHT * scale * scale);
    for row in frame.chunks(LCD_WIDTH) {
        let line: Vec<u8> =
            row.iter().flat_map(|v| std::iter::repeat_n(255 - (v.clamp(0.0, 1.0) * 255.0) as u8, scale)).collect();
        for _ in 0..scale {
            pixels.extend_from_slice(&line);
        }
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, (LCD_WIDTH * scale) as u32, (LCD_HEIGHT * scale) as u32);
    enc.set_color(png::ColorType::Grayscale);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header()?;
    w.write_image_data(&pixels)?;
    w.finish()?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_scripts() {
        assert_eq!(parse_keys("2nd mode 3*down enter").unwrap(), [
            Key::Second, Key::Mode, Key::Down, Key::Down, Key::Down, Key::Enter
        ]);
        // `*` alone is the multiply key.
        assert_eq!(parse_keys("6 * 7").unwrap(), [Key::K6, Key::Mul, Key::K7]);
        assert!(parse_keys("bogus").unwrap_err().to_string().contains("unknown key"));
        assert!(parse_keys("").is_err());
        assert!(parse_keys("99999*down").is_err());
        assert_eq!(parse_text("A1").unwrap(), [Key::Alpha, Key::Math, Key::K1]);
        assert!(parse_text("€").is_err());
    }

    #[test]
    fn hex_input() {
        for s in ["9D95", "0x9d95", "$9D95", "9D95h"] {
            assert_eq!(parse_hex_u16(s).unwrap(), 0x9D95);
        }
        assert!(parse_hex_u16("xyz").is_err());
        assert_eq!(parse_hex_bytes("3E05 C9").unwrap(), [0x3E, 5, 0xC9]);
        assert!(parse_hex_bytes("3E0").is_err());
        assert!(parse_hex_bytes("").is_err());
    }

    #[test]
    fn programs() {
        let p = build_program("HI", "Disp 1\r\nDisp 2\r\n", false, true).unwrap();
        assert_eq!(p.describe(), "Disp 1\nDisp 2");
        assert!(p.archived);
        assert_eq!(build_program("X", "1", true, false).unwrap().var_type, VarType::PROT_PROGRAM);
        for bad in ["", "lower", "1ST", "TOOLONGNAME", "A B"] {
            assert!(build_program(bad, "1", false, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn png_has_the_right_size() {
        let data = png(&[0.5; LCD_WIDTH * LCD_HEIGHT], 3).unwrap();
        let r = png::Decoder::new(std::io::Cursor::new(data)).read_info().unwrap();
        assert_eq!((r.info().width, r.info().height), (288, 192));
    }
}

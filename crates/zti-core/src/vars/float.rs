//! TI floating point: 9 bytes = type/sign, biased exponent, 14 BCD digits.
//!
//! Byte 0: bit 7 = sign, low 5 bits = object type (00 real, 0C complex part).
//! Byte 1: exponent + 80h. Bytes 2-8: mantissa d1.d2d3...d14, two digits per byte.
//! Conversion is done on the decimal digits directly, so it is exact.

/// Size of one TI float in bytes.
pub const FLOAT_LEN: usize = 9;

/// Format a TI float (at least 9 bytes) as decimal text, e.g. `42`, `-0.5`, `1.5E-12`.
pub fn format(b: &[u8]) -> String {
    let neg = b[0] & 0x80 != 0;
    let exp = b[1] as i32 - 0x80;
    let mut digits: Vec<u8> = b[2..9].iter().flat_map(|&x| [x >> 4, x & 0x0F]).collect();
    if digits.iter().any(|&d| d > 9) {
        return format!("<invalid float {:02X?}>", &b[..9]);
    }
    while digits.len() > 1 && digits.last() == Some(&0) {
        digits.pop();
    }
    if digits == [0] {
        return "0".into();
    }
    let ds: String = digits.iter().map(|d| (b'0' + d) as char).collect();
    let body = if (0..14).contains(&exp) {
        let int_len = exp as usize + 1;
        if ds.len() <= int_len {
            format!("{ds}{}", "0".repeat(int_len - ds.len()))
        } else {
            format!("{}.{}", &ds[..int_len], &ds[int_len..])
        }
    } else if (-5..0).contains(&exp) {
        format!("0.{}{ds}", "0".repeat((-exp - 1) as usize))
    } else if ds.len() == 1 {
        format!("{ds}E{exp}")
    } else {
        format!("{}.{}E{exp}", &ds[..1], &ds[1..])
    };
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

/// Format a complex value stored as two consecutive TI floats.
pub fn format_complex(b: &[u8]) -> String {
    let re = format(&b[..9]);
    let im = format(&b[9..18]);
    match (re.as_str(), im.as_str()) {
        (_, "0") => re,
        ("0", _) => format!("{im}𝑖"),
        _ if im.starts_with('-') => format!("{re}{im}𝑖"),
        _ => format!("{re}+{im}𝑖"),
    }
}

/// Parse decimal text (`-12.5`, `3E-7`, `.5`, `1ᴇ3`, `⁻2`) into a TI real (type byte 00).
pub fn parse(text: &str) -> Option<[u8; 9]> {
    let t = text.trim();
    let (neg, t) = match t.strip_prefix(['-', '⁻', '~']) {
        Some(rest) => (true, rest),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let (mant, exp_part) = match t.find(['e', 'E', 'ᴇ']) {
        Some(i) => {
            let skip = t[i..].chars().next()?.len_utf8();
            (&t[..i], Some(&t[i + skip..]))
        }
        None => (t, None),
    };
    let mut exp: i32 = match exp_part {
        Some(e) => {
            let e = e.replacen(['⁻', '~'], "-", 1);
            e.parse().ok()?
        }
        None => 0,
    };
    let mut digits = Vec::new();
    let mut point: Option<usize> = None;
    for c in mant.chars() {
        match c {
            '0'..='9' => digits.push(c as u8 - b'0'),
            '.' if point.is_none() => point = Some(digits.len()),
            _ => return None,
        }
    }
    if digits.is_empty() {
        return None;
    }
    let point = point.unwrap_or(digits.len()) as i32;
    let Some(first) = digits.iter().position(|&d| d != 0) else {
        return Some([0x00, 0x80, 0, 0, 0, 0, 0, 0, 0]);
    };
    // value = 0.d[first..] * 10^(point - first) = d[first].d[first+1].. * 10^(point - first - 1)
    exp += point - first as i32 - 1;
    let mut m: Vec<u8> = digits[first..].to_vec();
    if m.len() > 14 {
        let round_up = m[14] >= 5;
        m.truncate(14);
        if round_up {
            let mut i = 13;
            loop {
                if m[i] < 9 {
                    m[i] += 1;
                    break;
                }
                m[i] = 0;
                if i == 0 {
                    m.insert(0, 1);
                    m.truncate(14);
                    exp += 1;
                    break;
                }
                i -= 1;
            }
        }
    }
    m.resize(14, 0);
    if !(-99..=99).contains(&exp) {
        return None;
    }
    let mut out = [0u8; 9];
    out[0] = if neg { 0x80 } else { 0x00 };
    out[1] = (exp + 0x80) as u8;
    for i in 0..7 {
        out[2 + i] = (m[2 * i] << 4) | m[2 * i + 1];
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_values() {
        assert_eq!(format(&[0x00, 0x81, 0x42, 0, 0, 0, 0, 0, 0]), "42");
        assert_eq!(format(&[0x80, 0x7F, 0x50, 0, 0, 0, 0, 0, 0]), "-0.5");
        assert_eq!(format(&[0x00, 0x80, 0x31, 0x41, 0x59, 0x26, 0x53, 0x58, 0x98]), "3.1415926535898");
        assert_eq!(format(&[0x00, 0x74, 0x15, 0, 0, 0, 0, 0, 0]), "1.5E-12");
        assert_eq!(format(&[0x00, 0x8E, 0x10, 0, 0, 0, 0, 0, 0]), "1E14");
        assert_eq!(format(&[0x00, 0x80, 0, 0, 0, 0, 0, 0, 0]), "0");
        assert_eq!(format(&[0x00, 0x7E, 0x25, 0, 0, 0, 0, 0, 0]), "0.025");
    }

    #[test]
    fn parse_values() {
        assert_eq!(parse("42").unwrap(), [0x00, 0x81, 0x42, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse("-0.5").unwrap(), [0x80, 0x7F, 0x50, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse("1.5E-12").unwrap(), [0x00, 0x74, 0x15, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse("0.000").unwrap(), [0x00, 0x80, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(parse(".25").unwrap(), [0x00, 0x7F, 0x25, 0, 0, 0, 0, 0, 0]);
        // rounding to 14 digits, with carry into the exponent
        assert_eq!(parse("99999999999999.5").unwrap(), [0x00, 0x8E, 0x10, 0, 0, 0, 0, 0, 0]);
        assert!(parse("1E100").is_none());
        assert!(parse("abc").is_none());
        for s in ["123.456", "-7", "1E-99", "0.0001", "6.02214076E23"] {
            assert_eq!(format(&parse(s).unwrap()), s);
        }
    }

    #[test]
    fn complex() {
        let mut c = [0u8; 18];
        c[..9].copy_from_slice(&parse("3").unwrap());
        c[9..].copy_from_slice(&parse("-4").unwrap());
        c[0] |= 0x0C;
        c[9] |= 0x0C;
        assert_eq!(format_complex(&c), "3-4𝑖");
    }
}

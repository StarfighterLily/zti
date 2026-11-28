//! TI-83+/84+ BASIC tokens: detokenizing (bytes → text) and tokenizing (text → bytes).
//!
//! Text uses the calculator's own glyphs where it has them (`→`, `≤`, `θ`, `L₁`, `ᴇ`, ...).
//! A few ASCII spellings are also accepted when tokenizing (`->`, `<=`, `>=`, `!=`, `L1`..`L6`,
//! `~` for negation, `theta`). Bytes that are not a known token are written as `\xHH`, which the
//! tokenizer reads back, so any byte string survives a round trip.
//!
//! Some tokens share a glyph (e.g. the statistics variable `a` and the lowercase letter `a`).
//! The tokenizer picks the one that means something outside a string (the statistics variable,
//! the constant `e`, the sequence variables `u`/`v`/`w`); both display identically.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Single-byte tokens. Empty strings are prefixes or unused codes.
#[rustfmt::skip]
const ONE: [&str; 256] = [
    // 00
    "", "►DMS", "►Dec", "►Frac", "→", "Boxplot", "[", "]", "{", "}", "ʳ", "°", "⁻¹", "²", "ᵀ", "³",
    // 10
    "(", ")", "round(", "pxl-Test(", "augment(", "rowSwap(", "row+(", "*row(", "*row+(", "max(", "min(",
    "R►Pr(", "R►Pθ(", "P►Rx(", "P►Ry(", "median(",
    // 20
    "randM(", "mean(", "solve(", "seq(", "fnInt(", "nDeriv(", "", "fMin(", "fMax(", " ", "\"", ",", "𝑖", "!",
    "CubicReg ", "QuartReg ",
    // 30
    "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ".", "ᴇ", " or ", " xor ", ":", "\n",
    // 40
    " and ", "A", "B", "C", "D", "E", "F", "G", "H", "I", "J", "K", "L", "M", "N", "O",
    // 50
    "P", "Q", "R", "S", "T", "U", "V", "W", "X", "Y", "Z", "θ", "", "", "", "prgm",
    // 60
    "", "", "", "", "Radian", "Degree", "Normal", "Sci", "Eng", "Float", "=", "<", ">", "≤", "≥", "≠",
    // 70
    "+", "-", "Ans", "Fix ", "Horiz", "Full", "Func", "Param", "Polar", "Seq", "IndpntAuto", "IndpntAsk",
    "DependAuto", "DependAsk", "", "□",
    // 80
    "﹢", "·", "*", "/", "Trace", "ClrDraw", "ZStandard", "ZTrig", "ZBox", "Zoom In", "Zoom Out", "ZSquare",
    "ZInteger", "ZPrevious", "ZDecimal", "ZoomStat",
    // 90
    "ZoomRcl", "PrintScreen", "ZoomSto", "Text(", " nPr ", " nCr ", "FnOn ", "FnOff ", "StorePic ", "RecallPic ",
    "StoreGDB ", "RecallGDB ", "Line(", "Vertical ", "Pt-On(", "Pt-Off(",
    // A0
    "Pt-Change(", "Pxl-On(", "Pxl-Off(", "Pxl-Change(", "Shade(", "Circle(", "Horizontal ", "Tangent(",
    "DrawInv ", "DrawF ", "", "rand", "π", "getKey", "'", "?",
    // B0
    "⁻", "int(", "abs(", "det(", "identity(", "dim(", "sum(", "prod(", "not(", "iPart(", "fPart(", "",
    "√(", "³√(", "ln(", "e^(",
    // C0
    "log(", "10^(", "sin(", "sin⁻¹(", "cos(", "cos⁻¹(", "tan(", "tan⁻¹(", "sinh(", "sinh⁻¹(", "cosh(",
    "cosh⁻¹(", "tanh(", "tanh⁻¹(", "If ", "Then",
    // D0
    "Else", "While ", "Repeat ", "For(", "End", "Return", "Lbl ", "Goto ", "Pause ", "Stop", "IS>(", "DS<(",
    "Input ", "Prompt ", "Disp ", "DispGraph",
    // E0
    "Output(", "ClrHome", "Fill(", "SortA(", "SortD(", "DispTable", "Menu(", "Send(", "Get(", "PlotsOn ",
    "PlotsOff ", "∟", "Plot1(", "Plot2(", "Plot3(", "",
    // F0
    "^", "×√", "1-Var Stats ", "2-Var Stats ", "LinReg(a+bx) ", "ExpReg ", "LnReg ", "PwrReg ", "Med-Med ",
    "QuadReg ", "ClrList ", "ClrTable", "Histogram", "xyLine", "Scatter", "LinReg(ax+b) ",
];

/// Second byte of 0xBB tokens (0x00..=0xCE).
#[rustfmt::skip]
const BB: [&str; 0xCF] = [
    // 00
    "npv(", "irr(", "bal(", "ΣPrn(", "ΣInt(", "►Nom(", "►Eff(", "dbd(", "lcm(", "gcd(", "randInt(",
    "randBin(", "sub(", "stdDev(", "variance(", "inString(",
    // 10
    "normalcdf(", "invNorm(", "tcdf(", "χ²cdf(", "𝐅cdf(", "binompdf(", "binomcdf(", "poissonpdf(",
    "poissoncdf(", "geometpdf(", "geometcdf(", "normalpdf(", "tpdf(", "χ²pdf(", "𝐅pdf(", "randNorm(",
    // 20
    "tvm_Pmt", "tvm_I%", "tvm_PV", "tvm_N", "tvm_FV", "conj(", "real(", "imag(", "angle(", "cumSum(",
    "expr(", "length(", "ΔList(", "ref(", "rref(", "►Rect",
    // 30
    "►Polar", "e", "SinReg ", "Logistic ", "LinRegTTest ", "ShadeNorm(", "Shade_t(", "Shadeχ²(", "Shade𝐅(",
    "Matr►list(", "List►matr(", "Z-Test(", "T-Test ", "2-SampZTest(", "1-PropZTest(", "2-PropZTest(",
    // 40
    "χ²-Test(", "ZInterval ", "2-SampZInt(", "1-PropZInt(", "2-PropZInt(", "GraphStyle(", "2-SampTTest ",
    "2-Samp𝐅Test ", "TInterval ", "2-SampTInt ", "SetUpEditor ", "Pmt_End", "Pmt_Bgn", "Real", "re^θ𝑖", "a+b𝑖",
    // 50
    "ExprOn", "ExprOff", "ClrAllLists", "GetCalc(", "DelVar ", "Equ►String(", "String►Equ(", "Clear Entries",
    "Select(", "ANOVA(", "ModBoxplot", "NormProbPlot", "", "", "", "",
    // 60
    "", "", "", "", "G-T", "ZoomFit", "DiagnosticOn", "DiagnosticOff", "Archive ", "UnArchive ", "Asm(",
    "AsmComp(", "AsmPrgm", "AsmCmp", "Á", "À",
    // 70
    "Â", "Ä", "á", "à", "â", "ä", "É", "È", "Ê", "Ë", "é", "è", "ê", "ë", "", "Ì",
    // 80
    "Î", "Ï", "í", "ì", "î", "ï", "Ó", "Ò", "Ô", "Ö", "ó", "ò", "ô", "ö", "Ú", "Ù",
    // 90
    "Û", "Ü", "ú", "ù", "û", "ü", "Ç", "ç", "Ñ", "ñ", "´", "`", "¨", "¿", "¡", "α",
    // A0
    "β", "γ", "Δ", "δ", "ε", "λ", "μ", "π", "ρ", "Σ", "", "φ", "Ω", "p̂", "χ", "𝐅",
    // B0
    "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "", "l", "m", "n", "o",
    // C0
    "p", "q", "r", "s", "t", "u", "v", "w", "x", "y", "z", "σ", "τ", "Í", "GarbageCollect",
];

/// Second byte of 0xEF tokens (TI-84+ OS 2.30+).
#[rustfmt::skip]
const EF: [&str; 0x1E] = [
    "setDate(", "setTime(", "checkTmr(", "setDtFmt(", "setTmFmt(", "timeCnv(", "dayOfWk(", "getDtStr(",
    "getTmStr(", "getDate", "getTime", "startTmr", "getDtFmt", "getTmFmt", "isClockOn", "ClockOff",
    "ClockOn", "OpenLib(", "ExecLib", "invT(", "χ²GOF-Test(", "LinRegTInt ", "Manual-Fit ", "ZQuadrant1",
    "ZFrac1/2", "ZFrac1/3", "ZFrac1/4", "ZFrac1/5", "ZFrac1/8", "ZFrac1/10",
];

/// Statistics variables (prefix 0x62), from 0x01.
#[rustfmt::skip]
const STAT: [&str; 0x3C] = [
    "RegEQ", "n", "x̄", "Σx", "Σx²", "Sx", "σx", "minX", "maxX", "minY", "maxY", "ȳ", "Σy", "Σy²", "Sy",
    "σy", "Σxy", "r", "Med", "Q₁", "Q₃", "a", "b", "c", "d", "e", "x₁", "x₂", "x₃", "y₁", "y₂", "y₃", "𝑛",
    "p", "z", "t", "χ²", "𝐅", "df", "p̂", "p̂₁", "p̂₂", "x̄₁", "Sx₁", "n₁", "x̄₂", "Sx₂", "n₂", "Sxp", "lower",
    "upper", "s", "r²", "R²", "Factor df", "Factor SS", "Factor MS", "Error df", "Error SS", "Error MS",
];

/// Window / system variables (prefix 0x63).
#[rustfmt::skip]
const WINDOW: [&str; 0x38] = [
    "ZXscl", "ZYscl", "Xscl", "Yscl", "u(𝑛Min)", "v(𝑛Min)", "u(𝑛-1)", "v(𝑛-1)", "Zu(𝑛Min)", "Zv(𝑛Min)",
    "Xmin", "Xmax", "Ymin", "Ymax", "Tmin", "Tmax", "θmin", "θmax", "ZXmin", "ZXmax", "ZYmin", "ZYmax",
    "Zθmin", "Zθmax", "ZTmin", "ZTmax", "TblStart", "PlotStart", "ZPlotStart", "𝑛Max", "Z𝑛Max", "𝑛Min",
    "Z𝑛Min", "ΔTbl", "Tstep", "θstep", "ZTstep", "Zθstep", "ΔX", "ΔY", "XFact", "YFact", "TblInput", "𝗡",
    "I%", "PV", "PMT", "FV", "P/Y", "C/Y", "w(𝑛Min)", "Zw(𝑛Min)", "PlotStep", "ZPlotStep", "Xres", "ZXres",
];

/// Graph format settings (prefix 0x7E).
#[rustfmt::skip]
const GFORMAT: [&str; 0x13] = [
    "Sequential", "Simul", "PolarGC", "RectGC", "CoordOn", "CoordOff", "Connected", "Dot", "AxesOn",
    "AxesOff", "GridOn", "GridOff", "LabelOn", "LabelOff", "Web", "Time", "uvAxes", "vwAxes", "uwAxes",
];

/// Glyph strings for subscript digits 1..9 (index 0 unused).
const SUB: [&str; 10] = ["₀", "₁", "₂", "₃", "₄", "₅", "₆", "₇", "₈", "₉"];

/// Is `b` the first byte of a two-byte token?
pub fn is_prefix(b: u8) -> bool {
    matches!(b, 0x5C..=0x5E | 0x60..=0x63 | 0x7E | 0xAA | 0xBB | 0xEF)
}

/// Text for a two-byte token, if known.
fn two_byte(prefix: u8, b: u8) -> Option<String> {
    let s = |x: &str| Some(x.to_string());
    let digit10 = |b: u8| if b < 9 { (b + 1).to_string() } else { "0".to_string() };
    match prefix {
        0x5C if b <= 9 => Some(format!("[{}]", (b'A' + b) as char)),
        0x5D if b <= 5 => Some(format!("L{}", SUB[b as usize + 1])),
        0x5E => match b {
            0x10..=0x19 => Some(format!("Y{}", SUB[if b == 0x19 { 0 } else { (b - 0x10 + 1) as usize }])),
            0x20..=0x2B => {
                let n = (b - 0x20) / 2 + 1;
                Some(format!("{}{}ᴛ", if b & 1 == 0 { 'X' } else { 'Y' }, SUB[n as usize]))
            }
            0x40..=0x45 => Some(format!("r{}", SUB[(b - 0x40 + 1) as usize])),
            0x80 => s("u"),
            0x81 => s("v"),
            0x82 => s("w"),
            _ => None,
        },
        0x60 if b <= 9 => Some(format!("Pic{}", digit10(b))),
        0x61 if b <= 9 => Some(format!("GDB{}", digit10(b))),
        0xAA if b <= 9 => Some(format!("Str{}", digit10(b))),
        0x62 if (1..=STAT.len() as u8).contains(&b) => s(STAT[b as usize - 1]),
        0x63 => WINDOW.get(b as usize).and_then(|t| s(t)),
        0x7E => GFORMAT.get(b as usize).and_then(|t| s(t)),
        0xBB => BB.get(b as usize).filter(|t| !t.is_empty()).and_then(|t| s(t)),
        0xEF => EF.get(b as usize).and_then(|t| s(t)),
        _ => None,
    }
}

/// One decoded token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    /// The token's bytes (1 or 2).
    pub bytes: Vec<u8>,
    /// Display text; `\xHH` escapes for unknown bytes.
    pub text: String,
}

/// Split token bytes into tokens.
pub fn tokens(data: &[u8]) -> Vec<Token> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        if is_prefix(b) && i + 1 < data.len() {
            // Unknown two-byte tokens stay one unit: both bytes are escaped.
            let text = two_byte(b, data[i + 1]).unwrap_or_else(|| format!("\\x{b:02X}\\x{:02X}", data[i + 1]));
            out.push(Token { bytes: data[i..i + 2].to_vec(), text });
            i += 2;
            continue;
        }
        let text = match ONE[b as usize] {
            "" => format!("\\x{b:02X}"),
            t => t.to_string(),
        };
        out.push(Token { bytes: vec![b], text });
        i += 1;
    }
    out
}

/// Convert token bytes to text. Newline tokens become `\n`.
pub fn detokenize(data: &[u8]) -> String {
    tokens(data).into_iter().map(|t| t.text).collect()
}

/// Token texts that are *not* produced by the tokenizer because they would swallow ordinary
/// variable products (e.g. `PV` = P×V).
const NOT_TOKENIZED: &[&str] = &["PV", "FV", "PMT", "P/Y", "C/Y", "G-T"];

struct Reverse {
    map: HashMap<String, Vec<u8>>,
    /// Longest token text, in chars.
    max_chars: usize,
}

fn reverse() -> &'static Reverse {
    static R: OnceLock<Reverse> = OnceLock::new();
    R.get_or_init(|| {
        let mut map: HashMap<String, Vec<u8>> = HashMap::new();
        let mut add = |text: String, bytes: Vec<u8>| {
            if !text.is_empty() && !NOT_TOKENIZED.contains(&text.as_str()) {
                map.entry(text).or_insert(bytes);
            }
        };
        for (b, t) in ONE.iter().enumerate() {
            add(t.to_string(), vec![b as u8]);
        }
        // Order matters for shared glyphs: earlier entries win.
        add("e".into(), vec![0xBB, 0x31]);
        for prefix in [0x5C, 0x5D, 0x5E, 0x60, 0x61, 0xAA, 0x62, 0x63, 0x7E, 0xEF, 0xBB] {
            for b in 0..=255u8 {
                if let Some(t) = two_byte(prefix, b) {
                    add(t, vec![prefix, b]);
                }
            }
        }
        // ASCII conveniences.
        for (alias, bytes) in [
            ("->", vec![0x04]),
            ("<=", vec![0x6D]),
            (">=", vec![0x6E]),
            ("!=", vec![0x6F]),
            ("~", vec![0xB0]),
            ("theta", vec![0x5B]),
            ("\r\n", vec![0x3F]),
        ] {
            add(alias.into(), bytes);
        }
        for n in 0..6u8 {
            add(format!("L{}", n + 1), vec![0x5D, n]);
        }
        let max_chars = map.keys().map(|k| k.chars().count()).max().unwrap_or(1);
        Reverse { map, max_chars }
    })
}

/// Convert text to token bytes using greedy longest match.
///
/// Tokens whose text ends in a space (`Disp `, `Pause `, ...) also match without the space at
/// the end of a line or statement, so `Pause` on its own line is the `Pause ` token.
/// Fails on characters that are not part of any token.
pub fn tokenize(text: &str) -> Result<Vec<u8>, TokenizeError> {
    let r = reverse();
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    let mut line = 1;
    let mut buf = String::new();
    while i < chars.len() {
        // \xHH escape
        if chars[i] == '\\' && chars.get(i + 1) == Some(&'x') && i + 4 <= chars.len() {
            let hex: String = chars[i + 2..i + 4].iter().collect();
            if let Ok(b) = u8::from_str_radix(&hex, 16) {
                out.push(b);
                i += 4;
                continue;
            }
        }
        let mut best: Option<(usize, &Vec<u8>)> = None;
        let max = r.max_chars.min(chars.len() - i);
        for len in (1..=max).rev() {
            buf.clear();
            buf.extend(&chars[i..i + len]);
            if let Some(bytes) = r.map.get(&buf) {
                best = Some((len, bytes));
                break;
            }
            // `Pause` at end of statement → `Pause `
            let next = chars.get(i + len).copied();
            if matches!(next, None | Some('\n') | Some('\r') | Some(':')) {
                buf.push(' ');
                if let Some(bytes) = r.map.get(&buf) {
                    best = Some((len, bytes));
                    break;
                }
            }
        }
        match best {
            Some((len, bytes)) => {
                if bytes == &[0x3F] {
                    line += 1;
                }
                out.extend_from_slice(bytes);
                i += len;
            }
            None => return Err(TokenizeError { line, ch: chars[i] }),
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TokenizeError {
    pub line: usize,
    pub ch: char,
}

impl std::fmt::Display for TokenizeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "line {}: no token for {:?}", self.line, self.ch)
    }
}
impl std::error::Error for TokenizeError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detokenize_basic() {
        let prog = [0xDE, 0x2A, 0x48, 0xBB, 0xB4, 0x2A, 0x3F, 0x37, 0x82, 0x36, 0x04, 0x41, 0x3F, 0x5D, 0x00, 0xD8];
        assert_eq!(detokenize(&prog), "Disp \"He\"\n7*6→A\nL₁Pause ");
    }

    #[test]
    fn tokenize_roundtrip() {
        let src = "ClrHome\nFor(I,1,10\nOutput(1,1,I²\nEnd\nIf A≤B and not(C\nThen\nDisp \"HI\",Str1,[A],Y₁\nEnd\n{1,2}→L₁\nPause\nrandInt(1,6→X";
        let bytes = tokenize(src).unwrap();
        assert_eq!(bytes[..2], [0xE1, 0x3F]);
        assert!(bytes.windows(2).any(|w| w == [0xD8, 0x3F]), "bare Pause becomes the Pause token");
        let back = detokenize(&bytes);
        assert_eq!(back, src.replace("Pause\n", "Pause \n"));
    }

    #[test]
    fn ascii_aliases_and_escapes() {
        assert_eq!(tokenize("1->A").unwrap(), [0x31, 0x04, 0x41]);
        assert_eq!(tokenize("L1").unwrap(), [0x5D, 0x00]);
        assert_eq!(tokenize("~5").unwrap(), [0xB0, 0x35]);
        assert_eq!(tokenize("\\x00\\xFF").unwrap(), [0x00, 0xFF]);
        assert_eq!(detokenize(&[0x00, 0xBB, 0xFE]), "\\x00\\xBB\\xFE");
        assert_eq!(tokenize("PV").unwrap(), [0x50, 0x56]);
    }

    #[test]
    fn shared_glyphs_prefer_meaningful_token() {
        assert_eq!(tokenize("e").unwrap(), [0xBB, 0x31]);
        assert_eq!(tokenize("a").unwrap(), [0x62, 0x16]);
        assert_eq!(tokenize("u").unwrap(), [0x5E, 0x80]);
        assert_eq!(tokenize("h").unwrap(), [0xBB, 0xB7]);
        assert_eq!(tokenize("π").unwrap(), [0xAC]);
    }

    #[test]
    fn every_known_token_roundtrips_or_is_aliased() {
        for b in 0..=255u8 {
            if is_prefix(b) {
                for c in 0..=255u8 {
                    if let Some(t) = two_byte(b, c) {
                        let back = tokenize(&t).unwrap();
                        assert_eq!(detokenize(&back), t, "token {b:02X}{c:02X}");
                    }
                }
            } else if !ONE[b as usize].is_empty() {
                assert_eq!(tokenize(ONE[b as usize]).unwrap(), [b], "token {b:02X}");
            }
        }
    }
}

//! Keypad matrix (7 groups x 8 bits) plus the separately-wired ON key.

use serde::{Deserialize, Serialize};

/// A physical key, identified by its matrix position. The discriminant is the
/// TI-OS `GetCSC` scan code (`group * 8 + bit + 1`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum Key {
    Down = 0x01,
    Left = 0x02,
    Right = 0x03,
    Up = 0x04,
    Enter = 0x09,
    Add = 0x0A,
    Sub = 0x0B,
    Mul = 0x0C,
    Div = 0x0D,
    Power = 0x0E,
    Clear = 0x0F,
    Neg = 0x11,
    K3 = 0x12,
    K6 = 0x13,
    K9 = 0x14,
    RParen = 0x15,
    Tan = 0x16,
    Vars = 0x17,
    Dot = 0x19,
    K2 = 0x1A,
    K5 = 0x1B,
    K8 = 0x1C,
    LParen = 0x1D,
    Cos = 0x1E,
    Prgm = 0x1F,
    Stat = 0x20,
    K0 = 0x21,
    K1 = 0x22,
    K4 = 0x23,
    K7 = 0x24,
    Comma = 0x25,
    Sin = 0x26,
    Apps = 0x27,
    XtThetaN = 0x28,
    Sto = 0x2A,
    Ln = 0x2B,
    Log = 0x2C,
    Square = 0x2D,
    Recip = 0x2E,
    Math = 0x2F,
    Alpha = 0x30,
    Graph = 0x31,
    Trace = 0x32,
    Zoom = 0x33,
    Window = 0x34,
    YEqu = 0x35,
    Second = 0x36,
    Mode = 0x37,
    Del = 0x38,
    /// The ON key is not part of the matrix; it is wired to port 04 and the interrupt controller.
    On = 0xFF,
}

impl Key {
    pub const ALL: [Key; 50] = [
        Key::Down, Key::Left, Key::Right, Key::Up, Key::Enter, Key::Add, Key::Sub, Key::Mul,
        Key::Div, Key::Power, Key::Clear, Key::Neg, Key::K3, Key::K6, Key::K9, Key::RParen,
        Key::Tan, Key::Vars, Key::Dot, Key::K2, Key::K5, Key::K8, Key::LParen, Key::Cos,
        Key::Prgm, Key::Stat, Key::K0, Key::K1, Key::K4, Key::K7, Key::Comma, Key::Sin,
        Key::Apps, Key::XtThetaN, Key::Sto, Key::Ln, Key::Log, Key::Square, Key::Recip,
        Key::Math, Key::Alpha, Key::Graph, Key::Trace, Key::Zoom, Key::Window, Key::YEqu,
        Key::Second, Key::Mode, Key::Del, Key::On,
    ];

    /// (group, bit) in the key matrix, or `None` for ON.
    pub fn matrix(self) -> Option<(u8, u8)> {
        match self {
            Key::On => None,
            k => {
                let c = k as u8 - 1;
                Some((c >> 3, c & 7))
            }
        }
    }

    pub fn scan_code(self) -> u8 {
        self as u8
    }

    /// Canonical lowercase name, as used by scripts and the MCP interface.
    pub fn name(self) -> &'static str {
        use Key::*;
        match self {
            Down => "down", Left => "left", Right => "right", Up => "up", Enter => "enter",
            Add => "add", Sub => "sub", Mul => "mul", Div => "div", Power => "power",
            Clear => "clear", Neg => "neg", K3 => "3", K6 => "6", K9 => "9", RParen => "rparen",
            Tan => "tan", Vars => "vars", Dot => "dot", K2 => "2", K5 => "5", K8 => "8",
            LParen => "lparen", Cos => "cos", Prgm => "prgm", Stat => "stat", K0 => "0",
            K1 => "1", K4 => "4", K7 => "7", Comma => "comma", Sin => "sin", Apps => "apps",
            XtThetaN => "xt", Sto => "sto", Ln => "ln", Log => "log", Square => "square",
            Recip => "recip", Math => "math", Alpha => "alpha", Graph => "graph",
            Trace => "trace", Zoom => "zoom", Window => "window", YEqu => "y=",
            Second => "2nd", Mode => "mode", Del => "del", On => "on",
        }
    }

    /// Parse a key name (canonical names plus common aliases).
    pub fn from_name(s: &str) -> Option<Key> {
        let s = s.trim().to_ascii_lowercase();
        let alias = match s.as_str() {
            "+" | "plus" => Some(Key::Add),
            "-" | "minus" => Some(Key::Sub),
            "*" | "times" => Some(Key::Mul),
            "/" | "divide" => Some(Key::Div),
            "^" | "pow" => Some(Key::Power),
            "(-)" | "negate" | "chs" => Some(Key::Neg),
            "(" => Some(Key::LParen),
            ")" => Some(Key::RParen),
            "." | "decimal" => Some(Key::Dot),
            "," => Some(Key::Comma),
            "second" => Some(Key::Second),
            "yequ" | "y" => Some(Key::YEqu),
            "x" | "xttn" | "x,t,theta,n" => Some(Key::XtThetaN),
            "store" | "->" => Some(Key::Sto),
            "x^2" | "x2" => Some(Key::Square),
            "x^-1" | "inverse" => Some(Key::Recip),
            "delete" => Some(Key::Del),
            "matrix" => Some(Key::Apps),
            "return" => Some(Key::Enter),
            _ => None,
        };
        alias.or_else(|| Key::ALL.iter().copied().find(|k| k.name() == s))
    }
}

/// The key presses that type `c` from the TI-OS home screen / editor in normal
/// (non-alpha-locked) mode. Letters are typed as ALPHA + key.
pub fn keys_for_char(c: char) -> Option<Vec<Key>> {
    use Key::*;
    let direct = |k: Key| Some(vec![k]);
    let alpha = |k: Key| Some(vec![Alpha, k]);
    let second = |k: Key| Some(vec![Second, k]);
    match c.to_ascii_uppercase() {
        '0' => direct(K0),
        '1' => direct(K1),
        '2' => direct(K2),
        '3' => direct(K3),
        '4' => direct(K4),
        '5' => direct(K5),
        '6' => direct(K6),
        '7' => direct(K7),
        '8' => direct(K8),
        '9' => direct(K9),
        '+' => direct(Add),
        '-' => direct(Sub),
        '*' => direct(Mul),
        '/' => direct(Div),
        '^' => direct(Power),
        '(' => direct(LParen),
        ')' => direct(RParen),
        '.' => direct(Dot),
        ',' => direct(Comma),
        '~' => direct(Neg),
        '\n' => direct(Enter),
        '{' => second(LParen),
        '}' => second(RParen),
        '[' => second(Mul),
        ']' => second(Sub),
        'A' => alpha(Math),
        'B' => alpha(Apps),
        'C' => alpha(Prgm),
        'D' => alpha(Recip),
        'E' => alpha(Sin),
        'F' => alpha(Cos),
        'G' => alpha(Tan),
        'H' => alpha(Power),
        'I' => alpha(Square),
        'J' => alpha(Comma),
        'K' => alpha(LParen),
        'L' => alpha(RParen),
        'M' => alpha(Div),
        'N' => alpha(Log),
        'O' => alpha(K7),
        'P' => alpha(K8),
        'Q' => alpha(K9),
        'R' => alpha(Mul),
        'S' => alpha(Ln),
        'T' => alpha(K4),
        'U' => alpha(K5),
        'V' => alpha(K6),
        'W' => alpha(Sub),
        'X' => alpha(Sto),
        'Y' => alpha(K1),
        'Z' => alpha(K2),
        ' ' => alpha(K0),
        ':' => alpha(Dot),
        '?' => alpha(Neg),
        '"' => alpha(Add),
        _ => None,
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Keypad {
    /// Pressed bits per group (1 = pressed).
    pub groups: [u8; 8],
    /// Last value written to port 01 (0 bits select groups).
    pub mask: u8,
    pub on: bool,
}

impl Keypad {
    pub fn set(&mut self, key: Key, down: bool) {
        match key.matrix() {
            None => self.on = down,
            Some((g, b)) => {
                if down {
                    self.groups[g as usize] |= 1 << b;
                } else {
                    self.groups[g as usize] &= !(1 << b);
                }
            }
        }
    }

    pub fn is_down(&self, key: Key) -> bool {
        match key.matrix() {
            None => self.on,
            Some((g, b)) => self.groups[g as usize] & (1 << b) != 0,
        }
    }

    pub fn release_all(&mut self) {
        self.groups = [0; 8];
        self.on = false;
    }

    /// Port 01 read: active-low key bits for all selected groups.
    pub fn read(&self) -> u8 {
        let mut v = 0u8;
        for g in 0..7 {
            if self.mask & (1 << g) == 0 {
                v |= self.groups[g];
            }
        }
        !v
    }

    pub fn write(&mut self, v: u8) {
        self.mask = v;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matrix_read() {
        let mut k = Keypad::default();
        k.set(Key::Enter, true);
        k.write(0xFD);
        assert_eq!(k.read(), 0xFE);
        k.write(0xFE);
        assert_eq!(k.read(), 0xFF);
        k.write(0x00);
        assert_eq!(k.read(), 0xFE);
    }

    #[test]
    fn names_roundtrip() {
        for k in Key::ALL {
            assert_eq!(Key::from_name(k.name()), Some(k), "{:?}", k);
        }
        assert_eq!(Key::Del.matrix(), Some((6, 7)));
        assert_eq!(Key::Down.matrix(), Some((0, 0)));
    }
}

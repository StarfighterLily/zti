//! Reading text off the LCD.
//!
//! TI-OS's own text buffer (`textShadow`) is not maintained by MathPrint OS versions or by
//! programs that draw text themselves, so zTI recognises the pixels instead, using the large
//! (5x7) font found in the loaded ROM. Lines may be anywhere on the screen; small-font text
//! (graph labels, `Text(` output) is not recognised.

use serde::{Deserialize, Serialize};

use crate::lcd::{LCD_HEIGHT, LCD_WIDTH};
use crate::Calc;

pub const COLS: usize = 16;
pub const ROWS: usize = 8;
const CELL_W: usize = 6;
const CELL_H: usize = 8;
const GLYPH_W: usize = 5;
const GLYPH_H: usize = 7;

/// Stands in for a cell whose pixels match no glyph.
pub const UNKNOWN: char = '\u{FFFD}';

/// Seven rows of five pixels (bit 4 = leftmost).
type Glyph = [u8; GLYPH_H];

const GLYPH_A: Glyph = [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11];
const GLYPH_B: Glyph = [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E];

/// The calculator's large font, located in flash.
#[derive(Clone, Debug)]
pub struct Font {
    glyphs: Vec<(Glyph, char)>,
}

impl Font {
    /// Find the large font in a flash image by its `A` and `B` glyphs. OS versions store one
    /// glyph every 7 or 8 bytes.
    pub fn find(flash: &[u8]) -> Option<Font> {
        let at = |pos: usize, g: &Glyph| flash.get(pos..pos + GLYPH_H) == Some(g);
        for pos in 0..flash.len() {
            if flash[pos] != GLYPH_A[0] || !at(pos, &GLYPH_A) {
                continue;
            }
            for stride in [7, 8] {
                if at(pos + stride, &GLYPH_B) {
                    return Self::extract(flash, pos.checked_sub(0x41 * stride)?, stride);
                }
            }
        }
        None
    }

    fn extract(flash: &[u8], base: usize, stride: usize) -> Option<Font> {
        let mut glyphs: Vec<(Glyph, char)> = Vec::new();
        // Plain ASCII first, so it wins over look-alikes elsewhere in the character set.
        for code in (0x20..0x7F).chain(0x01..0x20).chain(0x7F..=0xE7) {
            let Some(c) = char_for_code(code) else { continue };
            let src = flash.get(base + code as usize * stride..)?.get(..GLYPH_H)?;
            let mut g = [0; GLYPH_H];
            for (d, s) in g.iter_mut().zip(src) {
                *d = s & 0x1F;
            }
            if !glyphs.iter().any(|(have, _)| *have == g) {
                glyphs.push((g, c));
            }
        }
        Some(Font { glyphs })
    }

    fn lookup(&self, g: &Glyph) -> Option<char> {
        self.glyphs.iter().find(|(have, _)| have == g).map(|(_, c)| *c)
    }
}

/// Unicode equivalent of a large-font character code.
fn char_for_code(code: u8) -> Option<char> {
    const LOW: [char; 0x20] = [
        '\0', 'n', 'u', 'v', 'w', '►', '⬆', '⬇', '∫', '×', '□', '﹢', '·', 'ᴛ', '³', 'F', '√', '⁻', '²', '∠', '°',
        'ʳ', 'ᵀ', '≤', '≠', '≥', '⁻', 'ᴇ', '→', '⑽', '↑', '↓',
    ];
    const HIGH: [char; 0x52] = [
        '=', '₀', '₁', '₂', '₃', '₄', '₅', '₆', '₇', '₈', '₉', 'Á', 'À', 'Â', 'Ä', 'á', 'à', 'â', 'ä', 'É', 'È', 'Ê',
        'Ë', 'é', 'è', 'ê', 'ë', 'Í', 'Ì', 'Î', 'Ï', 'í', 'ì', 'î', 'ï', 'Ó', 'Ò', 'Ô', 'Ö', 'ó', 'ò', 'ô', 'ö', 'Ú',
        'Ù', 'Û', 'Ü', 'ú', 'ù', 'û', 'ü', 'Ç', 'ç', 'Ñ', 'ñ', '´', '`', '¨', '¿', '¡', 'α', 'β', 'γ', 'Δ', 'δ', 'ε',
        '[', 'λ', 'μ', 'π', 'ρ', 'Σ', 'σ', 'τ', 'φ', 'Ω', 'x', 'y', 'ˣ', '…', '◄', '■',
    ];
    Some(match code {
        0 => return None,
        0x01..=0x1F => LOW[code as usize],
        0x24 => '⁴',
        0x5B => 'θ',
        0x20..=0x7E => code as char,
        0x7F..=0xD0 => HIGH[code as usize - 0x7F],
        0xD3 => '²',
        0xD4 => 'º',
        0xD5 => '³',
        0xD7 => 'i',
        0xD8 => 'p',
        0xD9 => 'χ',
        0xDA => 'F',
        0xDB => 'e',
        0xDC => '∟',
        0xDD => 'N',
        0xE0..=0xE3 => '█', // insert cursors: plain, 2ND, ALPHA, lowercase
        0xE4..=0xE7 => '_', // overwrite cursors
        _ => return None,
    })
}

/// A run of inverse-video text, e.g. the selected menu entry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Highlight {
    pub row: usize,
    pub col: usize,
    pub text: String,
}

/// One row of cells whose top pixel row is `y`.
struct Line {
    y: usize,
    chars: String,
    highlights: Vec<Highlight>,
    unknown: usize,
    text: usize,
}

impl Line {
    /// The line's cells start `shift` pixels (less than a cell) from the left edge.
    fn read(frame: &[u8], font: &Font, y: usize, shift: usize) -> Line {
        let mut l = Line { y, chars: String::new(), highlights: Vec::new(), unknown: 0, text: 0 };
        let mut highlight: Option<Highlight> = None;
        // A shift of most of a cell is closer to the next column.
        let first_col = (shift > CELL_W / 2) as usize;
        l.chars.extend(std::iter::repeat_n(' ', first_col));
        for col in 0..(LCD_WIDTH - shift - GLYPH_W) / CELL_W + 1 {
            let mut g: Glyph = [0; GLYPH_H];
            for (dy, bits) in g.iter_mut().enumerate() {
                let at = (y + dy) * LCD_WIDTH + shift + col * CELL_W;
                *bits = frame[at..at + GLYPH_W].iter().fold(0, |v, &p| v << 1 | (p != 0) as u8);
            }
            let inverse = g.map(|b| b ^ 0x1F);
            let (c, inverted) = match (font.lookup(&g), font.lookup(&inverse)) {
                (Some(c), _) => (c, false),
                (None, Some(' ')) => ('█', false), // cursor block
                (None, Some(c)) => (c, true),
                (None, None) => (UNKNOWN, false),
            };
            match c {
                ' ' => {}
                UNKNOWN => l.unknown += 1,
                _ => l.text += 1,
            }
            if inverted {
                highlight.get_or_insert_with(|| Highlight { row: 0, col: first_col + col, text: String::new() }).text.push(c);
            } else {
                l.highlights.extend(highlight.take());
            }
            l.chars.push(c);
        }
        l.highlights.extend(highlight);
        l
    }

    /// How convincing this reading is.
    fn score(&self) -> i32 {
        self.text as i32 - 2 * self.unknown as i32
    }
}

/// The best-scoring set of non-overlapping lines at any height.
fn free_layout(frame: &[u8], font: &Font) -> Vec<Line> {
    let last = LCD_HEIGHT - GLYPH_H;
    let mut lines: Vec<Option<Line>> = (0..=last)
        .map(|y| {
            let shifts = (0..CELL_W).map(|shift| Line::read(frame, font, y, shift));
            shifts.reduce(|best, l| if l.score() > best.score() { l } else { best })
        })
        .collect();
    // best[y]: best total using pixel rows y and below, and whether a line starts at y.
    let mut best = vec![(0, false); LCD_HEIGHT + 1];
    for y in (0..=last).rev() {
        let here = lines[y].as_ref().map_or(0, Line::score) + best[(y + CELL_H).min(LCD_HEIGHT)].0;
        best[y] = if here > best[y + 1].0 { (here, true) } else { (best[y + 1].0, false) };
    }
    let mut out = Vec::new();
    let mut y = 0;
    while y <= last {
        if best[y].1 {
            out.extend(lines[y].take());
            y += CELL_H;
        } else {
            y += 1;
        }
    }
    out
}

/// Grid cells with lit pixels outside all of `lines`.
fn stray_cells(frame: &[u8], lines: &[Line]) -> usize {
    let covered = |y: usize| lines.iter().any(|l| (l.y..l.y + CELL_H).contains(&y));
    let mut cells = std::collections::BTreeSet::new();
    for y in (0..LCD_HEIGHT).filter(|&y| !covered(y)) {
        for x in 0..LCD_WIDTH {
            if frame[y * LCD_WIDTH + x] != 0 {
                cells.insert((y / CELL_H, x / CELL_W));
            }
        }
    }
    cells.len()
}

/// Text recognised on the LCD.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenText {
    /// At least eight lines with trailing spaces removed.
    pub lines: Vec<String>,
    pub highlights: Vec<Highlight>,
    /// Cells with pixels that match no character.
    pub unknown_cells: usize,
    /// Cells holding a recognised, non-blank character.
    pub text_cells: usize,
}

impl ScreenText {
    /// Read the large-font text on the LCD. `None` if the ROM's font could not be found.
    pub fn read(calc: &Calc) -> Option<ScreenText> {
        let font = Font::find(&calc.hw.mem.flash)?;
        Some(Self::from_frame(&calc.hw.lcd.frame(), &font))
    }

    pub fn from_frame(frame: &[u8], font: &Font) -> ScreenText {
        assert_eq!(frame.len(), LCD_WIDTH * LCD_HEIGHT);
        let grid: Vec<Line> = (0..ROWS).map(|r| Line::read(frame, font, r * CELL_H, 0)).collect();
        if grid.iter().all(|l| l.unknown == 0) {
            return Self::assemble(grid, 0);
        }
        // MathPrint places lines at arbitrary positions.
        let free = free_layout(frame, font);
        let score = |ls: &[Line]| ls.iter().map(Line::score).sum::<i32>();
        let text = |ls: &[Line]| ls.iter().map(|l| l.text).sum::<usize>();
        if text(&free) > text(&grid) && score(&free) > score(&grid) {
            let stray = stray_cells(frame, &free);
            Self::assemble(free, stray)
        } else {
            Self::assemble(grid, 0)
        }
    }

    /// Combine lines (top to bottom) into a screen, keeping each near its grid row.
    fn assemble(lines: Vec<Line>, stray_cells: usize) -> ScreenText {
        let mut out = ScreenText { unknown_cells: stray_cells, ..Default::default() };
        for l in lines {
            while out.lines.len() < l.y / CELL_H {
                out.lines.push(String::new());
            }
            out.unknown_cells += l.unknown;
            out.text_cells += l.text;
            let row = out.lines.len();
            out.highlights.extend(l.highlights.into_iter().map(|h| Highlight { row, ..h }));
            out.lines.push(l.chars.trim_end().to_string());
        }
        while out.lines.len() < ROWS {
            out.lines.push(String::new());
        }
        out
    }

    pub fn text(&self) -> String {
        self.lines.join("\n").trim_end().to_string()
    }

    /// Whether the screen is mostly recognisable text (as opposed to graphics).
    pub fn is_textual(&self) -> bool {
        self.text_cells > 0 && self.unknown_cells * 3 <= self.text_cells
    }

    /// The error named by a TI-OS `ERR:` screen, if one is showing.
    pub fn os_error(&self) -> Option<&str> {
        self.lines.first()?.strip_prefix("ERR:").map(str::trim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A synthetic font image: `A`, `B` and an arbitrary distinct pattern per remaining code.
    fn font_image(stride: usize) -> Vec<u8> {
        let mut f = vec![0u8; 0x100 * stride + 64];
        for code in 1..=0xFFusize {
            let g: Glyph = match code {
                0x20 => [0; 7],
                0x41 => GLYPH_A,
                0x42 => GLYPH_B,
                c => [(c & 0x1F) as u8, (c >> 5) as u8, 1, 0, 0, 0, 0],
            };
            f[64 + code * stride..][..7].copy_from_slice(&g);
        }
        f
    }

    fn draw(frame: &mut [u8], g: &Glyph, row: usize, col: usize, inverse: bool) {
        for (y, bits) in g.iter().enumerate() {
            for x in 0..5 {
                let on = (bits >> (4 - x) & 1 != 0) != inverse;
                frame[(row * CELL_H + y) * LCD_WIDTH + col * CELL_W + x] = on as u8;
            }
        }
    }

    #[test]
    fn finds_font_and_reads_text() {
        for stride in [7, 8] {
            let font = Font::find(&font_image(stride)).expect("font");
            let mut frame = vec![0u8; LCD_WIDTH * LCD_HEIGHT];
            draw(&mut frame, &GLYPH_A, 0, 0, false);
            draw(&mut frame, &GLYPH_B, 0, 2, true);
            draw(&mut frame, &[0; 7], 3, 1, true);
            draw(&mut frame, &[0x15; 7], 7, 15, false);
            let t = ScreenText::from_frame(&frame, &font);
            assert_eq!(t.lines[0], "A B");
            assert_eq!(t.highlights, [Highlight { row: 0, col: 2, text: "B".into() }]);
            assert_eq!(t.lines[3], " █");
            assert_eq!((t.text_cells, t.unknown_cells), (3, 1));
            assert_eq!(t.lines[7].chars().last(), Some(UNKNOWN));
        }
        assert!(Font::find(&[0; 1000]).is_none());
    }

    #[test]
    fn reads_lines_between_grid_rows() {
        let font = Font::find(&font_image(8)).unwrap();
        let mut frame = vec![0u8; LCD_WIDTH * LCD_HEIGHT];
        draw(&mut frame, &GLYPH_A, 0, 0, false);
        draw(&mut frame, &GLYPH_B, 1, 3, false);
        // Shift everything below the first line down by two pixel rows and left by one column.
        frame.copy_within(8 * LCD_WIDTH..16 * LCD_WIDTH, 10 * LCD_WIDTH - 1);
        frame[8 * LCD_WIDTH..10 * LCD_WIDTH].fill(0);
        // A dotted rule is not text.
        for x in (0..LCD_WIDTH).step_by(2) {
            frame[40 * LCD_WIDTH + x] = 1;
        }
        let t = ScreenText::from_frame(&frame, &font);
        assert_eq!((t.lines[0].as_str(), t.lines[1].as_str()), ("A", "   B"));
        assert_eq!((t.lines.len(), t.text_cells, t.unknown_cells), (ROWS, 2, 16));
    }

    #[test]
    fn recognises_error_screens() {
        let mut t = ScreenText { lines: vec!["ERR:SYNTAX".into(), "1:Quit".into()], ..Default::default() };
        assert_eq!(t.os_error(), Some("SYNTAX"));
        t.lines[0] = "HELLO".into();
        assert_eq!(t.os_error(), None);
    }
}

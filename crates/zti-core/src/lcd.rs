//! Toshiba T6A04 monochrome LCD driver (96x64 visible, 120x64 internal RAM).

use serde::{Deserialize, Serialize};

pub const LCD_WIDTH: usize = 96;
pub const LCD_HEIGHT: usize = 64;
/// Internal RAM width in pixels (20 six-bit columns or 15 eight-bit columns).
const RAM_WIDTH: usize = 120;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Lcd {
    /// One byte per pixel (0 = off, 1 = on), `RAM_WIDTH` x 64.
    ram: Vec<u8>,
    pub on: bool,
    /// true = 8-bit word length, false = 6-bit.
    pub word8: bool,
    /// Auto-increment mode: 0 = X(row) dec, 1 = X inc, 2 = Y(col) dec, 3 = Y inc.
    pub counter_mode: u8,
    /// Row address (0..63).
    pub x: u8,
    /// Column address in words (0..19 / 0..14).
    pub y: u8,
    /// Z-address: display start row.
    pub z: u8,
    pub contrast: u8,
    /// Output latch for the read-dummy pipeline.
    read_buf: u8,
    /// Total data writes (handy for "has the screen changed" checks).
    pub writes: u64,
}

impl Default for Lcd {
    fn default() -> Self {
        Self::new()
    }
}

impl Lcd {
    pub fn new() -> Self {
        Self {
            ram: vec![0; RAM_WIDTH * LCD_HEIGHT],
            on: false,
            word8: true,
            counter_mode: 1,
            x: 0,
            y: 0,
            z: 0,
            contrast: 0x30,
            read_buf: 0,
            writes: 0,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    pub(crate) fn is_consistent(&self) -> bool {
        self.ram.len() == RAM_WIDTH * LCD_HEIGHT
    }

    fn word_bits(&self) -> usize {
        if self.word8 { 8 } else { 6 }
    }
    fn columns(&self) -> u8 {
        if self.word8 { 15 } else { 20 }
    }

    /// Status register (port 10h read).
    pub fn status(&self) -> u8 {
        (if self.word8 { 0x40 } else { 0 }) | (if self.on { 0x20 } else { 0 }) | (self.counter_mode & 3)
    }

    /// Command register (port 10h write).
    pub fn command(&mut self, v: u8) {
        match v {
            0x00 => self.word8 = false,
            0x01 => self.word8 = true,
            0x02 => self.on = false,
            0x03 => self.on = true,
            0x04..=0x07 => self.counter_mode = v - 4,
            0x20..=0x3F => self.y = v & 0x1F,
            0x40..=0x7F => self.z = v & 0x3F,
            0x80..=0xBF => self.x = v & 0x3F,
            0xC0..=0xFF => self.contrast = v & 0x3F,
            _ => {} // op-amp control, test modes
        }
    }

    fn word_at(&self) -> u8 {
        let bits = self.word_bits();
        let col = (self.y as usize % self.columns() as usize) * bits;
        let row = self.x as usize % LCD_HEIGHT;
        let mut v = 0u8;
        for i in 0..bits {
            let px = col + i;
            let on = px < RAM_WIDTH && self.ram[row * RAM_WIDTH + px] != 0;
            v = (v << 1) | on as u8;
        }
        v
    }

    fn advance(&mut self) {
        match self.counter_mode {
            0 => self.x = (self.x + 63) % 64,
            1 => self.x = (self.x + 1) % 64,
            2 => self.y = (self.y + self.columns() - 1) % self.columns(),
            _ => self.y = (self.y + 1) % self.columns(),
        }
    }

    /// Data register read (port 11h). Returns the latched value and loads the next.
    pub fn read_data(&mut self) -> u8 {
        let out = self.read_buf;
        self.read_buf = self.word_at();
        self.advance();
        out
    }

    /// Data register write (port 11h).
    pub fn write_data(&mut self, v: u8) {
        let bits = self.word_bits();
        let col = (self.y as usize % self.columns() as usize) * bits;
        let row = self.x as usize % LCD_HEIGHT;
        for i in 0..bits {
            let px = col + i;
            if px < RAM_WIDTH {
                self.ram[row * RAM_WIDTH + px] = (v >> (bits - 1 - i)) & 1;
            }
        }
        self.writes += 1;
        self.advance();
    }

    /// Visible pixel (accounting for the Z scroll address).
    #[inline]
    pub fn pixel(&self, col: usize, row: usize) -> bool {
        let r = (row + self.z as usize) % LCD_HEIGHT;
        self.ram[r * RAM_WIDTH + col] != 0
    }

    /// The visible 96x64 image, one byte per pixel, row-major. All-zero when the display is off.
    pub fn frame(&self) -> Vec<u8> {
        let mut out = vec![0u8; LCD_WIDTH * LCD_HEIGHT];
        if self.on {
            for row in 0..LCD_HEIGHT {
                for col in 0..LCD_WIDTH {
                    out[row * LCD_WIDTH + col] = self.pixel(col, row) as u8;
                }
            }
        }
        out
    }

    /// Render the screen as text, two pixel rows per character line using half-block glyphs.
    pub fn to_ascii(&self) -> String {
        let f = self.frame();
        let mut s = String::with_capacity((LCD_WIDTH + 1) * LCD_HEIGHT / 2 * 3);
        for row in (0..LCD_HEIGHT).step_by(2) {
            for col in 0..LCD_WIDTH {
                let top = f[row * LCD_WIDTH + col] != 0;
                let bot = f[(row + 1) * LCD_WIDTH + col] != 0;
                s.push(match (top, bot) {
                    (false, false) => ' ',
                    (true, false) => '▀',
                    (false, true) => '▄',
                    (true, true) => '█',
                });
            }
            s.push('\n');
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_and_read_back_8bit() {
        let mut l = Lcd::new();
        l.command(0x01);
        l.command(0x03);
        l.command(0x07); // Y increment
        l.command(0x80); // row 0
        l.command(0x20); // col 0
        l.write_data(0xA5);
        l.write_data(0xFF);
        assert!(l.pixel(0, 0) && !l.pixel(1, 0) && l.pixel(2, 0));
        assert!(l.pixel(8, 0) && l.pixel(15, 0));
        l.command(0x20);
        let _dummy = l.read_data();
        assert_eq!(l.read_data(), 0xA5);
        assert_eq!(l.read_data(), 0xFF);
    }

    #[test]
    fn six_bit_mode_and_row_increment() {
        let mut l = Lcd::new();
        l.command(0x00);
        l.command(0x05); // X increment
        l.command(0x21); // col 1 => pixel 6
        l.command(0x80);
        l.write_data(0x3F);
        l.write_data(0x20);
        assert!((6..12).all(|c| l.pixel(c, 0)));
        assert!(l.pixel(6, 1) && !l.pixel(7, 1));
    }
}

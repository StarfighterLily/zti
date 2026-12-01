//! zTI emulation core.
//!
//! The core is deterministic and free of I/O: a [`Calc`] is built from a ROM image,
//! driven with [`Calc::run_frame`] / [`Calc::run_ticks`], fed key events, and
//! inspected through its public hardware state. Everything is `Clone` + serde
//! serialisable so frontends can implement savestates, rewind and replay.
pub mod calc;
pub mod keypad;
pub mod lcd;
pub mod link;
pub mod memory;
pub mod model;
pub mod screen;
pub mod script;
pub mod vars;
pub mod z80;

pub use calc::{Calc, IoAccess, MemAccess, MemWatch, RestoreError, RestoreScope, StopReason, MASTER_HZ};
pub use keypad::Key;
pub use model::Model;

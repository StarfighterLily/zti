# zTI

A TI-83 Plus / TI-84 Plus family emulator in Rust, with a built-in MCP server (planned).
See [docs/zti.md](docs/zti.md) for the project vision.

## Status

| Area | State |
|---|---|
| Z80 core | Complete, incl. undocumented opcodes/flags and MEMPTR. Passes ZEXDOC and ZEXALL. |
| Models | TI-83+, TI-83+SE, TI-84+, TI-84+SE; auto-detected from the ROM image |
| Memory | Flash/RAM banking (ports 04-07), memory map modes 0/1, AMD flash program/erase/autoselect, failed-program status |
| Peripherals | T6A04 LCD (6/8-bit, all counter modes, Z-scroll), keypad matrix + ON key, interrupt controller, hardware timers, SE crystal timers, CPU speed switching, 84+ clock; USB stubbed as "no cable" |
| Boot | TI-83+ OS 1.03-1.16, 83+SE, 84+SE OS 2.41/2.55 boot to the home screen and compute |
| Variables | `.8x*` parse/write; variables can be sent to a booted TI-83+ (the OS creates them via its own bcalls), listed from the VAT, archived, deleted. The transfer machinery closes the home-screen edit session first (all free RAM lives inside it while a command line is being edited — see `vat::is_editing`) |
| GUI | LCD with grayscale averaging, clickable keypad, keyboard mapping, debugger panel (registers, banks, disassembly, step / step-over), savestates, drag-and-drop ROM loading |
| Headless | `zti headless` runs a ROM, presses keys, prints the screen as text; instruction trace and profiler for debugging |

**Known issues:**

- TI-83+ *command execution works* (e.g. `5→A`, `7*6=42`), but storing a **list** (`{1,2,3}→L₁`, any size, home screen or program) fails. Root cause: overwriting one of the boot-time
  L₁–L₆ stat lists makes the OS delete the old one first, and `_DelVarArc` raises ERR:BAD ADDRESS (error 46) inside its VAT walk — it reads a poison `page` byte (0xFC, should be 0 for a RAM
  variable) and traps. Fresh list creation works (`∟AB`, or `transfer::send_var` of a name that does not already exist); only the delete path is broken.
  `crates/zti-core/examples/listdel.rs` reproduces it directly (bcall `_DelVarArc` on L₁, with an instruction ring buffer); `errflow.rs` reproduces it from the home screen.
- The SE-family machines (TI-83+SE, TI-84+/SE) boot and compute but never reach the idle `HALT` after boot, so automated transfers time out ("calculator is busy"); the interrupt loop
  spins around the SE link-assist/identity ports (`in a,($09)` about half the time, `IFF1=0`). Under investigation.
- The `TI83p_112.rom` / `ti83pv112.bin` dump starts a "Defragmenting..." pass on boot and ends up writing past the end of the certificate sector. Other dumps of the same OS version boot
  normally, so this appears to be specific to that image's archive state; still under investigation.

## Building

```sh
cargo build --release
```

On this development machine (no MSVC Build Tools), use the GNU toolchain: `cargo +stable-x86_64-pc-windows-gnu build --release`.

## Usage

```sh
zti path/to/rom.rom                 # GUI (or drop a ROM onto the window)
zti info path/to/rom.rom            # identify a ROM
zti headless rom.rom --keys "on clear 2 add 2 enter"   # run without a window and print the LCD
zti headless rom.rom --trace 200    # print the first 200 instructions
zti headless rom.rom --keys on --profile 1000000       # hottest PCs + ports touched
```

The calculator starts powered off, as real hardware does: press ON (F12 or the on-screen key).

### Keyboard

| PC key | Calculator | | PC key | Calculator |
|---|---|---|---|---|
| Arrows | Arrows | | Shift | 2ND |
| Enter | ENTER | | Ctrl | ALPHA |
| Backspace / Delete | DEL | | F1-F5 | Y= WINDOW ZOOM TRACE GRAPH |
| Esc | CLEAR | | F12 | ON |
| Home | MODE | | Insert | STO→ |
| 0-9, + - * / ^ ( ) . , | same | | Letters, space, `:` `?` `"` | typed via ALPHA |

F6 save state, F7 load state (stored next to the ROM as `.zts`), F8 pause/resume.

## Layout

- `crates/zti-core`: the emulation library. Deterministic, no I/O; `Calc` is `Clone` + serde-serialisable.
  - `z80/`: CPU core and disassembler
  - `memory.rs`: banking and the flash command state machine
  - `lcd.rs`, `keypad.rs`, `calc.rs`: peripherals, ports, interrupts, scheduler
  - `model.rs`: model definitions and ROM detection
- `crates/zti`: the `zti` binary (CLI, headless runner, egui GUI). `session.rs` runs emulation on its own
  thread behind a lock, so the GUI and the future MCP server can share one machine.

## Testing

```sh
cargo test                                   # unit tests + ROM boot tests (skipped if ROMs absent)
cargo test --release -- --ignored            # ZEXDOC/ZEXALL instruction exercisers (~3 min)
```

The ROM boot tests look in `$ZTI_ROM_DIR`, falling back to `TI Files/OSs`. ROM images are not distributed.

## Roadmap

1. **Variables & files**: parse `.8xp/.8xg/.8xv/.8xl/.8xk/.8xu`; inject variables into RAM/archive (drag-and-drop), export
   variables; decode TI-BASIC tokens, lists, matrices and strings.
2. **MCP server** (`zti mcp`): screen text/ASCII, LCD image, registers, variables, guarded key injection and memory
   writes, and "load program → run keys → capture result → pass/fail diff" test workflows.
3. **Link port**: bit-level link emulation, TI link protocol (silent send/receive), link over TCP with latency/jitter
   simulation and a line/packet inspector.
4. **Snapshots**: separate RAM / Flash snapshots and rollback; rewind; deterministic input and link recording/replay.
5. **Debugger**: bank-aware breakpoints and symbols, memory views, I/O and memory watchpoints in the UI (the core
   already supports them), cycle stepping, TI-OS symbol tables.
6. **ROM bootstrapping**: `.8xu` inspection/validation and ROM synthesis for users without a dump; dumping diagnostics.
7. **UI**: configurable key bindings, optional calculator skins, link-over-TCP setup.

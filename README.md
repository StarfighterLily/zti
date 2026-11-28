# zTI

A TI-83 Plus / TI-84 Plus family emulator in Rust, with a built-in MCP server (planned).
See [docs/zti.md](docs/zti.md) for the project vision.

## Status

| Area | State |
|---|---|
| Z80 core | Complete, incl. undocumented opcodes/flags and MEMPTR. Passes ZEXDOC and ZEXALL. |
| Models | TI-83+, TI-83+SE, TI-84+, TI-84+SE; auto-detected from the ROM image |
| Memory | Flash/RAM banking (ports 04-07), memory map modes 0/1, AMD flash program/erase/autoselect, failed-program status, write-protected boot sector |
| Peripherals | T6A04 LCD (6/8-bit, all counter modes, Z-scroll), keypad matrix + ON key, interrupt controller, hardware timers, SE crystal timers, CPU speed switching, 84+ clock; USB stubbed as "no cable" |
| Boot | TI-83+ OS 1.03-1.16, 83+SE, 84+SE OS 2.41/2.55 boot to the home screen and compute |
| Variables | `.8x*` parse/write; variables can be sent to a booted TI-83+, 83+SE or 84+SE (the OS creates them via its own bcalls), listed from the VAT, archived, deleted. Programs sent this way run, and the OS garbage-collects the archive normally. The transfer machinery closes the home-screen edit session first (all free RAM lives inside it while a command line is being edited — see `vat::is_editing`) |
| GUI | LCD with grayscale averaging, clickable keypad, keyboard mapping, debugger panel (registers, banks, disassembly, step / step-over), savestates, drag-and-drop ROM loading |
| Headless | `zti headless` runs a ROM, presses keys, prints the screen as text; instruction trace and profiler for debugging |

**Known issues:**

- The `TI83p_112.rom` / `ti83pv112.bin`, `ti83pv103m.bin` and `ti83pv103m2.bin` dumps never reach the home screen. They hold archived variables, so the OS runs a
  "Defragmenting..." pass on boot that uses the certificate-area sectors at 78000h/7A000h as scratch space. In these images (and in the other old dumps) those sectors are filled with a
  7Eh/FEh junk pattern that TI-OS never writes. The OS assumes 78000h is blank, its programs there fail (a 0 bit can't become 1, on real flash too), and after about two emulated
  minutes it erases the OS page and the CPU spins in erased flash. `ti83pv103.bin`, which has the same junk but no archive, boots fine. This looks like a property of the dumps, not
  the emulator.
- The `84PSE_v230/v240/v255.rom` images have a non-genuine boot page (7Fh). Its flash byte-program and sector-erase routines use undefined `ED EF` / `ED EE` opcodes in place of the
  AMD command sequences. zTI implements both as traps (`Memory::emulator_trap`) so these images can archive and garbage-collect; on real hardware they could not. `ti84sev241.rom`
  is a genuine 84+SE boot page.
- The SE link assist (ports 08h-0Dh) is not emulated: port 09h always reads "idle, ready to send" (20h) and port 0Ah reads 0.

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

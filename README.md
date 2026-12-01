# zTI

A TI-83 Plus / TI-84 Plus family emulator in Rust, with a built-in MCP server.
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
| Link port | Both lines, the SE link assist (ports 08h-0Dh) and the TI-83+ receive assist, link interrupts. TI-OS's own link code works on every bootable ROM: silent transfers, the LINK menu, `GetCalc(`, between any two models. Links over TCP, with an inspector |
| GUI | LCD with grayscale averaging, clickable keypad, keyboard mapping, debugger panel (registers, banks, disassembly, step / step-over), savestates, drag-and-drop of ROMs, `.8x*` variable/app files and savestates |
| MCP server | `zti mcp`: screen text and images, keys, home-screen commands, variables, memory, debugging, snapshots and program tests over stdio; optionally sharing the GUI's calculator |
| Program tests | `zti test`: scripted pass/fail checks of TI-BASIC and assembly programs |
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
- The link assist runs at a fixed speed with a fixed two-second timeout; its configuration (writes to ports 09h-0Ch) is ignored. USB linking is not emulated.
- A savestate does not include a transfer in progress: a loaded state is unplugged.

## Building

```sh
cargo build --release
```

On this development machine (no MSVC Build Tools), use the GNU toolchain: `cargo +stable-x86_64-pc-windows-gnu build --release`.

## Usage

```sh
zti path/to/rom.rom                 # GUI (or drop a ROM onto the window)
zti mcp path/to/rom.rom             # MCP server on stdin/stdout (add --gui for a window too)
zti test rom.rom tests.json         # run program tests; exit status 1 if any fails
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

### MCP server

Register it with an MCP client, e.g. `claude mcp add zti -- /path/to/zti mcp /path/to/rom.rom`. The ROM argument is
optional; a client can also call `load_rom`.

Without `--gui` the calculator only advances while a tool is advancing it, so a given sequence of calls always gives the
same result. With `--gui` it also runs in real time in a window, and you and the client operate the same machine.

| Purpose | Tools |
|---|---|
| Calculator | `status` `load_rom` `reset` `screen` `press_keys` `type_text` `run` `run_command` `run_program` `set_running` |
| Variables | `list_vars` `read_var` `send_file` `create_program` `delete_var` `set_archived` `export_var` `list_apps` |
| Debugging | `registers` `disassemble` `read_memory` `write_memory` `debug_points` `step` |
| Link | `link_status` `link_log` `link_network` `receive_link`, and `send_file` with `via_link` |
| State | `snapshot_save` `snapshot_restore` (everything, RAM only or flash only) `snapshot_list` `save_state` `load_state` |
| Testing | `run_test` |

Guard rails: keys are refused while the calculator is busy, and memory writes are limited to scratch RAM, unless the
call sets `force`; flash is never written directly. Variables can only be changed from the home screen, and files are
only overwritten on request. Before any tool that changes the calculator directly, the previous state is kept as the
snapshot `auto`.

The screen is read by matching pixels against the large font found in the ROM, so it works in menus, editors, MathPrint
and programs alike. Small-font text and graphics are not recognised; use `screen` with `format: image` for those.

### Linking

Two zTIs can be linked over TCP: Link > Connect over the network, the `link_network` tool, or

```sh
zti a.rom --link-listen 127.0.0.1:8383      # 0.0.0.0:8383 to accept other computers
zti b.rom --link-connect 127.0.0.1:8383
```

The listening side chooses how the link works (`--link-mode`) and may add latency and jitter (`--link-latency`,
`--link-jitter`, in milliseconds):

- `bytes` (default): each emulator handshakes with its own calculator at cable speed and passes whole bytes across
  the network. For TI-OS and programs that use the standard byte protocol. The sender's calculator believes a byte has
  arrived once it is on its way.
- `lines`: line changes are exchanged with timestamps, in lockstep. Works for any protocol and does not depend on
  network timing, but every bit takes four trips: expect about 1000 / (32 x latency in ms) bytes per second. TI-OS
  gives up on a byte after about half a second, so keep the latency below roughly 10 ms. Pausing one calculator
  pauses both, which is handy when debugging. Time that passes outside the link (tools that run the calculator
  directly, snapshots) does not count.

The connection is not encrypted or authenticated; anyone who can reach the listening address can link to it.

Link > Inspector (or `link_log`) shows the traffic as packets, bytes or changes of the two lines. It also works with
nothing connected, so it can be used to watch a program drive the port.

### Program tests

`zti test` and the `run_test` tool take the same description: a test object, or (for `zti test`) an array of them. Every
test runs on its own copy of the calculator (for `zti test`, a freshly booted one).

```json
{
  "name": "factorial",
  "files": ["helper.8xp"],
  "programs": [{ "name": "FACT", "source": "Input \"N?\",N\n1->F\nFor(I,1,N)\nF*I->F\nEnd\nDisp F" }],
  "steps": [{ "program": "FACT" }, { "type": "6\n" }, { "settle_ms": 3000 }],
  "expect": { "vars": { "F": 720, "Z": null }, "screen_contains": ["720"], "idle": true }
}
```

Steps: `run` (home-screen command), `program`, `keys`, `type`, `wait_ms`, `settle_ms` (wait until the calculator wants
input) and `expect` (check midway). Expectations: `vars` (null = must not exist), `ans`, `screen_contains`,
`screen_lines`, `error` (a TI-OS error name; otherwise there must be none), `idle` and `memory` (hexadecimal).

## Layout

- `crates/zti-core`: the emulation library. Deterministic, no I/O; `Calc` is `Clone` + serde-serialisable.
  - `z80/`: CPU core and disassembler
  - `memory.rs`: banking and the flash command state machine
  - `link/`: the link port and assist; `host.rs` (a computer speaking the link protocol), `cable.rs` (two calculators in
    one process), `monitor.rs` (inspector)
  - `script.rs`, `screen.rs`: booting, key presses, home-screen commands; reading text off the LCD
  - `vars/`: file formats, tokens, the VAT, sending variables and apps
  - `lcd.rs`, `keypad.rs`, `calc.rs`: peripherals, ports, interrupts, scheduler
  - `model.rs`: model definitions and ROM detection
- `crates/zti`: the `zti` binary (CLI, headless runner, egui GUI). `session.rs` runs emulation on its own
  thread behind a lock, so the GUI and the MCP server (`mcp.rs`) can share one machine. `ops.rs` has the operations
  both use; `net.rs` is the link over TCP; `testrun.rs` is the program-test runner.

## Testing

```sh
cargo test                                   # unit tests + ROM boot tests (skipped if ROMs absent)
cargo test --release -- --ignored            # ZEXDOC/ZEXALL instruction exercisers (~3 min)
```

The ROM boot tests look in `$ZTI_ROM_DIR`, falling back to `TI Files/OSs`. ROM images are not distributed.

## Roadmap

Done: variables and files (1), MCP server and program tests (2), link port (3).

4. **Snapshots**: RAM / flash snapshots in the GUI (the core and MCP server have them); rewind; deterministic input and link recording/replay.
5. **Debugger**: bank-aware breakpoints and symbols, memory views, I/O and memory watchpoints in the UI (the core
   already supports them), cycle stepping, TI-OS symbol tables.
6. **ROM bootstrapping**: `.8xu` inspection/validation and ROM synthesis for users without a dump; dumping diagnostics.
7. **UI**: configurable key bindings, optional calculator skins.

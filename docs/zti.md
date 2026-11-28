zTI - A TI-83/84(+) emulator in Rust, with built-in MCP server.

zTI aims to offer savestates, customizable controls, and other QoL features missing from other TI emulators, such as link over TCP, in a minimal yet functional GUI. Optional calculator interfaces offer a familiar experience as desired.


1. Frictionless ROM & OS Bootstrapping
Automatic ROM/OS synthesis or guided extraction:
A classic stumbling block with TI-83+ emulators is that .8xu OS files lack the calculator's certificate page, while dumping a real ROM can be finicky. Providing clear dumping diagnostics, .8xu inspection/validation, or built-in test harnesses saves hours of setup friction.
Safe Flash & Archive state snapshots:
Separating volatile RAM from archived Flash pages lets users test destructive assembly/Flash routines and roll back only corrupted RAM or only Flash writes rather than losing everything.

2. Deep Z80 & Hardware Debugging Ergonomics
Live bank-aware disassembly & memory views:
The TI-83+ splits its Z80 64 KiB address space across swapped Flash/RAM banks. Most emulators lack clean bank-resolved symbols, watchpoints on port I/O (such as LCD driver ports or link port lines), and cycle-accurate execution stepping.
LCD driver & token inspection:
Exposing the raw 96x64 monochrome buffer alongside decoded TI-BASIC tokens, equation strings, lists, and matrices—rather than forcing users to dig through raw RAM—makes debugging BASIC programs and ASM routines dramatically faster.
Deterministic replay / input recording:
Recording keystroke streams and link-port packets lets you reproduce timing-sensitive Z80 bugs or multiplayer link desyncs reliably.

3. Smarter Linking & Network Features
Drag-and-drop file/variable injection:
Beyond raw link-protocol emulation over TCP, letting users drop .8xp, .8xg, .8xv, or .8xl files straight onto the emulator (or sync a local folder of TI-BASIC source files) bridges desktop editing and calculator execution.
Link-line bus monitoring & latency simulation:
Because the TI link protocol relies on tight two-wire handshaking and bit-level state transitions, adding optional TCP latency/jitter simulation and a live packet/line-state inspector helps debug custom link routines and multiplayer games.

4. High-Leverage MCP Capabilities
Structured state reads & safe writes:
Pair MCP tools that read screen text/ASCII art, list variables, or inspect registers with explicit guardrails around key injection or memory writes so an LLM agent doesn't accidentally clobber an active program mid-test.
Automated test & program workflows: 
Expose MCP tools that load a .8xp program, send scripted key sequences, capture resulting variables or screen states, and return structured pass/fail diffs—turning the emulator into an automated test runner for TI-BASIC or Z80 code.
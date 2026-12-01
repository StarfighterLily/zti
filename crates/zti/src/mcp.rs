//! Model Context Protocol server: JSON-RPC 2.0 over newline-delimited stdin/stdout.
//!
//! Without a window the calculator only advances when a tool advances it, so tool calls are
//! deterministic. With `--gui` it also runs in real time between calls.
//!
//! Guard rails: keys are not sent to a busy calculator, variables are only changed from the
//! home screen, memory writes are limited to scratch RAM, and files are not overwritten —
//! unless the caller says so. Changes made through tools can be undone with the automatic
//! `auto` snapshot.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine;
use serde_json::{json, Map, Value};
use zti_core::link::host::Host;
use zti_core::memory::Page;
use zti_core::screen::ScreenText;
use zti_core::vars::{tokens, transfer, vat, SendOptions, VarEntry, VarFile};
use zti_core::{script, Calc, MemWatch, RestoreScope, StopReason, MASTER_HZ};

use crate::net::{Mode, NetLink, Settings};
use crate::ops::{self, LinkLog};
use crate::session::{RunEnd, Shared, Slot};
use crate::testrun;

const PROTOCOL_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_PROTOCOL: &str = "2025-06-18";

const INSTRUCTIONS: &str = "zTI emulates a TI-83 Plus / TI-84 Plus calculator. Load a ROM with load_rom if none is loaded. \
Use run_command to evaluate expressions or run programs from the home screen, create_program or send_file to add programs, \
run_test for repeatable checks on a throw-away copy of the calculator, and press_keys/screen to operate menus and games. \
Emulated time only advances while a tool runs it, unless the server was started with a window. \
Addresses and bytes are hexadecimal strings.";

/// Longest stretch of emulated time one call may run.
const MAX_RUN_MS: u64 = 600_000;

/// Name of the snapshot taken automatically before a tool changes the calculator.
const AUTO: &str = "auto";
const MAX_SNAPSHOTS: usize = 32;

/// RAM that TI-OS leaves to programs as scratch space: (first, last, name).
const SCRATCH_RAM: &[(u16, u16, &str)] = &[
    (0x86EC, 0x89EB, "saveSScreen"),
    (0x8A3A, 0x8C4C, "statVars"),
    (0x9340, 0x963F, "plotSScreen"),
    (0x9872, 0x9B71, "appBackUpScreen"),
];

// ---------------------------------------------------------------------------------------------
// Tool table

type Handler = fn(&mut Server, &Args) -> Result<Reply>;

struct Tool {
    name: &'static str,
    description: &'static str,
    /// `(name, schema, required)` per parameter.
    params: Vec<(&'static str, Value, bool)>,
    kind: Kind,
    handler: Handler,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    /// Does not change the calculator.
    Read,
    /// Operates the calculator the way a user would.
    Drive,
    /// Changes or replaces calculator state directly.
    Change,
}

impl Tool {
    fn schema(&self) -> Value {
        let props: Map<String, Value> = self.params.iter().map(|(n, s, _)| (n.to_string(), s.clone())).collect();
        let required: Vec<_> = self.params.iter().filter(|p| p.2).map(|p| p.0).collect();
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": {
                "type": "object",
                "properties": props,
                "required": required,
                "additionalProperties": false,
            },
            "annotations": {
                "readOnlyHint": self.kind == Kind::Read,
                "destructiveHint": self.kind == Kind::Change,
                "openWorldHint": false,
            },
        })
    }
}

fn text(d: &str) -> Value {
    json!({ "type": "string", "description": d })
}
fn flag(d: &str) -> Value {
    json!({ "type": "boolean", "description": d })
}
fn int(d: &str) -> Value {
    json!({ "type": "integer", "minimum": 0, "description": d })
}
fn choice(options: &[&str], d: &str) -> Value {
    json!({ "type": "string", "enum": options, "description": d })
}
fn list_of(item: Value, d: &str) -> Value {
    json!({ "type": "array", "items": item, "description": d })
}

const VAR_NAME: &str = "Variable name as written on the calculator: A, L1, ∟DATA, [A], Str1, Y₁, Ans, prgmGAME or GAME.";
const VAR_TYPE: &str = "Variable type, needed only if the name is ambiguous: program, real, list, matrix, string, equation, picture, gdb, appvar, group, window.";

fn tools() -> Vec<Tool> {
    use Kind::*;
    let tool = |name, kind, description, params, handler| Tool { name, description, params, kind, handler };
    vec![
        tool("status", Read, "Model, power and CPU state, whether the calculator is waiting for input, free memory, and loaded ROM.", vec![], Server::status),
        tool("load_rom", Change, "Load a TI-83+/84+ ROM image, replacing the current calculator, and boot it to the home screen.", vec![
            ("path", text("Path of the ROM image."), true),
            ("boot", flag("Switch on and wait for the home screen (default true)."), false),
        ], Server::load_rom),
        tool("reset", Change, "Reset the hardware, like pulling a battery (RAM is kept), and switch on again.", vec![
            ("boot", flag("Switch on and wait for the home screen (default true)."), false),
        ], Server::reset),
        tool("screen", Read, "Read the LCD. 'text' recognises large-font text; use 'image' or 'ascii' for graphics and small text.", vec![
            ("format", choice(&["text", "ascii", "image"], "Default text."), false),
        ], Server::screen),
        tool("press_keys", Drive, "Press keys in sequence and wait for the calculator to react. Refuses if the calculator is busy running something, unless force is set (games that poll for keys never look idle).", vec![
            ("keys", text("Space-separated key names, e.g. '2nd mode 5 add 3 enter'; '4*down' repeats a key. Names: digits, letters via alpha, add sub mul div power neg lparen rparen comma dot sto enter clear del up down left right 2nd alpha mode on math apps prgm vars stat y= window zoom trace graph sin cos tan log ln square recip xt."), true),
            ("force", flag("Send keys even if the calculator is busy."), false),
            ("hold_ms", int("How long each key is held (default 80)."), false),
            ("gap_ms", int("Pause after each key (default 120; TI-OS needs about 70 to see a repeated key)."), false),
            ("settle_ms", int("Longest wait for the calculator to become idle afterwards (default 2000)."), false),
        ], Server::press_keys),
        tool("type_text", Drive, "Type text with the keypad (letters via ALPHA), e.g. to answer an Input prompt. Use run_command for commands.", vec![
            ("text", text("Characters available on the keypad: A-Z 0-9 + - * / ^ ( ) [ ] { } . , : ? \" space, ~ for (-), newline for ENTER."), true),
            ("force", flag("Type even if the calculator is busy."), false),
            ("settle_ms", int("Longest wait for the calculator to become idle afterwards (default 2000)."), false),
        ], Server::type_text),
        tool("run", Drive, "Advance emulated time. Stops early at breakpoints and watchpoints.", vec![
            ("ms", int("Emulated milliseconds (default 1000, at most 600000)."), false),
            ("until_idle", flag("Stop as soon as the calculator waits for input."), false),
        ], Server::run),
        tool("run_command", Drive, "Run a home-screen command in TI-BASIC text (e.g. '6*7→A', 'sum(seq(X²,X,1,10))', 'prgmGAME', '->' also means →) and return the screen, any TI-OS error, and Ans.", vec![
            ("command", text("The command; separate statements with ':'."), true),
            ("timeout_ms", int("Emulated time to allow (default 10000)."), false),
            ("clear", flag("Clear the home screen first (default true)."), false),
        ], Server::run_command),
        tool("run_program", Drive, "Run a program by name from the home screen, using Asm( for compiled assembly.", vec![
            ("name", text("Program name."), true),
            ("timeout_ms", int("Emulated time to allow (default 10000). Programs that poll for keys keep running."), false),
        ], Server::run_program),
        tool("list_vars", Read, "List variables with type, size and location.", vec![
            ("type", text("Only this type."), false),
        ], Server::list_vars),
        tool("read_var", Read, "Read a variable: numbers, lists and matrices as values, programs and equations as TI-BASIC text.", vec![
            ("name", text(VAR_NAME), true),
            ("type", text(VAR_TYPE), false),
            ("raw", flag("Also return the stored bytes in hexadecimal."), false),
        ], Server::read_var),
        tool("send_file", Change, "Send a .8xp/.8xv/.8xl/.8xg/... file or a .8xk application to the calculator. Needs the home screen.", vec![
            ("path", text("Path of the file."), true),
            ("archive", flag("Archive (true) or keep in RAM (false); default follows the file."), false),
            ("replace", flag("Replace variables that already exist (default true)."), false),
            ("via_link", flag("Send through the emulated link port with the OS's own link code, as a computer with a link cable would (slower; existing variables are replaced and archive follows the file)."), false),
        ], Server::send_file),
        tool("create_program", Change, "Create a TI-BASIC program from source text. Needs the home screen.", vec![
            ("name", text("Program name, 1-8 characters A-Z, 0-9 or θ."), true),
            ("source", text("TI-BASIC text. ASCII stand-ins: -> for →, <= >= != for ≤ ≥ ≠, ~ for the negative sign, \\xHH for a raw token byte."), true),
            ("replace", flag("Replace an existing program (default false)."), false),
            ("archive", flag("Store in archive."), false),
            ("protected", flag("Make it edit-protected."), false),
        ], Server::create_program),
        tool("delete_var", Change, "Delete a variable from RAM or archive. Needs the home screen.", vec![
            ("name", text(VAR_NAME), true),
            ("type", text(VAR_TYPE), false),
        ], Server::delete_var),
        tool("set_archived", Change, "Move a variable to archive or back to RAM. Needs the home screen.", vec![
            ("name", text(VAR_NAME), true),
            ("type", text(VAR_TYPE), false),
            ("archived", flag("true = archive, false = RAM."), true),
        ], Server::set_archived),
        tool("export_var", Read, "Write a variable to a .8x* file on this computer.", vec![
            ("name", text(VAR_NAME), true),
            ("type", text(VAR_TYPE), false),
            ("path", text("Target file, or a directory to use the default file name."), true),
            ("overwrite", flag("Replace an existing file."), false),
        ], Server::export_var),
        tool("receive_link", Change, "Act as a computer on the link cable and receive what the calculator sends from its LINK menu. Select the items and open TRANSMIT first; keys (default 'enter') are pressed to start.", vec![
            ("keys", text("Keys that start the transfer, or an empty string if it has begun."), false),
            ("directory", text("Also write the received variables to .8x* files in this directory."), false),
            ("overwrite", flag("Replace existing files."), false),
            ("timeout_ms", int("Emulated time to wait for it to begin (default 5000)."), false),
        ], Server::receive_link),
        tool("link_status", Read, "State of the link port lines, traffic counts, and the network link if there is one.", vec![], Server::link_status),
        tool("link_log", Read, "Recent link traffic: decoded packets, bytes, or changes of the two lines.", vec![
            ("what", choice(&["packets", "bytes", "lines"], "Default packets."), false),
            ("count", int("Events (default 50, at most 1000)."), false),
            ("clear", flag("Forget the recorded events afterwards."), false),
        ], Server::link_log),
        tool("link_network", Drive, "Link to another zTI over TCP, as if by cable. Emulated time must pass for traffic to flow: use run, or set_running.", vec![
            ("action", choice(&["listen", "connect", "disconnect"], "The listening side chooses the mode and delays."), true),
            ("address", text("host:port. Listening on 127.0.0.1 accepts only this computer."), false),
            ("mode", choice(&["bytes", "lines"], "bytes (default): fast, standard byte protocol only. lines: lockstep, slow, any protocol."), false),
            ("latency_ms", json!({ "type": "number", "minimum": 0, "description": "Simulated latency (default 0)." }), false),
            ("jitter_ms", json!({ "type": "number", "minimum": 0, "description": "Simulated random extra delay (default 0)." }), false),
        ], Server::link_network),
        tool("list_apps", Read, "List installed flash applications.", vec![], Server::list_apps),
        tool("registers", Read, "Z80 registers, memory map, interrupt state, and the instructions at PC.", vec![], Server::registers),
        tool("disassemble", Read, "Disassemble Z80 code through the current memory map.", vec![
            ("address", text("Hexadecimal address (default PC)."), false),
            ("count", int("Instructions (default 16, at most 200)."), false),
        ], Server::disassemble),
        tool("read_memory", Read, "Read memory through the current memory map, or from a specific flash or RAM page.", vec![
            ("address", text("Hexadecimal address. With page, the offset within the 16 KiB page."), true),
            ("length", int("Bytes (default 64, at most 4096)."), false),
            ("page", text("e.g. 'flash:07' or 'ram:1' (hexadecimal page number)."), false),
        ], Server::read_memory),
        tool("write_memory", Change, "Write RAM through the current memory map. Without force, only scratch areas (saveSScreen 86EC, statVars 8A3A, plotSScreen 9340, appBackUpScreen 9872) may be written, and only while the calculator is waiting for input. Flash cannot be written.", vec![
            ("address", text("Hexadecimal address."), true),
            ("bytes", text("Hexadecimal bytes, e.g. '3E 05 C9'."), true),
            ("expected", text("Refuse unless memory currently holds these bytes."), false),
            ("force", flag("Allow writing any RAM, at any time. May crash the calculator."), false),
        ], Server::write_memory),
        tool("debug_points", Drive, "Set breakpoints and watchpoints that stop run, press_keys and the other driving tools. Returns the resulting list.", vec![
            ("add", list_of(json!({"type": "string"}), "Breakpoint addresses to add (hexadecimal, logical)."), false),
            ("remove", list_of(json!({"type": "string"}), "Breakpoint addresses to remove."), false),
            ("ports", list_of(json!({"type": "string"}), "I/O ports to watch (hexadecimal); replaces the previous list."), false),
            ("watch", list_of(json!({
                "type": "object",
                "properties": { "start": text("First address."), "end": text("Last address (default: start)."), "read": flag("Stop on reads."), "write": flag("Stop on writes (default true).") },
                "required": ["start"], "additionalProperties": false
            }), "Memory ranges to watch; replaces the previous list."), false),
            ("clear", flag("Remove all breakpoints and watchpoints first."), false),
        ], Server::debug_points),
        tool("step", Drive, "Execute single Z80 instructions and return the trace and registers.", vec![
            ("count", int("Instructions (default 1, at most 500)."), false),
        ], Server::step),
        tool("snapshot_save", Read, "Save the whole calculator in memory under a name.", vec![
            ("name", text("Snapshot name."), true),
        ], Server::snapshot_save),
        tool("snapshot_restore", Change, "Return to a snapshot. 'auto' is the state before the last tool call that changed the calculator directly.", vec![
            ("name", text("Snapshot name (default auto)."), false),
            ("scope", choice(&["all", "ram", "flash"], "Restore everything (default), only RAM and CPU, or only flash. With a partial scope the variable list can disagree with the archive if archived variables changed."), false),
        ], Server::snapshot_restore),
        tool("snapshot_list", Read, "List snapshots.", vec![], Server::snapshot_list),
        tool("save_state", Read, "Write the whole calculator to a savestate file on this computer.", vec![
            ("path", text("Target file (.zts)."), true),
            ("overwrite", flag("Replace an existing file."), false),
        ], Server::save_state),
        tool("load_state", Change, "Load a savestate file.", vec![
            ("path", text("Savestate file (.zts)."), true),
        ], Server::load_state),
        tool("run_test", Read, "Run a program test on a copy of the calculator and report each check as passed or failed with expected and actual values. The real calculator is not affected unless commit is set.", vec![
            ("name", text("Test name."), false),
            ("files", list_of(json!({"type": "string"}), "Paths of .8x* files to send first."), false),
            ("programs", list_of(json!({
                "type": "object",
                "properties": { "name": text("Program name."), "source": text("TI-BASIC text.") },
                "required": ["name", "source"], "additionalProperties": false
            }), "Programs to create first."), false),
            ("steps", list_of(json!({"type": "object"}), "Steps, each an object with one key: {\"run\": command}, {\"program\": name}, {\"keys\": \"down enter\"}, {\"type\": \"text\"}, {\"wait_ms\": n}, {\"settle_ms\": n} or {\"expect\": {...}}."), true),
            ("expect", json!({
                "type": "object",
                "description": "Checks after the last step. Unless 'error' is given, no TI-OS error may be showing.",
                "properties": {
                    "vars": { "type": "object", "description": "Variable name to value (text such as \"{1,2,3}\", or a number; null = must not exist)." },
                    "ans": { "description": "Value of Ans." },
                    "screen_contains": list_of(json!({"type": "string"}), "Text that must appear on a screen line."),
                    "screen_lines": { "type": "array", "description": "Screen lines from the top; null skips a line." },
                    "error": text("TI-OS error that must be showing, e.g. SYNTAX."),
                    "idle": flag("Whether the calculator must be waiting for input."),
                    "memory": { "type": "object", "description": "Hexadecimal address to hexadecimal bytes." },
                },
                "additionalProperties": false,
            }), false),
            ("timeout_ms", int("Emulated time allowed per run/program step (default 10000)."), false),
            ("commit", flag("Keep the calculator as the test left it."), false),
        ], Server::run_test),
        tool("set_running", Drive, "Pause or resume real-time emulation, or change its speed (only useful with a window).", vec![
            ("running", flag("true to run in real time, false to pause."), false),
            ("speed", json!({ "type": "number", "minimum": 0, "description": "Speed multiplier; 0 = as fast as possible." }), false),
        ], Server::set_running),
    ]
}

// ---------------------------------------------------------------------------------------------
// Arguments and replies

/// Arguments of a tool call, already checked for unknown and missing names.
struct Args<'a>(&'a Map<String, Value>);

impl Args<'_> {
    fn get(&self, name: &str) -> Option<&Value> {
        self.0.get(name).filter(|v| !v.is_null())
    }

    fn opt_str(&self, name: &str) -> Result<Option<&str>> {
        self.get(name).map(|v| v.as_str().with_context(|| format!("{name} must be a string"))).transpose()
    }

    fn str(&self, name: &str) -> Result<&str> {
        self.opt_str(name)?.with_context(|| format!("{name} is required"))
    }

    fn opt_bool(&self, name: &str) -> Result<Option<bool>> {
        self.get(name).map(|v| v.as_bool().with_context(|| format!("{name} must be true or false"))).transpose()
    }

    fn bool(&self, name: &str, default: bool) -> Result<bool> {
        Ok(self.opt_bool(name)?.unwrap_or(default))
    }

    fn int(&self, name: &str, default: u64, max: u64) -> Result<u64> {
        let Some(v) = self.get(name) else { return Ok(default) };
        let n = v.as_u64().with_context(|| format!("{name} must be a non-negative integer"))?;
        if n > max {
            bail!("{name} must be at most {max}");
        }
        Ok(n)
    }

    fn opt_addr(&self, name: &str) -> Result<Option<u16>> {
        self.opt_str(name)?.map(ops::parse_hex_u16).transpose()
    }

    fn strings(&self, name: &str) -> Result<Vec<&str>> {
        let Some(v) = self.get(name) else { return Ok(Vec::new()) };
        let items = v.as_array().and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>());
        items.with_context(|| format!("{name} must be a list of strings"))
    }
}

#[derive(Debug)]
enum Reply {
    Json(Value),
    Image(Vec<u8>),
}

impl From<Value> for Reply {
    fn from(v: Value) -> Self {
        Reply::Json(v)
    }
}

impl Reply {
    fn content(self) -> Value {
        match self {
            Reply::Json(Value::String(s)) => json!([{ "type": "text", "text": s }]),
            Reply::Json(v) => json!([{ "type": "text", "text": serde_json::to_string_pretty(&v).unwrap_or_default() }]),
            Reply::Image(png) => {
                let data = base64::engine::general_purpose::STANDARD.encode(png);
                json!([{ "type": "image", "mimeType": "image/png", "data": data }])
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Protocol

pub struct Server {
    slot: Slot,
    tools: std::sync::Arc<[Tool]>,
    snapshots: BTreeMap<String, Calc>,
}

impl Server {
    pub fn new(slot: Slot) -> Self {
        Self { slot, tools: tools().into(), snapshots: BTreeMap::new() }
    }

    /// Answer requests until the input ends.
    pub fn serve(&mut self, mut input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
        let mut line = Vec::new();
        loop {
            line.clear();
            if input.read_until(b'\n', &mut line)? == 0 {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&line);
            if text.trim().is_empty() {
                continue;
            }
            if let Some(reply) = self.handle_line(&text) {
                serde_json::to_writer(&mut output, &reply)?;
                output.write_all(b"\n")?;
                output.flush()?;
            }
        }
    }

    fn handle_line(&mut self, line: &str) -> Option<Value> {
        let fail = |id: Value, code: i32, message: String| {
            Some(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }))
        };
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(e) => return fail(Value::Null, -32700, format!("parse error: {e}")),
        };
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            // A response to a request we never sent, or not JSON-RPC at all.
            let is_response = msg.get("result").is_some() || msg.get("error").is_some();
            return if is_response { None } else { fail(id.unwrap_or(Value::Null), -32600, "invalid request".into()) };
        };
        // Notifications need no reply.
        let id = id?;
        let empty = json!({});
        let params = msg.get("params").unwrap_or(&empty);
        let result = match method {
            "initialize" => Ok(self.initialize(params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({ "tools": self.tools.iter().map(Tool::schema).collect::<Vec<_>>() })),
            "tools/call" => self.call_tool(params).map_err(|e| (-32602, e)),
            _ => Err((-32601, format!("method not found: {method}"))),
        };
        match result {
            Ok(r) => Some(json!({ "jsonrpc": "2.0", "id": id, "result": r })),
            Err((code, message)) => fail(id, code, message),
        }
    }

    fn initialize(&self, params: &Value) -> Value {
        let wanted = params.get("protocolVersion").and_then(Value::as_str).unwrap_or("");
        let version = if PROTOCOL_VERSIONS.contains(&wanted) { wanted } else { DEFAULT_PROTOCOL };
        json!({
            "protocolVersion": version,
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "zti", "title": "zTI calculator emulator", "version": env!("CARGO_PKG_VERSION") },
            "instructions": INSTRUCTIONS,
        })
    }

    /// Run a tool. Failures of the tool itself are reported in the result, for the model to see.
    fn call_tool(&mut self, params: &Value) -> std::result::Result<Value, String> {
        let name = params.get("name").and_then(Value::as_str).ok_or("missing tool name")?;
        let tools = self.tools.clone();
        let tool = tools.iter().find(|t| t.name == name).ok_or_else(|| format!("unknown tool: {name}"))?;
        let empty = Map::new();
        let args = match params.get("arguments") {
            None | Some(Value::Null) => &empty,
            Some(Value::Object(o)) => o,
            Some(_) => return Err("arguments must be an object".into()),
        };
        let outcome = check_args(tool, args).and_then(|()| {
            // A bug in one tool must not take the session (and its snapshots) down.
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (tool.handler)(self, &Args(args))))
                .unwrap_or_else(|_| Err(anyhow!("internal error in {name}")))
        });
        Ok(match outcome {
            Ok(r) => json!({ "content": r.content(), "isError": false }),
            Err(e) => json!({ "content": [{ "type": "text", "text": format!("{e:#}") }], "isError": true }),
        })
    }

    // -----------------------------------------------------------------------------------------
    // Access to the calculator

    /// Work on the current calculator.
    fn with<T>(&self, f: impl FnOnce(&mut Shared) -> Result<T>) -> Result<T> {
        let session = self.slot.get().context("no ROM is loaded; use load_rom first")?;
        let mut s = session.lock();
        let r = f(&mut s);
        s.time_changed();
        r
    }

    /// Work on the current calculator, keeping its prior state as the `auto` snapshot. If `f`
    /// fails, the calculator is left as it was.
    fn change<T>(&mut self, f: impl FnOnce(&mut Shared) -> Result<T>) -> Result<T> {
        let (before, out) = self.with(|s| {
            let before = s.calc.clone();
            match f(s) {
                Ok(out) => Ok((before, out)),
                Err(e) => {
                    s.calc = before;
                    Err(e)
                }
            }
        })?;
        self.snapshots.insert(AUTO.into(), before);
        Ok(out)
    }

    // -----------------------------------------------------------------------------------------
    // Tools

    fn status(&mut self, _: &Args) -> Result<Reply> {
        if self.slot.get().is_none() {
            return Ok(json!({ "rom": null, "note": "no ROM is loaded; use load_rom" }).into());
        }
        self.with(|s| {
            let c = &s.calc;
            Ok(json!({
                "rom": s.rom_path.as_ref().map(|p| p.display().to_string()),
                "model": c.model().to_string(),
                "display_on": c.hw.lcd.on,
                "waiting_for_input": script::is_waiting(c),
                "at_home_screen": script::at_home(c),
                "os_error": script::os_error(c),
                "free_ram": vat::free_ram(c),
                "cpu_mhz": c.hw.cpu_hz() as f64 / 1e6,
                "emulated_seconds": c.seconds(),
                "real_time": s.running,
                "stopped_by": s.stop.as_ref().map(describe_stop),
            })
            .into())
        })
    }

    fn load_rom(&mut self, a: &Args) -> Result<Reply> {
        let path = PathBuf::from(a.str("path")?);
        let data = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        if ops::is_ti_file(&data) {
            bail!("{} is a variable or OS file, not a ROM image", path.display());
        }
        let mut calc = Calc::from_rom(data)?;
        if a.bool("boot", true)? {
            script::boot(&mut calc)?;
        }
        self.slot.open(calc, Some(path));
        self.snapshots.clear();
        self.with(|s| Ok(observe(&s.calc).into()))
    }

    fn reset(&mut self, a: &Args) -> Result<Reply> {
        let boot = a.bool("boot", true)?;
        self.change(|s| {
            s.calc.reset();
            if boot {
                script::boot(&mut s.calc)?;
            }
            Ok(observe(&s.calc).into())
        })
    }

    fn screen(&mut self, a: &Args) -> Result<Reply> {
        let format = a.opt_str("format")?.unwrap_or("text");
        self.with(|s| {
            Ok(match format {
                "text" => observe(&s.calc).into(),
                "ascii" => Value::String(s.calc.hw.lcd.to_ascii()).into(),
                "image" => {
                    let frame: Vec<f32> = s.calc.hw.lcd.frame().into_iter().map(f32::from).collect();
                    Reply::Image(ops::png(&frame, 4)?)
                }
                other => bail!("unknown format {other:?}"),
            })
        })
    }

    fn press_keys(&mut self, a: &Args) -> Result<Reply> {
        let keys = ops::parse_keys(a.str("keys")?)?;
        let hold = a.int("hold_ms", script::KEY_HOLD_MS, 60_000)?;
        let gap = a.int("gap_ms", script::KEY_GAP_MS, 60_000)?;
        self.press(a, &keys, hold, gap)
    }

    fn type_text(&mut self, a: &Args) -> Result<Reply> {
        let keys = ops::parse_text(a.str("text")?)?;
        self.press(a, &keys, script::KEY_HOLD_MS, script::KEY_GAP_MS)
    }

    fn press(&mut self, a: &Args, keys: &[zti_core::Key], hold: u64, gap: u64) -> Result<Reply> {
        let force = a.bool("force", false)?;
        let settle = a.int("settle_ms", 2000, MAX_RUN_MS)?;
        if keys.len() as u64 * (hold + gap) > MAX_RUN_MS {
            bail!("that would take more than {MAX_RUN_MS} ms of emulated time");
        }
        self.with(|s| {
            if !force && !script::is_waiting(&s.calc) {
                bail!("the calculator is busy (running, not waiting for input); wait with run, or set force to press keys anyway");
            }
            let c = &mut s.calc;
            let mut pressed = 0;
            let r = keys
                .iter()
                .try_for_each(|k| {
                    pressed += 1;
                    script::tap_timed(c, *k, hold, gap)
                })
                .and_then(|()| script::settle(c, settle).map(drop));
            let mut out = observe(c);
            note_stop(&mut out, r)?;
            out["keys_pressed"] = json!(pressed);
            Ok(out.into())
        })
    }

    fn run(&mut self, a: &Args) -> Result<Reply> {
        let ms = a.int("ms", 1000, MAX_RUN_MS)?;
        let until_idle = a.bool("until_idle", false)?;
        self.with(|s| {
            let start = s.calc.hw.time;
            let mut waiting = false;
            let r = if until_idle {
                script::settle(&mut s.calc, ms).map(drop)
            } else if s.net.is_some() {
                waiting = !run_linked(s, ms * (MASTER_HZ / 1000));
                match s.stop.take() {
                    Some(r) => Err(script::ScriptError::Stopped(r)),
                    None => Ok(()),
                }
            } else {
                match s.calc.run_ms(ms) {
                    StopReason::Completed => Ok(()),
                    r => Err(script::ScriptError::Stopped(r)),
                }
            };
            let c = &s.calc;
            let mut out = observe(c);
            note_stop(&mut out, r)?;
            out["emulated_ms"] = json!((c.hw.time - start) / (MASTER_HZ / 1000));
            if waiting {
                out["note"] = json!("the linked calculator is not running, so this one had to wait");
            }
            Ok(out.into())
        })
    }

    fn run_command(&mut self, a: &Args) -> Result<Reply> {
        let command = tokens::tokenize(a.str("command")?)?;
        let timeout = a.int("timeout_ms", 10_000, MAX_RUN_MS)?;
        let clear = a.bool("clear", true)?;
        self.with(|s| command_reply(&mut s.calc, &command, clear, timeout))
    }

    fn run_program(&mut self, a: &Args) -> Result<Reply> {
        let name = a.str("name")?;
        let timeout = a.int("timeout_ms", 10_000, MAX_RUN_MS)?;
        self.with(|s| {
            let e = ops::find_var(&s.calc, name.strip_prefix("prgm").unwrap_or(name), Some("program"))?;
            let command = script::program_command(&s.calc, &e.name).context("there is no such program")?;
            command_reply(&mut s.calc, &command, true, timeout)
        })
    }

    fn list_vars(&mut self, a: &Args) -> Result<Reply> {
        let types = a.opt_str("type")?.map(ops::types_named).transpose()?;
        self.with(|s| {
            let vars: Vec<Value> = vat::list(&s.calc)?
                .iter()
                .filter(|e| types.as_ref().is_none_or(|t| t.contains(&e.var_type)))
                .map(|e| {
                    json!({
                        "name": e.display_name(),
                        "type": e.var_type.name(),
                        "size": vat::read(&s.calc, e).ok().map(|v| v.size()),
                        "archived": e.archived(),
                    })
                })
                .collect();
            Ok(json!({ "variables": vars, "free_ram": vat::free_ram(&s.calc) }).into())
        })
    }

    fn read_var(&mut self, a: &Args) -> Result<Reply> {
        let raw = a.bool("raw", false)?;
        self.with(|s| {
            let v = read_named(&s.calc, a)?;
            let mut out = json!({
                "name": v.display_name(),
                "type": v.var_type.name(),
                "archived": v.archived,
                "size": v.size(),
                "value": v.describe(),
            });
            if raw {
                out["bytes"] = json!(ops::hex(&v.data));
            }
            Ok(out.into())
        })
    }

    fn send_file(&mut self, a: &Args) -> Result<Reply> {
        let path = a.str("path")?;
        let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
        let opts = SendOptions {
            archive: a.opt_bool("archive")?,
            replace: a.bool("replace", true)?,
            ..Default::default()
        };
        let via_link = a.bool("via_link", false)?;
        if via_link && (a.get("archive").is_some() || !opts.replace) {
            bail!("via_link cannot be combined with archive or replace");
        }
        self.change(|s| {
            require_home(&s.calc)?;
            let sent = if via_link {
                ops::send_file_by_link(&mut s.calc, &data)?
            } else {
                ops::send_file(&mut s.calc, &data, &opts)?
            };
            if let (true, Some(e)) = (sent.iter().all(|r| r.error.is_some()), &sent[0].error) {
                bail!("nothing was sent: {}: {e}", sent[0].name);
            }
            Ok(json!({ "sent": sent, "free_ram": vat::free_ram(&s.calc) }).into())
        })
    }

    fn create_program(&mut self, a: &Args) -> Result<Reply> {
        let v = ops::build_program(
            a.str("name")?,
            a.str("source")?,
            a.bool("protected", false)?,
            a.bool("archive", false)?,
        )?;
        let opts = SendOptions { replace: a.bool("replace", false)?, ..Default::default() };
        self.change(|s| {
            require_home(&s.calc)?;
            transfer::send_var(&mut s.calc, &v, &opts)?;
            Ok(json!({ "created": v.display_name(), "size": v.size(), "free_ram": vat::free_ram(&s.calc) }).into())
        })
    }

    fn delete_var(&mut self, a: &Args) -> Result<Reply> {
        self.change(|s| {
            let e = ops::find_var(&s.calc, a.str("name")?, a.opt_str("type")?)?;
            require_home(&s.calc)?;
            transfer::delete_var(&mut s.calc, e.var_type, &e.name)?;
            Ok(json!({ "deleted": e.display_name(), "type": e.var_type.name(), "free_ram": vat::free_ram(&s.calc) }).into())
        })
    }

    fn set_archived(&mut self, a: &Args) -> Result<Reply> {
        let archived = a.opt_bool("archived")?.context("archived is required")?;
        self.change(|s| {
            let e = ops::find_var(&s.calc, a.str("name")?, a.opt_str("type")?)?;
            require_home(&s.calc)?;
            transfer::set_archived(&mut s.calc, e.var_type, &e.name, archived)?;
            Ok(json!({ "name": e.display_name(), "archived": archived, "free_ram": vat::free_ram(&s.calc) }).into())
        })
    }

    fn export_var(&mut self, a: &Args) -> Result<Reply> {
        let v = self.with(|s| read_named(&s.calc, a))?;
        let mut path = PathBuf::from(a.str("path")?);
        if path.is_dir() {
            path.push(v.file_name());
        }
        write_file(&path, &VarFile::new(vec![v]).to_bytes(), a.bool("overwrite", false)?)?;
        Ok(json!({ "written": path.display().to_string() }).into())
    }

    fn receive_link(&mut self, a: &Args) -> Result<Reply> {
        let keys = match a.opt_str("keys")?.unwrap_or("enter") {
            "" => Vec::new(),
            k => ops::parse_keys(k)?,
        };
        let timeout = a.int("timeout_ms", 5000, MAX_RUN_MS)?;
        let dir = a.opt_str("directory")?.map(PathBuf::from);
        let overwrite = a.bool("overwrite", false)?;
        let vars = self.change(|s| {
            let mut host = Host::connect(&mut s.calc)?;
            for k in keys {
                script::tap(host.calc(), k)?;
            }
            let vars = host.receive(timeout)?;
            host.close()?;
            Ok(vars)
        })?;
        let list: Vec<Value> = vars
            .iter()
            .map(|v| json!({ "name": v.display_name(), "type": v.var_type.to_string(), "size": v.size() }))
            .collect();
        let mut written = Vec::new();
        if let Some(dir) = dir {
            for v in &vars {
                let path = dir.join(v.file_name());
                write_file(&path, &VarFile::new(vec![v.clone()]).to_bytes(), overwrite)?;
                written.push(path.display().to_string());
            }
        }
        Ok(json!({ "received": list, "written": written }).into())
    }

    fn link_status(&mut self, _: &Args) -> Result<Reply> {
        self.with(|s| {
            if let Some(net) = &mut s.net {
                net.poll(&mut s.calc);
            }
            let link = &s.calc.hw.link;
            let level = |line: u8| if link.lines() & line != 0 { "high" } else { "low" };
            Ok(json!({
                "tip": level(1),
                "ring": level(2),
                "pulled_by_calculator": link.pulled(),
                "pulled_by_remote": link.theirs,
                "total_line_changes": link.monitor.total_lines,
                "total_bytes": link.monitor.total_bytes,
                "network": network_status(s.net.as_ref()),
            })
            .into())
        })
    }

    fn link_log(&mut self, a: &Args) -> Result<Reply> {
        let what = match a.opt_str("what")?.unwrap_or("packets") {
            "packets" => LinkLog::Packets,
            "bytes" => LinkLog::Bytes,
            "lines" => LinkLog::Lines,
            other => bail!("unknown kind of log {other:?}"),
        };
        let count = a.int("count", 50, 1000)? as usize;
        let clear = a.bool("clear", false)?;
        self.with(|s| {
            let m = &mut s.calc.hw.link.monitor;
            let log = ops::link_log(m, what, count);
            if clear {
                m.clear();
            }
            Ok(Value::String(if log.is_empty() { "(nothing recorded)".into() } else { log.join("\n") }).into())
        })
    }

    fn link_network(&mut self, a: &Args) -> Result<Reply> {
        let action = a.str("action")?;
        if action == "disconnect" {
            return self.with(|s| {
                s.set_net(None);
                Ok(json!({ "network": null }).into())
            });
        }
        let address = a.str("address")?;
        let ms = |name: &str| -> Result<f64> {
            Ok(a.get(name).map(|v| v.as_f64().with_context(|| format!("{name} must be a number"))).transpose()?.unwrap_or(0.0))
        };
        let net = match action {
            "listen" => {
                let mode = match a.opt_str("mode")?.unwrap_or("bytes") {
                    "bytes" => Mode::Bytes,
                    "lines" => Mode::Lines,
                    other => bail!("unknown mode {other:?}"),
                };
                let settings = Settings { mode, latency_ms: ms("latency_ms")?, jitter_ms: ms("jitter_ms")? };
                self.with(|s| {
                    // Free the port, in case this replaces a listener on the same address.
                    s.set_net(None);
                    Ok(())
                })?;
                NetLink::listen(address, settings)?
            }
            "connect" => NetLink::connect(address)?,
            other => bail!("unknown action {other:?}"),
        };
        self.with(|s| {
            s.set_net(Some(net));
            Ok(())
        })?;
        // Give a connection that can be made at once the time to be made.
        let deadline = Instant::now() + Duration::from_millis(if action == "connect" { 3000 } else { 0 });
        loop {
            let (status, reply) = self.with(|s| {
                let Shared { net, calc, .. } = s;
                let net = net.as_mut().context("the link was closed")?;
                net.poll(calc);
                Ok((net.status(), json!({ "network": network_status(Some(net)) })))
            })?;
            if status.connected || Instant::now() >= deadline {
                return Ok(reply.into());
            }
            if status.down {
                bail!("{}", status.text);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn list_apps(&mut self, _: &Args) -> Result<Reply> {
        self.with(|s| {
            let apps: Vec<Value> = transfer::list_apps(&s.calc)
                .iter()
                .map(|app| json!({ "name": app.name, "page": format!("{:02X}", app.page), "pages": app.pages }))
                .collect();
            Ok(json!({ "apps": apps }).into())
        })
    }

    fn registers(&mut self, _: &Args) -> Result<Reply> {
        self.with(|s| Ok(registers(&s.calc).into()))
    }

    fn disassemble(&mut self, a: &Args) -> Result<Reply> {
        let count = a.int("count", 16, 200)? as usize;
        let addr = a.opt_addr("address")?;
        self.with(|s| {
            let c = &s.calc;
            Ok(Value::String(listing(c, addr.unwrap_or(c.cpu.pc), count).join("\n")).into())
        })
    }

    fn read_memory(&mut self, a: &Args) -> Result<Reply> {
        let addr = ops::parse_hex_u16(a.str("address")?)?;
        let len = a.int("length", 64, 4096)? as usize;
        let page = a.opt_str("page")?;
        self.with(|s| {
            let c = &s.calc;
            let bytes: Vec<u8> = match page.map(|p| parse_page(c, p)).transpose()? {
                None => (0..len).map(|i| c.peek(addr.wrapping_add(i as u16))).collect(),
                Some(page) => {
                    let start = addr as usize & 0x3FFF;
                    (start..(start + len).min(0x4000)).map(|off| c.hw.mem.peek_page(page, off)).collect()
                }
            };
            Ok(Value::String(hex_dump(addr, &bytes)).into())
        })
    }

    fn write_memory(&mut self, a: &Args) -> Result<Reply> {
        let addr = ops::parse_hex_u16(a.str("address")?)?;
        let bytes = ops::parse_hex_bytes(a.str("bytes")?)?;
        let expected = a.opt_str("expected")?.map(ops::parse_hex_bytes).transpose()?;
        let force = a.bool("force", false)?;
        let last = u16::try_from(addr as usize + bytes.len() - 1).ok().context("the write runs past FFFF")?;
        self.change(|s| {
            let c = &mut s.calc;
            if !force {
                if !SCRATCH_RAM.iter().any(|&(lo, hi, _)| addr >= lo && last <= hi) {
                    bail!("{addr:04X}-{last:04X} is not a scratch area; set force to write there anyway");
                }
                if !script::is_waiting(c) {
                    bail!("the calculator is busy; set force to write memory anyway");
                }
            }
            for at in addr..=last {
                if let Page::Flash(p) = c.hw.mem.resolve(at).0 {
                    bail!("{at:04X} is mapped to flash page {p:02X}, which cannot be written");
                }
            }
            if let Some(want) = &expected {
                let have: Vec<u8> = (0..want.len()).map(|i| c.peek(addr.wrapping_add(i as u16))).collect();
                if have != *want {
                    bail!("memory at {addr:04X} holds {}, not {}", ops::hex(&have), ops::hex(want));
                }
            }
            let old: Vec<u8> = (addr..=last).map(|at| c.peek(at)).collect();
            for (at, b) in (addr..=last).zip(&bytes) {
                let (page, off) = c.hw.mem.resolve(at);
                c.hw.mem.poke_page(page, off, *b);
            }
            Ok(json!({ "address": format!("{addr:04X}"), "old": ops::hex(&old), "new": ops::hex(&bytes) }).into())
        })
    }

    fn debug_points(&mut self, a: &Args) -> Result<Reply> {
        let parse = |name: &str| -> Result<Vec<u16>> { a.strings(name)?.into_iter().map(ops::parse_hex_u16).collect() };
        let (add, remove) = (parse("add")?, parse("remove")?);
        let ports = match a.get("ports") {
            Some(_) => Some(
                parse("ports")?
                    .into_iter()
                    .map(|p| u8::try_from(p).with_context(|| format!("{p:X} is not a port")))
                    .collect::<Result<Vec<_>>>()?,
            ),
            None => None,
        };
        let watch = a.get("watch").map(parse_watches).transpose()?;
        let clear = a.bool("clear", false)?;
        self.with(|s| {
            let c = &mut s.calc;
            if clear {
                c.breakpoints.clear();
                c.hw.io_watch.clear();
                c.hw.mem_watch.clear();
            }
            c.breakpoints.extend(add);
            for r in remove {
                c.breakpoints.remove(&r);
            }
            if let Some(p) = ports {
                c.hw.io_watch = p.into_iter().collect();
            }
            if let Some(w) = watch {
                c.hw.mem_watch = w;
            }
            Ok(json!({
                "breakpoints": c.breakpoints.iter().map(|b| format!("{b:04X}")).collect::<Vec<_>>(),
                "ports": c.hw.io_watch.iter().map(|p| format!("{p:02X}")).collect::<Vec<_>>(),
                "watch": c.hw.mem_watch.iter().map(|w| json!({
                    "start": format!("{:04X}", w.start), "end": format!("{:04X}", w.end), "read": w.read, "write": w.write,
                })).collect::<Vec<_>>(),
            })
            .into())
        })
    }

    fn step(&mut self, a: &Args) -> Result<Reply> {
        let count = a.int("count", 1, 500)?;
        self.with(|s| {
            let c = &mut s.calc;
            let mut trace = Vec::new();
            for _ in 0..count {
                trace.extend(listing(c, c.cpu.pc, 1));
                c.step();
            }
            // The steps were asked for; watchpoints they hit must not stop the next run.
            c.hw.io_hits.clear();
            c.hw.mem_hits.clear();
            let mut out = registers(c);
            out["executed"] = json!(trace);
            Ok(out.into())
        })
    }

    fn snapshot_save(&mut self, a: &Args) -> Result<Reply> {
        let name = a.str("name")?.trim().to_string();
        if name.is_empty() || name == AUTO {
            bail!("choose another snapshot name");
        }
        if self.snapshots.len() >= MAX_SNAPSHOTS && !self.snapshots.contains_key(&name) {
            bail!("there are already {MAX_SNAPSHOTS} snapshots; reuse a name");
        }
        let calc = self.with(|s| Ok(s.calc.clone()))?;
        self.snapshots.insert(name.clone(), calc);
        Ok(json!({ "saved": name }).into())
    }

    fn snapshot_restore(&mut self, a: &Args) -> Result<Reply> {
        let name = a.opt_str("name")?.unwrap_or(AUTO);
        let scope = match a.opt_str("scope")?.unwrap_or("all") {
            "all" => RestoreScope::All,
            "ram" => RestoreScope::Ram,
            "flash" => RestoreScope::Flash,
            other => bail!("unknown scope {other:?}"),
        };
        let snap = self.snapshots.get(name).with_context(|| format!("there is no snapshot called {name:?}"))?.clone();
        self.change(|s| {
            s.calc.restore(&snap, scope)?;
            Ok(observe(&s.calc).into())
        })
    }

    fn snapshot_list(&mut self, _: &Args) -> Result<Reply> {
        let list: Vec<Value> = self
            .snapshots
            .iter()
            .map(|(n, c)| json!({ "name": n, "emulated_seconds": c.seconds() }))
            .collect();
        Ok(json!({ "snapshots": list }).into())
    }

    fn save_state(&mut self, a: &Args) -> Result<Reply> {
        let path = PathBuf::from(a.str("path")?);
        let data = self.with(|s| s.save_state())?;
        write_file(&path, &data, a.bool("overwrite", false)?)?;
        Ok(json!({ "written": path.display().to_string() }).into())
    }

    fn load_state(&mut self, a: &Args) -> Result<Reply> {
        let path = a.str("path")?;
        let data = std::fs::read(path).with_context(|| format!("reading {path}"))?;
        self.change(|s| {
            s.load_state(&data)?;
            Ok(observe(&s.calc).into())
        })
    }

    fn run_test(&mut self, a: &Args) -> Result<Reply> {
        let commit = a.bool("commit", false)?;
        let mut spec = a.0.clone();
        spec.remove("commit");
        let spec: testrun::Spec = serde_json::from_value(Value::Object(spec)).context("invalid test")?;
        // The calculator is copied, not locked, so a window stays responsive meanwhile.
        let calc = self.with(|s| Ok(s.calc.clone()))?;
        let (report, after) = testrun::run(&calc, &spec, Path::new(""));
        if commit {
            self.change(|s| {
                s.replace_calc(after);
                Ok(())
            })?;
        }
        Ok(serde_json::to_value(report)?.into())
    }

    fn set_running(&mut self, a: &Args) -> Result<Reply> {
        let running = a.opt_bool("running")?;
        let speed = a.get("speed").map(|v| v.as_f64().filter(|s| *s >= 0.0).context("speed must be a number")).transpose()?;
        self.with(|s| {
            if let Some(r) = running {
                s.running = r;
                s.stop = None;
            }
            if let Some(v) = speed {
                s.speed = v;
            }
            Ok(json!({ "running": s.running, "speed": s.speed }).into())
        })
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers

/// Run while connected over the network. False if the other end kept us waiting too long.
fn run_linked(s: &mut Shared, ticks: u64) -> bool {
    const PATIENCE: Duration = Duration::from_secs(3);
    let end = s.calc.hw.time + ticks;
    let running = s.running;
    s.stop = None;
    let mut progress = (s.calc.hw.time, Instant::now());
    while s.calc.hw.time < end {
        // Short stretches, because messages have to travel in real time.
        match s.run_for((end - s.calc.hw.time).min(MASTER_HZ / 500)) {
            RunEnd::Stopped => break,
            RunEnd::Stalled => std::thread::sleep(Duration::from_micros(200)),
            RunEnd::Completed if s.linked() => std::thread::sleep(Duration::from_millis(1)),
            RunEnd::Completed => {}
        }
        if s.calc.hw.time > progress.0 {
            progress = (s.calc.hw.time, Instant::now());
        } else if progress.1.elapsed() > PATIENCE {
            return false;
        }
    }
    if s.stop.is_none() {
        s.running = running;
    }
    true
}

fn check_args(tool: &Tool, args: &Map<String, Value>) -> Result<()> {
    if let Some(k) = args.keys().find(|k| !tool.params.iter().any(|p| p.0 == k.as_str())) {
        let known: Vec<_> = tool.params.iter().map(|p| p.0).collect();
        bail!("{} has no argument {k:?} (arguments: {})", tool.name, known.join(", "));
    }
    if let Some(p) = tool.params.iter().find(|p| p.2 && args.get(p.0).is_none_or(Value::is_null)) {
        bail!("{} is required", p.0);
    }
    Ok(())
}

fn network_status(net: Option<&NetLink>) -> Value {
    let Some(net) = net else { return Value::Null };
    let st = net.status();
    json!({
        "connected": st.connected,
        "status": st.text,
        "listening_on": net.local.map(|a| a.to_string()),
        "latency_ms": st.settings.map(|s| s.latency_ms),
        "jitter_ms": st.settings.map(|s| s.jitter_ms),
        "bytes_lost": st.lost,
    })
}

/// What a user would see: the screen and whether the calculator is waiting.
fn observe(c: &Calc) -> Value {
    let mut out = json!({
        "display_on": c.hw.lcd.on,
        "waiting_for_input": script::is_waiting(c),
        "at_home_screen": script::at_home(c),
    });
    match ScreenText::read(c) {
        Some(s) => {
            if let Some(e) = s.os_error() {
                out["os_error"] = json!(e);
            }
            if !s.highlights.is_empty() {
                out["highlighted"] = json!(s.highlights);
            }
            if s.unknown_cells > 0 && !s.is_textual() {
                out["note"] = json!("the screen shows graphics or small text; read it with screen format=image or ascii");
            } else {
                out["screen"] = json!(s.lines);
            }
        }
        None => out["note"] = json!("no font was found in this ROM; read the screen with format=image or ascii"),
    }
    out
}

/// Record a breakpoint or watchpoint stop in a reply; other errors are passed on.
fn note_stop(out: &mut Value, r: std::result::Result<(), script::ScriptError>) -> Result<()> {
    match r {
        Ok(()) => Ok(()),
        Err(script::ScriptError::Stopped(reason)) => {
            out["stopped_by"] = json!(describe_stop(&reason));
            Ok(())
        }
        Err(e) => Err(e.into()),
    }
}

fn describe_stop(r: &StopReason) -> String {
    let dir = |write: bool| if write { "write to" } else { "read from" };
    match r {
        StopReason::Completed => "completed".into(),
        StopReason::Breakpoint(a) => format!("breakpoint at {a:04X}"),
        StopReason::IoWatch(h) => {
            format!("{} port {:02X} (value {:02X}) by the instruction at {:04X}", dir(h.write), h.port, h.value, h.pc)
        }
        StopReason::MemWatch(h) => {
            format!("{} {:04X} ({}, value {:02X}) by the instruction at {:04X}", dir(h.write), h.addr, h.page, h.value, h.pc)
        }
    }
}

fn command_reply(c: &mut Calc, command: &[u8], clear: bool, timeout: u64) -> Result<Reply> {
    let r = match script::run_command(c, command, clear, timeout) {
        Err(script::ScriptError::Stopped(reason)) => {
            let mut out = observe(c);
            out["stopped_by"] = json!(describe_stop(&reason));
            return Ok(out.into());
        }
        r => r?,
    };
    let mut out = observe(c);
    out["finished"] = json!(r.idle && script::at_home(c));
    out["emulated_ms"] = json!(r.elapsed_ms);
    if let (None, Some(ans)) = (&r.error, &r.ans) {
        out["ans"] = json!(ans.describe());
    }
    Ok(out.into())
}

fn read_named(c: &Calc, a: &Args) -> Result<VarEntry> {
    let e = ops::find_var(c, a.str("name")?, a.opt_str("type")?)?;
    Ok(vat::read(c, &e)?)
}

fn require_home(c: &Calc) -> Result<()> {
    if script::at_home(c) && script::is_waiting(c) {
        return Ok(());
    }
    bail!("this needs the calculator to be at the home screen, so that it cannot disturb a running program; quit first (e.g. press_keys '2nd mode')")
}

fn write_file(path: &Path, data: &[u8], overwrite: bool) -> Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true);
    if overwrite {
        opts.create(true).truncate(true);
    } else {
        opts.create_new(true);
    }
    let mut f = opts.open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => anyhow!("{} already exists; set overwrite to replace it", path.display()),
        _ => anyhow!("writing {}: {e}", path.display()),
    })?;
    f.write_all(data).with_context(|| format!("writing {}", path.display()))
}

fn listing(c: &Calc, mut addr: u16, count: usize) -> Vec<String> {
    let mut out = Vec::new();
    for _ in 0..count {
        let i = c.disassemble(addr);
        let bytes: Vec<u8> = (0..i.len as u16).map(|k| c.peek(addr.wrapping_add(k))).collect();
        out.push(format!("{} {:04X}: {:<12} {}", c.hw.mem.resolve(addr).0, addr, ops::hex(&bytes), i.text));
        addr = addr.wrapping_add(i.len as u16);
    }
    out
}

fn registers(c: &Calc) -> Value {
    let z = &c.cpu;
    let w = |v: u16| format!("{v:04X}");
    let slots = c.hw.mem.slots();
    let flags: Vec<&str> = [(0x80, "S"), (0x40, "Z"), (0x10, "H"), (0x04, "P/V"), (0x02, "N"), (0x01, "C")]
        .into_iter()
        .filter(|(b, _)| z.f & b != 0)
        .map(|(_, n)| n)
        .collect();
    json!({
        "pc": w(z.pc), "sp": w(z.sp), "af": w(z.af()), "bc": w(z.bc()), "de": w(z.de()), "hl": w(z.hl()),
        "ix": w(z.ix), "iy": w(z.iy),
        "af'": w(z.af_), "bc'": w(z.bc_), "de'": w(z.de_), "hl'": w(z.hl_),
        "i": format!("{:02X}", z.i), "im": z.im, "iff1": z.iff1, "halted": z.halted,
        "flags": flags,
        "map": { "0000": slots[0].to_string(), "4000": slots[1].to_string(), "8000": slots[2].to_string(), "C000": slots[3].to_string() },
        "stack": (0..8).map(|i| w(c.peek16(z.sp.wrapping_add(i * 2)))).collect::<Vec<_>>(),
        "interrupt_mask": format!("{:02X}", c.hw.int_mask),
        "interrupt_status": format!("{:02X}", c.hw.int_status),
        "next": listing(c, z.pc, 6),
    })
}

fn hex_dump(addr: u16, bytes: &[u8]) -> String {
    let mut out = String::new();
    for (i, row) in bytes.chunks(16).enumerate() {
        let ascii: String = row.iter().map(|&b| if (0x20..0x7F).contains(&b) { b as char } else { '.' }).collect();
        out.push_str(&format!("{:04X}: {:<47}  {ascii}\n", addr.wrapping_add(i as u16 * 16), ops::hex(row)));
    }
    out
}

fn parse_page(c: &Calc, s: &str) -> Result<Page> {
    let parsed = s.split_once(':').and_then(|(kind, n)| Some((kind.trim(), u8::from_str_radix(n.trim(), 16).ok()?)));
    let Some((kind, n)) = parsed else { bail!("{s:?} is not a page; write e.g. flash:07 or ram:1") };
    let m = c.model();
    match kind.to_ascii_lowercase().as_str() {
        "flash" | "rom" if (n as usize) < m.flash_pages() => Ok(Page::Flash(n)),
        "ram" if (n as usize) < m.ram_pages() => Ok(Page::Ram(n)),
        "flash" | "rom" => bail!("the last flash page is {:02X}", m.flash_pages() - 1),
        "ram" => bail!("the last RAM page is {:X}", m.ram_pages() - 1),
        _ => bail!("{s:?} is not a page; write e.g. flash:07 or ram:1"),
    }
}

fn parse_watches(v: &Value) -> Result<Vec<MemWatch>> {
    let items = v.as_array().context("watch must be a list")?;
    items
        .iter()
        .map(|w| {
            let o = Args(w.as_object().context("each watch must be an object")?);
            let start = o.opt_addr("start")?.context("a watch needs a start address")?;
            let end = o.opt_addr("end")?.unwrap_or(start);
            let (read, write) = (o.bool("read", false)?, o.bool("write", true)?);
            if end < start || !(read || write) {
                bail!("a watch needs start <= end and at least one of read and write");
            }
            Ok(MemWatch { start, end, read, write })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server() -> Server {
        Server::new(Slot::new(false))
    }

    /// A server with a booted TI-83+ OS 1.16, if the ROM is available.
    fn booted() -> Option<Server> {
        let dir = std::env::var_os("ZTI_ROM_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../TI Files/OSs"));
        let path = dir.join("ti83pv116.bin");
        if !path.exists() {
            eprintln!("skipping: {} not found", path.display());
            return None;
        }
        let mut s = server();
        let r = ok(&mut s, "load_rom", json!({ "path": path }));
        assert_eq!(r["at_home_screen"], true, "{r}");
        Some(s)
    }

    fn call(s: &mut Server, name: &str, args: Value) -> (bool, Value) {
        let req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": args } });
        let r = s.handle_line(&req.to_string()).unwrap();
        let result = &r["result"];
        (result["isError"] == true, result["content"][0].clone())
    }

    fn ok(s: &mut Server, name: &str, args: Value) -> Value {
        let (is_err, content) = call(s, name, args);
        let text = content["text"].as_str().unwrap_or_default().to_string();
        assert!(!is_err, "{name}: {text}");
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    fn err(s: &mut Server, name: &str, args: Value) -> String {
        let (is_err, content) = call(s, name, args);
        assert!(is_err, "{name} should fail: {content}");
        content["text"].as_str().unwrap().to_string()
    }

    #[test]
    fn protocol() {
        let mut s = server();
        let input = [
            r#"{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"1"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "",
            r#"{"jsonrpc":"2.0","id":"a","method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"nope"}"#,
            "garbage",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"nope"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"screen"}}"#,
            "[]",
        ]
        .join("\r\n");
        let mut out = Vec::new();
        s.serve(input.as_bytes(), &mut out).unwrap();
        let replies: Vec<Value> =
            String::from_utf8(out).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(replies.len(), 7, "one reply per request, none for notifications");
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "zti");
        assert_eq!((&replies[1]["id"], &replies[1]["result"]), (&json!("a"), &json!({})));
        assert_eq!(replies[2]["error"]["code"], -32601);
        assert_eq!((&replies[3]["id"], &replies[3]["error"]["code"]), (&Value::Null, &json!(-32700)));
        assert_eq!(replies[4]["error"]["code"], -32602);
        assert_eq!(replies[5]["result"]["isError"], true, "tool failures are results");
        assert_eq!(replies[6]["error"]["code"], -32600);
        let v = s.initialize(&json!({ "protocolVersion": "1999-01-01" }));
        assert_eq!(v["protocolVersion"], DEFAULT_PROTOCOL);
    }

    #[test]
    fn tool_table() {
        let t = tools();
        let names: std::collections::BTreeSet<_> = t.iter().map(|t| t.name).collect();
        assert_eq!(names.len(), t.len(), "tool names are unique");
        for tool in &t {
            let s = tool.schema();
            assert_eq!(s["inputSchema"]["type"], "object");
            assert!(tool.params.iter().all(|p| p.1.is_object()), "{}", tool.name);
        }
        let mut s = server();
        assert!(err(&mut s, "press_keys", json!({})).contains("keys is required"));
        assert!(err(&mut s, "run", json!({ "millis": 5 })).contains("no argument"));
        assert!(err(&mut s, "run", json!({ "ms": 5 })).contains("load_rom"));
        assert_eq!(ok(&mut s, "status", json!({}))["rom"], Value::Null);
    }

    #[test]
    fn commands_and_variables() {
        let Some(mut s) = booted() else { return };
        let r = ok(&mut s, "run_command", json!({ "command": "{1,2,3}->L1" }));
        assert_eq!((&r["finished"], &r["ans"]), (&json!(true), &json!("{1,2,3}")), "{r}");
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "L1" }))["value"], "{1,2,3}");
        let r = ok(&mut s, "run_command", json!({ "command": "1/0" }));
        assert_eq!((&r["finished"], &r["os_error"]), (&json!(false), &json!("DIVIDE BY 0")));
        assert_eq!(r.get("ans"), None, "no stale Ans after an error");

        // Creating a program is refused from the error menu, then works at home.
        let prog = json!({ "name": "HI", "source": "Input \"N=\",N\nDisp 2N\n" });
        assert!(err(&mut s, "create_program", prog.clone()).contains("home screen"));
        ok(&mut s, "press_keys", json!({ "keys": "2nd mode" }));
        ok(&mut s, "create_program", prog.clone());
        assert!(err(&mut s, "create_program", prog).contains("already exists"));
        let r = ok(&mut s, "run_program", json!({ "name": "HI" }));
        assert_eq!((&r["finished"], &r["waiting_for_input"]), (&json!(false), &json!(true)), "{r}");
        assert!(err(&mut s, "delete_var", json!({ "name": "prgmHI" })).contains("home screen"));
        let r = ok(&mut s, "type_text", json!({ "text": "21\n" }));
        assert!(r["screen"].as_array().unwrap().iter().any(|l| l.as_str().unwrap().trim() == "42"), "{r}");

        let vars = ok(&mut s, "list_vars", json!({ "type": "program" }));
        assert!(vars["variables"].as_array().unwrap().iter().any(|v| v["name"] == "HI"), "{vars}");
        ok(&mut s, "set_archived", json!({ "name": "HI", "archived": true }));
        let v = ok(&mut s, "read_var", json!({ "name": "prgmHI", "raw": true }));
        assert_eq!((&v["archived"], &v["value"]), (&json!(true), &json!("Input \"N=\",N\nDisp 2N")));
        ok(&mut s, "delete_var", json!({ "name": "HI" }));
        assert!(err(&mut s, "read_var", json!({ "name": "HI" })).contains("no variable"));
        ok(&mut s, "snapshot_restore", json!({}));
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "HI" }))["archived"], true, "auto snapshot undoes the deletion");
    }

    #[test]
    fn export_and_send_round_trip() {
        let Some(mut s) = booted() else { return };
        let dir = std::env::temp_dir().join(format!("zti-mcp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        ok(&mut s, "run_command", json!({ "command": "{4,5}->L2" }));
        ok(&mut s, "export_var", json!({ "name": "L2", "path": dir }));
        let file = dir.join("L2.8xl");
        assert!(err(&mut s, "export_var", json!({ "name": "L2", "path": file })).contains("already exists"));
        ok(&mut s, "export_var", json!({ "name": "L2", "path": file, "overwrite": true }));
        ok(&mut s, "run_command", json!({ "command": "{9}->L2" }));
        let refused = err(&mut s, "send_file", json!({ "path": file, "replace": false }));
        assert!(refused.contains("already exists"), "{refused}");
        ok(&mut s, "send_file", json!({ "path": file }));
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "L2" }))["value"], "{4,5}");

        let state = dir.join("s.zts");
        ok(&mut s, "save_state", json!({ "path": state }));
        ok(&mut s, "run_command", json!({ "command": "{1}->L2" }));
        ok(&mut s, "load_state", json!({ "path": state }));
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "L2" }))["value"], "{4,5}");
        assert!(err(&mut s, "load_state", json!({ "path": file })).contains("not a valid"));
        assert!(err(&mut s, "load_rom", json!({ "path": file })).contains("not a ROM"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn guards() {
        let Some(mut s) = booted() else { return };
        ok(&mut s, "create_program", json!({ "name": "LOOP", "source": "While 1\nEnd" }));
        let r = ok(&mut s, "run_program", json!({ "name": "LOOP", "timeout_ms": 500 }));
        assert_eq!(r["waiting_for_input"], false);
        assert!(err(&mut s, "press_keys", json!({ "keys": "enter" })).contains("busy"));
        assert!(err(&mut s, "run_command", json!({ "command": "1" })).contains("busy"));
        assert!(err(&mut s, "write_memory", json!({ "address": "9872", "bytes": "00" })).contains("busy"));
        let r = ok(&mut s, "press_keys", json!({ "keys": "on", "force": true }));
        assert_eq!(r["os_error"], "BREAK", "{r}");
        ok(&mut s, "press_keys", json!({ "keys": "2nd mode clear" }));

        assert!(err(&mut s, "write_memory", json!({ "address": "9D95", "bytes": "00" })).contains("scratch"));
        assert!(err(&mut s, "write_memory", json!({ "address": "0038", "bytes": "00", "force": true })).contains("flash"));
        assert!(err(&mut s, "write_memory", json!({ "address": "FFFF", "bytes": "0000", "force": true })).contains("past"));
        ok(&mut s, "write_memory", json!({ "address": "9872", "bytes": "AB CD" }));
        let stale = err(&mut s, "write_memory", json!({ "address": "9872", "bytes": "01", "expected": "00" }));
        assert!(stale.contains("holds AB"), "{stale}");
        let dump = ok(&mut s, "read_memory", json!({ "address": "9872", "length": 2 }));
        assert!(dump.as_str().unwrap().starts_with("9872: AB CD "), "{dump}");
        let paged = ok(&mut s, "read_memory", json!({ "address": "1872", "length": 2, "page": "ram:1" }));
        assert!(paged.as_str().unwrap().contains("AB CD"), "{paged}");
        assert!(err(&mut s, "read_memory", json!({ "address": "0", "page": "ram:9" })).contains("last RAM page"));
    }

    #[test]
    fn debugging() {
        let Some(mut s) = booted() else { return };
        ok(&mut s, "debug_points", json!({ "add": ["0038"] }));
        let r = ok(&mut s, "run", json!({ "ms": 1000 }));
        assert_eq!(r["stopped_by"], "breakpoint at 0038");
        assert_eq!(ok(&mut s, "registers", json!({}))["pc"], "0038");
        let r = ok(&mut s, "step", json!({ "count": 2 }));
        assert_eq!(r["executed"].as_array().unwrap().len(), 2);
        ok(&mut s, "debug_points", json!({ "clear": true, "ports": ["10"] }));
        let r = ok(&mut s, "press_keys", json!({ "keys": "5" }));
        assert!(r["stopped_by"].as_str().unwrap().contains("port 10"), "{r}");
        let r = ok(&mut s, "debug_points", json!({ "clear": true, "watch": [{ "start": "8444" }] }));
        assert_eq!(r["watch"][0]["end"], "8444");
        ok(&mut s, "debug_points", json!({ "clear": true }));
        let r = ok(&mut s, "run", json!({ "ms": 100 }));
        assert_eq!(r.get("stopped_by"), None);
        assert!(ok(&mut s, "disassemble", json!({ "address": "0000", "count": 3 })).as_str().unwrap().lines().count() == 3);
    }

    #[test]
    fn screenshots() {
        let Some(mut s) = booted() else { return };
        let (is_err, c) = call(&mut s, "screen", json!({ "format": "image" }));
        assert!(!is_err);
        assert_eq!((&c["type"], &c["mimeType"]), (&json!("image"), &json!("image/png")));
        let data = base64::engine::general_purpose::STANDARD.decode(c["data"].as_str().unwrap()).unwrap();
        assert!(data.starts_with(b"\x89PNG"));
    }

    #[test]
    fn snapshots_by_scope() {
        let Some(mut s) = booted() else { return };
        ok(&mut s, "run_command", json!({ "command": "1->A" }));
        ok(&mut s, "snapshot_save", json!({ "name": "one" }));
        ok(&mut s, "run_command", json!({ "command": "2->A" }));
        ok(&mut s, "snapshot_restore", json!({ "name": "one", "scope": "flash" }));
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "A" }))["value"], "2");
        ok(&mut s, "snapshot_restore", json!({ "name": "one", "scope": "ram" }));
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "A" }))["value"], "1");
        assert!(err(&mut s, "snapshot_save", json!({ "name": "auto" })).contains("another"));
        assert!(err(&mut s, "snapshot_restore", json!({ "name": "zzz" })).contains("no snapshot"));
        assert_eq!(ok(&mut s, "snapshot_list", json!({}))["snapshots"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn link_port() {
        let Some(mut s) = booted() else { return };
        let dir = std::env::temp_dir().join(format!("zti-mcp-link-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("LNK.8xp");
        let p = VarEntry::program(b"LNK", &tokens::tokenize("Disp 1").unwrap());
        std::fs::write(&file, VarFile::new(vec![p]).to_bytes()).unwrap();

        // To the calculator, and back through its LINK menu.
        assert_eq!(ok(&mut s, "link_log", json!({})), json!("(nothing recorded)"));
        assert!(err(&mut s, "send_file", json!({ "path": file, "via_link": true, "archive": true })).contains("combined"));
        ok(&mut s, "send_file", json!({ "path": file, "via_link": true }));
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "prgmLNK" }))["value"], "Disp 1");
        let log = ok(&mut s, "link_log", json!({ "clear": true }));
        assert!(log.as_str().unwrap().contains("< RTS from computer, 13 bytes (program LNK"), "{log}");
        assert!(ok(&mut s, "link_status", json!({}))["total_bytes"].as_u64().unwrap() > 40);
        ok(&mut s, "press_keys", json!({ "keys": "2nd xt 3 enter right" }));
        let r = ok(&mut s, "receive_link", json!({ "directory": dir, "overwrite": true }));
        assert_eq!(r["received"][0]["name"], "LNK", "{r}");
        assert!(VarFile::parse(&std::fs::read(&file).unwrap()).is_ok());
        ok(&mut s, "press_keys", json!({ "keys": "2nd mode clear" }));
        assert!(err(&mut s, "receive_link", json!({ "keys": "", "timeout_ms": 200 })).contains("did not answer"));
        std::fs::remove_dir_all(&dir).unwrap();

        // Two servers over the network.
        let mut t = booted().unwrap();
        assert!(err(&mut s, "link_network", json!({ "action": "listen" })).contains("address is required"));
        let r = ok(&mut s, "link_network", json!({ "action": "listen", "address": "127.0.0.1:0" }));
        let addr = r["network"]["listening_on"].as_str().unwrap().to_string();
        ok(&mut t, "link_network", json!({ "action": "connect", "address": addr }));
        ok(&mut t, "run_command", json!({ "command": "77->T" }));
        // Each advances on its own thread, as two processes would.
        let other = std::thread::spawn(move || {
            ok(&mut t, "run", json!({ "ms": 6000 }));
            t
        });
        ok(&mut s, "run", json!({ "ms": 100 }));
        ok(&mut s, "press_keys", json!({ "keys": "clear" }));
        s.with(|s| Ok(script::enter_command(&mut s.calc, &tokens::tokenize("GetCalc(T").unwrap(), true)?)).unwrap();
        ok(&mut s, "run", json!({ "ms": 5000 }));
        let t = other.join().unwrap();
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "T" }))["value"], "77");
        drop(t);
        ok(&mut s, "link_network", json!({ "action": "disconnect" }));
        assert_eq!(ok(&mut s, "link_status", json!({}))["network"], Value::Null);
    }

    #[test]
    fn test_runner() {
        let Some(mut s) = booted() else { return };
        let mut test = json!({
            "name": "square",
            "programs": [{ "name": "SQ", "source": "Prompt X\nX²->Y\n{X,Y}->L1\nDisp \"DONE\"" }],
            "steps": [{ "program": "SQ" }, { "expect": { "idle": true } }, { "type": "12\n" }, { "settle_ms": 2000 }],
            "expect": { "vars": { "Y": 144, "L₁": "{12, 144}", "Z": null }, "screen_contains": ["DONE"] },
        });
        let r = ok(&mut s, "run_test", test.clone());
        assert_eq!(r["passed"], true, "{r:#}");
        assert!(err(&mut s, "read_var", json!({ "name": "prgmSQ" })).contains("no variable"), "the test ran on a copy");

        test["expect"]["vars"]["Y"] = json!(145);
        let r = ok(&mut s, "run_test", test.clone());
        assert_eq!(r["passed"], false);
        let failed: Vec<_> = r["checks"].as_array().unwrap().iter().filter(|c| c["passed"] == false).collect();
        assert_eq!(failed.len(), 1);
        assert_eq!((&failed[0]["expected"], &failed[0]["actual"]), (&json!("145"), &json!("144")));

        let r = ok(&mut s, "run_test", json!({ "steps": [{ "run": "1/0" }] }));
        assert_eq!(r["passed"], false, "unexpected errors fail a test: {r:#}");
        let r = ok(&mut s, "run_test", json!({ "steps": [{ "run": "1/0" }], "expect": { "error": "DIVIDE BY 0" } }));
        assert_eq!(r["passed"], true, "{r:#}");
        let r = ok(&mut s, "run_test", json!({ "steps": [{ "program": "NOPE" }] }));
        assert!(r["error"].as_str().unwrap().contains("step 1"), "{r:#}");
        assert!(err(&mut s, "run_test", json!({ "steps": [{ "jump": 1 }] })).contains("invalid test"));

        test["expect"]["vars"]["Y"] = json!(144);
        test["commit"] = json!(true);
        assert_eq!(ok(&mut s, "run_test", test)["passed"], true);
        assert_eq!(ok(&mut s, "read_var", json!({ "name": "Y" }))["value"], "144", "committed");
    }
}

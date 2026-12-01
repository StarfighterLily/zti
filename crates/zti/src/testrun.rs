//! Automated program tests: load programs, drive the calculator, compare the results.
//!
//! A test never touches the calculator it is given: it runs on a copy.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zti_core::screen::ScreenText;
use zti_core::vars::{float, tokens, transfer, SendOptions, VarEntry, VarType};
use zti_core::{script, vars::vat, Calc};

use crate::ops;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    #[serde(default)]
    pub name: String,
    /// `.8x*` files to send first (relative to the test file).
    #[serde(default)]
    pub files: Vec<String>,
    /// Programs to create from source first.
    #[serde(default)]
    pub programs: Vec<Program>,
    pub steps: Vec<Step>,
    /// Checked after the last step.
    #[serde(default)]
    pub expect: Expect,
    /// Emulated time allowed for each `run`/`program` step to finish.
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn default_timeout() -> u64 {
    10_000
}

/// Longest emulated time a single step may take.
pub const MAX_STEP_MS: u64 = 600_000;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Program {
    pub name: String,
    pub source: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Step {
    /// Run a home-screen command and wait for it to finish (or wait for input).
    Run(String),
    /// Run a program by name, using `Asm(` for compiled assembly.
    Program(String),
    /// Press keys, e.g. `"down down enter"`.
    Keys(String),
    /// Type text with the keypad, e.g. the answer to an `Input` prompt.
    Type(String),
    WaitMs(u64),
    /// Wait until the calculator waits for input, for at most this long.
    SettleMs(u64),
    Expect(Expect),
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Step::Run(s) => write!(f, "run {s:?}"),
            Step::Program(s) => write!(f, "program {s:?}"),
            Step::Keys(s) => write!(f, "keys {s:?}"),
            Step::Type(s) => write!(f, "type {s:?}"),
            Step::WaitMs(n) => write!(f, "wait_ms {n}"),
            Step::SettleMs(n) => write!(f, "settle_ms {n}"),
            Step::Expect(_) => f.write_str("expect"),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// Variable name → value as text (`"{1,2,3}"`), number, or null if it must not exist.
    #[serde(default)]
    pub vars: BTreeMap<String, Value>,
    pub ans: Option<Value>,
    /// Text that must appear on some screen line.
    #[serde(default)]
    pub screen_contains: Vec<String>,
    /// Screen lines from the top, compared without surrounding spaces; null skips a line.
    #[serde(default)]
    pub screen_lines: Vec<Option<String>>,
    /// The TI-OS error that must be showing, e.g. `"SYNTAX"`. Absent: there must be none.
    pub error: Option<String>,
    /// Whether the calculator must be waiting for input (`true`) or still running (`false`).
    pub idle: Option<bool>,
    /// Hexadecimal address → hexadecimal bytes.
    #[serde(default)]
    pub memory: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Check {
    pub what: String,
    pub passed: bool,
    pub expected: String,
    pub actual: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub name: String,
    pub passed: bool,
    /// Why the test could not be carried out to the end.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub checks: Vec<Check>,
    /// The screen when the test ended.
    pub screen: Vec<String>,
    pub emulated_ms: u64,
}

impl std::fmt::Display for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let verdict = if self.passed { "PASS" } else { "FAIL" };
        writeln!(f, "{verdict} {} ({} checks, {} ms emulated)", self.name, self.checks.len(), self.emulated_ms)?;
        if let Some(e) = &self.error {
            writeln!(f, "  {e}")?;
        }
        for c in self.checks.iter().filter(|c| !c.passed) {
            writeln!(f, "  {}:\n    expected {}\n    actual   {}", c.what, c.expected, c.actual)?;
        }
        if !self.passed {
            for l in &self.screen {
                writeln!(f, "  |{l:<16}|")?;
            }
        }
        Ok(())
    }
}

/// Parse a test file: one test, or an array of tests.
pub fn parse(json: &str) -> Result<Vec<Spec>> {
    let v: Value = serde_json::from_str(json).context("the test file is not valid JSON")?;
    let items = match v {
        Value::Array(a) => a,
        v => vec![v],
    };
    if items.is_empty() {
        bail!("the test file contains no tests");
    }
    items
        .into_iter()
        .enumerate()
        .map(|(i, v)| serde_json::from_value(v).with_context(|| format!("test {}", i + 1)))
        .collect()
}

/// Run each test on its own copy of `calc`. `dir` is where relative file names are looked up.
pub fn run_all(calc: &Calc, specs: &[Spec], dir: &Path) -> Vec<Report> {
    specs.iter().map(|s| run(calc, s, dir).0).collect()
}

/// Run one test on a copy of `calc`; also returns that copy as the test left it.
pub fn run(calc: &Calc, spec: &Spec, dir: &Path) -> (Report, Calc) {
    let mut c = calc.clone();
    c.hw.link.unplug();
    c.breakpoints.clear();
    c.hw.io_watch.clear();
    c.hw.mem_watch.clear();
    let mut checks = Vec::new();
    let error = carry_out(&mut c, spec, dir, &mut checks).err().map(|e| format!("{e:#}"));
    let report = Report {
        name: if spec.name.is_empty() { "test".into() } else { spec.name.clone() },
        passed: error.is_none() && checks.iter().all(|c| c.passed),
        error,
        checks,
        screen: ScreenText::read(&c).map(|s| s.lines).unwrap_or_default(),
        emulated_ms: (c.hw.time - calc.hw.time) / (zti_core::MASTER_HZ / 1000),
    };
    (report, c)
}

fn carry_out(c: &mut Calc, spec: &Spec, dir: &Path, checks: &mut Vec<Check>) -> Result<()> {
    script::go_home(c, true).context("starting the test")?;
    for f in &spec.files {
        let path = dir.join(f);
        let data = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
        for sent in ops::send_file(c, &data, &SendOptions::default()).with_context(|| path.display().to_string())? {
            if let Some(e) = sent.error {
                bail!("sending {} from {}: {e}", sent.name, path.display());
            }
        }
    }
    for p in &spec.programs {
        let v = ops::build_program(&p.name, &p.source, false, false).with_context(|| format!("program {}", p.name))?;
        transfer::send_var(c, &v, &SendOptions::default()).with_context(|| format!("sending program {}", p.name))?;
    }
    for (i, s) in spec.steps.iter().enumerate() {
        step(c, s, spec.timeout_ms.min(MAX_STEP_MS), checks).with_context(|| format!("step {} ({s})", i + 1))?;
    }
    check(c, &spec.expect, "", checks)
}

fn step(c: &mut Calc, s: &Step, timeout_ms: u64, checks: &mut Vec<Check>) -> Result<()> {
    match s {
        Step::Run(cmd) => {
            script::run_command(c, &tokens::tokenize(cmd)?, true, timeout_ms)?;
        }
        Step::Program(name) => {
            let name = name.strip_prefix("prgm").unwrap_or(name);
            let bytes = zti_core::vars::parse_name(VarType::PROGRAM, name).context("not a program name")?;
            let cmd = script::program_command(c, &bytes).context("there is no such program")?;
            script::run_command(c, &cmd, true, timeout_ms)?;
        }
        Step::Keys(k) => {
            for k in ops::parse_keys(k)? {
                script::tap(c, k)?;
            }
        }
        Step::Type(t) => {
            for k in ops::parse_text(t)? {
                script::tap(c, k)?;
            }
        }
        Step::WaitMs(ms) => {
            c.run_ms((*ms).min(MAX_STEP_MS));
        }
        Step::SettleMs(ms) => {
            script::settle(c, (*ms).min(MAX_STEP_MS))?;
        }
        Step::Expect(e) => check(c, e, "mid-test: ", checks)?,
    }
    Ok(())
}

fn check(c: &Calc, e: &Expect, prefix: &str, out: &mut Vec<Check>) -> Result<()> {
    let mut add = |what: String, passed: bool, expected: String, actual: String| {
        out.push(Check { what: format!("{prefix}{what}"), passed, expected, actual })
    };
    let screen = ScreenText::read(c);
    let os_error = screen.as_ref().and_then(|s| s.os_error());
    let show = |e: Option<&str>| e.map_or("none".to_string(), |e| format!("ERR:{e}"));
    let want = e.error.as_deref().map(|s| s.trim_start_matches("ERR:"));
    add("TI-OS error".into(), os_error == want, show(want), show(os_error));

    for (name, want) in &e.vars {
        let have = match ops::lookup_var(c, name, None)? {
            Some(entry) => Some(vat::read(c, &entry).with_context(|| format!("reading {name}"))?),
            None => None,
        };
        let (passed, expected, actual) = compare_var(want, have.as_ref())?;
        add(format!("variable {name}"), passed, expected, actual);
    }
    if let Some(want) = &e.ans {
        let (passed, expected, actual) = compare_var(want, script::ans(c).as_ref())?;
        add("Ans".into(), passed, expected, actual);
    }
    if !e.screen_contains.is_empty() || !e.screen_lines.is_empty() {
        let screen = screen.as_ref().context("the screen cannot be read: no font found in this ROM")?;
        for want in &e.screen_contains {
            let found = screen.lines.iter().any(|l| l.contains(want.as_str()));
            add("screen contains".into(), found, format!("{want:?}"), format!("{:?}", screen.text()));
        }
        for (i, want) in e.screen_lines.iter().enumerate() {
            let Some(want) = want else { continue };
            let have = screen.lines.get(i).map_or("", |l| l.trim());
            add(format!("screen line {}", i + 1), have == want.trim(), format!("{want:?}"), format!("{have:?}"));
        }
    }
    if let Some(want) = e.idle {
        let have = script::is_waiting(c);
        let word = |idle| if idle { "waiting for input" } else { "running" };
        add("state".into(), have == want, word(want).into(), word(have).into());
    }
    for (at, want) in &e.memory {
        let addr = ops::parse_hex_u16(at)?;
        let want = ops::parse_hex_bytes(want)?;
        let have: Vec<u8> = (0..want.len()).map(|i| c.peek(addr.wrapping_add(i as u16))).collect();
        add(format!("memory at {addr:04X}"), have == want, ops::hex(&want), ops::hex(&have));
    }
    Ok(())
}

fn compare_var(want: &Value, have: Option<&VarEntry>) -> Result<(bool, String, String)> {
    const ABSENT: &str = "(does not exist)";
    let want = match want {
        Value::Null => return Ok((have.is_none(), ABSENT.into(), have.map_or(ABSENT.into(), |v| v.describe()))),
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        other => bail!("an expected value must be a string, a number or null, not {other}"),
    };
    let Some(v) = have else { return Ok((false, want, ABSENT.into())) };
    let actual = v.describe();
    Ok((values_equal(v.var_type, &want, &actual), want, actual))
}

/// Compare values, ignoring spacing and number formatting (`0.5` = `.5`) in numeric types.
fn values_equal(t: VarType, want: &str, have: &str) -> bool {
    if want == have {
        return true;
    }
    let numeric = matches!(
        t,
        VarType::REAL | VarType::COMPLEX | VarType::LIST | VarType::COMPLEX_LIST | VarType::MATRIX
    );
    numeric && normalize(want) == normalize(have)
}

fn normalize(s: &str) -> String {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    let is_sep = |c: char| matches!(c, '{' | '}' | '[' | ']' | ',');
    let mut out = String::new();
    for part in compact.split_inclusive(is_sep) {
        let (body, sep) = match part.chars().last().filter(|c| is_sep(*c)) {
            Some(c) => (&part[..part.len() - c.len_utf8()], Some(c)),
            None => (part, None),
        };
        match float::parse(body) {
            Some(f) => out.push_str(&float::format(&f)),
            None => out.push_str(body),
        }
        out.extend(sep);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_specs() {
        let s = parse(
            r#"{"name":"t","steps":[{"run":"1+1"},{"keys":"enter"},{"wait_ms":5},{"expect":{"ans":2}}],
                "expect":{"vars":{"A":"42","B":null},"screen_lines":[null,"HI"]}}"#,
        )
        .unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].steps.len(), 4);
        assert_eq!(s[0].timeout_ms, 10_000);
        assert!(parse(r#"{"steps":[{"bogus":1}]}"#).is_err());
        assert!(parse(r#"{"steps":[],"expects":{}}"#).is_err(), "typos are reported");
        assert!(parse("[]").is_err());
    }

    #[test]
    fn numeric_comparison() {
        assert!(values_equal(VarType::REAL, "0.5", ".5"));
        assert!(values_equal(VarType::REAL, "42.0", "42"));
        assert!(values_equal(VarType::LIST, "{1, 2.50, -3}", "{1,2.5,-3}"));
        assert!(values_equal(VarType::MATRIX, "[[1, 2][3,4]]", "[[1,2][3,4]]"));
        assert!(!values_equal(VarType::LIST, "{1,2}", "{1,2,3}"));
        assert!(!values_equal(VarType::REAL, "1", "2"));
        assert!(!values_equal(VarType::STRING, "A B", "AB"), "spacing matters in strings");
    }
}

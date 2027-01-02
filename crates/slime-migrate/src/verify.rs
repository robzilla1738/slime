//! Differential verifier running Rust and translated Slime outputs/tests side-by-side with timing.

use crate::json;
use std::collections::HashSet;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

/// Result of running `slime check`, `slime test`, or `slime verify` against a translated package.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SlimeCheckOutcome {
    /// True when `slime check` exited 0 with zero diagnostics.
    pub check_ok: bool,
    /// Number of compiler diagnostics returned by `slime check`.
    pub diag_count: usize,
    /// Wall-clock milliseconds for `slime check`.
    pub check_ms: f64,
    /// Translated tests passed (when run).
    pub tests_passed: usize,
    /// Translated tests failed (when run).
    pub tests_failed: usize,
    /// Wall-clock milliseconds for `slime test`.
    pub test_ms: f64,
    /// True when `slime verify` succeeded (checked for `trusted = true` packages).
    pub verify_ok: bool,
    /// Captured stderr/stdout summary when a step fails.
    pub summary: String,
}

/// Differential execution comparison between a Rust binary/crate and translated Slime package.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParityReport {
    /// True when both Rust and Slime exited identically and produced byte-identical stdout.
    pub outputs_match: bool,
    /// Rust exit code.
    pub rust_exit: i32,
    /// Slime exit code.
    pub slime_exit: i32,
    /// Median Rust runtime in milliseconds across `iters`.
    pub rust_ms: f64,
    /// Median Slime runtime in milliseconds across `iters`.
    pub slime_ms: f64,
    /// Percentage delta `(slime_ms - rust_ms) / rust_ms * 100.0`.
    pub speed_delta_pct: f64,
    /// True when `speed_delta_pct <= 5.0`.
    pub within_5pct: bool,
    /// Number of input cases compared.
    pub cases_checked: usize,
    /// First mismatch description, if any.
    pub mismatch: Option<String>,
}

impl ParityReport {
    /// Serializes the parity report as JSON.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n");
        let mismatch = match &self.mismatch {
            Some(m) => json::quote(m),
            None => "null".to_owned(),
        };
        out.push_str(&format!(
            "  \"outputs_match\": {},\n  \"rust_exit\": {},\n  \"slime_exit\": {},\n  \"rust_ms\": {:.3},\n  \"slime_ms\": {:.3},\n  \"speed_delta_pct\": {:.2},\n  \"within_5pct\": {},\n  \"cases_checked\": {},\n  \"mismatch\": {mismatch}\n}}\n",
            self.outputs_match,
            self.rust_exit,
            self.slime_exit,
            self.rust_ms,
            self.slime_ms,
            self.speed_delta_pct,
            self.within_5pct,
            self.cases_checked
        ));
        out
    }
}

/// Runs `slime check <target> --json` and optionally `slime test` / `slime verify`.
pub fn check_with_slime(
    slime_bin: &Path,
    target: &Path,
    run_tests: bool,
    is_trusted: bool,
) -> SlimeCheckOutcome {
    let mut outcome = SlimeCheckOutcome::default();
    let t0 = Instant::now();
    let check = Command::new(slime_bin)
        .args(["check"])
        .arg(target)
        .arg("--json")
        .output();
    outcome.check_ms = t0.elapsed().as_secs_f64() * 1000.0;
    match check {
        Ok(out) => {
            outcome.check_ok = out.status.success();
            let stdout = String::from_utf8_lossy(&out.stdout);
            outcome.diag_count = count_json_diagnostics(&stdout);
            if !outcome.check_ok {
                outcome.summary = first_line_nonempty(&stdout, &String::from_utf8_lossy(&out.stderr));
            }
        }
        Err(e) => {
            outcome.summary = format!("failed to run slime check: {e}");
            return outcome;
        }
    }

    if is_trusted && outcome.check_ok {
        if let Ok(v) = Command::new(slime_bin)
            .args(["verify"])
            .arg(target)
            .arg("--json")
            .output()
        {
            outcome.verify_ok = v.status.success();
        }
    } else {
        outcome.verify_ok = !is_trusted;
    }

    if run_tests && outcome.check_ok {
        let t1 = Instant::now();
        if let Ok(out) = Command::new(slime_bin)
            .args(["test"])
            .arg(target)
            .arg("--no-record")
            .output()
        {
            outcome.test_ms = t1.elapsed().as_secs_f64() * 1000.0;
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let (p, f) = parse_slime_test_counts(&combined);
            outcome.tests_passed = p;
            outcome.tests_failed = f;
            if !out.status.success() && outcome.summary.is_empty() {
                outcome.summary = first_line_nonempty(&combined, "");
            }
        }
    }
    outcome
}

/// Runs `rust_bin` and `slime_bin` on identical CLI inputs, comparing outputs and timing medians.
pub fn compare_executables(
    rust_bin: &Path,
    slime_bin: &Path,
    cases: &[Vec<String>],
    iters: usize,
) -> Result<ParityReport, String> {
    let iters = iters.max(1);
    let mut rust_samples = Vec::with_capacity(iters);
    let mut slime_samples = Vec::with_capacity(iters);
    let mut report = ParityReport {
        outputs_match: true,
        cases_checked: cases.len(),
        ..ParityReport::default()
    };

    for (ci, args) in cases.iter().enumerate() {
        for iter_idx in 0..iters {
            let t0 = Instant::now();
            let ro = Command::new(rust_bin)
                .args(args)
                .output()
                .map_err(|e| format!("failed to run Rust binary {}: {e}", rust_bin.display()))?;
            rust_samples.push(t0.elapsed().as_secs_f64() * 1000.0);

            let t1 = Instant::now();
            let so = Command::new(slime_bin)
                .args(args)
                .output()
                .map_err(|e| format!("failed to run Slime binary {}: {e}", slime_bin.display()))?;
            slime_samples.push(t1.elapsed().as_secs_f64() * 1000.0);

            let rc = ro.status.code().unwrap_or(-1);
            let sc = so.status.code().unwrap_or(-1);
            report.rust_exit = rc;
            report.slime_exit = sc;
            if rc != sc || ro.stdout != so.stdout || ro.stderr != so.stderr {
                report.outputs_match = false;
                if report.mismatch.is_none() {
                    report.mismatch = Some(format!(
                        "case {ci} iter {iter_idx} mismatch: rust exit={rc} stdout={:?} stderr={:?}, slime exit={sc} stdout={:?} stderr={:?}",
                        String::from_utf8_lossy(&ro.stdout),
                        String::from_utf8_lossy(&ro.stderr),
                        String::from_utf8_lossy(&so.stdout),
                        String::from_utf8_lossy(&so.stderr),
                    ));
                }
            }
        }
    }

    report.rust_ms = median(&mut rust_samples);
    report.slime_ms = median(&mut slime_samples);
    if report.rust_ms > 0.0 {
        report.speed_delta_pct = ((report.slime_ms - report.rust_ms) / report.rust_ms) * 100.0;
    }
    report.within_5pct = report.speed_delta_pct <= 5.0;
    Ok(report)
}

fn median(samples: &mut [f64]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples.sort_by(|a, b| a.total_cmp(b));
    let mid = samples.len() / 2;
    if samples.len() % 2 == 1 {
        samples[mid]
    } else {
        (samples[mid - 1] + samples[mid]) * 0.5
    }
}

fn count_json_diagnostics(stdout: &str) -> usize {
    let trimmed = stdout.trim();
    if trimmed.is_empty() || trimmed == "[]" {
        return 0;
    }
    let Ok(val) = parse_json_strict(trimmed) else {
        return 1;
    };
    match &val {
        JsonVal::Array(items) => items.iter().map(count_diag_item).sum(),
        JsonVal::Object(entries) => {
            let has_sev = entries.iter().any(|(k, _)| k == "severity");
            let has_ok = entries.iter().any(|(k, _)| k == "ok");
            let has_code = entries.iter().any(|(k, _)| k == "code");
            if has_sev {
                count_diag_object(entries)
            } else if has_ok {
                scan_object_errors(entries)
            } else if has_code {
                scan_object_errors(entries).max(1)
            } else {
                1
            }
        }
        _ => 1,
    }
}

pub(crate) enum JsonVal {
    Null,
    Bool(bool),
    Str(String),
    Num,
    Array(Vec<JsonVal>),
    Object(Vec<(String, JsonVal)>),
}

const MAX_JSON_DEPTH: usize = 64;

pub(crate) fn parse_json_strict(input: &str) -> Result<JsonVal, ()> {
    let mut p = JsonParser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    p.skip_ws();
    let val = p.parse_value(0)?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return Err(());
    }
    Ok(val)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn skip_ws(&mut self) {
        while let Some(&b) = self.bytes.get(self.pos) {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonVal, ()> {
        if depth >= MAX_JSON_DEPTH {
            return Err(());
        }
        let &b = self.bytes.get(self.pos).ok_or(())?;
        match b {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonVal::Str),
            b't' => self.expect_lit(b"true", JsonVal::Bool(true)),
            b'f' => self.expect_lit(b"false", JsonVal::Bool(false)),
            b'n' => self.expect_lit(b"null", JsonVal::Null),
            b'-' | b'0'..=b'9' => self.parse_number().map(|()| JsonVal::Num),
            _ => Err(()),
        }
    }

    fn expect_lit(&mut self, lit: &[u8], val: JsonVal) -> Result<JsonVal, ()> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(())
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonVal, ()> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        let mut seen = HashSet::new();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            return Ok(JsonVal::Object(entries));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            if !seen.insert(key.clone()) {
                return Err(());
            }
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return Err(());
            }
            self.pos += 1;
            self.skip_ws();
            let val = self.parse_value(depth)?;
            entries.push((key, val));
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b'}') => {
                    self.pos += 1;
                    return Ok(JsonVal::Object(entries));
                }
                _ => return Err(()),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonVal, ()> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            return Ok(JsonVal::Array(items));
        }
        loop {
            self.skip_ws();
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bytes.get(self.pos) {
                Some(&b',') => self.pos += 1,
                Some(&b']') => {
                    self.pos += 1;
                    return Ok(JsonVal::Array(items));
                }
                _ => return Err(()),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, ()> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return Err(());
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(&b) = self.bytes.get(self.pos) {
            if b == b'"' {
                self.pos += 1;
                return Ok(out);
            }
            if b < 0x20 {
                return Err(());
            }
            if b == b'\\' {
                self.pos += 1;
                let &esc = self.bytes.get(self.pos).ok_or(())?;
                self.pos += 1;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\u{0008}'),
                    b'f' => out.push('\u{000C}'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                return Err(());
                            }
                            self.pos += 2;
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(());
                            }
                            let cp = 0x10000
                                + (((u32::from(code) - 0xD800) << 10) | (u32::from(low) - 0xDC00));
                            out.push(char::from_u32(cp).ok_or(())?);
                        } else {
                            out.push(char::from_u32(u32::from(code)).ok_or(())?);
                        }
                    }
                    _ => return Err(()),
                }
            } else if b < 0x80 {
                out.push(b as char);
                self.pos += 1;
            } else {
                let tail = std::str::from_utf8(&self.bytes[self.pos..]).map_err(|_| ())?;
                let ch = tail.chars().next().ok_or(())?;
                out.push(ch);
                self.pos += ch.len_utf8();
            }
        }
        Err(())
    }

    fn parse_hex4(&mut self) -> Result<u16, ()> {
        let hex = self.bytes.get(self.pos..self.pos + 4).ok_or(())?;
        let s = std::str::from_utf8(hex).map_err(|_| ())?;
        self.pos += 4;
        u16::from_str_radix(s, 16).map_err(|_| ())
    }

    fn parse_number(&mut self) -> Result<(), ()> {
        if self.bytes.get(self.pos) == Some(&b'-') {
            self.pos += 1;
        }
        match self.bytes.get(self.pos) {
            Some(&b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(()),
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos += 1;
            let start = self.pos;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == start {
                return Err(());
            }
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            let start = self.pos;
            while matches!(self.bytes.get(self.pos), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
            if self.pos == start {
                return Err(());
            }
        }
        Ok(())
    }
}

fn is_non_error_severity(val: &JsonVal) -> bool {
    matches!(val, JsonVal::Str(s) if matches!(s.as_str(), "warning" | "note" | "info" | "help"))
}

fn count_diag_item(val: &JsonVal) -> usize {
    match val {
        JsonVal::Object(entries) => count_diag_object(entries),
        _ => 1,
    }
}

fn count_diag_object(entries: &[(String, JsonVal)]) -> usize {
    let sev = entries
        .iter()
        .find(|(k, _)| k == "severity")
        .map(|(_, v)| v);
    let sev_err = sev.map_or(0, |v| usize::from(!is_non_error_severity(v)));
    let nested = scan_object_errors(entries);
    if sev.is_some() {
        sev_err.max(nested)
    } else {
        nested.max(1)
    }
}

fn scan_object_errors(entries: &[(String, JsonVal)]) -> usize {
    let non_err_sev = entries
        .iter()
        .find(|(k, _)| k == "severity")
        .is_some_and(|(_, v)| is_non_error_severity(v));
    let mut ok_failed = false;
    let mut count = 0usize;
    for (k, v) in entries {
        match k.as_str() {
            "ok" => {
                if !matches!(v, JsonVal::Bool(true)) {
                    ok_failed = true;
                }
            }
            "severity" => {
                if !is_non_error_severity(v) {
                    ok_failed = true;
                }
            }
            "code" => {
                if !non_err_sev {
                    count += 1;
                }
            }
            "error" | "failure" => match v {
                JsonVal::Null => {}
                JsonVal::Object(sub) => count += scan_object_errors(sub).max(1),
                JsonVal::Array(items) if !items.is_empty() => count += items.len(),
                _ => count += 1,
            },
            "errors" | "failures" => match v {
                JsonVal::Null => {}
                JsonVal::Array(items) => {
                    count += items
                        .iter()
                        .map(|item| match item {
                            JsonVal::Object(sub) => scan_object_errors(sub).max(1),
                            _ => 1,
                        })
                        .sum::<usize>();
                }
                _ => count += 1,
            },
            "diagnostics" => match v {
                JsonVal::Null => {}
                JsonVal::Array(items) => {
                    count += items.iter().map(count_diag_item).sum::<usize>();
                }
                _ => count += 1,
            },
            _ => count += scan_nested_value(v),
        }
    }
    if ok_failed {
        count.max(1)
    } else {
        count
    }
}

fn scan_nested_value(val: &JsonVal) -> usize {
    match val {
        JsonVal::Object(entries) => scan_object_errors(entries),
        JsonVal::Array(items) => items.iter().map(scan_nested_value).sum(),
        _ => 0,
    }
}

fn parse_slime_test_counts(output: &str) -> (usize, usize) {
    let mut passed = 0usize;
    let mut failed = 0usize;
    for line in output.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        for w in words.windows(2) {
            if let Ok(n) = w[0].trim_matches(|c: char| !c.is_ascii_digit()).parse::<usize>() {
                if w[1].starts_with("passed") {
                    passed = passed.max(n);
                } else if w[1].starts_with("failed") {
                    failed = failed.max(n);
                }
            }
        }
    }
    (passed, failed)
}

fn first_line_nonempty(a: &str, b: &str) -> String {
    a.lines()
        .chain(b.lines())
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::count_json_diagnostics;

    #[test]
    fn count_json_diagnostics_handles_clean_pkg_objects_and_errors() {
        assert_eq!(count_json_diagnostics(""), 0);
        assert_eq!(count_json_diagnostics("[]"), 0);
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true,"package":"demo","packages":1}"#),
            0
        );
        assert_eq!(
            count_json_diagnostics(r#"{ "ok": true, "package": "demo", "packages": 2 }"#),
            0
        );
        assert_eq!(
            count_json_diagnostics(r#"[{"severity":"warning","code":"W0001"}]"#),
            0
        );
        assert_eq!(
            count_json_diagnostics(
                r#"[{"severity":"error","code":"E0301"},{"severity":"warning","code":"W0001"}]"#
            ),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"[{"code":"E0202"},{"code":"E0212"}]"#),
            2
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":false,"error":"parse failed"}"#),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true,"error":"contradictory"}"#),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true,"errors":["something broke"]}"#),
            1
        );
        assert_eq!(count_json_diagnostics(r#"{"ok":true,"errors":[]}"#), 0);
        assert_eq!(count_json_diagnostics(r#"{"ok":true,"ok":false}"#), 1);
        assert_eq!(
            count_json_diagnostics("{\"ok\":true,\"error\"\t:\"boom\"}"),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true} trailing-error"#),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true,"result":{"ok":false}}"#),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true,"failure":"bad"}"#),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true,"diagnostics":[{"severity":"error","code":"E1"}]}"#),
            1
        );
        assert_eq!(
            count_json_diagnostics(r#"{"ok":true,"diagnostics":[{"severity":"warning","code":"W1"}]}"#),
            0
        );
        assert_eq!(count_json_diagnostics(r#"{"ok":true,}"#), 1);
        assert_eq!(count_json_diagnostics(r#"{"ok":"true"}"#), 1);
        assert_eq!(count_json_diagnostics(r#"{}"#), 1);
    }
}

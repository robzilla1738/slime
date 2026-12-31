//! Snapshot-backed notebook stored as a normal, runnable `.slime` file (`Y08`).
//!
//! Cells are marked with `// @cell id=<name> [title="..."] [view=auto|value|table|plot]`
//! and `// @end-cell` comments so `slime check`, `slime run`, and `slime fmt` treat
//! every notebook as an ordinary Slime source file. Snapshots live in a deterministic
//! sidecar state file (`<notebook>.nbstate`), enabling instant step-back, selective
//! dependency-only re-execution, tables, SVG/ASCII plots, and bit-identical replay.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use slime_lsp::json::{parse_json, JsonValue};

use crate::cap_providers::RunIoConfig;
use crate::commands::json_escape;
use crate::scripting::digest_str;
use crate::scripting::session::{
    collect_identifiers, delimiter_balance, is_top_level_item, parse_item_name,
    parse_let_binding, CellBinding, CellEvalOutput, ReplSession, TypedVal,
};

/// Requested display view for a notebook cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CellView {
    #[default]
    Auto,
    Value,
    Table,
    Plot,
}

impl CellView {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "auto" => Ok(Self::Auto),
            "value" => Ok(Self::Value),
            "table" => Ok(Self::Table),
            "plot" => Ok(Self::Plot),
            other => Err(format!("unknown notebook cell view `{other}` (expected auto|value|table|plot)")),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Value => "value",
            Self::Table => "table",
            Self::Plot => "plot",
        }
    }
}

/// One parsed cell inside a `.slime` notebook file.
#[derive(Clone, Debug)]
pub(crate) struct NotebookCell {
    pub id: String,
    pub title: Option<String>,
    pub view: CellView,
    pub body: String,
    pub defines: Vec<String>,
    pub deps: Vec<String>,
    pub start_line: usize,
    pub end_line: usize,
}

/// Persisted snapshot record for one executed cell.
#[derive(Clone, Debug)]
pub(crate) struct CellSnapshot {
    pub id: String,
    pub code_hash: String,
    pub input_hash: String,
    pub ty_src: String,
    pub bound_name: Option<String>,
    pub bindings: Vec<CellBinding>,
    pub items: Vec<String>,
    pub value: TypedVal,
    pub value_text: String,
    pub stdout: String,
    pub digest: String,
    pub elapsed_ms: f64,
    pub view: CellView,
    pub table_text: Option<String>,
    pub plot_ascii: Option<String>,
    pub plot_svg: Option<String>,
    pub rerun: bool,
}

impl CellSnapshot {
    fn to_json(&self) -> String {
        let bname = self
            .bound_name
            .as_deref()
            .map(|s| format!("\"{}\"", json_escape(s)))
            .unwrap_or_else(|| "null".to_owned());
        let opt_s = |o: Option<&str>| {
            o.map(|s| format!("\"{}\"", json_escape(s)))
                .unwrap_or_else(|| "null".to_owned())
        };
        let bindings_json: Vec<String> = self.bindings.iter().map(CellBinding::to_json).collect();
        let items_json: Vec<String> = self
            .items
            .iter()
            .map(|s| format!("\"{}\"", json_escape(s)))
            .collect();
        format!(
            "{{\"id\":\"{}\",\"code_hash\":\"{}\",\"input_hash\":\"{}\",\"ty\":\"{}\",\"bound_name\":{bname},\"bindings\":[{}],\"items\":[{}],\"value\":{},\"value_text\":\"{}\",\"stdout\":\"{}\",\"digest\":\"{}\",\"elapsed_ms\":{:.3},\"view\":\"{}\",\"table_text\":{},\"plot_ascii\":{},\"plot_svg\":{},\"rerun\":{}}}",
            json_escape(&self.id),
            json_escape(&self.code_hash),
            json_escape(&self.input_hash),
            json_escape(&self.ty_src),
            bindings_json.join(","),
            items_json.join(","),
            self.value.to_canonical_json(),
            json_escape(&self.value_text),
            json_escape(&self.stdout),
            json_escape(&self.digest),
            self.elapsed_ms,
            self.view.as_str(),
            opt_s(self.table_text.as_deref()),
            opt_s(self.plot_ascii.as_deref()),
            opt_s(self.plot_svg.as_deref()),
            self.rerun
        )
    }

    fn from_json(jv: &JsonValue) -> Result<Self, String> {
        let str_req = |k: &str| {
            jv.get(k)
                .and_then(JsonValue::as_str)
                .map(str::to_owned)
                .ok_or_else(|| format!("notebook snapshot missing `{k}`"))
        };
        let value = TypedVal::from_json(
            jv.get("value")
                .ok_or_else(|| "notebook snapshot missing `value`".to_owned())?,
        )?;
        let elapsed_ms = jv
            .get("elapsed_ms")
            .and_then(|v| match v {
                JsonValue::Number(n) if n.is_finite() => Some(*n),
                _ => None,
            })
            .unwrap_or(0.0);
        let bindings = jv
            .get("bindings")
            .and_then(JsonValue::as_array)
            .map(|arr| arr.iter().map(CellBinding::from_json).collect::<Result<Vec<_>, _>>())
            .transpose()?
            .unwrap_or_default();
        let items = jv
            .get("items")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        Ok(Self {
            id: str_req("id")?,
            code_hash: str_req("code_hash")?,
            input_hash: str_req("input_hash")?,
            ty_src: str_req("ty")?,
            bound_name: jv.get("bound_name").and_then(JsonValue::as_str).map(str::to_owned),
            bindings,
            items,
            value,
            value_text: str_req("value_text")?,
            stdout: str_req("stdout")?,
            digest: str_req("digest")?,
            elapsed_ms,
            view: CellView::parse(&str_req("view").unwrap_or_else(|_| "auto".to_owned()))?,
            table_text: jv.get("table_text").and_then(JsonValue::as_str).map(str::to_owned),
            plot_ascii: jv.get("plot_ascii").and_then(JsonValue::as_str).map(str::to_owned),
            plot_svg: jv.get("plot_svg").and_then(JsonValue::as_str).map(str::to_owned),
            rerun: matches!(jv.get("rerun"), Some(JsonValue::Bool(true))),
        })
    }
}

/// One historical notebook snapshot paired with its file-level preamble hash.
#[derive(Clone, Debug)]
pub(crate) struct HistoryEntry {
    pub preamble_hash: String,
    pub cells: Vec<CellSnapshot>,
}

/// Complete persisted notebook state including step-back history snapshots.
#[derive(Clone, Debug, Default)]
pub(crate) struct NotebookState {
    pub preamble_hash: String,
    pub cells: Vec<CellSnapshot>,
    pub notebook_digest: String,
    pub history: Vec<HistoryEntry>,
}

impl NotebookState {
    pub(crate) fn state_path_for(nb_path: &Path) -> PathBuf {
        let mut name = nb_path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_else(|| "notebook.slime".into());
        name.push(".nbstate");
        nb_path.with_file_name(name)
    }

    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path)
            .map_err(|e| format!("failed to read notebook state `{}`: {e}", path.display()))?;
        let jv = parse_json(&raw).map_err(|e| format!("invalid notebook state JSON: {e:?}"))?;
        let cells = decode_cell_list(jv.get("cells"))?;
        let preamble_hash = jv
            .get("preamble_hash")
            .and_then(JsonValue::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| digest_str(""));
        let digest = jv
            .get("notebook_digest")
            .and_then(JsonValue::as_str)
            .unwrap_or("")
            .to_owned();
        let history = jv
            .get("history")
            .and_then(JsonValue::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|item| match item {
                        JsonValue::Array(_) => Ok(HistoryEntry {
                            preamble_hash: preamble_hash.clone(),
                            cells: decode_cell_list(Some(item))?,
                        }),
                        _ => Ok(HistoryEntry {
                            preamble_hash: item
                                .get("preamble_hash")
                                .and_then(JsonValue::as_str)
                                .map(str::to_owned)
                                .unwrap_or_else(|| preamble_hash.clone()),
                            cells: decode_cell_list(item.get("cells"))?,
                        }),
                    })
                    .collect::<Result<Vec<_>, String>>()
            })
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            preamble_hash,
            cells,
            notebook_digest: digest,
            history,
        })
    }

    pub(crate) fn save(&self, path: &Path) -> Result<(), String> {
        fs::write(path, self.to_json())
            .map_err(|e| format!("failed to write notebook state `{}`: {e}", path.display()))
    }

    pub(crate) fn to_json(&self) -> String {
        let cells: Vec<String> = self.cells.iter().map(CellSnapshot::to_json).collect();
        let hist: Vec<String> = self
            .history
            .iter()
            .map(|h| {
                let items: Vec<String> = h.cells.iter().map(CellSnapshot::to_json).collect();
                format!(
                    "{{\"preamble_hash\":\"{}\",\"cells\":[{}]}}",
                    json_escape(&h.preamble_hash),
                    items.join(",")
                )
            })
            .collect();
        format!(
            "{{\"schema_version\":1,\"preamble_hash\":\"{}\",\"notebook_digest\":\"{}\",\"cells\":[{}],\"history\":[{}]}}",
            json_escape(&self.preamble_hash),
            json_escape(&self.notebook_digest),
            cells.join(","),
            hist.join(",")
        )
    }
}

fn decode_cell_list(jv: Option<&JsonValue>) -> Result<Vec<CellSnapshot>, String> {
    let arr = jv
        .and_then(JsonValue::as_array)
        .ok_or_else(|| "notebook state missing cell list".to_owned())?;
    arr.iter().map(CellSnapshot::from_json).collect()
}

fn parse_cell_header(header: &str, line_no: usize) -> Result<(String, Option<String>, CellView), String> {
    let mut id = None;
    let mut title = None;
    let mut view = CellView::Auto;
    let mut rest = header.trim();
    while !rest.is_empty() {
        let Some((key, after_eq)) = rest.split_once('=') else {
            return Err(format!("line {line_no}: malformed @cell attribute `{rest}`"));
        };
        let key = key.trim();
        let after_eq = after_eq.trim_start();
        let (val, next) = if let Some(quoted) = after_eq.strip_prefix('"') {
            let end = quoted
                .find('"')
                .ok_or_else(|| format!("line {line_no}: unclosed quote in @cell header"))?;
            (&quoted[..end], quoted[end + 1..].trim_start())
        } else {
            let end = after_eq.find(char::is_whitespace).unwrap_or(after_eq.len());
            (&after_eq[..end], after_eq[end..].trim_start())
        };
        match key {
            "id" => id = Some(val.to_owned()),
            "title" => title = Some(val.to_owned()),
            "view" => view = CellView::parse(val)?,
            other => return Err(format!("line {line_no}: unknown @cell attribute `{other}`")),
        }
        rest = next;
    }
    let id = id.ok_or_else(|| format!("line {line_no}: @cell header requires `id=<name>`"))?;
    if id.is_empty() {
        return Err(format!("line {line_no}: @cell id cannot be empty"));
    }
    Ok((id, title, view))
}

fn collect_cell_defines(body: &str) -> Vec<String> {
    let mut defs = Vec::new();
    for stmt in split_top_level_statements(body) {
        let t = stmt.trim();
        let name = parse_let_binding(t)
            .map(|(n, _)| n)
            .or_else(|| parse_item_name(t));
        if let Some(n) = name {
            if !defs.contains(&n) {
                defs.push(n);
            }
        }
    }
    defs
}

fn is_main_fn_header(trimmed: &str) -> bool {
    let rest = trimmed.strip_prefix("pub ").map_or(trimmed, str::trim_start);
    let Some(after_fn) = rest.strip_prefix("fn ") else {
        return false;
    };
    let after_fn = after_fn.trim_start();
    after_fn
        .strip_prefix("main")
        .is_some_and(|tail| tail.starts_with('(') || tail.starts_with(char::is_whitespace))
}

struct PendingCell {
    id: String,
    title: Option<String>,
    view: CellView,
    start_line: usize,
    lines: Vec<String>,
}

/// Parses file-level items outside `fn main()` together with `// @cell ...` / `// @end-cell` blocks.
pub(crate) fn parse_notebook_with_items(source: &str) -> Result<(Vec<String>, Vec<NotebookCell>), String> {
    let mut preamble_items = Vec::new();
    let mut cells = Vec::new();
    let mut cur: Option<PendingCell> = None;
    let mut seen_ids = BTreeSet::new();
    let mut outside_depth = 0i32;
    let mut active_item: Option<Vec<String>> = None;

    for (idx, line) in source.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = line.trim();
        if let Some(header) = trimmed.strip_prefix("// @cell ") {
            if cur.is_some() {
                return Err(format!("line {line_no}: nested `// @cell` without `// @end-cell`"));
            }
            let (id, title, view) = parse_cell_header(header, line_no)?;
            if !seen_ids.insert(id.clone()) {
                return Err(format!("line {line_no}: duplicate notebook cell id `{id}`"));
            }
            cur = Some(PendingCell {
                id,
                title,
                view,
                start_line: line_no,
                lines: Vec::new(),
            });
            continue;
        }
        if trimmed == "// @end-cell" {
            let pending = cur
                .take()
                .ok_or_else(|| format!("line {line_no}: `// @end-cell` without matching `// @cell`"))?;
            let body = pending.lines.join("\n");
            let defines = collect_cell_defines(&body);
            cells.push(NotebookCell {
                id: pending.id,
                title: pending.title,
                view: pending.view,
                body,
                defines,
                deps: Vec::new(),
                start_line: pending.start_line,
                end_line: line_no,
            });
            continue;
        }
        if let Some(ref mut pending) = cur {
            pending.lines.push(line.to_owned());
            continue;
        }
        let depth_before = outside_depth;
        if let Some(ref mut item_lines) = active_item {
            item_lines.push(line.to_owned());
        } else if depth_before == 0
            && !trimmed.is_empty()
            && !trimmed.starts_with("//")
            && !is_main_fn_header(trimmed)
            && is_top_level_item(trimmed)
        {
            active_item = Some(vec![line.to_owned()]);
        }
        outside_depth += delimiter_balance(line);
        if outside_depth <= 0 {
            outside_depth = 0;
            if let Some(item_lines) = active_item.take() {
                preamble_items.push(item_lines.join("\n"));
            }
        }
    }
    if let Some(pending) = cur {
        return Err(format!(
            "line {}: unclosed notebook cell `{}`",
            pending.start_line, pending.id
        ));
    }
    if cells.is_empty() {
        return Err("notebook contains no `// @cell id=...` / `// @end-cell` blocks".into());
    }

    // Build dataflow dependency edges strictly from prior cell definitions.
    let mut provider: BTreeMap<String, String> = BTreeMap::new();
    for cell in &mut cells {
        let used = collect_identifiers(&cell.body);
        let mut deps = BTreeSet::new();
        for ident in &used {
            if let Some(owner) = provider.get(ident) {
                if owner != &cell.id {
                    deps.insert(owner.clone());
                }
            }
        }
        cell.deps = deps.into_iter().collect();
        for d in &cell.defines {
            provider.insert(d.clone(), cell.id.clone());
        }
    }
    Ok((preamble_items, cells))
}

/// Parses `// @cell ...` / `// @end-cell` regions from a normal `.slime` file and computes DAG deps.
pub(crate) fn parse_notebook(source: &str) -> Result<Vec<NotebookCell>, String> {
    parse_notebook_with_items(source).map(|(_, cells)| cells)
}

/// Computes updated notebook source in memory with one cell replaced, rejecting embedded markers.
pub(crate) fn render_updated_cell(path: &Path, cell_id: &str, new_code: &str) -> Result<String, String> {
    for line in new_code.lines() {
        let t = line.trim();
        if t.starts_with("// @cell ") || t == "// @cell" || t == "// @end-cell" {
            return Err("cell code must not contain `// @cell` or `// @end-cell` markers".into());
        }
    }
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read notebook `{}`: {e}", path.display()))?;
    let cells = parse_notebook(&raw)?;
    let target = cells
        .iter()
        .find(|c| c.id == cell_id)
        .ok_or_else(|| format!("cell `{cell_id}` not found in `{}`", path.display()))?;
    let lines: Vec<&str> = raw.lines().collect();
    let indent: String = lines
        .get(target.start_line.saturating_sub(1))
        .map(|l| l.chars().take_while(|c| c.is_whitespace()).collect())
        .unwrap_or_default();
    let mut out = String::new();
    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        if line_no == target.start_line {
            out.push_str(line);
            out.push('\n');
            for body_line in new_code.lines() {
                if !body_line.is_empty() {
                    out.push_str(&indent);
                }
                out.push_str(body_line);
                out.push('\n');
            }
        } else if line_no > target.start_line && line_no < target.end_line {
            continue;
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    Ok(out)
}

/// Executes a notebook file selectively, reusing unchanged snapshots and re-running dependents.
pub(crate) fn run_notebook(
    path: &Path,
    previous: Option<&NotebookState>,
    io_cfg: RunIoConfig,
    declared_caps: BTreeSet<String>,
    force_all: bool,
) -> Result<(Vec<NotebookCell>, NotebookState), String> {
    let raw = fs::read_to_string(path)
        .map_err(|e| format!("failed to read notebook `{}`: {e}", path.display()))?;
    run_notebook_source(&raw, previous, io_cfg, declared_caps, force_all)
}

/// Executes notebook source text selectively without mutating disk state on failure.
pub(crate) fn run_notebook_source(
    raw: &str,
    previous: Option<&NotebookState>,
    io_cfg: RunIoConfig,
    declared_caps: BTreeSet<String>,
    force_all: bool,
) -> Result<(Vec<NotebookCell>, NotebookState), String> {
    let (preamble_items, cells) = parse_notebook_with_items(raw)?;
    let preamble_hash = digest_str(&preamble_items.join("\n\n"));
    let prev_map: BTreeMap<&str, &CellSnapshot> = previous
        .map(|s| s.cells.iter().map(|c| (c.id.as_str(), c)).collect())
        .unwrap_or_default();

    let mut session = ReplSession::new(io_cfg, declared_caps);
    session.items = preamble_items;
    let mut out_cells: Vec<CellSnapshot> = Vec::with_capacity(cells.len());
    let mut digests_by_id: BTreeMap<String, String> = BTreeMap::new();
    let mut overall_hash_input = format!("preamble:{preamble_hash}\n");

    for cell in &cells {
        let code_hash = digest_str(&cell.body);
        let mut dep_parts = vec![format!("@preamble:{preamble_hash}")];
        for d in &cell.deps {
            let dig = digests_by_id.get(d).map(String::as_str).unwrap_or("");
            dep_parts.push(format!("{d}:{dig}"));
        }
        let input_hash = digest_str(&dep_parts.join("|"));

        let can_reuse = !force_all
            && prev_map.get(cell.id.as_str()).is_some_and(|snap| {
                snap.code_hash == code_hash && snap.input_hash == input_hash
            });
        let snap = if can_reuse {
            let prev = prev_map[cell.id.as_str()];
            for item in &prev.items {
                session.items.push(item.clone());
            }
            for b in &prev.bindings {
                upsert_binding(&mut session.bindings, b.clone());
            }
            if prev.bindings.is_empty() {
                if let Some(ref bname) = prev.bound_name {
                    upsert_binding(
                        &mut session.bindings,
                        CellBinding {
                            name: bname.clone(),
                            ty_src: prev.ty_src.clone(),
                            value: prev.value.clone(),
                            digest: prev.digest.clone(),
                        },
                    );
                }
            }
            CellSnapshot {
                rerun: false,
                ..prev.clone()
            }
        } else {
            let (res, produced_bindings, produced_items) = eval_notebook_cell(&mut session, &cell.body)
                .map_err(|e| format!("cell `{}` failed:\n{e}", cell.id))?;
            let (table_text, plot_ascii, plot_svg) = render_cell_views(cell.view, &res.value);
            CellSnapshot {
                id: cell.id.clone(),
                code_hash,
                input_hash,
                ty_src: res.ty_src,
                bound_name: res.bound_name,
                bindings: produced_bindings,
                items: produced_items,
                value: res.value,
                value_text: res.value_text,
                stdout: res.stdout,
                digest: res.digest,
                elapsed_ms: res.elapsed_ms,
                view: cell.view,
                table_text,
                plot_ascii,
                plot_svg,
                rerun: true,
            }
        };
        digests_by_id.insert(cell.id.clone(), snap.digest.clone());
        let _ = writeln!(overall_hash_input, "{}:{}", snap.id, snap.digest);
        out_cells.push(snap);
    }

    let notebook_digest = digest_str(&overall_hash_input);
    let mut history = previous.map(|p| p.history.clone()).unwrap_or_default();
    if let Some(prev) = previous {
        if prev.notebook_digest != notebook_digest {
            history.push(HistoryEntry {
                preamble_hash: prev.preamble_hash.clone(),
                cells: prev.cells.clone(),
            });
            if history.len() > 64 {
                history.remove(0);
            }
        }
    }
    let state = NotebookState {
        preamble_hash,
        cells: out_cells,
        notebook_digest,
        history,
    };
    Ok((cells, state))
}

fn upsert_binding(bindings: &mut Vec<CellBinding>, incoming: CellBinding) {
    if let Some(existing) = bindings.iter_mut().find(|b| b.name == incoming.name) {
        *existing = incoming;
    } else {
        bindings.push(incoming);
    }
}

/// Evaluates a multi-line notebook cell statement-by-statement, returning every binding and
/// top-level item produced so snapshot reuse restores the full cell environment.
fn eval_notebook_cell(
    session: &mut ReplSession,
    body: &str,
) -> Result<(CellEvalOutput, Vec<CellBinding>, Vec<String>), String> {
    let trimmed = body.trim();
    let saved_items = session.items.clone();
    let saved_items_len = session.items.len();
    let saved_bindings = session.bindings.clone();
    let saved_history_len = session.history.len();
    let stmts = if trimmed.is_empty() {
        Vec::new()
    } else {
        split_top_level_statements(trimmed)
    };
    if stmts.len() <= 1 {
        let out = session.eval(trimmed)?;
        let produced_bindings: Vec<CellBinding> = out
            .bound_name
            .as_deref()
            .and_then(|name| session.bindings.iter().find(|b| b.name == name).cloned())
            .into_iter()
            .collect();
        let produced_items = session.items[saved_items_len..].to_vec();
        return Ok((out, produced_bindings, produced_items));
    }

    let mut combined_stdout = String::new();
    let mut combined_effects = BTreeSet::new();
    let mut total_ms = 0.0;
    let mut produced_bindings: Vec<CellBinding> = Vec::new();
    let mut last_out = None;
    for stmt in stmts {
        match session.eval(&stmt) {
            Ok(out) => {
                if let Some(name) = out.bound_name.as_deref() {
                    if let Some(b) = session.bindings.iter().find(|b| b.name == name).cloned() {
                        upsert_binding(&mut produced_bindings, b);
                    }
                }
                combined_stdout.push_str(&out.stdout);
                combined_effects.extend(out.effects.iter().cloned());
                total_ms += out.elapsed_ms;
                last_out = Some(out);
            }
            Err(err) => {
                session.items = saved_items;
                session.bindings = saved_bindings;
                session.history.truncate(saved_history_len);
                return Err(err);
            }
        }
    }
    let mut final_out = last_out.ok_or_else(|| "empty notebook cell".to_owned())?;
    final_out.stdout = combined_stdout;
    final_out.effects = combined_effects.into_iter().collect();
    final_out.elapsed_ms = total_ms;
    let bindings_digest: Vec<String> = produced_bindings.iter().map(CellBinding::to_json).collect();
    final_out.digest = digest_str(&format!(
        "{}\n{}\n{}",
        final_out.value.to_canonical_json(),
        final_out.stdout,
        bindings_digest.join(",")
    ));
    let produced_items = session.items[saved_items_len..].to_vec();
    Ok((final_out, produced_bindings, produced_items))
}

fn split_top_level_statements(body: &str) -> Vec<String> {
    let mut stmts = Vec::new();
    let mut buf = String::new();
    for line in body.lines() {
        let t = line.trim();
        if t.is_empty() && buf.trim().is_empty() {
            continue;
        }
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(line);
        if crate::scripting::session::delimiter_balance(&buf) <= 0 && !t.starts_with("//") {
            let candidate = buf.trim().to_owned();
            if !candidate.is_empty() {
                stmts.push(candidate);
            }
            buf.clear();
        }
    }
    let tail = buf.trim().to_owned();
    if !tail.is_empty() && !tail.lines().all(|l| l.trim().starts_with("//")) {
        stmts.push(tail);
    }
    stmts
}

/// Steps back `steps` snapshots inside the saved notebook history stack.
pub(crate) fn step_back(state: &mut NotebookState, steps: usize) -> Result<usize, String> {
    if steps == 0 {
        return Ok(0);
    }
    let mut applied = 0usize;
    for _ in 0..steps {
        let Some(prev) = state.history.pop() else {
            break;
        };
        let mut buf = format!("preamble:{}\n", prev.preamble_hash);
        for c in &prev.cells {
            let _ = writeln!(buf, "{}:{}", c.id, c.digest);
        }
        state.preamble_hash = prev.preamble_hash;
        state.cells = prev.cells;
        state.notebook_digest = digest_str(&buf);
        applied += 1;
    }
    if applied == 0 {
        return Err("notebook has no earlier snapshot to step back to".into());
    }
    Ok(applied)
}

/// Renders deterministic table and SVG/ASCII plot views for a cell value.
fn render_cell_views(view: CellView, val: &TypedVal) -> (Option<String>, Option<String>, Option<String>) {
    let want_table = view == CellView::Table
        || (view == CellView::Auto
            && (matches!(val, TypedVal::Table { .. })
                || matches!(val, TypedVal::Array(items) if matches!(items.first(), Some(TypedVal::Struct { .. } | TypedVal::Tuple(_))))));
    let want_plot = view == CellView::Plot
        || (view == CellView::Auto
            && matches!(val, TypedVal::Array(items) if items.len() >= 2 && items.iter().all(|v| v.as_f64().is_some())));

    let table_text = if want_table {
        render_table(val)
    } else {
        None
    };
    let (plot_ascii, plot_svg) = if want_plot {
        match val.as_number_series() {
            Some(pts) => (Some(render_ascii_plot(&pts)), Some(render_svg_plot(&pts))),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    (table_text, plot_ascii, plot_svg)
}

fn render_table(val: &TypedVal) -> Option<String> {
    let (headers, rows): (Vec<String>, Vec<Vec<String>>) = match val {
        TypedVal::Table {
            col_names, rows, ..
        } => (
            col_names.clone(),
            rows.iter()
                .map(|r| r.iter().map(TypedVal::display).collect())
                .collect(),
        ),
        TypedVal::Array(items) => match items.first()? {
            TypedVal::Struct { fields, .. } => (
                fields.iter().map(|(k, _)| k.clone()).collect(),
                items
                    .iter()
                    .filter_map(|it| match it {
                        TypedVal::Struct { fields, .. } => {
                            Some(fields.iter().map(|(_, v)| v.display()).collect())
                        }
                        _ => None,
                    })
                    .collect(),
            ),
            TypedVal::Tuple(first) => (
                (0..first.len()).map(|i| format!("col{i}")).collect(),
                items
                    .iter()
                    .filter_map(|it| match it {
                        TypedVal::Tuple(vs) => Some(vs.iter().map(TypedVal::display).collect()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => (
                vec!["idx".to_owned(), "value".to_owned()],
                items
                    .iter()
                    .enumerate()
                    .map(|(i, v)| vec![i.to_string(), v.display()])
                    .collect(),
            ),
        },
        other => (vec!["value".to_owned()], vec![vec![other.display()]]),
    };
    let mut widths: Vec<usize> = headers.iter().map(String::len).collect();
    for r in &rows {
        for (i, cell) in r.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.len());
            }
        }
    }
    let sep = |widths: &[usize]| {
        let mut line = String::from("+");
        for w in widths {
            line.push_str(&"-".repeat(w + 2));
            line.push('+');
        }
        line
    };
    let fmt_row = |cols: &[String], widths: &[usize]| {
        let mut line = String::from("|");
        for (i, w) in widths.iter().enumerate() {
            let text = cols.get(i).map(String::as_str).unwrap_or("");
            let _ = write!(line, " {text:<width$} |", width = *w);
        }
        line
    };
    let mut out = String::new();
    let border = sep(&widths);
    let _ = writeln!(out, "{border}");
    let _ = writeln!(out, "{}", fmt_row(&headers, &widths));
    let _ = writeln!(out, "{border}");
    for r in &rows {
        let _ = writeln!(out, "{}", fmt_row(r, &widths));
    }
    let _ = write!(out, "{border}");
    Some(out)
}

fn finite_bounds(pts: &[f64]) -> Option<(f64, f64, f64)> {
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    for &v in pts {
        if v.is_finite() {
            min = min.min(v);
            max = max.max(v);
        }
    }
    if !min.is_finite() || !max.is_finite() {
        return None;
    }
    Some((min, max, (max - min).max(1e-12)))
}

fn render_ascii_plot(pts: &[f64]) -> String {
    let Some((min, _max, span)) = finite_bounds(pts) else {
        return "(no finite values to plot)".to_owned();
    };
    let mut out = String::new();
    for (i, &v) in pts.iter().enumerate() {
        if !v.is_finite() {
            let _ = writeln!(out, "{i:>2} | {:<24} {v}", "?");
            continue;
        }
        let frac = ((v - min) / span).clamp(0.0, 1.0);
        let width = (frac * 24.0).round() as usize;
        let _ = writeln!(out, "{i:>2} | {bar:<24} {v:.2}", bar = "#".repeat(width.max(1)));
    }
    out.trim_end().to_owned()
}

fn render_svg_plot(pts: &[f64]) -> String {
    let (w, h, pad) = (320.0_f64, 160.0_f64, 24.0_f64);
    let Some((min, max, span)) = finite_bounds(pts) else {
        return format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:.0} {h:.0}" width="{w:.0}" height="{h:.0}"><rect width="{w:.0}" height="{h:.0}" fill="#FFFFFF"/><text x="{pad:.0}" y="80" font-size="10" fill="#333">no finite values</text></svg>"##
        );
    };
    let inner_w = w - 2.0 * pad;
    let inner_h = h - 2.0 * pad;
    let denom = (pts.len().saturating_sub(1)).max(1) as f64;
    let mut coords = Vec::with_capacity(pts.len());
    let mut circles = String::new();
    for (i, &v) in pts.iter().enumerate() {
        if !v.is_finite() {
            continue;
        }
        let x = pad + inner_w * (i as f64 / denom);
        let y = pad + inner_h * (1.0 - ((v - min) / span).clamp(0.0, 1.0));
        coords.push(format!("{x:.2},{y:.2}"));
        let _ = write!(circles, r##"<circle cx="{x:.2}" cy="{y:.2}" r="2.5" fill="#0071E8"/>"##);
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {w:.0} {h:.0}" width="{w:.0}" height="{h:.0}"><rect width="{w:.0}" height="{h:.0}" fill="#FFFFFF"/><line x1="{pad:.0}" y1="{y0:.0}" x2="{x1:.0}" y2="{y0:.0}" stroke="#999"/><line x1="{pad:.0}" y1="{pad:.0}" x2="{pad:.0}" y2="{y0:.0}" stroke="#999"/><polyline fill="none" stroke="#0071E8" stroke-width="2" points="{}"/><text x="{pad:.0}" y="14" font-size="10" fill="#333">max {max:.2}</text><text x="{pad:.0}" y="152" font-size="10" fill="#333">min {min:.2}</text>{circles}</svg>"##,
        coords.join(" "),
        y0 = h - pad,
        x1 = w - pad
    )
}

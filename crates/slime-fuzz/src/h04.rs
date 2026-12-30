//! Parser and audit for H04's canonical `conformance/table.toml` schema.

use crate::features::{FeatureCoverage, FEATURE_TABLE};

/// Schema identifier accepted by the H04 table parser.
pub const H04_SCHEMA: &str = "slime-conformance-table/1";

/// One parsed H04 conformance table.
#[derive(Clone, Debug)]
pub struct H04Table {
    /// Schema string from the table.
    pub schema: String,
    /// Backend columns declared by the table.
    pub backends: Vec<String>,
    /// Feature and library operation rows.
    pub rows: Vec<H04Row>,
    /// Recorded check-passed/build-failed gaps.
    pub gaps: Vec<H04Gap>,
}

/// One H04 table row.
#[derive(Clone, Debug)]
pub struct H04Row {
    /// Unique row id (`feature.*` or `library.*`).
    pub id: String,
    /// Row kind (`feature` or `library`).
    pub kind: String,
    /// Human-readable row name.
    pub name: String,
    /// Row description.
    pub description: String,
    /// Spec rule references.
    pub spec: Vec<String>,
    /// Optional contract key for library operation rows.
    pub contract_key: String,
    /// Optional contract reference for library operation rows.
    pub contract_ref: String,
    /// Per-backend cells keyed by backend name.
    pub cells: Vec<(String, H04Cell)>,
}

/// One backend cell of an H04 row.
#[derive(Clone, Debug)]
pub struct H04Cell {
    /// Runnable conformance program path.
    pub program: String,
    /// `works` or `refused:<code>`.
    pub status: String,
}

/// One recorded H04 gap.
#[derive(Clone, Debug, Default)]
pub struct H04Gap {
    /// Row id affected by the gap.
    pub row: String,
    /// Backend where the gap was observed.
    pub backend: String,
    /// Observed refusal status.
    pub observed: String,
    /// Owner responsible for closing the gap.
    pub owner: String,
    /// Reason recorded by the table.
    pub reason: String,
}

/// Summary of mapping the parsed table against generated source coverage.
#[derive(Clone, Debug)]
pub struct H04Audit {
    /// Total parsed rows.
    pub rows: usize,
    /// Number of feature rows.
    pub feature_rows: usize,
    /// Feature rows mapped to the canonical feature table.
    pub feature_mapped: usize,
    /// Feature rows verified from generated source/refusal oracles.
    pub feature_covered: usize,
    /// Number of library operation rows.
    pub library_rows: usize,
    /// Library rows resolved to a non-empty H04 conformance case program.
    pub library_cases: usize,
    /// Library rows whose derived operation marker appears in generated source.
    pub library_source_hits: usize,
    /// Number of recorded gaps.
    pub gaps: usize,
}

fn strip_comment(line: &str) -> &str {
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
        } else if ch == '"' {
            in_string = true;
        } else if ch == '#' {
            return &line[..idx];
        }
    }
    line
}

fn parse_quoted(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[0] != b'"' || bytes[bytes.len() - 1] != b'"' {
        return Err(format!("expected quoted string, got `{text}`"));
    }
    let mut out = String::new();
    let mut chars = text[1..text.len() - 1].chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next().ok_or("unterminated escape")? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    let code = u32::from_str_radix(&hex, 16)
                        .map_err(|e| format!("bad \\u escape: {e}"))?;
                    out.push(char::from_u32(code).ok_or("bad unicode scalar")?);
                }
                other => return Err(format!("unsupported escape \\{other}")),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn parse_string_array(text: &str) -> Result<Vec<String>, String> {
    let trimmed = text.trim();
    if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
        return Err(format!("expected string array, got `{text}`"));
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while let Some(ch) = chars.peek() {
            if ch.is_whitespace() || *ch == ',' {
                chars.next();
            } else {
                break;
            }
        }
        if chars.peek().is_none() {
            break;
        }
        let mut item = String::new();
        if chars.next() != Some('"') {
            return Err(format!("expected quoted array item in `{text}`"));
        }
        let mut escaped = false;
        let mut closed = false;
        for ch in chars.by_ref() {
            if escaped {
                match ch {
                    '"' => item.push('"'),
                    '\\' => item.push('\\'),
                    'n' => item.push('\n'),
                    'r' => item.push('\r'),
                    't' => item.push('\t'),
                    other => {
                        item.push('\\');
                        item.push(other);
                    }
                }
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                closed = true;
                break;
            } else {
                item.push(ch);
            }
        }
        if !closed {
            return Err(format!("unterminated string in `{text}`"));
        }
        out.push(item);
    }
    Ok(out)
}

fn split_key_value(line: &str) -> Result<(&str, &str), String> {
    let eq = line
        .find('=')
        .ok_or_else(|| format!("expected `key = value`, got `{line}`"))?;
    Ok((line[..eq].trim(), line[eq + 1..].trim()))
}

/// Parses the canonical H04 TOML table schema without external dependencies.
///
/// The parser validates the schema banner, backend list, unique row ids, row
/// kinds, required fields, nested cell tables and gap records. It returns an
/// error instead of silently producing zero rows for an unrecognized schema.
pub fn parse_h04_table(text: &str) -> Result<H04Table, String> {
    let mut schema = String::new();
    let mut backends: Vec<String> = Vec::new();
    let mut rows: Vec<H04Row> = Vec::new();
    let mut gaps: Vec<H04Gap> = Vec::new();
    #[derive(Clone, Copy)]
    enum Section {
        Root,
        Row,
        Cell(usize),
        Gap,
    }
    let mut section = Section::Root;
    let mut current_gap: Option<H04Gap> = None;
    let mut line_no = 0usize;
    for raw_line in text.lines() {
        line_no += 1;
        let line = strip_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line == "[[rows]]" {
            rows.push(H04Row {
                id: String::new(),
                kind: String::new(),
                name: String::new(),
                description: String::new(),
                spec: Vec::new(),
                contract_key: String::new(),
                contract_ref: String::new(),
                cells: Vec::new(),
            });
            section = Section::Row;
            continue;
        }
        if line == "[[gaps]]" {
            if let Some(gap) = current_gap.take() {
                gaps.push(gap);
            }
            current_gap = Some(H04Gap::default());
            section = Section::Gap;
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("[rows.cells.")
            .and_then(|s| s.strip_suffix(']'))
        {
            let backend = rest.trim().to_owned();
            let row_idx = rows
                .len()
                .checked_sub(1)
                .ok_or_else(|| format!("line {line_no}: cell table before any row"))?;
            if !backends.contains(&backend) {
                return Err(format!(
                    "line {line_no}: cell backend `{backend}` is not declared in backends"
                ));
            }
            if rows[row_idx].cells.iter().any(|(name, _)| name == &backend) {
                return Err(format!(
                    "line {line_no}: duplicate cell backend `{backend}` in row `{}`",
                    rows[row_idx].id
                ));
            }
            rows[row_idx].cells.push((
                backend,
                H04Cell {
                    program: String::new(),
                    status: String::new(),
                },
            ));
            section = Section::Cell(row_idx);
            continue;
        }
        if line.starts_with('[') {
            return Err(format!("line {line_no}: unsupported table header `{line}`"));
        }
        let (key, value) = split_key_value(line).map_err(|e| format!("line {line_no}: {e}"))?;
        match section {
            Section::Root => match key {
                "schema" => schema = parse_quoted(value)?,
                "backends" => backends = parse_string_array(value)?,
                other => return Err(format!("line {line_no}: unknown root key `{other}`")),
            },
            Section::Row => {
                let row = rows.last_mut().ok_or("row section without row")?;
                match key {
                    "id" => row.id = parse_quoted(value)?,
                    "kind" => row.kind = parse_quoted(value)?,
                    "name" => row.name = parse_quoted(value)?,
                    "description" => row.description = parse_quoted(value)?,
                    "spec" => row.spec = parse_string_array(value)?,
                    "contract_key" => row.contract_key = parse_quoted(value)?,
                    "contract_ref" => row.contract_ref = parse_quoted(value)?,
                    other => return Err(format!("line {line_no}: unknown row key `{other}`")),
                }
            }
            Section::Cell(row_idx) => {
                let cell = rows[row_idx]
                    .cells
                    .last_mut()
                    .map(|(_, c)| c)
                    .ok_or("cell section without cell")?;
                match key {
                    "program" => cell.program = parse_quoted(value)?,
                    "status" => cell.status = parse_quoted(value)?,
                    other => return Err(format!("line {line_no}: unknown cell key `{other}`")),
                }
            }
            Section::Gap => {
                let gap = current_gap.as_mut().ok_or("gap section without gap")?;
                match key {
                    "row" => gap.row = parse_quoted(value)?,
                    "backend" => gap.backend = parse_quoted(value)?,
                    "observed" => gap.observed = parse_quoted(value)?,
                    "owner" => gap.owner = parse_quoted(value)?,
                    "reason" => gap.reason = parse_quoted(value)?,
                    other => return Err(format!("line {line_no}: unknown gap key `{other}`")),
                }
            }
        }
    }
    if let Some(gap) = current_gap.take() {
        gaps.push(gap);
    }
    if schema != H04_SCHEMA {
        return Err(format!(
            "unsupported H04 table schema `{schema}` (expected `{H04_SCHEMA}`)"
        ));
    }
    if backends.is_empty() {
        return Err("H04 table declares no backends".into());
    }
    if rows.is_empty() {
        return Err("H04 table contains no rows".into());
    }
    let mut seen = std::collections::BTreeSet::new();
    for (idx, row) in rows.iter().enumerate() {
        if row.id.is_empty() {
            return Err(format!("H04 table row {idx} has no id"));
        }
        if !seen.insert(row.id.clone()) {
            return Err(format!("H04 table has duplicate row id `{}`", row.id));
        }
        if row.kind != "feature" && row.kind != "library" {
            return Err(format!(
                "H04 table row `{}` has unsupported kind `{}`",
                row.id, row.kind
            ));
        }
        if row.name.is_empty() || row.description.is_empty() {
            return Err(format!(
                "H04 table row `{}` is missing name/description",
                row.id
            ));
        }
        if row.cells.is_empty() {
            return Err(format!("H04 table row `{}` has no backend cells", row.id));
        }
        for (backend, cell) in &row.cells {
            if cell.program.is_empty() || cell.status.is_empty() {
                return Err(format!(
                    "H04 table row `{}` cell `{backend}` is missing program/status",
                    row.id
                ));
            }
            if !cell.status.starts_with("refused:") && cell.status != "works" {
                return Err(format!(
                    "H04 table row `{}` cell `{backend}` has unsupported status `{}`",
                    row.id, cell.status
                ));
            }
        }
    }
    for gap in &gaps {
        if gap.row.is_empty() || gap.backend.is_empty() || gap.observed.is_empty() {
            return Err("H04 gap entry is missing row/backend/observed".into());
        }
    }
    Ok(H04Table {
        schema,
        backends,
        rows,
        gaps,
    })
}

fn library_probe_marker(name: &str) -> Option<String> {
    let before_paren = name.split('(').next()?.trim();
    if before_paren.is_empty() || before_paren.contains('{') || before_paren.contains(' ') {
        return None;
    }
    if let Some((_, method)) = before_paren.rsplit_once('.') {
        if method.is_empty() {
            return None;
        }
        Some(format!(".{method}("))
    } else {
        Some(format!("{before_paren}("))
    }
}

/// Audits a parsed H04 table against source-verified feature coverage.
///
/// Every canonical `feature.*` row must exist in the generator's feature map
/// and be covered from emitted source/refusal oracles; refusal status codes must
/// match the generator's expected diagnostic. Every `library.*` row must resolve
/// to a non-empty H04 conformance case and backend cell.
pub fn audit_h04_table(
    table: &H04Table,
    coverage: &FeatureCoverage,
    positive_sources: &[&str],
) -> Result<H04Audit, String> {
    if table.schema != H04_SCHEMA {
        return Err(format!(
            "unsupported H04 schema `{}` (expected `{H04_SCHEMA}`)",
            table.schema
        ));
    }
    let mut feature_rows = 0usize;
    let mut feature_mapped = 0usize;
    let mut feature_covered = 0usize;
    let mut library_rows = 0usize;
    let mut library_cases = 0usize;
    let mut library_source_hits = 0usize;
    for row in &table.rows {
        match row.kind.as_str() {
            "feature" => {
                feature_rows += 1;
                let canonical = FEATURE_TABLE
                    .iter()
                    .find(|f| f.key == row.id)
                    .ok_or_else(|| format!("H04 feature row `{}` is not mapped", row.id))?;
                feature_mapped += 1;
                if !coverage.covered.contains(&row.id.as_str()) {
                    let missing = coverage
                        .missing_markers
                        .iter()
                        .find(|(key, _)| *key == row.id)
                        .map(|(_, markers)| markers.join(", "))
                        .unwrap_or_else(|| "unknown markers".to_owned());
                    return Err(format!(
                        "H04 feature row `{}` is not covered by emitted source; missing markers: {missing}",
                        row.id
                    ));
                }
                if let Some(expected_code) = canonical.refusal_code {
                    let vm_cell = row
                        .cells
                        .iter()
                        .find(|(backend, _)| backend == "vm")
                        .map(|(_, cell)| cell)
                        .ok_or_else(|| format!("H04 refusal row `{}` has no vm cell", row.id))?;
                    let expected_status = format!("refused:{expected_code}");
                    if vm_cell.status != expected_status {
                        return Err(format!(
                            "H04 refusal row `{}` vm status `{}` != expected `{expected_status}`",
                            row.id, vm_cell.status
                        ));
                    }
                } else {
                    let vm_cell = row
                        .cells
                        .iter()
                        .find(|(backend, _)| backend == "vm")
                        .map(|(_, cell)| cell)
                        .ok_or_else(|| format!("H04 feature row `{}` has no vm cell", row.id))?;
                    if vm_cell.status != "works" {
                        return Err(format!(
                            "H04 positive feature row `{}` vm status is `{}` not `works`",
                            row.id, vm_cell.status
                        ));
                    }
                }
                feature_covered += 1;
            }
            "library" => {
                library_rows += 1;
                let has_case = row
                    .cells
                    .iter()
                    .any(|(_, cell)| !cell.program.trim().is_empty());
                if !has_case {
                    return Err(format!(
                        "H04 library row `{}` has no conformance case program",
                        row.id
                    ));
                }
                library_cases += 1;
                if let Some(marker) = library_probe_marker(&row.name) {
                    if positive_sources
                        .iter()
                        .any(|source| source.contains(&marker))
                    {
                        library_source_hits += 1;
                    }
                }
            }
            other => {
                return Err(format!(
                    "H04 row `{}` has unsupported kind `{other}`",
                    row.id
                ));
            }
        }
    }
    let expected_feature_keys: std::collections::BTreeSet<&str> =
        FEATURE_TABLE.iter().map(|f| f.key).collect();
    let table_feature_keys: std::collections::BTreeSet<&str> = table
        .rows
        .iter()
        .filter(|r| r.kind == "feature")
        .map(|r| r.id.as_str())
        .collect();
    if expected_feature_keys != table_feature_keys {
        let missing: Vec<&str> = expected_feature_keys
            .difference(&table_feature_keys)
            .copied()
            .collect();
        let extra: Vec<&str> = table_feature_keys
            .difference(&expected_feature_keys)
            .copied()
            .collect();
        return Err(format!(
            "H04 feature row set differs from generator map: missing={missing:?} extra={extra:?}"
        ));
    }
    Ok(H04Audit {
        rows: table.rows.len(),
        feature_rows,
        feature_mapped,
        feature_covered,
        library_rows,
        library_cases,
        library_source_hits,
        gaps: table.gaps.len(),
    })
}

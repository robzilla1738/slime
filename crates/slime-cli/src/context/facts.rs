//! Opt-in, target-specific facts for context schema 2.
use super::{FileId, ItemSlice, SlimeDb, TargetKind};
use slime_lsp::json::{obj, JsonValue as Json};
use slime_syntax::ast::ParamMode;
use std::path::Path;

fn text(s: &str) -> Json {
    Json::String(s.to_owned())
}

fn strings<'a>(values: impl IntoIterator<Item = &'a String>) -> Json {
    Json::Array(values.into_iter().cloned().map(Json::String).collect())
}

fn package<'a>(db: &'a SlimeDb, path: &str) -> Option<&'a str> {
    db.workspace()?.path_to_pkg.get(path).map(String::as_str)
}

/// Hash the selected graph's inputs, including private changes in dependencies.
/// Lengths delimit variable fields even when a source contains embedded NULs.
fn graph_digest(db: &SlimeDb, fids: &[FileId], target: TargetKind) -> String {
    let mut hash = blake3::Hasher::new();
    let mut push = |s: &str| {
        hash.update(&(s.len() as u64).to_le_bytes());
        hash.update(s.as_bytes());
    };
    push(target.as_str());
    if let Some(ws) = db.workspace() {
        for pkg in ws.packages.values() {
            push(&pkg.name);
            push(&pkg.version);
            push(&pkg.deps.len().to_string());
            for (alias, name) in &pkg.deps {
                push(alias);
                push(name);
            }
        }
    }
    for &fid in fids {
        push(db.file_path(fid).unwrap_or_default());
        push(db.source(fid).unwrap_or_default());
    }
    hash.finalize().to_hex().to_string()
}

pub(super) fn choose<'a>(
    items: &'a [ItemSlice],
    db: &SlimeDb,
    query: &str,
    file_line: Option<(&str, usize)>,
    path: &str,
) -> Result<&'a ItemSlice, String> {
    let mut matches = Vec::new();
    if let Some((file, line)) = file_line {
        let canonical = Path::new(file).canonicalize().ok();
        for it in items {
            let p = Path::new(&it.file_path);
            let matches_file = match &canonical {
                Some(c) => p.canonicalize().as_ref().ok() == Some(c),
                None => p.ends_with(file),
            };
            if matches_file && it.line_start <= line && line <= it.line_end {
                matches.push(it);
            }
        }
    } else {
        for it in items {
            let qualified = package(db, &it.file_path).is_some_and(|pkg| {
                query.strip_prefix(pkg).and_then(|q| q.strip_prefix('.')) == Some(&it.name)
            });
            if qualified
                || it.key == query
                || it.name == query
                || it.name.rsplit('.').next() == Some(query)
            {
                matches.push(it);
            }
        }
    }
    match matches.as_slice() {
        [] => Err(format!(
            "no declaration for '{query}' under '{path}' on the selected target"
        )),
        [only] => Ok(only),
        many => {
            let mut choices: Vec<_> = many
                .iter()
                .map(|it| {
                    let pkg = package(db, &it.file_path)
                        .map(|p| format!("{p}."))
                        .unwrap_or_default();
                    format!("{pkg}{} ({}:{})", it.name, it.file_path, it.line_start)
                })
                .collect();
            choices.sort();
            Err(format!(
                "ambiguous declaration '{query}', choose a qualified symbol or file:line from {}",
                choices.join(", ")
            ))
        }
    }
}

fn function(db: &SlimeDb, item: &ItemSlice) -> Option<Json> {
    let hir = db.hir(item.file)?;
    let f = hir.fns.values().find(|f| {
        f.span.file == item.file
            && f.span.start as usize == item.byte_start
            && f.span.end as usize == item.byte_end
    })?;
    let inferred = db.check_result(item.file)?.inferred_caps.get(&f.def_id);
    let params = f
        .params
        .iter()
        .map(|p| {
            obj([
                ("name", text(&p.name)),
                (
                    "mode",
                    text(match p.mode {
                        ParamMode::Read => "read",
                        ParamMode::Mut => "mut",
                        ParamMode::Take => "take",
                    }),
                ),
                ("from", strings(&p.from_sources)),
            ])
        })
        .collect();
    Some(obj([
        ("parameters", Json::Array(params)),
        (
            "return_from",
            f.return_from
                .as_ref()
                .map_or(Json::Null, |origins| strings(origins.iter().map(|v| &v.0))),
        ),
        ("declared_uses", strings(&f.needs)),
        ("inferred_uses", inferred.map_or(Json::Null, strings)),
        ("no_alloc", Json::Bool(f.attrs.is_no_alloc)),
        ("cpu_gpu", Json::Bool(f.attrs.is_cpu_gpu)),
    ]))
}

pub(super) fn describe(
    db: &SlimeDb,
    fids: &[FileId],
    item: &ItemSlice,
    items: &[ItemSlice],
    target: TargetKind,
) -> Json {
    let src = db.source(item.file).expect("collected source");
    // An example must be a real test referring to this definition in the
    // same file. Lookup never executes the user's code.
    let callers = db
        .file_index(item.file)
        .and_then(|idx| idx.rev_deps.get(&item.key));
    let example = items.iter().find(|other| {
        item.file == other.file
            && other.key.starts_with("test:")
            && callers.is_some_and(|keys| keys.contains(&other.key))
    });
    obj([
        (
            "package",
            package(db, &item.file_path).map_or(Json::Null, text),
        ),
        ("compile_target", text(target.as_str())),
        (
            "source_sha256",
            text(&slime_pkg::sha256_hex(src.as_bytes())),
        ),
        ("graph_blake3", text(&graph_digest(db, fids, target))),
        ("byte_start", Json::Number(item.byte_start as f64)),
        ("byte_end", Json::Number(item.byte_end as f64)),
        ("signature", text(&item.signature)),
        ("attributes", strings(&item.attributes)),
        ("function", function(db, item).unwrap_or(Json::Null)),
        (
            "docs",
            if item.docs.is_empty() {
                Json::Null
            } else {
                text(&item.docs.join("\n"))
            },
        ),
        (
            "example",
            example.map_or(Json::Null, |test| {
                obj([
                    ("kind", text("source_test")),
                    ("name", text(&test.name)),
                    ("line", Json::Number(test.line_start as f64)),
                    ("source", text(&test.source)),
                ])
            }),
        ),
    ])
}

pub(super) fn render(api: &Json) -> String {
    use std::fmt::Write;
    let field = |key| api.get(key).and_then(Json::as_str);
    let Some(target) = field("compile_target") else {
        return "\nAPI facts omitted by the token budget.\n".to_owned();
    };
    let mut out = format!(
        "\n{} · {target}\n{}\n",
        field("package").unwrap_or("Standalone file"),
        field("signature").unwrap_or_default()
    );
    if let Some(function) = api.get("function") {
        for (key, label) in [
            ("declared_uses", "Declared capabilities"),
            ("inferred_uses", "Inferred capabilities"),
            ("return_from", "Explicit return sources"),
            ("no_alloc", "Explicit no-allocation requirement"),
        ] {
            if let Some(value) = function.get(key).filter(|v| **v != Json::Null) {
                let _ = writeln!(out, "{label}  {}", value.to_json_string());
            }
        }
    }
    if let Some(docs) = field("docs") {
        let _ = writeln!(out, "\n{docs}");
    }
    if let Some(test) = api
        .get("example")
        .and_then(|v| v.get("source"))
        .and_then(Json::as_str)
    {
        let _ = writeln!(out, "\nSource test\n{test}");
    }
    out
}

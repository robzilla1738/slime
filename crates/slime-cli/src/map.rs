//! Structural workspace/file index (`slime map`) backed directly by `slime-pkg`
//! and `slime-syntax`'s parsed AST (zero regex parsing).

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::{FileId, SourceFile};
use slime_pkg::Manifest;
use slime_syntax::ast::{
    Attribute, CapabilityItem, EnumItem, ExternItem, FnItem, ImplItem, Item, ItemKind, ModItem,
    StructBody, StructItem, TraitItem, Visibility,
};
use slime_syntax::{parse_with_edition, Edition};

use crate::commands::json_escape;

const SKIP_DIRS: &[&str] = &["target", ".git", "node_modules", ".blood", "dist"];

/// Parsed CLI options for `slime map [--sig] [--json] [--path DIR] [glob]`.
#[derive(Clone, Debug)]
pub(crate) struct MapArgs {
    root: PathBuf,
    glob: Option<String>,
    show_sig: bool,
    json: bool,
}

#[derive(Clone, Debug)]
struct PackageInfo {
    edition: Edition,
    name: String,
    version: String,
    root: PathBuf,
    rel_root: String,
    entry: Option<String>,
}

#[derive(Clone, Debug)]
struct MappedItem {
    kind: &'static str,
    name: String,
    vis: &'static str,
    attrs: Vec<String>,
    byte_start: u32,
    byte_end: u32,
    line_start: usize,
    line_end: usize,
    signature: String,
    children: Vec<MappedItem>,
}

#[derive(Clone, Debug)]
struct MappedFile {
    path: String,
    package: Option<String>,
    bytes: usize,
    lines: usize,
    parse_errors: usize,
    items: Vec<MappedItem>,
}

impl MapArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut show_sig = false;
        let mut json = false;
        let mut explicit_path: Option<PathBuf> = None;
        let mut positional = Vec::new();
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--sig" => show_sig = true,
                "--json" => json = true,
                "--path" => {
                    i += 1;
                    let raw = args
                        .get(i)
                        .ok_or_else(|| "missing value for `--path`".to_owned())?;
                    explicit_path = Some(PathBuf::from(raw));
                }
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime map`"));
                }
                pos => positional.push(pos.to_owned()),
            }
            i += 1;
        }

        let (root, glob) = match (explicit_path, positional.as_slice()) {
            (Some(p), []) => {
                if !p.exists() {
                    return Err(format!("path `{}` does not exist", p.display()));
                }
                (p, None)
            }
            (Some(p), [pat]) => {
                if !p.exists() {
                    return Err(format!("path `{}` does not exist", p.display()));
                }
                (p, Some(pat.clone()))
            }
            (None, []) => (PathBuf::from("."), None),
            (None, [arg]) => {
                if has_glob_meta(arg) {
                    (PathBuf::from("."), Some(arg.clone()))
                } else {
                    let candidate = Path::new(arg);
                    if !candidate.exists() {
                        return Err(format!("path `{arg}` does not exist"));
                    }
                    (candidate.to_path_buf(), None)
                }
            }
            (None, [first, second]) => {
                let candidate = Path::new(first);
                if !candidate.exists() {
                    return Err(format!("path `{first}` does not exist"));
                }
                (candidate.to_path_buf(), Some(second.clone()))
            }
            _ => return Err("usage: slime map [--sig] [--path DIR] [glob] [--json]".to_owned()),
        };

        Ok(Self {
            root,
            glob,
            show_sig,
            json,
        })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        let base_dir = if self.root.is_file() {
            self.root
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .to_path_buf()
        } else {
            self.root.clone()
        };

        let packages = discover_packages(&base_dir);
        let mut raw_files = Vec::new();
        if self.root.is_file() {
            raw_files.push(self.root.clone());
        } else {
            collect_slime_files(&self.root, &mut raw_files)?;
        }
        raw_files.sort();

        let mut files = Vec::new();
        for abs_path in raw_files {
            let rel = display_rel_path(&base_dir, &abs_path);
            if let Some(pat) = self.glob.as_deref() {
                if !glob_match(pat, &rel)
                    && !abs_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|name| glob_match(pat, name))
                {
                    continue;
                }
            }
            let source = fs::read_to_string(&abs_path)
                .map_err(|e| format!("failed to read `{}`: {e}", abs_path.display()))?;
            let pkg = owning_package(&packages, &abs_path);
            let edition = match pkg {
                Some(owner) => owner.edition,
                None => Manifest::source_edition(&abs_path)?,
            };
            files.push(map_single_file(rel, pkg.map(|p| p.name.clone()), &source, edition));
        }

        if self.json {
            println!("{}", format_json(&self.root, &packages, &files, self.show_sig));
        } else {
            print!("{}", format_human(&packages, &files, self.show_sig));
        }
        Ok(0)
    }
}

fn has_glob_meta(s: &str) -> bool {
    s.contains('*') || s.contains('?')
}

/// Matches `/` -separated paths against `*`, `**`, and `?` wildcards.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.replace('\\', "/").chars().collect();
    let t: Vec<char> = text.replace('\\', "/").chars().collect();
    let mut memo = BTreeMap::new();
    glob_match_rec(&p, &t, 0, 0, &mut memo)
}

fn glob_match_rec(
    p: &[char],
    t: &[char],
    pi: usize,
    ti: usize,
    memo: &mut BTreeMap<(usize, usize), bool>,
) -> bool {
    if let Some(&hit) = memo.get(&(pi, ti)) {
        return hit;
    }
    let matched = if pi == p.len() {
        ti == t.len()
    } else if p[pi] == '*' {
        if pi + 1 < p.len() && p[pi + 1] == '*' {
            // Skip consecutive stars; `**/` also matches zero path segments.
            let mut next_pi = pi + 2;
            while next_pi < p.len() && p[next_pi] == '*' {
                next_pi += 1;
            }
            let skip_slash = next_pi < p.len() && p[next_pi] == '/';
            glob_match_rec(p, t, if skip_slash { next_pi + 1 } else { next_pi }, ti, memo)
                || (ti < t.len() && glob_match_rec(p, t, pi, ti + 1, memo))
        } else {
            glob_match_rec(p, t, pi + 1, ti, memo)
                || (ti < t.len() && t[ti] != '/' && glob_match_rec(p, t, pi, ti + 1, memo))
        }
    } else if ti < t.len() && (p[pi] == '?' && t[ti] != '/' || p[pi] == t[ti]) {
        glob_match_rec(p, t, pi + 1, ti + 1, memo)
    } else {
        false
    };
    memo.insert((pi, ti), matched);
    matched
}

fn collect_slime_files(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory `{}`: {e}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("failed to read entry in `{}`: {e}", dir.display()))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|e| format!("failed to stat `{}`: {e}", path.display()))?;
        if file_type.is_dir() {
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|n| SKIP_DIRS.contains(&n) || n.starts_with('.'))
            {
                continue;
            }
            collect_slime_files(&path, out)?;
        } else if file_type.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("slime")
        {
            out.push(path);
        }
    }
    Ok(())
}

fn discover_packages(root: &Path) -> Vec<PackageInfo> {
    let mut manifests = Vec::new();
    collect_manifests(root, &mut manifests);
    manifests.sort();

    let mut packages = Vec::new();
    for manifest_path in manifests {
        let Ok(manifest) = Manifest::load(&manifest_path) else {
            continue;
        };
        let Some(pkg) = manifest.package.clone() else {
            continue;
        };
        if pkg.name.is_empty() {
            continue;
        }
        let Some(pkg_root) = manifest_path.parent() else {
            continue;
        };
        let rel_root = display_rel_path(root, pkg_root);
        let entry = manifest
            .primary_entry(pkg_root)
            .map(|p| display_rel_path(root, &p));
        packages.push(PackageInfo {
            edition: pkg.edition,
            name: pkg.name,
            version: pkg.version.to_string(),
            root: pkg_root.to_path_buf(),
            rel_root,
            entry,
        });
    }
    // Deepest package root first when matching file ownership.
    packages.sort_by(|a, b| a.rel_root.cmp(&b.rel_root));
    packages
}

fn collect_manifests(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|n| SKIP_DIRS.contains(&n) || n.starts_with('.'))
            {
                continue;
            }
            collect_manifests(&path, out);
        } else if ft.is_file() && path.file_name().and_then(|n| n.to_str()) == Some("slime.toml") {
            out.push(path);
        }
    }
}

fn owning_package<'a>(packages: &'a [PackageInfo], file_path: &Path) -> Option<&'a PackageInfo> {
    packages
        .iter()
        .filter(|pkg| file_path.starts_with(&pkg.root))
        .max_by_key(|pkg| pkg.root.as_os_str().len())
}

fn display_rel_path(base: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(base).unwrap_or(path);
    let s = rel.to_string_lossy().replace('\\', "/");
    if s.is_empty() {
        ".".to_owned()
    } else {
        s
    }
}

fn map_single_file(path: String, package: Option<String>, source: &str, edition: Edition) -> MappedFile {
    let sf = SourceFile::new(FileId(0), &path, source);
    let parsed = parse_with_edition(FileId(0), source, edition);
    let parse_errors = parsed.diagnostics.error_count();
    let items = parsed
        .module
        .items
        .iter()
        .filter_map(|item| map_item(item, &sf, source))
        .collect();
    MappedFile {
        path,
        package,
        bytes: source.len(),
        lines: sf.line_count(),
        parse_errors,
        items,
    }
}

fn map_item(item: &Item, sf: &SourceFile, source: &str) -> Option<MappedItem> {
    let (kind, name, signature, children) = match &item.kind {
        ItemKind::Fn(f) => ("fn", f.name.name.clone(), fn_signature(item, f, source), Vec::new()),
        ItemKind::Struct(s) => (
            "struct",
            s.name.name.clone(),
            struct_signature(item, s, source),
            Vec::new(),
        ),
        ItemKind::Enum(e) => (
            "enum",
            e.name.name.clone(),
            enum_signature(item, e, source),
            Vec::new(),
        ),
        ItemKind::Capability(c) => (
            "capability",
            c.name.name.clone(),
            capability_signature(item, c, source),
            map_children(&c.items, sf, source),
        ),
        ItemKind::Trait(t) => (
            "trait",
            t.name.name.clone(),
            trait_signature(item, t, source),
            map_children(&t.items, sf, source),
        ),
        ItemKind::Impl(im) => (
            "impl",
            impl_name(im, source),
            impl_signature(item, im, source),
            map_children(&im.items, sf, source),
        ),
        ItemKind::TypeAlias(ta) => (
            "type",
            ta.name.name.clone(),
            collapse_ws(slice_span(source, item.span.start, item.span.end)),
            Vec::new(),
        ),
        ItemKind::Const(c) => (
            "const",
            c.name.name.clone(),
            collapse_ws(slice_span(source, item.span.start, item.span.end)),
            Vec::new(),
        ),
        ItemKind::Extern(ext) => (
            "extern",
            extern_name(ext),
            extern_signature(item, ext, source),
            map_children(&ext.items, sf, source),
        ),
        ItemKind::Mod(m) => (
            "mod",
            m.name.name.clone(),
            mod_signature(item, m, source),
            m.body
                .as_deref()
                .map(|body| map_children(body, sf, source))
                .unwrap_or_default(),
        ),
        ItemKind::Test(t) => (
            "test",
            t.name.clone(),
            collapse_ws(slice_span(source, item.span.start, t.body.span.start)),
            Vec::new(),
        ),
        ItemKind::Use(_) | ItemKind::Error(_) => return None,
    };

    let (start_lc, end_lc) = sf.span_line_cols(item.span);
    let attrs = item
        .attrs
        .iter()
        .map(|a| attr_text(a, source))
        .collect();
    let vis = match item.vis {
        Visibility::Public(_) => "pub",
        Visibility::Private => "private",
    };

    Some(MappedItem {
        kind,
        name,
        vis,
        attrs,
        byte_start: item.span.start,
        byte_end: item.span.end,
        line_start: start_lc.line,
        line_end: end_lc.line,
        signature,
        children,
    })
}

fn map_children(items: &[Item], sf: &SourceFile, source: &str) -> Vec<MappedItem> {
    items
        .iter()
        .filter_map(|child| map_item(child, sf, source))
        .collect()
}

fn attr_text(attr: &Attribute, source: &str) -> String {
    collapse_ws(slice_span(source, attr.span.start, attr.span.end))
}

fn slice_span(source: &str, start: u32, end: u32) -> &str {
    let s = (start as usize).min(source.len());
    let e = (end as usize).min(source.len()).max(s);
    let mut s_clamped = s;
    while s_clamped < source.len() && !source.is_char_boundary(s_clamped) {
        s_clamped += 1;
    }
    let mut e_clamped = e;
    while e_clamped > s_clamped && !source.is_char_boundary(e_clamped) {
        e_clamped -= 1;
    }
    &source[s_clamped..e_clamped]
}

fn collapse_ws(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fn_signature(item: &Item, f: &FnItem, source: &str) -> String {
    let end = f
        .body
        .as_ref()
        .map(|b| b.span.start)
        .unwrap_or(item.span.end);
    collapse_ws(slice_span(source, item.span.start, end))
}

fn struct_signature(item: &Item, s: &StructItem, source: &str) -> String {
    let header_end = match &s.body {
        StructBody::Named(fields) => fields.first().map(|f| f.span.start).unwrap_or(item.span.end),
        StructBody::Tuple(fields) => fields.first().map(|f| f.span.start).unwrap_or(item.span.end),
        StructBody::Unit => item.span.end,
    };
    match &s.body {
        StructBody::Named(fields) if !fields.is_empty() => {
            let head = collapse_ws(slice_span(source, item.span.start, header_end));
            let body = fields
                .iter()
                .map(|f| collapse_ws(slice_span(source, f.span.start, f.span.end)))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{head} {body} }}")
        }
        _ => collapse_ws(slice_span(source, item.span.start, item.span.end)),
    }
}

fn enum_signature(item: &Item, e: &EnumItem, source: &str) -> String {
    let Some(first) = e.variants.first() else {
        return collapse_ws(slice_span(source, item.span.start, item.span.end));
    };
    let head = collapse_ws(slice_span(source, item.span.start, first.span.start));
    let variants = e
        .variants
        .iter()
        .map(|v| collapse_ws(slice_span(source, v.span.start, v.span.end)))
        .collect::<Vec<_>>()
        .join(", ");
    format!("{head} {variants} }}")
}

fn capability_signature(item: &Item, c: &CapabilityItem, source: &str) -> String {
    let end = c
        .items
        .first()
        .map(|first| first.span.start)
        .unwrap_or(item.span.end);
    collapse_ws(slice_span(source, item.span.start, end))
        .trim_end_matches('{')
        .trim()
        .to_owned()
}

fn trait_signature(item: &Item, t: &TraitItem, source: &str) -> String {
    let end = t
        .items
        .first()
        .map(|first| first.span.start)
        .unwrap_or(item.span.end);
    collapse_ws(slice_span(source, item.span.start, end))
        .trim_end_matches('{')
        .trim()
        .to_owned()
}

fn impl_name(im: &ImplItem, source: &str) -> String {
    let target = collapse_ws(slice_span(source, im.target.span.start, im.target.span.end));
    if let Some(tr) = &im.trait_ref {
        let trait_str = collapse_ws(slice_span(source, tr.span.start, tr.span.end));
        format!("{trait_str} for {target}")
    } else {
        target
    }
}

fn impl_signature(item: &Item, im: &ImplItem, source: &str) -> String {
    let end = im
        .items
        .first()
        .map(|first| first.span.start)
        .unwrap_or(item.span.end);
    collapse_ws(slice_span(source, item.span.start, end))
        .trim_end_matches('{')
        .trim()
        .to_owned()
}

fn extern_name(ext: &ExternItem) -> String {
    if ext.items.len() == 1 {
        if let ItemKind::Fn(f) = &ext.items[0].kind {
            return f.name.name.clone();
        }
    }
    ext.abi.clone().unwrap_or_else(|| "c".to_owned())
}

fn extern_signature(item: &Item, ext: &ExternItem, source: &str) -> String {
    if ext.is_block {
        let end = ext
            .items
            .first()
            .map(|first| first.span.start)
            .unwrap_or(item.span.end);
        collapse_ws(slice_span(source, item.span.start, end))
            .trim_end_matches('{')
            .trim()
            .to_owned()
    } else {
        collapse_ws(slice_span(source, item.span.start, item.span.end))
    }
}

fn mod_signature(item: &Item, m: &ModItem, source: &str) -> String {
    let end = m
        .body
        .as_deref()
        .and_then(|items| items.first())
        .map(|first| first.span.start)
        .unwrap_or(item.span.end);
    collapse_ws(slice_span(source, item.span.start, end))
        .trim_end_matches('{')
        .trim()
        .to_owned()
}

fn format_human(packages: &[PackageInfo], files: &[MappedFile], show_sig: bool) -> String {
    let mut out = String::new();
    if !packages.is_empty() {
        out.push_str("Packages:\n");
        for pkg in packages {
            let entry = pkg.entry.as_deref().unwrap_or("-");
            out.push_str(&format!(
                "  {} {} ({}, entry: {entry})\n",
                pkg.name, pkg.version, pkg.rel_root
            ));
        }
        out.push('\n');
    }
    for file in files {
        let pkg_tag = file
            .package
            .as_deref()
            .map(|p| format!(" [{p}]"))
            .unwrap_or_default();
        let err_tag = if file.parse_errors > 0 {
            format!(", {} parse error(s)", file.parse_errors)
        } else {
            String::new()
        };
        out.push_str(&format!(
            "{}{pkg_tag} ({} B, {} lines{err_tag})\n",
            file.path, file.bytes, file.lines
        ));
        for item in &file.items {
            write_item_human(&mut out, item, show_sig, "  ");
        }
    }
    if files.is_empty() {
        out.push_str("No matching .slime files.\n");
    }
    out
}

fn write_item_human(out: &mut String, item: &MappedItem, show_sig: bool, indent: &str) {
    let attrs = if item.attrs.is_empty() {
        String::new()
    } else {
        format!("{} ", item.attrs.join(" "))
    };
    let label = if show_sig {
        item.signature.clone()
    } else {
        format!("{attrs}{} {}", item.kind, item.name)
    };
    out.push_str(&format!(
        "{indent}L{}-L{} [B{}..{}] {label}\n",
        item.line_start, item.line_end, item.byte_start, item.byte_end
    ));
    let child_indent = format!("{indent}  ");
    for child in &item.children {
        write_item_human(out, child, show_sig, &child_indent);
    }
}

fn quote(s: &str) -> String {
    format!("\"{}\"", json_escape(s))
}

fn format_json(
    root: &Path,
    packages: &[PackageInfo],
    files: &[MappedFile],
    show_sig: bool,
) -> String {
    let pkgs_json = packages
        .iter()
        .map(|p| {
            let entry = p.entry.as_deref().map(quote).unwrap_or_else(|| "null".into());
            format!(
                r#"{{"name":{},"version":{},"root":{},"entry":{entry}}}"#,
                quote(&p.name),
                quote(&p.version),
                quote(&p.rel_root)
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let files_json = files
        .iter()
        .map(|f| {
            let pkg = f
                .package
                .as_deref()
                .map(quote)
                .unwrap_or_else(|| "null".into());
            let items = f
                .items
                .iter()
                .map(|item| item_to_json(item, show_sig))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                r#"{{"path":{},"package":{pkg},"bytes":{},"lines":{},"parse_errors":{},"items":[{items}]}}"#,
                quote(&f.path),
                f.bytes,
                f.lines,
                f.parse_errors
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"schema_version":1,"root":{},"show_sig":{show_sig},"packages":[{pkgs_json}],"files":[{files_json}]}}"#,
        quote(&root.to_string_lossy().replace('\\', "/"))
    )
}

fn item_to_json(item: &MappedItem, show_sig: bool) -> String {
    let attrs = item
        .attrs
        .iter()
        .map(|a| quote(a))
        .collect::<Vec<_>>()
        .join(",");
    let sig_field = if show_sig {
        format!(",\"signature\":{}", quote(&item.signature))
    } else {
        String::new()
    };
    let children = item
        .children
        .iter()
        .map(|c| item_to_json(c, show_sig))
        .collect::<Vec<_>>()
        .join(",");
    format!(
        r#"{{"kind":{},"name":{},"vis":{},"attrs":[{attrs}],"byte_range":[{},{}],"line_range":[{},{}]{sig_field},"children":[{children}]}}"#,
        quote(item.kind),
        quote(&item.name),
        quote(item.vis),
        item.byte_start,
        item.byte_end,
        item.line_start,
        item.line_end
    )
}

//! Expand package-local includes per translation unit. Use the C lexer for
//! directive boundaries so strings and block comments cannot name files.

use super::lex;
use crate::PortError;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(Default)]
pub(super) struct Expanded {
    pub source: String,
    /// Generated line number (one-based) to the physical header.
    headers: BTreeMap<usize, PathBuf>,
}

impl Expanded {
    pub fn header(&self, line: usize) -> Option<&Path> {
        self.headers.get(&line).map(PathBuf::as_path)
    }
}

#[derive(Default)]
struct Processor {
    root: PathBuf,
    once: BTreeSet<PathBuf>,
    active: BTreeSet<PathBuf>,
    defined: BTreeSet<String>,
    output: Expanded,
    lines: usize,
}

pub(super) fn expand(root: &Path, label: &str, src: &str) -> Result<Expanded, PortError> {
    let mut state = Processor {
        root: root.canonicalize()?,
        ..Processor::default()
    };
    state
        .include(Path::new(label), src)
        .map_err(|(line, message)| PortError::Parse {
            lang: crate::SourceLang::C,
            file: label.to_owned(),
            line,
            message,
        })?;
    Ok(state.output)
}

type Error = (usize, String);

struct Directive {
    line: usize,
    end: usize,
    key: String,
    args: String,
}

impl Processor {
    fn include(&mut self, path: &Path, src: &str) -> Result<(), Error> {
        if self.once.contains(path) {
            return Ok(());
        }
        let mut directives = Vec::new();
        lex::scan(src, |line, end, raw| {
            let pos = raw
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(raw.len());
            directives.push(Directive {
                line,
                end,
                key: raw[..pos].to_owned(),
                args: lex::strip_inline_comment(raw[pos..].trim()).to_owned(),
            });
        })?;
        // A guarded header may re-enter itself through a second header.
        if !self.active.insert(path.to_owned()) {
            if let [guard, def, ..] = directives.as_slice() {
                if guard.key == "ifndef"
                    && def.key == "define"
                    && def.args == guard.args
                    && self.defined.contains(&guard.args)
                {
                    return Ok(());
                }
            }
            return Err((1, format!("unguarded include cycle at {}", path.display())));
        }
        let mut enabled = true;
        let mut stack = Vec::new();
        let mut source = src.lines();
        let mut next = 1;
        for directive in directives {
            let Directive {
                line,
                end,
                key,
                args,
            } = directive;
            for row in source.by_ref().take(line - next) {
                if enabled {
                    self.emit(path, row);
                }
            }
            for _ in line..=end {
                source.next();
            }
            next = end + 1;
            match key.as_str() {
                "ifndef" | "ifdef" | "if" => {
                    let cond = enabled
                        && match key.as_str() {
                            "ifndef" => !self.defined.contains(&args),
                            "ifdef" => self.defined.contains(&args),
                            _ => self
                                .condition(&args)
                                .ok_or((line, format!("unsupported C condition: {args}")))?,
                        };
                    stack.push((enabled, cond));
                    enabled = cond;
                }
                "elif" | "else" => {
                    let Some((outer, taken)) = stack.last_mut() else {
                        return Err((line, format!("unexpected #{key}")));
                    };
                    enabled = *outer
                        && !*taken
                        && (key == "else"
                            || self
                                .condition(&args)
                                .ok_or((line, format!("unsupported C condition: {args}")))?);
                    *taken |= enabled;
                }
                "endif" => {
                    enabled = stack.pop().ok_or((line, "unexpected #endif".into()))?.0;
                }
                _ if !enabled => {}
                "include" => {
                    if args.starts_with('<') && args.ends_with('>') {
                        // System includes use the reader's built-in C type mappings.
                        continue;
                    }
                    let name = args
                        .strip_prefix('"')
                        .and_then(|s| s.strip_suffix('"'))
                        .ok_or((line, format!("unsupported #include {args}")))?;
                    self.header(path, line, name)?;
                }
                "pragma" if args == "once" => {
                    self.once.insert(path.to_owned());
                }
                "define" => {
                    let name = args
                        .split(|c: char| c.is_whitespace() || c == '(')
                        .next()
                        .unwrap_or("");
                    self.defined.insert(name.to_owned());
                    self.emit(path, &format!("#define {args}"));
                }
                "error" | "undef" => return Err((line, format!("unsupported #{key} {args}"))),
                _ => self.emit(path, &format!("#{key} {args}")),
            }
        }
        if !stack.is_empty() {
            return Err((next, "missing #endif".into()));
        }
        for row in source {
            self.emit(path, row);
        }
        self.active.remove(path);
        Ok(())
    }

    fn condition(&self, expr: &str) -> Option<bool> {
        if let Ok(n) = expr.parse::<i64>() {
            return Some(n != 0);
        }
        let negated = expr.starts_with('!');
        let expr = expr.strip_prefix('!').unwrap_or(expr).trim();
        // The reader always targets C. An undefined __cplusplus expands to
        // zero in #if, including the guards around extern "C" blocks.
        if expr == "__cplusplus" && !self.defined.contains(expr) {
            return Some(negated);
        }
        let rest = expr.strip_prefix("defined")?.trim();
        let name = rest
            .strip_prefix('(')
            .and_then(|s| s.strip_suffix(')'))
            .unwrap_or(rest)
            .trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return None;
        }
        Some(self.defined.contains(name) != negated)
    }

    fn header(&mut self, path: &Path, line: usize, name: &str) -> Result<(), Error> {
        let candidate = self
            .root
            .join(path)
            .parent()
            .map(|p| p.join(name))
            .and_then(|p| p.canonicalize().ok())
            .filter(|p| !Path::new(name).is_absolute() && p.starts_with(&self.root) && p.is_file())
            .ok_or((line, format!("missing or non-local C header {name}")))?;
        let input =
            fs::read_to_string(&candidate).map_err(|err| (line, format!("read {name}: {err}")))?;
        let relative = candidate
            .strip_prefix(&self.root)
            .expect("checked local header");
        self.include(relative, &input)
    }

    fn emit(&mut self, path: &Path, row: &str) {
        self.lines += 1;
        if self.active.len() > 1 {
            self.output.headers.insert(self.lines, path.to_owned());
        }
        self.output.source.push_str(row);
        self.output.source.push('\n');
    }
}

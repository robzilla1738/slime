//! Map Slime byte spans to LLVM source locations before the optimizer runs.
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

use crate::{CodegenError, CodegenOptions, OptLevel, Target};
use slime_diagnostics::{FileId, SourceMap};
use slime_mir::{Function, Span, Type};

fn escape(value: &str) -> String {
    let mut out = String::new();
    for byte in value.bytes() {
        match byte {
            b' '..=b'!' | b'#'..=b'[' | b']'..=b'~' => out.push(char::from(byte)),
            _ => {
                let _ = write!(out, "\\{byte:02X}");
            }
        }
    }
    out
}

pub(crate) struct DebugInfo<'a> {
    sources: &'a SourceMap,
    files: HashMap<FileId, usize>,
    nodes: Vec<String>,
    types: HashMap<Type, usize>,
    unit: usize,
    optimized: bool,
    native: bool,
    function: Span,
    scopes: Vec<(Span, usize)>,
    locations: HashMap<(u32, u32), usize>,
}

impl<'a> DebugInfo<'a> {
    pub fn new(sources: &'a SourceMap, opts: &CodegenOptions) -> Result<Self, CodegenError> {
        let mut info = Self {
            sources,
            files: HashMap::new(),
            nodes: Vec::new(),
            types: HashMap::new(),
            unit: 0,
            optimized: opts.opt_level != OptLevel::O0,
            native: opts.target == Target::Native,
            function: Span::synthetic(),
            scopes: Vec::new(),
            locations: HashMap::new(),
        };
        let mut first = None;
        for file in sources.files() {
            let path = Path::new(file.name());
            let full = path.canonicalize().unwrap_or_else(|_| path.to_owned());
            let (filename, directory) = if info.native {
                (
                    full.file_name().unwrap_or_default(),
                    full.parent().unwrap_or(Path::new("")).as_os_str(),
                )
            } else {
                (full.as_os_str(), std::ffi::OsStr::new(""))
            };
            let name = escape(&filename.to_string_lossy());
            let dir = escape(&directory.to_string_lossy());
            let id = info.node(format!(
                "!DIFile(filename: \"{name}\", directory: \"{dir}\")"
            ));
            first.get_or_insert(id);
            info.files.insert(file.id(), id);
        }
        let first = first.ok_or_else(|| CodegenError::new("debug build needs source files"))?;
        info.unit = info.node(format!(
            "distinct !DICompileUnit(language: DW_LANG_C, file: !{first}, producer: \"Slime\", isOptimized: {}, runtimeVersion: 0, emissionKind: FullDebug)",
            info.optimized
        ));
        Ok(info)
    }

    pub(crate) fn add_raw_node(&mut self, text: String) -> usize {
        self.node(text)
    }

    pub(crate) fn add_raw_node_with_id(&mut self, text: impl FnOnce(usize) -> String) -> usize {
        self.node(text(self.nodes.len()))
    }

    fn node(&mut self, text: String) -> usize {
        self.nodes.push(text);
        self.nodes.len() - 1
    }

    // Omit types without a faithful debugger representation. In particular,
    // a Slime table handle is not a pointer to its first stored element.
    fn scalar(&mut self, ty: &Type) -> Option<usize> {
        if let Some(id) = self.types.get(ty) {
            return Some(*id);
        }
        let (name, bits, encoding) = match ty {
            Type::Bool => ("bool", 8, "boolean"),
            Type::I32 => ("i32", 32, "signed"),
            Type::I64 => ("i64", 64, "signed"),
            Type::U32 => ("u32", 32, "unsigned"),
            Type::U64 => ("u64", 64, "unsigned"),
            Type::F32 => ("f32", 32, "float"),
            Type::F64 => ("f64", 64, "float"),
            _ => return None,
        };
        let id = self.node(format!(
            "!DIBasicType(name: \"{name}\", size: {bits}, encoding: DW_ATE_{encoding})"
        ));
        self.types.insert(ty.clone(), id);
        Some(id)
    }

    fn scope(&self, span: Span) -> usize {
        self.scopes
            .iter()
            .rev()
            .find(|(s, _)| s.file == span.file && s.start <= span.start && span.end <= s.end)
            .unwrap_or(&self.scopes[0])
            .1
    }

    pub fn begin_function(&mut self, f: &Function) -> Result<String, CodegenError> {
        self.scopes.clear();
        self.locations.clear();
        self.function = f.span;
        let source = self
            .sources
            .get(FileId(f.span.file))
            .ok_or_else(|| CodegenError::new(format!("missing debug source for {}", f.name)))?;
        let file = *self
            .files
            .get(&FileId(f.span.file))
            .ok_or_else(|| CodegenError::new(format!("missing debug file for {}", f.name)))?;
        let line = source.line_col(f.span.start).line;
        let signature = std::iter::once(&f.ret_ty)
            .chain(f.param_locals().iter().map(|p| &p.ty))
            .map(|ty| {
                self.scalar(ty)
                    .map_or_else(|| "null".to_owned(), |n| format!("!{n}"))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let ty = self.node(format!("!DISubroutineType(types: !{{{signature}}})"));
        let symbol = escape(&f.name);
        let name = if symbol.starts_with("__pkg_") {
            symbol.rsplit("__").next().unwrap_or(&symbol)
        } else {
            &symbol
        };
        let flags = if self.optimized {
            "DISPFlagDefinition | DISPFlagOptimized"
        } else {
            "DISPFlagDefinition"
        };
        let subprogram = self.node(format!(
            "distinct !DISubprogram(name: \"{name}\", linkageName: \"{symbol}\", scope: !{file}, file: !{file}, line: {line}, type: !{ty}, scopeLine: {line}, spFlags: {flags}, unit: !{})",
            self.unit
        ));
        self.scopes.push((f.span, subprogram));
        // HIR lowering records outer blocks before entering nested scopes.
        for &span in &f.lexical_scopes {
            if span.file != f.span.file {
                continue;
            }
            let parent = self.scope(span);
            let pos = source.line_col(span.start);
            let block = self.node(format!(
                "distinct !DILexicalBlock(scope: !{parent}, file: !{file}, line: {}, column: {})",
                pos.line, pos.column
            ));
            self.scopes.push((span, block));
        }
        let attrs = if self.optimized {
            ""
        } else {
            " noinline optnone \"frame-pointer\"=\"all\""
        };
        Ok(format!("{attrs} !dbg !{subprogram}"))
    }

    fn location(&mut self, span: Span) -> usize {
        let span = if span.is_synthetic()
            || self.sources.get(FileId(span.file)).is_none()
        {
            self.function
        } else {
            span
        };
        if let Some(&id) = self.locations.get(&(span.file, span.start)) {
            return id;
        }
        let source = self
            .sources
            .get(FileId(span.file))
            .expect("validated function source");
        let pos = source.line_col(span.start);
        let scope = if span.file == self.function.file {
            self.scope(span)
        } else {
            let file = self.files[&FileId(span.file)];
            let parent = self.scopes[0].1;
            self.node(format!(
                "distinct !DILexicalBlock(scope: !{parent}, file: !{file}, line: {}, column: {})",
                pos.line, pos.column
            ))
        };
        let id = self.node(format!(
            "!DILocation(line: {}, column: {}, scope: !{scope})",
            pos.line, pos.column
        ));
        self.locations.insert((span.file, span.start), id);
        id
    }

    pub fn declare_locals(&mut self, f: &Function, out: &mut String) {
        if !self.native {
            return;
        }
        let file = self.files[&FileId(f.span.file)];
        let source = self
            .sources
            .get(FileId(f.span.file))
            .expect("validated function source");
        for (index, local) in f.locals.iter().enumerate() {
            if local.is_temporary {
                continue;
            }
            let Some(ty) = self.scalar(&local.ty) else {
                continue;
            };
            let name = escape(&local.name);
            let arg = if index < f.param_count {
                format!(", arg: {}", index + 1)
            } else {
                String::new()
            };
            let scope = self.scope(local.span);
            let line = source.line_col(local.span.start).line;
            let var = self.node(format!("!DILocalVariable(name: \"{name}\"{arg}, scope: !{scope}, file: !{file}, line: {line}, type: !{ty})"));
            let loc = self.location(local.span);
            let _ = writeln!(out, "  call void @llvm.dbg.declare(metadata ptr %l{index}, metadata !{var}, metadata !DIExpression()), !dbg !{loc}");
        }
    }

    pub fn annotate(&mut self, out: &mut String, start: usize, span: Span) {
        if start == out.len() {
            return;
        }
        let loc = self.location(span);
        let code = out.split_off(start);
        let mut in_switch = false;
        for line in code.lines() {
            out.push_str(line);
            let text = line.trim();
            if text.starts_with("switch ") {
                in_switch = true;
            }
            if text == "]" {
                in_switch = false;
            }
            if !in_switch && !text.is_empty() && !text.ends_with(':') && !text.starts_with(';') {
                let _ = write!(out, ", !dbg !{loc}");
            }
            out.push('\n');
        }
    }

    pub fn finish(mut self, out: &mut String) {
        if self.native {
            out.push_str("declare void @llvm.dbg.declare(metadata, metadata, metadata)\n");
        }
        let dwarf = self.node("!{i32 2, !\"Dwarf Version\", i32 4}".into());
        let debug = self.node("!{i32 2, !\"Debug Info Version\", i32 3}".into());
        let _ = writeln!(out, "!llvm.dbg.cu = !{{!{}}}", self.unit);
        let _ = writeln!(out, "!llvm.module.flags = !{{!{dwarf}, !{debug}}}");
        for (id, node) in self.nodes.iter().enumerate() {
            let _ = writeln!(out, "!{id} = {node}");
        }
    }
}

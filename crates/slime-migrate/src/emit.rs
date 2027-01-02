//! Shared emitter state for translating a parsed Rust AST into readable Slime source text.

use crate::comments::{CommentCursor, SourceComment};
use crate::index::CrateIndex;
use crate::keywords::MigrateDiag;
use crate::safety::SafetyObligation;
use std::collections::{BTreeMap, BTreeSet};

/// Tracks a local binding's simplified Slime type and safe Rust reference depth.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalInfo {
    /// Simplified Slime type name (e.g. `u32`, `bool`, `str`, `Token`).
    pub ty: String,
    /// Number of safe, non-raw Rust `&`/`&mut` reference layers stripped on binding.
    pub safe_ref_depth: usize,
    /// True for a direct mutable reference parameter, not a mutable local.
    pub mut_reference: bool,
}

/// Per-function translation record used for exact coverage reporting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FnRecord {
    /// Qualified function or test name within the module.
    pub name: String,
    /// 1-based line number in the original Rust source file.
    pub line: usize,
    /// True when the function carried `#[test]` or lived in a test module/file.
    pub is_test: bool,
    /// True when translated with zero `M_*` manual-review diagnostics.
    pub clean: bool,
    /// Exact diagnostic codes triggered inside this function (empty when `clean`).
    pub diag_codes: Vec<String>,
}

/// Active emission context shared across item, statement, and expression emitters.
pub struct Emitter {
    pub(crate) text_bound: crate::emit_item::into_text::TextBound,
    pub(crate) shadowed_fn_traits: BTreeSet<String>,
    pub(crate) hasher: crate::emit_item::hasher::Hasher,
    pub(crate) owned_iter: crate::emit_item::owned_iter::OwnedIter,
    pub(crate) text_parsers: BTreeMap<String, String>,
    pub(crate) display_paths: BTreeSet<String>,
    /// Helpers needed in this module, isolated across nested modules.
    pub(crate) float_casts: crate::emit_expr::float_cast::FloatCasts,
    pub(crate) cast_prefix: String,
    pub(crate) text_prefix: String,
    pub(crate) text_helpers: crate::emit_expr::utf8::TextHelpers,
    pub(crate) debug_fmt: crate::emit_expr::debug_fmt::DebugFmt,
    /// Active `OnceLock<T>` names lowered to `@once const` in the current scope.
    pub(crate) once_lock_inits: BTreeMap<String, syn::Expr>,
    /// Names of `OnceLock<T>` / `LazyLock<T>` bindings lowered to `@once const` in scope.
    pub(crate) once_rewrites: BTreeSet<String>,
    /// Names of `LazyLock<T>` bindings lowered to `@once const` (deref `*NAME` -> `NAME`).
    pub(crate) lazy_deref_names: BTreeSet<String>,
    /// True while emitting a `const` / `static` initializer so fixed-width integer
    /// literal casts can fold to compile-time Slime integer literals.
    pub(crate) in_const_expr: bool,
    /// Variants brought into scope by `use EnumName::*;` (`Variant -> EnumName.Variant`).
    pub(crate) enum_glob_variants: BTreeMap<String, String>,
    /// Names explicitly bound by non-glob `use` items so later globs never override them.
    pub(crate) enum_explicit_variants: BTreeSet<String>,
    /// Output Slime buffer.
    pub out: String,
    /// Current nesting depth (4 spaces per level).
    pub indent: usize,
    /// Source comment stream for exact comment preservation.
    pub comments: CommentCursor,
    /// Collected manual-review diagnostics.
    pub diagnostics: Vec<MigrateDiag>,
    /// Collected `unsafe` / FFI safety obligations.
    pub obligations: Vec<SafetyObligation>,
    /// Pending obligations emitted inside sub-expressions, flushed immediately above the enclosing stmt.
    pub pending_obligations: Vec<SafetyObligation>,
    /// Per-function translation outcomes.
    pub fn_records: Vec<FnRecord>,
    /// Names of local `macro_rules!` expanded out of the AST.
    pub macros_expanded: usize,
    /// True when any `unsafe`, `extern "C"`, or raw pointer construct was seen.
    pub uses_trusted: bool,
    /// Current `impl` target type name (used to substitute `Self` where helpful).
    pub self_ty_name: Option<String>,
    /// Active function nesting stack `(name, unique_diag_codes)` for exact accounting.
    pub fn_stack: Vec<(String, BTreeSet<String>)>,
    /// Running counter for unique `@slime-obligation` ids.
    pub obligation_counter: usize,
    /// True when translating inside a `#[cfg(test)]` module or test file.
    pub in_test_context: bool,
    /// True when translating inside a trait declaration body.
    pub in_trait: bool,
    /// True when translating inside a trait `impl Trait for T` block.
    pub in_trait_impl: bool,
    /// Type names declared in this module that are marked `view struct`.
    pub view_types: BTreeSet<String>,
    /// Scoped map of local/parameter names to their simplified Slime type and safe-ref depth.
    pub local_types: Vec<BTreeMap<String, LocalInfo>>,
    /// Lightweight same-file/same-crate type index for exact inference and struct update expansion.
    pub index: CrateIndex,
    /// Crate-relative module path (e.g. `pkg::foo::bar`) for `module_path!()`.
    pub module_path: String,
    /// Rewrites for `crate.<item>` imports to break `crate -> mod -> crate` cycles.
    pub crate_use_rewrites: BTreeMap<String, String>,
    /// Top-level item indices in `lib.rs` extracted into `_crate_root.slime` to break cycles.
    pub skip_root_items: BTreeSet<usize>,
    /// When set, emit only these top-level item indices (used for `_crate_root.slime`).
    pub only_items: Option<BTreeSet<usize>>,
    /// True when emitting inside an `unsafe` block/fn (keeps `M_DEREF` active).
    pub in_unsafe: bool,
    /// Set to `true` when `emit_file` emits a `mod _crate_root` stub header.
    pub extra_root_mod: bool,
    /// Set to `true` when `_crate_root` must be `pub mod _crate_root` (no private items leaked).
    pub extra_root_mod_pub: bool,
    /// Full Slime module path of the extracted `_crate_root` module (defaults to `crate._crate_root`).
    pub extra_root_mod_path: String,
    /// Additional extracted sibling shared module declarations `(is_pub, mod_name)`.
    pub extra_sibling_mods: Vec<(bool, String)>,
    /// Private child `mod name;` declarations promoted to `pub mod name` to break facade cycles.
    pub extra_pub_mods: BTreeSet<String>,
    /// Private top-level declarations in a private module promoted to `pub` for its inline child `mod`s.
    pub(crate) promote_for_child: BTreeSet<String>,
    /// Local module re-export shims (`alias -> crate-relative target mod dot-path`).
    pub(crate) local_mod_aliases: BTreeMap<String, String>,
    /// Parent module's private imports forwarded into an inline child `mod` (`name -> source path`).
    pub(crate) parent_private_imports: BTreeMap<String, String>,
    /// Additional `use <path>` lines emitted right after module declarations (for sibling cycle breaks).
    pub extra_header_uses: Vec<String>,
    /// Expanded parent `use` lines replacing `use super.*` in direct children to break `parent <-> child` cycles.
    pub super_glob_lines: Option<Vec<String>>,
    pub(crate) inline_scope: crate::parent_imports::InlineScope,
    /// Items re-exported from `_crate_root` when extracted from `lib.rs`.
    pub extra_root_reexports: Vec<String>,
    /// Private items re-exported from `_crate_root` when extracted from `lib.rs`.
    pub extra_root_priv_reexports: Vec<String>,
    /// Inline modules extracted into `_crate_root` as `(is_pub, name)`.
    pub extra_root_mods: Vec<(bool, String)>,
    /// True when emitting the crate root file (`src/lib.rs` or `src/main.rs`).
    pub is_root_file: bool,
    /// Known module paths across the crate (dotted relative to crate root, e.g. `forms.cleanup`).
    pub known_modules: BTreeSet<String>,
    /// External path dependency names declared in `Cargo.toml` (prevents hijacking dep `use` imports).
    pub dep_names: BTreeSet<String>,
    /// Names declared locally at the top level of the active file (prevents module-shim shadowing).
    pub file_local_names: BTreeSet<String>,
    /// Potential overrides of standard slice operations before autoderef.
    pub(crate) dispatch: SequenceDispatch,
    /// External path dependency names referenced via Rust-2018+ `dep::...` without `use dep::...`.
    pub implicit_dep_mods: Vec<String>,
}

impl Emitter {
    /// Creates an emitter primed with `src` comments.
    pub fn new(src: &str, in_test_context: bool) -> Self {
        // Reserve a prefix outside source identifiers, including locals and
        // imported names. A single scan also handles long underscore runs.
        let fresh_prefix = |base: &str| {
            let mut prefix = base.to_owned();
            if let Some(longest) = src.split(base).skip(1)
                .map(|rest| rest.bytes().take_while(|b| *b == b'_').count()).max()
            {
                prefix.push_str(&"_".repeat(longest + 1));
            }
            prefix
        };
        Self {
            text_bound: Default::default(),
            shadowed_fn_traits: BTreeSet::new(),
            display_paths: BTreeSet::new(),
            text_parsers: BTreeMap::new(),
            owned_iter: Default::default(),
            hasher: Default::default(),
            float_casts: Default::default(),
            cast_prefix: fresh_prefix("__migrate_trunc"),
            text_prefix: fresh_prefix("__migrate_utf8"),
            text_helpers: Default::default(),
            debug_fmt: Default::default(),
            once_lock_inits: BTreeMap::new(),
            once_rewrites: BTreeSet::new(),
            lazy_deref_names: BTreeSet::new(),
            in_const_expr: false,
            enum_glob_variants: BTreeMap::new(),
            enum_explicit_variants: BTreeSet::new(),
            out: String::with_capacity(src.len()),
            indent: 0,
            comments: CommentCursor::scan(src),
            diagnostics: Vec::new(),
            obligations: Vec::new(),
            pending_obligations: Vec::new(),
            fn_records: Vec::new(),
            macros_expanded: 0,
            uses_trusted: false,
            self_ty_name: None,
            fn_stack: Vec::new(),
            obligation_counter: 0,
            in_test_context,
            in_trait: false,
            in_trait_impl: false,
            view_types: BTreeSet::new(),
            local_types: vec![BTreeMap::new()],
            index: CrateIndex::default(),
            module_path: String::new(),
            crate_use_rewrites: BTreeMap::new(),
            skip_root_items: BTreeSet::new(),
            only_items: None,
            in_unsafe: false,
            extra_root_mod: false,
            extra_root_mod_pub: false,
            extra_root_mod_path: "crate._crate_root".to_owned(),
            extra_sibling_mods: Vec::new(),
            extra_pub_mods: BTreeSet::new(),
            promote_for_child: BTreeSet::new(),
            local_mod_aliases: BTreeMap::new(),
            parent_private_imports: BTreeMap::new(),
            extra_header_uses: Vec::new(),
            super_glob_lines: None,
            inline_scope: Default::default(),
            extra_root_reexports: Vec::new(),
            extra_root_priv_reexports: Vec::new(),
            extra_root_mods: Vec::new(),
            is_root_file: false,
            known_modules: BTreeSet::new(),
            dep_names: BTreeSet::new(),
            file_local_names: BTreeSet::new(),
            dispatch: SequenceDispatch::default(),
            implicit_dep_mods: Vec::new(),
        }
    }

    /// Returns the crate-relative dotted module path for the currently emitting module.
    pub(crate) fn file_mod_dot(&self) -> String {
        match self.module_path.split_once("::") {
            Some((_, rest)) => rest.replace("::", "."),
            None => String::new(),
        }
    }

    /// Pushes a new local-type scope for a function or block.
    pub fn push_type_scope(&mut self) {
        self.local_types.push(BTreeMap::new());
    }

    /// Pops the innermost local-type scope.
    pub fn pop_type_scope(&mut self) {
        if self.local_types.len() > 1 {
            self.local_types.pop();
        }
    }

    /// Records a binding's simplified Slime type in the active scope.
    pub fn bind_local_type(&mut self, name: impl Into<String>, ty: impl Into<String>) {
        self.bind_local_info(name, ty, 0);
    }

    /// Records a binding's simplified Slime type and safe Rust reference depth.
    pub fn bind_local_info(
        &mut self,
        name: impl Into<String>,
        ty: impl Into<String>,
        safe_ref_depth: usize,
    ) {
        self.bind_reference(name, ty, safe_ref_depth, false);
    }

    pub(crate) fn bind_reference(
        &mut self,
        name: impl Into<String>,
        ty: impl Into<String>,
        safe_ref_depth: usize,
        mut_reference: bool,
    ) {
        if let Some(scope) = self.local_types.last_mut() {
            scope.insert(
                name.into(),
                LocalInfo {
                    ty: ty.into(),
                    safe_ref_depth,
                    mut_reference,
                },
            );
        }
    }

    /// Looks up a binding's simplified Slime type from innermost to outermost scope.
    pub fn lookup_local_type(&self, name: &str) -> Option<&str> {
        self.lookup_local_info(name).map(|i| i.ty.as_str())
    }

    /// Looks up a binding's full local type and safe-reference info.
    pub fn lookup_local_info(&self, name: &str) -> Option<&LocalInfo> {
        for scope in self.local_types.iter().rev() {
            if let Some(info) = scope.get(name) {
                return Some(info);
            }
        }
        None
    }

    /// Returns the indentation prefix string for the current depth.
    pub fn indent_str(&self) -> String {
        "    ".repeat(self.indent)
    }

    /// Writes `indent_str()` to the output buffer.
    pub fn write_indent(&mut self) {
        for _ in 0..self.indent {
            self.out.push_str("    ");
        }
    }

    /// Returns the innermost active function name, if any.
    pub fn active_fn_name(&self) -> Option<&str> {
        self.fn_stack.last().map(|(n, _)| n.as_str())
    }

    /// Records a manual-review diagnostic attributed to the current function when active.
    pub fn flag(&mut self, code: &str, line: usize, message: impl Into<String>) {
        let fn_name = if let Some((name, codes)) = self.fn_stack.last_mut() {
            codes.insert(code.to_owned());
            Some(name.as_str())
        } else {
            None
        };
        self.diagnostics
            .push(MigrateDiag::new(code, line, fn_name, message));
    }

    /// Emits comments that appeared before `line` in the original source.
    pub fn flush_comments_before(&mut self, line: usize, include_doc: bool) {
        if line == 0 {
            return;
        }
        let comments = self.comments.take_before(line, include_doc);
        self.emit_comment_list(&comments);
    }

    /// Emits any trailing comment on `line` at the end of the current output line.
    pub fn flush_trailing_comment(&mut self, line: usize) {
        if line == 0 {
            return;
        }
        let trailing = self.comments.take_trailing(line);
        let count = trailing.len();
        for c in trailing {
            self.out.push(' ');
            self.out.push_str(&c.text);
        }
        if count > 0 {
            self.comments.record_emitted(count);
        }
    }

    /// Emits a list of preserved comments at the current indentation, counting only written comments.
    pub fn emit_comment_list(&mut self, comments: &[SourceComment]) {
        for c in comments {
            for part in c.text.lines() {
                self.write_indent();
                self.out.push_str(part);
                self.out.push('\n');
            }
        }
        if !comments.is_empty() {
            self.comments.record_emitted(comments.len());
        }
    }

    /// Emits any remaining trailing comments at EOF.
    pub fn flush_eof_comments(&mut self) {
        let rest = self.comments.take_remaining();
        if !rest.is_empty() {
            if !self.out.ends_with('\n') && !self.out.is_empty() {
                self.out.push('\n');
            }
            self.emit_comment_list(&rest);
        }
    }

    /// Records the start of a function or test for per-function accounting.
    pub fn begin_fn(&mut self, name: String) {
        self.fn_stack.push((name, BTreeSet::new()));
    }

    /// Finalizes the active function record with its exact diagnostic codes.
    pub fn end_fn(&mut self, name: String, line: usize, is_test: bool) {
        let codes: Vec<String> = self
            .fn_stack
            .pop()
            .map(|(_, set)| set.into_iter().collect())
            .unwrap_or_default();
        self.fn_records.push(FnRecord {
            name,
            line,
            is_test,
            clean: codes.is_empty(),
            diag_codes: codes,
        });
    }

    /// Records and emits safety obligations as `@slime-obligation(...)` comments.
    pub fn emit_obligations(&mut self, obs: Vec<SafetyObligation>) {
        if obs.is_empty() {
            return;
        }
        self.uses_trusted = true;
        let indent = self.indent_str();
        for ob in obs {
            self.out.push_str(&ob.to_slime_comment(&indent));
            self.obligations.push(ob);
        }
    }

    /// Formats any buffered sub-expression safety obligations as leading comment lines.
    pub fn drain_pending_obligations(&mut self) -> String {
        if self.pending_obligations.is_empty() {
            return String::new();
        }
        let obs = std::mem::take(&mut self.pending_obligations);
        let indent = self.indent_str();
        let mut prefix = String::new();
        self.uses_trusted = true;
        for ob in obs {
            prefix.push_str(&ob.to_slime_comment(&indent));
            self.obligations.push(ob);
        }
        prefix
    }
}

/// The simplified index drops qualifiers and reference depths. Until there
/// is full Rust method resolution, an unresolved import can bring a trait
/// into scope (including as _), or rebind Vec. Inspect block items as well.
#[derive(Default)]
pub(crate) struct SequenceDispatch {
    unresolved: bool,
    methods: BTreeSet<String>,
    module_dot: String,
    index: Option<CrateIndex>,
}

impl SequenceDispatch {
    pub(crate) fn configure(&mut self, module_dot: String, index: CrateIndex) {
        self.module_dot = module_dot;
        self.index = Some(index);
    }

    pub(crate) fn known(&self, method: &syn::Ident) -> bool {
        !self.unresolved && !self.methods.contains(&method.to_string())
    }
}

pub(crate) fn is_collection_import(tree: &syn::UseTree) -> bool {
    fn recognized(tree: &syn::UseTree, prefix: &str) -> bool {
        match tree {
            syn::UseTree::Path(path) => {
                recognized(&path.tree, &format!("{prefix}{}::", path.ident))
            }
            syn::UseTree::Group(group) => group.items.iter().all(|t| recognized(t, prefix)),
            syn::UseTree::Name(name) => matches!(
                (prefix, name.ident.to_string().as_str()),
                ("std::vec::" | "alloc::vec::", "Vec")
                    | ("std::collections::", "HashMap" | "HashSet" | "BTreeMap" | "BTreeSet" | "VecDeque" | "BinaryHeap")
                    | ("alloc::collections::", "BTreeMap" | "BTreeSet" | "VecDeque" | "BinaryHeap")
            ),
            syn::UseTree::Glob(_) | syn::UseTree::Rename(_) => false,
        }
    }
    recognized(tree, "")
}

fn is_safe_std_trait_leaf(path: &str) -> bool {
    matches!(
        path,
        "std.fmt.Write"
            | "core.fmt.Write"
            | "std.fmt.Debug"
            | "core.fmt.Debug"
            | "std.fmt.Display"
            | "core.fmt.Display"
            | "std.io.Read"
            | "std.io.Write"
            | "std.io.BufRead"
            | "std.io.Seek"
            | "std.hash.Hash"
            | "std.hash.Hasher"
            | "core.hash.Hash"
            | "core.hash.Hasher"
            | "std.str.FromStr"
            | "core.str.FromStr"
            | "std.convert.From"
            | "std.convert.Into"
            | "std.convert.TryFrom"
            | "std.convert.AsRef"
            | "core.convert.From"
            | "core.convert.Into"
            | "core.convert.TryFrom"
            | "core.convert.AsRef"
            | "std.error.Error"
            | "core.error.Error"
            | "std.any.Any"
            | "core.any.Any"
    )
}

fn is_safe_std_dispatch_leaf(path: &str, alias: Option<&str>) -> bool {
    if let Some(a) = alias {
        if matches!(
            a,
            "Vec" | "HashMap" | "HashSet" | "BTreeMap" | "BTreeSet"
        ) {
            return false;
        }
        if a == "_" {
            return is_safe_std_trait_leaf(path);
        }
    }
    if is_safe_std_trait_leaf(path) {
        return true;
    }
    matches!(
        path,
        "std.vec.Vec"
            | "alloc.vec.Vec"
            | "std.string.String"
            | "alloc.string.String"
            | "std.collections"
            | "std.collections.self"
            | "std.collections.HashMap"
            | "std.collections.HashSet"
            | "std.collections.BTreeMap"
            | "std.collections.BTreeSet"
            | "std.collections.VecDeque"
            | "std.collections.BinaryHeap"
            | "alloc.collections.BTreeMap"
            | "alloc.collections.BTreeSet"
            | "alloc.collections.VecDeque"
            | "alloc.collections.BinaryHeap"
            | "std.collections.btree_map"
            | "std.collections.btree_set"
            | "std.collections.hash_map"
            | "std.collections.hash_set"
            | "std.collections.vec_deque"
            | "std.collections.binary_heap"
            | "std.collections.btree_map.Entry"
            | "std.collections.hash_map.Entry"
            | "std.collections.btree_set.Entry"
            | "std.collections.hash_set.Entry"
            | "std.fmt"
            | "std.fmt.self"
            | "std.fmt.Arguments"
            | "std.fmt.Formatter"
            | "std.fmt.Result"
            | "core.fmt"
            | "core.fmt.self"
            | "core.fmt.Arguments"
            | "core.fmt.Formatter"
            | "core.fmt.Result"
            | "std.io"
            | "std.io.self"
            | "std.io.BufReader"
            | "std.io.BufWriter"
            | "std.io.SeekFrom"
            | "std.io.Cursor"
            | "std.io.Stdin"
            | "std.io.Stdout"
            | "std.io.Stderr"
            | "std.io.Result"
            | "std.io.Error"
            | "std.io.ErrorKind"
            | "std.fs"
            | "std.fs.self"
            | "std.fs.File"
            | "std.fs.OpenOptions"
            | "std.fs.Metadata"
            | "std.fs.ReadDir"
            | "std.env"
            | "std.env.self"
            | "std.mem"
            | "std.mem.self"
            | "core.mem"
            | "core.mem.self"
            | "std.str"
            | "std.str.self"
            | "core.str"
            | "core.str.self"
            | "std.char"
            | "core.char"
            | "std.slice"
            | "core.slice"
            | "std.ptr"
            | "core.ptr"
            | "std.cmp"
            | "std.cmp.self"
            | "std.cmp.Ordering"
            | "std.cmp.Reverse"
            | "core.cmp"
            | "core.cmp.self"
            | "core.cmp.Ordering"
            | "core.cmp.Reverse"
            | "std.marker"
            | "std.marker.PhantomData"
            | "core.marker"
            | "core.marker.PhantomData"
            | "std.num"
            | "std.num.NonZeroU8"
            | "std.num.NonZeroU16"
            | "std.num.NonZeroU32"
            | "std.num.NonZeroU64"
            | "std.num.NonZeroUsize"
            | "std.num.Wrapping"
            | "core.num"
            | "core.num.NonZeroU8"
            | "core.num.NonZeroU16"
            | "core.num.NonZeroU32"
            | "core.num.NonZeroU64"
            | "core.num.NonZeroUsize"
            | "core.num.Wrapping"
            | "std.path"
            | "std.path.self"
            | "std.path.Path"
            | "std.path.PathBuf"
            | "std.path.Component"
            | "std.time"
            | "std.time.self"
            | "std.time.Duration"
            | "std.time.Instant"
            | "std.time.SystemTime"
            | "std.time.UNIX_EPOCH"
            | "std.sync"
            | "std.sync.self"
            | "std.sync.Arc"
            | "std.sync.Mutex"
            | "std.sync.RwLock"
            | "std.sync.OnceLock"
            | "std.sync.Once"
            | "std.sync.atomic"
            | "std.sync.atomic.AtomicBool"
            | "std.sync.atomic.AtomicI8"
            | "std.sync.atomic.AtomicI16"
            | "std.sync.atomic.AtomicI32"
            | "std.sync.atomic.AtomicI64"
            | "std.sync.atomic.AtomicIsize"
            | "std.sync.atomic.AtomicU8"
            | "std.sync.atomic.AtomicU16"
            | "std.sync.atomic.AtomicU32"
            | "std.sync.atomic.AtomicU64"
            | "std.sync.atomic.AtomicUsize"
            | "std.sync.atomic.Ordering"
            | "std.rc"
            | "std.rc.self"
            | "std.rc.Rc"
            | "std.rc.Weak"
            | "alloc.rc.Rc"
            | "std.cell"
            | "std.cell.self"
            | "std.cell.Cell"
            | "std.cell.RefCell"
            | "std.cell.OnceCell"
            | "core.cell.Cell"
            | "core.cell.RefCell"
            | "core.cell.OnceCell"
            | "std.borrow"
            | "std.borrow.Cow"
            | "alloc.borrow.Cow"
            | "std.hash"
            | "std.hash.self"
            | "core.hash"
            | "core.hash.self"
            | "std.process"
            | "std.process.self"
            | "std.process.Command"
            | "std.process.ExitCode"
            | "std.process.Stdio"
            | "std.process.Output"
            | "std.process.Child"
            | "std.ops"
            | "std.ops.Range"
            | "std.ops.RangeFrom"
            | "std.ops.RangeTo"
            | "std.ops.RangeFull"
            | "std.ops.RangeInclusive"
            | "std.ops.RangeToInclusive"
            | "std.ops.Bound"
            | "std.ops.ControlFlow"
            | "core.ops.Range"
            | "core.ops.RangeFrom"
            | "core.ops.RangeTo"
            | "core.ops.RangeFull"
            | "core.ops.RangeInclusive"
            | "core.ops.RangeToInclusive"
            | "core.ops.Bound"
            | "core.ops.ControlFlow"
            | "std.ffi.OsStr"
            | "std.ffi.OsString"
            | "std.ffi.CString"
            | "std.ffi.CStr"
            | "std.net"
            | "std.net.self"
            | "std.net.SocketAddr"
            | "std.net.IpAddr"
            | "std.net.Ipv4Addr"
            | "std.net.Ipv6Addr"
            | "std.net.TcpStream"
            | "std.net.TcpListener"
            | "std.net.UdpSocket"
            | "std.thread"
            | "std.thread.self"
            | "std.thread.JoinHandle"
    )
}

impl<'ast> syn::visit::Visit<'ast> for SequenceDispatch {
    fn visit_item_use(&mut self, item: &'ast syn::ItemUse) {
        if is_collection_import(&item.tree) {
            return;
        }
        let mut leaves = Vec::new();
        crate::collect_use_leaves(&item.tree, Vec::new(), &mut leaves);
        for leaf in leaves {
            let (path, alias) = leaf
                .split_once(" as ")
                .map_or((leaf.as_str(), None), |(p, a)| (p.trim(), Some(a.trim())));
            if is_safe_std_dispatch_leaf(path, alias) {
                continue;
            }
            if alias.is_some_and(|a| {
                matches!(a, "Vec" | "HashMap" | "HashSet" | "BTreeMap" | "BTreeSet")
            }) {
                self.unresolved = true;
                return;
            }
            if let Some(ref idx) = self.index {
                match idx.classify_crate_import(path, &self.module_dot) {
                    crate::index::CrateImportClass::NonTrait if alias != Some("_") => continue,
                    crate::index::CrateImportClass::NonTrait => {
                        self.unresolved = true;
                        return;
                    }
                    crate::index::CrateImportClass::KnownTraits(ms) => {
                        self.methods.extend(ms);
                        continue;
                    }
                    crate::index::CrateImportClass::Unknown => {}
                }
            }
            self.unresolved = true;
            return;
        }
    }

    fn visit_type_path(&mut self, ty: &'ast syn::TypePath) {
        let path = &ty.path;
        if path.segments.len() > 1 && path.segments.last().is_some_and(|seg| seg.ident == "Vec") {
            self.unresolved |= path.segments.len() != 3
                || !(path.segments[0].ident == "std" || path.segments[0].ident == "alloc")
                || path.segments[1].ident != "vec";
        }
        syn::visit::visit_type_path(self, ty);
    }

    fn visit_trait_item_fn(&mut self, item: &'ast syn::TraitItemFn) {
        self.methods.insert(item.sig.ident.to_string());
        syn::visit::visit_trait_item_fn(self, item);
    }
}

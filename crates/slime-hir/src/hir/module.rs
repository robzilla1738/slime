//! Resolved HIR module and import metadata.

use super::*;

/// Complete resolved HIR module.
#[derive(Clone, Debug)]
pub struct HirModule {
    /// Identity of a standalone embedded module, independent of its source-map file ID.
    pub std_module: Option<String>,
    /// Edition of the primary source.
    pub edition: slime_syntax::Edition,
    /// Base directory for assets declared by each linked source file.
    pub source_roots: HashMap<slime_diagnostics::FileId, std::path::PathBuf>,
    /// Linked files retain their declaring package's edition.
    pub source_editions: HashMap<slime_diagnostics::FileId, slime_syntax::Edition>,
    /// Resource declarations or stage-specific builtins require shader call graph validation.
    pub has_shader_operations: bool,
    /// The builtin `Secret` was resolved, including in uninstantiated templates.
    /// Preserved before transparent MIR lowering erases the wrapper.
    pub has_secrets: bool,
    /// Module ID.
    pub id: ModuleId,
    /// Validated module-level attributes (`@!budget(...)`, etc.).
    pub attrs: ValidatedAttrs,
    /// Top-level items in source order.
    pub items: Vec<HirItem>,
    /// All registered definition metadata indexed by `DefId.0`.
    pub defs: Vec<DefInfo>,
    /// Top-level symbol lookup table (name -> `DefId`).
    pub symbols: HashMap<String, DefId>,
    /// Registered `use` imports.
    pub imports: Vec<HirImport>,
    /// Resolved struct definitions keyed by `DefId`.
    pub structs: HashMap<DefId, HirStruct>,
    /// Resolved enum definitions keyed by `DefId`.
    pub enums: HashMap<DefId, HirEnum>,
    /// Resolved function/method/extern signatures & bodies keyed by `DefId`.
    pub fns: HashMap<DefId, HirFn>,
    /// Resolved trait definitions keyed by `DefId`.
    pub traits: HashMap<DefId, HirTrait>,
    /// Resolved impl blocks in source order.
    pub impls: Vec<HirImpl>,
    /// Resolved capability declarations keyed by name.
    pub capabilities: HashMap<String, HirCapability>,
    /// Resolved type aliases keyed by `DefId`.
    pub type_aliases: HashMap<DefId, HirTypeAlias>,
    /// Resolved constants keyed by `DefId`.
    pub consts: HashMap<DefId, HirConst>,
    /// Source spellings visible to legacy string interpolation diagnostics.
    pub constant_scopes: crate::ModuleScopes,
    /// Resolved tests in source order.
    pub tests: Vec<HirTest>,
    /// Inherent methods indexed by `(target_def_id, method_name) -> fn_def_id`.
    pub inherent_methods: HashMap<(DefId, String), DefId>,
    /// Inherent methods attached by embedded `std/` modules to built-in types.
    pub builtin_inherent_methods: HashMap<(BuiltinSym, String), DefId>,
    /// Trait impl methods indexed by `(target_def_id, method_name) -> (trait_def_id, fn_def_id)`.
    pub trait_impl_methods: HashMap<(DefId, String), (DefId, DefId)>,
    /// All trait impl candidates indexed by `(target_def_id, method_name)`
    /// so ambiguous trait method calls can report every candidate location.
    pub all_trait_impl_methods: HashMap<(DefId, String), Vec<TraitMethodCandidate>>,
    /// All `impl Trait for Type` spans indexed by `(target_def_id, trait_def_id)` for conflict detection.
    pub trait_impls_by_pair: HashMap<(DefId, DefId), Vec<Span>>,
    /// Duplicate inherent method definitions `(target_def_id, method_name, first_span, dup_span)`.
    pub duplicate_inherent_methods: Vec<(DefId, String, Span, Span)>,
    /// Metadata for all locals indexed by `LocalId.0`.
    pub locals: Vec<LocalInfo>,
    /// Const generic parameter reference for `[T; N]` types and `[expr; N]` repeats.
    pub array_const_params: HashMap<HirId, (u32, String)>,
    /// Bounded const-generic integer arithmetic expression for `[T; N + 1]` / `[T; N * 2]`.
    pub array_const_exprs: HashMap<HirId, ConstLenExpr>,
    /// Evaluated const generic arguments placed inside `Named.args` / `type_args`, keyed by argument `HirType.id`.
    pub const_generic_args: HashMap<HirId, HirConstArg>,
    /// Conditional sibling groups keyed by the canonical `DefId` registered in `symbols`
    /// (or the first inherent method `DefId`). Contains all variants including the key.
    pub cond_groups: HashMap<DefId, Vec<DefId>>,
    /// Active target/capability/feature context populated by `slime-pkg` or the CLI.
    /// When `None`, defaults to the profile inferred from `pointer_width`.
    pub target_context: Option<slime_syntax::targets::TargetContext>,
    /// Per-file target/feature contexts for multi-package graphs so dependencies
    /// validate and evaluate `@when(feature(...))` against their own manifest.
    pub file_target_contexts: HashMap<slime_diagnostics::FileId, slime_syntax::targets::TargetContext>,
    /// Lowering and attribute validation diagnostics.
    pub diagnostics: DiagnosticBag,
}

/// Candidate method implementation from a `impl Trait for Type` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraitMethodCandidate {
    /// Trait definition ID.
    pub trait_id: DefId,
    /// Implementing method function `DefId`.
    pub fn_id: DefId,
    /// Span of the implementing method definition.
    pub span: Span,
}

impl HirModule {
    /// Whether `id` belongs to an embedded standard-library module loaded into this module.
    ///
    /// Embedded `std/` modules reuse the importing file's [`slime_diagnostics::FileId`], so their
    /// byte spans overlap the user's own source offsets. Navigation and editor queries must skip
    /// those definitions and entries instead of treating them as user declarations.
    pub fn is_std_def(&self, id: DefId) -> bool {
        self.def(id).is_some_and(|info| info.from_std)
            || self.fns.get(&id).is_some_and(|function| function.from_std)
    }

    /// Whether an unqualified identifier resolves to a constant at this literal.
    pub fn constant_in_scope(&self, span: Span, name: &str) -> bool {
        self.constant_scopes.symbol(span, name)
            .and_then(|symbol| self.symbols.get(symbol))
            .is_some_and(|id| self.consts.contains_key(id))
    }

    /// Returns the target/feature context governing `file`, falling back to `target_context`.
    #[inline]
    pub fn target_context_for_file(
        &self,
        file: slime_diagnostics::FileId,
    ) -> Option<&slime_syntax::targets::TargetContext> {
        self.file_target_contexts
            .get(&file)
            .or(self.target_context.as_ref())
    }

    /// Retrieves definition metadata for a [`DefId`].
    #[inline]
    pub fn def(&self, id: DefId) -> Option<&DefInfo> {
        self.defs.get(id.0 as usize)
    }

    /// Retrieves local variable metadata for a [`LocalId`].
    #[inline]
    pub fn local(&self, id: LocalId) -> Option<&LocalInfo> {
        self.locals.get(id.0 as usize)
    }
}

/// Metadata for a local binding or parameter.
#[derive(Clone, Debug)]
pub struct LocalInfo {
    /// Assigned local ID.
    pub id: LocalId,
    /// Binding name.
    pub name: String,
    /// Whether declared mutable (`let mut` or `mut` parameter).
    pub is_mut: bool,
    /// Parameter passing mode (for params/closure params).
    pub mode: ParamMode,
    /// Declaration span.
    pub span: Span,
}

/// Imported module path.
#[derive(Clone, Debug)]
pub struct HirImport {
    /// Base dot-separated path.
    pub path: Vec<String>,
    /// Whether glob import (`.*`).
    pub is_glob: bool,
    /// Grouped names if `.{...}`.
    pub items: Vec<String>,
    /// Source span.
    pub span: Span,
}

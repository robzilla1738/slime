//! Static analyzer turning Rust `unsafe` / `extern` constructs into Slime `trusted` obligations.

use quote::ToTokens;
use syn::visit::{self, Visit};
use syn::{ExprCall, ExprMethodCall, ExprUnary, ExprUnsafe, ItemExternCrate, ItemForeignMod, ItemImpl, ItemStatic, ItemTrait, UnOp};

/// Machine-readable safety obligation derived from Rust `unsafe` or FFI code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SafetyObligation {
    /// Stable obligation id unique within the migrated package.
    pub id: String,
    /// Obligation category (e.g. `pointer_deref`, `transmute`, `ffi_call`, `thread_safety`).
    pub kind: String,
    /// 1-based source line where the unsafe operation appears.
    pub line: usize,
    /// Enclosing function, impl, or module item.
    pub owner: String,
    /// Concise expression or signature description.
    pub expr: String,
    /// Plain-language duty the programmer or verifier must uphold.
    pub duty: String,
}

impl SafetyObligation {
    /// Maps this Rust obligation category onto `slime verify`'s supported obligation vocabulary.
    pub fn verify_kind(&self) -> &'static str {
        match self.kind.as_str() {
            "ffi_call" => "ffi_boundary",
            "inline_asm" => "inline_asm",
            "uninit_assume" | "utf8_unchecked" => "init",
            "static_mut" | "thread_safety" => "pinning",
            _ => "provenance",
        }
    }

    /// Formats a comment accepted by `slime verify`'s `@slime-obligation(...)` parser.
    /// Leaves `witness=""` honestly so unverified translated `unsafe` stays `unproven` until audited.
    pub fn to_slime_comment(&self, indent: &str) -> String {
        let id = escape_attr_val(&self.id);
        let vkind = self.verify_kind();
        let detail_expr = format!("[{}] {}", self.kind, self.expr);
        let expr = escape_attr_val(&truncate_single_line(&detail_expr, 72));
        format!(
            "{indent}// @slime-obligation(id=\"{id}\", kind=\"{vkind}\", expr=\"{expr}\", witness=\"\")\n\
             {indent}// trusted duty ({}): {}\n",
            self.owner,
            truncate_single_line(&self.duty, 140)
        )
    }
}

fn escape_attr_val(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' | '\r' | '\t' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

fn truncate_single_line(s: &str, max_chars: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        collapsed
    } else {
        let mut out: String = collapsed.chars().take(max_chars.saturating_sub(3)).collect();
        out.push_str("...");
        out
    }
}

/// Inspects an `unsafe` block and extracts concrete duties for each risky operation found inside.
pub fn analyze_unsafe_block(block: &syn::Block, owner: &str, counter: &mut usize) -> Vec<SafetyObligation> {
    let mut v = UnsafeVisitor {
        owner: owner.to_owned(),
        counter,
        out: Vec::new(),
    };
    v.visit_block(block);
    if v.out.is_empty() {
        *v.counter += 1;
        v.out.push(SafetyObligation {
            id: format!("unsafe_{}", *v.counter),
            kind: "unsafe_block".to_owned(),
            line: block.brace_token.span.open().start().line,
            owner: owner.to_owned(),
            expr: "unsafe { ... }".to_owned(),
            duty: "verify preconditions required by callees and invariants inside this unsafe block".to_owned(),
        });
    }
    v.out
}

/// Creates an obligation for an `unsafe fn` declaration.
pub fn obligation_for_unsafe_fn(sig: &syn::Signature, owner: &str, counter: &mut usize) -> SafetyObligation {
    *counter += 1;
    let line = sig.fn_token.span.start().line;
    SafetyObligation {
        id: format!("unsafe_fn_{}", *counter),
        kind: "unsafe_fn".to_owned(),
        line,
        owner: owner.to_owned(),
        expr: sig.ident.to_string(),
        duty: "callers must uphold documented safety preconditions before calling this trusted function".to_owned(),
    }
}

/// Creates an obligation for an `unsafe impl` (e.g. `Send`/`Sync` or unsafe trait impl).
pub fn obligation_for_unsafe_impl(imp: &ItemImpl, counter: &mut usize) -> SafetyObligation {
    *counter += 1;
    let line = imp.impl_token.span.start().line;
    let trait_name = imp
        .trait_
        .as_ref()
        .map(|(_, p, _)| p.to_token_stream().to_string())
        .unwrap_or_else(|| "impl".to_owned());
    let self_ty = imp.self_ty.to_token_stream().to_string();
    let duty = if trait_name.ends_with("Send") || trait_name.ends_with("Sync") {
        format!("prove `{self_ty}` satisfies `{trait_name}` without data races across threads")
    } else {
        format!("prove `{self_ty}` upholds all safety invariants of `{trait_name}`")
    };
    SafetyObligation {
        id: format!("unsafe_impl_{}", *counter),
        kind: if trait_name.ends_with("Send") || trait_name.ends_with("Sync") {
            "thread_safety".to_owned()
        } else {
            "unsafe_impl".to_owned()
        },
        line,
        owner: format!("{trait_name} for {self_ty}"),
        expr: format!("unsafe impl {trait_name} for {self_ty}"),
        duty,
    }
}

/// Creates an obligation for an `unsafe trait` declaration.
pub fn obligation_for_unsafe_trait(tr: &ItemTrait, counter: &mut usize) -> SafetyObligation {
    *counter += 1;
    SafetyObligation {
        id: format!("unsafe_trait_{}", *counter),
        kind: "unsafe_trait".to_owned(),
        line: tr.trait_token.span.start().line,
        owner: tr.ident.to_string(),
        expr: format!("unsafe trait {}", tr.ident),
        duty: "all implementors must uphold the trait's safety contract".to_owned(),
    }
}

/// Creates an obligation for a `static mut` item.
pub fn obligation_for_static_mut(st: &ItemStatic, counter: &mut usize) -> SafetyObligation {
    *counter += 1;
    SafetyObligation {
        id: format!("static_mut_{}", *counter),
        kind: "static_mut".to_owned(),
        line: st.static_token.span.start().line,
        owner: st.ident.to_string(),
        expr: format!("static mut {}", st.ident),
        duty: "synchronize all accesses so no aliased mutable references or data races occur".to_owned(),
    }
}

/// Creates obligations for an `extern "C" { ... }` foreign block.
pub fn obligations_for_foreign_mod(fm: &ItemForeignMod, counter: &mut usize) -> Vec<SafetyObligation> {
    let mut out = Vec::new();
    let abi = fm
        .abi
        .name
        .as_ref()
        .map(|n| n.value())
        .unwrap_or_else(|| "C".to_owned());
    for item in &fm.items {
        match item {
            syn::ForeignItem::Fn(f) => {
                *counter += 1;
                out.push(SafetyObligation {
                    id: format!("ffi_{}", *counter),
                    kind: "ffi_call".to_owned(),
                    line: f.sig.fn_token.span.start().line,
                    owner: f.sig.ident.to_string(),
                    expr: format!("extern \"{abi}\" fn {}", f.sig.ident),
                    duty: "ensure C ABI layout, pointer validity, lifetime, and error contract match foreign symbol".to_owned(),
                });
            }
            syn::ForeignItem::Static(st) => {
                *counter += 1;
                let mut_kw = if matches!(st.mutability, syn::StaticMutability::Mut(_)) {
                    "mut "
                } else {
                    ""
                };
                out.push(SafetyObligation {
                    id: format!("ffi_static_{}", *counter),
                    kind: "static_mut".to_owned(),
                    line: st.static_token.span.start().line,
                    owner: st.ident.to_string(),
                    expr: format!("extern \"{abi}\" static {mut_kw}{}", st.ident),
                    duty: "foreign static must obey aliasing, initialization, and thread-safety invariants across FFI".to_owned(),
                });
            }
            syn::ForeignItem::Type(ty) => {
                *counter += 1;
                out.push(SafetyObligation {
                    id: format!("ffi_type_{}", *counter),
                    kind: "ffi_call".to_owned(),
                    line: ty.type_token.span.start().line,
                    owner: ty.ident.to_string(),
                    expr: format!("extern \"{abi}\" type {}", ty.ident),
                    duty: "opaque foreign type must only be manipulated behind valid foreign pointers".to_owned(),
                });
            }
            _ => {}
        }
    }
    out
}

/// Unused-import marker kept private if future crate-level extern checks expand.
#[allow(dead_code)]
fn _is_extern_crate(_: &ItemExternCrate) -> bool {
    true
}

struct UnsafeVisitor<'a> {
    owner: String,
    counter: &'a mut usize,
    out: Vec<SafetyObligation>,
}

impl UnsafeVisitor<'_> {
    fn push(&mut self, kind: &str, line: usize, expr: String, duty: &str) {
        *self.counter += 1;
        self.out.push(SafetyObligation {
            id: format!("{kind}_{}", *self.counter),
            kind: kind.to_owned(),
            line,
            owner: self.owner.clone(),
            expr,
            duty: duty.to_owned(),
        });
    }
}

impl<'ast> Visit<'ast> for UnsafeVisitor<'_> {
    fn visit_expr_unary(&mut self, node: &'ast ExprUnary) {
        if matches!(node.op, UnOp::Deref(_)) {
            self.push(
                "pointer_deref",
                node.op.to_token_stream().into_iter().next().map_or(0, |t| t.span().start().line),
                node.to_token_stream().to_string(),
                "pointer must be non-null, properly aligned, initialized, and valid for the access lifetime",
            );
        }
        visit::visit_expr_unary(self, node);
    }

    fn visit_expr_call(&mut self, node: &'ast ExprCall) {
        let callee = node.func.to_token_stream().to_string().replace(' ', "");
        if callee.contains("transmute") {
            self.push(
                "transmute",
                node.paren_token.span.open().start().line,
                node.to_token_stream().to_string(),
                "source and target types must have identical bit validity and compatible layout",
            );
        } else if callee.contains("from_raw_parts") {
            self.push(
                "slice_from_raw",
                node.paren_token.span.open().start().line,
                node.to_token_stream().to_string(),
                "ptr must be valid for len contiguous elements, aligned, initialized, and properly aliased",
            );
        } else if callee.contains("from_utf8_unchecked") {
            self.push(
                "utf8_unchecked",
                node.paren_token.span.open().start().line,
                node.to_token_stream().to_string(),
                "byte slice must already be proven valid UTF-8",
            );
        } else if callee.contains("unreachable_unchecked") || callee.contains("new_unchecked") {
            self.push(
                "unchecked_invariant",
                node.paren_token.span.open().start().line,
                node.to_token_stream().to_string(),
                "caller must prove the unchecked branch/value invariant always holds",
            );
        } else if callee.contains("assume_init") {
            self.push(
                "uninit_assume",
                node.paren_token.span.open().start().line,
                node.to_token_stream().to_string(),
                "all bytes of the value must be fully initialized before reading",
            );
        } else if is_ptr_free_fn(&callee) {
            self.push(
                "pointer_mem_op",
                node.paren_token.span.open().start().line,
                node.to_token_stream().to_string(),
                "raw pointer read/write/copy/drop requires valid, aligned, properly initialized memory and non-overlap where mandated",
            );
        }
        visit::visit_expr_call(self, node);
    }

    fn visit_expr_method_call(&mut self, node: &'ast ExprMethodCall) {
        let m = node.method.to_string();
        match m.as_str() {
            "add" | "sub" | "offset" | "offset_from" | "wrapping_add" | "wrapping_offset" | "byte_add" | "byte_sub" => {
                self.push(
                    "pointer_arithmetic",
                    node.method.span().start().line,
                    node.to_token_stream().to_string(),
                    "computed pointer offset must stay within the same allocated object (or one past end)",
                );
            }
            "get_unchecked" | "get_unchecked_mut" => {
                self.push(
                    "unchecked_bounds",
                    node.method.span().start().line,
                    node.to_token_stream().to_string(),
                    "index must be proven strictly in bounds before unchecked access",
                );
            }
            "assume_init" | "assume_init_read" | "assume_init_drop" => {
                self.push(
                    "uninit_assume",
                    node.method.span().start().line,
                    node.to_token_stream().to_string(),
                    "storage must be fully initialized before assume_init",
                );
            }
            "read" | "read_volatile" | "read_unaligned" | "write" | "write_volatile"
            | "write_unaligned" | "copy_to" | "copy_to_nonoverlapping" | "copy_from"
            | "copy_from_nonoverlapping" | "replace" | "swap" => {
                self.push(
                    "pointer_mem_op",
                    node.method.span().start().line,
                    node.to_token_stream().to_string(),
                    "source and destination pointers must be valid, aligned, and non-overlapping where required",
                );
            }
            _ => {}
        }
        visit::visit_expr_method_call(self, node);
    }

    fn visit_expr_unsafe(&mut self, node: &'ast ExprUnsafe) {
        visit::visit_expr_unsafe(self, node);
    }

    fn visit_macro(&mut self, node: &'ast syn::Macro) {
        let name = node
            .path
            .segments
            .last()
            .map(|s| s.ident.to_string())
            .unwrap_or_default();
        if name == "asm" || name == "global_asm" {
            self.push(
                "inline_asm",
                node.bang_token.span.start().line,
                format!("{name}!(...)"),
                "inline assembly must preserve ABI clobbers, stack alignment, and memory invariants",
            );
        }
        visit::visit_macro(self, node);
    }
}

fn is_ptr_free_fn(callee_no_ws: &str) -> bool {
    let last = callee_no_ws.rsplit("::").next().unwrap_or(callee_no_ws);
    if !matches!(
        last,
        "read"
            | "write"
            | "copy"
            | "copy_nonoverlapping"
            | "replace"
            | "swap"
            | "swap_nonoverlapping"
            | "drop_in_place"
            | "read_volatile"
            | "write_volatile"
            | "read_unaligned"
            | "write_unaligned"
            | "write_bytes"
    ) {
        return false;
    }
    callee_no_ws.contains("ptr::") || matches!(last, "copy_nonoverlapping" | "swap_nonoverlapping" | "drop_in_place" | "read_volatile" | "write_volatile" | "read_unaligned" | "write_unaligned" | "write_bytes")
}

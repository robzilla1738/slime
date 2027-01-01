//! Keep Hasher as a trait. The inherent finalizer may differ from the
//! trait method, so replacing it with a second inherent impl loses dispatch.
use super::{standard_trait_paths, trait_path};
use std::collections::BTreeSet;
use syn::{visit_mut::VisitMut, Item, ItemImpl, Signature, TraitBound};

#[derive(Default)]
pub(crate) struct Hasher {
    paths: BTreeSet<String>,
    used: bool,
}

impl Hasher {
    pub(super) fn for_items(items: &[Item]) -> Self {
        if !items
            .iter()
            .any(|it| matches!(it, Item::Impl(imp) if imp.trait_.is_some()))
        {
            return Self::default();
        }
        let paths = standard_trait_paths(items, "hash", "Hasher");
        if !items.iter().any(|it| matches!(it, Item::Impl(imp) if trait_path(imp).is_some_and(|path| paths.contains(&path)))) {
            return Self::default();
        }
        if crate::collect_file_local_names(items).contains("RustHasher") {
            return Self::default();
        }
        for item in items {
            let Item::Use(import) = item else { continue };
            let mut leaves = Vec::new();
            crate::collect_use_leaves(&import.tree, Vec::new(), &mut leaves);
            if leaves
                .iter()
                .any(|path| matches!(path.rsplit(['.', ' ']).next(), Some("RustHasher" | "*")))
            {
                return Self::default();
            }
        }
        Self { paths, used: false }
    }

    pub(super) fn matches(&mut self, imp: &ItemImpl) -> bool {
        let standard = !self.paths.is_empty()
            && trait_path(imp).is_some_and(|path| self.paths.contains(&path));
        self.used |= standard;
        standard
    }

    pub(super) fn specialize(&mut self, sig: &Signature) -> Option<Signature> {
        if self.paths.is_empty() || sig.generics.params.is_empty() {
            return None;
        }
        let mut rewritten = sig.clone();
        self.visit_generics_mut(&mut rewritten.generics);
        Some(rewritten)
    }

    pub(super) fn emit(&self, out: &mut String, indent: usize) {
        if !self.used {
            return;
        }
        let prefix = "    ".repeat(indent);
        let mut line = |text: &str| {
            out.push_str(&prefix);
            out.push_str(text);
            out.push('\n');
        };
        line("pub trait RustHasher {");
        line("    fn finish(self) -> u64");
        line("    fn write(mut self, bytes: [u8])");
        // Rust defaults write unsigned scalars in native byte order, and
        // signed methods dispatch through the corresponding unsigned method.
        let bytes = if cfg!(target_endian = "little") {
            "to_le_bytes"
        } else {
            "to_be_bytes"
        };
        for width in ["8", "16", "32", "64", "128", "size"] {
            line(&format!(
                "    fn write_u{width}(mut self, n: u{width}) {{ self.write(n.{bytes}()) }}"
            ));
            line(&format!("    fn write_i{width}(mut self, n: i{width}) {{ self.write_u{width}(n.wrapping_to_u{width}()) }}"));
        }
        line("}");
    }
}

impl VisitMut for Hasher {
    fn visit_trait_bound_mut(&mut self, bound: &mut TraitBound) {
        let path = bound
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join(".");
        if self.paths.contains(&path) {
            self.used = true;
            bound.path = syn::parse_quote!(RustHasher);
        }
    }
}

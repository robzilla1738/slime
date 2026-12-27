//! Identify program inputs using the bytes actually consumed by lowering.
//! Paths on the compiler host must not enter a portable recording.
use slime_mir::Module;
use std::borrow::Cow;

pub(crate) fn identity<'a>(module: &Module, source: &'a [u8]) -> Cow<'a, [u8]> {
    if module.embedded_assets.is_empty() {
        // Keep existing recording hashes valid for programs without assets.
        return Cow::Borrowed(source);
    }
    let mut framed = b"slime-program-inputs-v1\0".to_vec();
    framed.extend_from_slice(blake3::hash(source).as_bytes());
    let mut sites: Vec<_> = module
        .asset_inputs()
        .map(|(span, _, bytes)| (span, *blake3::hash(bytes).as_bytes()))
        .collect();
    sites.sort_unstable();
    sites.dedup();
    for (span, digest) in sites {
        framed.extend_from_slice(&span.file.to_le_bytes());
        framed.extend_from_slice(&span.start.to_le_bytes());
        framed.extend_from_slice(&span.end.to_le_bytes());
        framed.extend_from_slice(&digest);
    }
    Cow::Owned(framed)
}

/// Source snapshot retained only when a generated test must be checked.
pub(crate) enum Source {
    Package(slime_pkg::PackageGraph),
    File(String, String, slime_pkg::TargetKind),
}

impl Source {
    pub(crate) fn with_test(
        self,
        original: &Module,
        test: &str,
    ) -> Result<(Module, slime_mir::FuncId), String> {
        let module = match self {
            Self::Package(graph) => graph.compile_test_overlay(test).map_err(|errors| {
                errors
                    .into_iter()
                    .map(|e| e.message)
                    .collect::<Vec<_>>()
                    .join("\n")
            })?,
            Self::File(path, source, target) => {
                crate::commands::compile_verified_mir_with_profile(
                    &path, &format!("{source}\n{test}"), slime_lower::BuildProfile::Dev, target,
                )?
            }
        };
        // Recompilation can reread embedded files. A changed input invalidates
        // the comparison even if it happens to satisfy the test.
        if identity(original, b"") != identity(&module, b"") {
            return Err("embedded assets changed while generating the regression".into());
        }
        let mut added = module
            .functions
            .iter()
            .filter(|f| f.name.starts_with("__test_") && original.func_by_name(&f.name).is_none());
        let f = added.next().ok_or("generated regression was not found")?;
        if added.next().is_some() {
            return Err("ambiguous generated regression identity".into());
        }
        let id = f.id;
        Ok((module, id))
    }
}

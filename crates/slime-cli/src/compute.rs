//! Generate WebGPU/Wasm or native SIMD bindings only for --emit-compute.
use crate::commands::json_escape;
use slime_gpu::CompiledGpuBundle;
use slime_llvm::emit::compute::{Batch, Buffer};
use std::path::Path;

struct NativeBatchSig {
    symbol: String,
    c_ty: &'static str,
    elem_bits: u32,
}

pub struct Compute {
    pub batches: Vec<Batch>,
    native_sigs: Vec<NativeBatchSig>,
    descriptors: Vec<String>,
    simd: bool,
}

pub fn prepare(
    shaders: Option<&CompiledGpuBundle>,
    mir: &slime_mir::Module,
    exports: &mut Vec<String>,
    aliases: &[(String, String)],
    simd: bool,
    native: bool,
) -> Result<Compute, String> {
    let missing = "--emit-compute requires a value-returning @cpu_gpu kernel";
    let shaders = shaders.ok_or(missing)?;
    let mut batches = Vec::new();
    let mut native_sigs = Vec::new();
    let mut descriptors = Vec::new();
    let mut symbols = std::collections::BTreeSet::new();
    let mut reserve = |symbol: &str| {
        if mir.func_by_name(symbol).is_some()
            || aliases.iter().any(|(_, alias)| alias == symbol)
            || !symbols.insert(symbol.to_owned())
        {
            return Err(format!(
                "generated compute export {symbol} is already in use"
            ));
        }
        Ok(())
    };
    for entry in &shaders.manifest.entry_points {
        let Some(map) = &entry.pointwise else {
            continue;
        };
        let symbol = if native {
            if !entry
                .source_name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                return Err(format!("invalid native compute name {}", entry.source_name));
            }
            format!("slime_map_{}", entry.source_name)
        } else {
            format!("__slime_batch_{}", batches.len())
        };
        reserve(&symbol)?;
        let mut buffers = Vec::new();
        let mut bindings = Vec::new();
        for name in map.inputs.iter().chain([&map.output, &map.count]) {
            let (group, binding, bytes, uniform) =
                if let Some(u) = shaders.manifest.uniforms.iter().find(|u| &u.name == name) {
                    (u.group, u.binding, u.byte_size, true)
                } else if let Some(s) = shaders
                    .manifest
                    .storage_columns
                    .iter()
                    .find(|s| &s.name == name)
                {
                    (s.group, s.binding, s.elem_stride, false)
                } else {
                    return Err(format!("missing compute binding {name}"));
                };
            if group != 0 || bytes == 0 || bytes % 4 != 0 {
                return Err(format!("unsupported compute binding layout for {name}"));
            }
            bindings.push(format!(
                "{{binding:{binding},bytes:{bytes},uniform:{uniform}}}"
            ));
            if name != &map.count {
                let fields = shaders.element_ranges(group, binding)?;
                if fields.iter().any(|f| f.end > bytes) {
                    return Err(format!("compute fields exceed {name} buffer stride"));
                }
                buffers.push(Buffer {
                    stride: if uniform { 0 } else { bytes },
                    fields,
                });
            }
        }
        // Only a non-uniform first parameter of the exact result type
        // can feed the next step. Equal strides alone are insufficient.
        let function = mir
            .func_by_name(&entry.source_name)
            .or_else(|| {
                mir.functions.iter().find(|f| {
                    f.name.trim_start_matches('_') == entry.shader_name.trim_start_matches('_')
                        || slime_gpu::layout::unmangle_entry_name(&f.name) == entry.source_name
                })
            })
            .ok_or_else(|| format!("missing compute function {}", entry.source_name))?;
        let state = &buffers[0];
        let result = buffers.last().expect("compute output");
        let can_step = function
            .param_locals()
            .first()
            .is_some_and(|p| p.ty == function.ret_ty)
            && state.stride != 0
            && state.stride == result.stride
            && state.fields == result.fields;
        let padded = result.fields.iter().map(|r| r.end - r.start).sum::<u32>() != result.stride;
        let name = json_escape(&entry.source_name);
        let shader = json_escape(&entry.shader_name);
        let width = map.width;
        let slots = bindings.join(",");
        let vectorized = simd
            && if native {
                slime_llvm::emit::compute::supports_native_simd(function, &buffers)
            } else {
                slime_llvm::emit::compute::simd_op(function, &buffers).is_some()
            };
        if native && !vectorized {
            let reason = slime_llvm::emit::compute::explain_native_simd_miss(function, &buffers)
                .map_or_else(
                    || format!("unsupported kernel {name}"),
                    |r| format!("{} ({})", r.message, r.hint),
                );
            return Err(format!(
                "native SIMD requires straight-line strict arithmetic using both storage arguments: {reason}"
            ));
        }
        let vector_flag = if vectorized { ",simd:true" } else { "" };
        descriptors.push(format!(
            r#"["{name}",{{shader:"{shader}",batch:"{symbol}",width:{width},canStep:{can_step},padded:{padded},slots:[{slots}]{vector_flag}}}]"#
        ));
        if vectorized {
            let vector = format!("{symbol}_simd");
            reserve(&vector)?;
            if native {
                reserve(&format!("{symbol}_scalar"))?;
                reserve(&format!("{symbol}_auto"))?;
            } else {
                exports.push(vector);
            }
        }
        if !native {
            exports.push(symbol.clone());
        }
        let (c_ty, elem_bits) = match function.ret_ty {
            slime_mir::Type::F32 => ("float", 32),
            slime_mir::Type::F64 => ("double", 64),
            slime_mir::Type::I32 => ("int32_t", 32),
            slime_mir::Type::U32 => ("uint32_t", 32),
            slime_mir::Type::I64 => ("int64_t", 64),
            slime_mir::Type::U64 => ("uint64_t", 64),
            _ => ("float", 32),
        };
        if native {
            native_sigs.push(NativeBatchSig {
                symbol: symbol.clone(),
                c_ty,
                elem_bits,
            });
        }
        batches.push(Batch {
            function: entry.source_name.clone(),
            symbol,
            buffers,
            simd: vectorized,
        });
    }
    if batches.is_empty() {
        return Err(missing.into());
    }
    Ok(Compute {
        batches,
        native_sigs,
        descriptors,
        simd,
    })
}

impl Compute {
    pub fn append_native_header(&self, header: &mut String, legal_widths_bits: &[u32]) {
        use std::fmt::Write;
        header.push_str(
            r#"
#include <stdint.h>
#ifdef __cplusplus
extern "C" {
#endif
/* Supply count elements of the declared type per array, with output disjoint
   from both inputs. _simd (128-bit) and _simd_w{256,512} (when emitted for the
   target CPU) return count / lanes groups after writing all results including
   the scalar tail. _scalar returns count. _auto returns count and dispatches
   once to the widest legal SIMD variant when at least one vector group fits.
   Zero means rejected with no writes. Maximum count is INT32_MAX. */
"#,
        );
        for sig in &self.native_sigs {
            let _ = writeln!(
                header,
                "uint32_t {0}_simd(uint32_t count, const {1} *a, const {1} *b, {1} *out);\n\
                 uint32_t {0}_scalar(uint32_t count, const {1} *a, const {1} *b, {1} *out);\n\
                 uint32_t {0}_auto(uint32_t count, const {1} *a, const {1} *b, {1} *out);",
                sig.symbol, sig.c_ty
            );
            for &w in legal_widths_bits {
                if w > 128 && (w / sig.elem_bits) >= 2 {
                    let _ = writeln!(
                        header,
                        "uint32_t {0}_simd_w{w}(uint32_t count, const {1} *a, const {1} *b, {1} *out);",
                        sig.symbol, sig.c_ty
                    );
                }
            }
        }
        header.push_str("#ifdef __cplusplus\n}\n#endif\n");
    }

    pub fn write(
        &self,
        dir: &Path,
        stem: &str,
        release: bool,
        artifacts: &mut Vec<String>,
    ) -> Result<(), String> {
        let js = if release {
            include_str!("../../../runtime/slime-rt-web/slime_compute.min.mjs")
        } else {
            include_str!("../../../runtime/slime-rt-web/slime_compute.mjs")
        };
        let types = include_str!("../../../runtime/slime-rt-web/slime_compute.d.mts");
        let js_stem = json_escape(stem);
        let entries = self.descriptors.join(",\n");
        let mut loader =
            format!("const stem = \"{js_stem}\";\nconst kernels = new Map([{entries}]);\n{js}");
        let names = self
            .batches
            .iter()
            .map(|b| format!("\"{}\"", json_escape(&b.function)))
            .collect::<Vec<_>>()
            .join(" | ");
        let mut declarations = format!("export type KernelName = {names};\n{types}");
        if self.simd {
            loader.push_str(include_str!("../../../runtime/slime-rt-web/slime_simd.mjs"));
            declarations.push_str(include_str!(
                "../../../runtime/slime-rt-web/slime_simd.d.mts"
            ));
        }
        // A separate import keeps existing fixed-backend bundles byte-identical.
        let adaptive = format!(
            "import * as loaders from \"./{js_stem}.compute.mjs\";\nconst stem = \"{js_stem}\";\nconst plans = new Map([{entries}]);\n{}",
            include_str!("../../../runtime/slime-rt-web/slime_adaptive.mjs")
        );
        let adaptive_types = format!(
            "import type {{ KernelName, ComputeOptions }} from \"./{js_stem}.compute.mjs\";\nimport type {{ WorkerRun }} from \"./{js_stem}.compute.workers.mjs\";\n{}",
            include_str!("../../../runtime/slime-rt-web/slime_adaptive.d.mts")
        );
        let workers = format!(
            "const stem = \"{js_stem}\";\nconst plans = new Map([{entries}]);\n{}",
            include_str!("../../../runtime/slime-rt-web/slime_workers.mjs")
        );
        let worker = format!(
            "import {{ loadCompute }} from \"./{js_stem}.compute.mjs\";\n{}",
            include_str!("../../../runtime/slime-rt-web/slime_worker.mjs")
        );
        let worker_types = format!(
            "import type {{ KernelName }} from \"./{js_stem}.compute.mjs\";\n{}",
            include_str!("../../../runtime/slime-rt-web/slime_workers.d.mts")
        );
        for (ext, code) in [
            ("mjs", loader),
            ("d.mts", declarations),
            ("auto.mjs", adaptive),
            ("auto.d.mts", adaptive_types),
            ("workers.mjs", workers),
            ("workers.d.mts", worker_types),
            ("worker.mjs", worker),
        ] {
            let path = dir.join(format!("{stem}.compute.{ext}"));
            std::fs::write(&path, code)
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            artifacts.push(path.display().to_string());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Compute, NativeBatchSig};

    #[test]
    fn append_native_header_matches_element_types_and_legal_widths() {
        let compute = Compute {
            batches: Vec::new(),
            native_sigs: vec![
                NativeBatchSig {
                    symbol: "slime_map_f32".into(),
                    c_ty: "float",
                    elem_bits: 32,
                },
                NativeBatchSig {
                    symbol: "slime_map_f64".into(),
                    c_ty: "double",
                    elem_bits: 64,
                },
                NativeBatchSig {
                    symbol: "slime_map_i32".into(),
                    c_ty: "int32_t",
                    elem_bits: 32,
                },
                NativeBatchSig {
                    symbol: "slime_map_u64".into(),
                    c_ty: "uint64_t",
                    elem_bits: 64,
                },
            ],
            descriptors: Vec::new(),
            simd: true,
        };
        let mut hdr = String::new();
        compute.append_native_header(&mut hdr, &[128, 256, 512]);
        assert!(hdr.contains(
            "uint32_t slime_map_f32_simd(uint32_t count, const float *a, const float *b, float *out);"
        ));
        assert!(hdr.contains(
            "uint32_t slime_map_f64_simd(uint32_t count, const double *a, const double *b, double *out);"
        ));
        assert!(hdr.contains(
            "uint32_t slime_map_i32_scalar(uint32_t count, const int32_t *a, const int32_t *b, int32_t *out);"
        ));
        assert!(hdr.contains(
            "uint32_t slime_map_u64_auto(uint32_t count, const uint64_t *a, const uint64_t *b, uint64_t *out);"
        ));
        assert!(hdr.contains(
            "uint32_t slime_map_i32_simd_w256(uint32_t count, const int32_t *a, const int32_t *b, int32_t *out);"
        ));
        assert!(hdr.contains(
            "uint32_t slime_map_f64_simd_w512(uint32_t count, const double *a, const double *b, double *out);"
        ));
        assert!(!hdr.contains("_simd_w128("));
        let mut sse = String::new();
        compute.append_native_header(&mut sse, &[128]);
        assert!(!sse.contains("_simd_w256("));
        assert!(!sse.contains("_simd_w512("));
    }
}

//! Emit one WebGL2 shader per draw entry, reflecting the actual GLSL names.

use crate::layout::push_json_str;
use crate::{CompiledGpuBundle, GpuError, GpuErrorKind};
use naga::{back::glsl, ResourceBinding, ShaderStage};
use std::fmt::Write;

/// A complete GLSL ES 3.00 translation unit with its own `main`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlslEsShader {
    /// Output filename relative to the shader manifest.
    pub file: String,
    /// GLSL source including its version directive.
    pub source: String,
}

/// WebGL2 uniform or block name and its original Slime slots.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlslEsBinding {
    /// GLSL identifier returned by the writer for this entry.
    pub name: String,
    /// Source texture or uniform buffer group and binding.
    pub slot: ResourceBinding,
    /// Only sampled textures have a paired sampler. Loads need just the image.
    pub sampler: Option<ResourceBinding>,
}

/// Resource names are local to each generated shader.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlslEsEntry {
    /// Original Slime entry point name.
    pub source_name: String,
    /// Draw stage, either `vertex` or `fragment`.
    pub stage: &'static str,
    /// Output filename relative to the shader manifest.
    pub file: String,
    /// Combined sampler uniforms, including fetch-only images.
    pub textures: Vec<GlslEsBinding>,
    /// Uniform buffer blocks used by this entry.
    pub uniform_blocks: Vec<GlslEsBinding>,
}

impl CompiledGpuBundle {
    /// Generate GLSL from validated IR. Publish metadata only when every draw
    /// stage succeeds. Compute kernels remain available on the other backends.
    pub fn emit_glsl_es(&mut self, stem: &str) -> Result<Vec<GlslEsShader>, GpuError> {
        let module = &self.shaders.naga_module;
        let options = glsl::Options {
            version: glsl::Version::Embedded {
                version: 300,
                is_webgl: true,
            },
            // Slime passes the author's WebGL clip position through unchanged.
            // Naga's default would negate Y and convert Z from [0,w] to [-w,w].
            writer_flags: glsl::WriterFlags::empty(),
            ..Default::default()
        };
        let mut shaders = Vec::new();
        let mut entries = Vec::new();
        for (index, entry) in module.entry_points.iter().enumerate() {
            let (stage, suffix) = match entry.stage {
                ShaderStage::Vertex => ("vertex", "vert"),
                ShaderStage::Fragment => ("fragment", "frag"),
                ShaderStage::Compute => continue,
            };
            let pipeline = glsl::PipelineOptions {
                shader_stage: entry.stage,
                entry_point: entry.name.clone(),
                multiview: None,
            };
            let error = |message: String| {
                GpuError::with_context(
                    GpuErrorKind::BackendEmit,
                    &entry.name,
                    format!("WebGL2 GLSL ES 3.00 {stage}: {message}"),
                )
            };
            let mut source = String::new();
            let reflection = glsl::Writer::new(
                &mut source,
                module,
                &self.shaders.module_info,
                &options,
                &pipeline,
                Default::default(),
            )
            .and_then(|mut writer| writer.write())
            .map_err(|e| error(e.to_string()))?;
            let slot = |handle: naga::Handle<naga::GlobalVariable>| {
                module.global_variables[handle]
                    .binding
                    .clone()
                    .ok_or_else(|| error("reflected resource has no group or binding".into()))
            };
            let mut textures = Vec::new();
            for (name, mapping) in reflection.texture_mapping {
                textures.push(GlslEsBinding {
                    name,
                    slot: slot(mapping.texture)?,
                    sampler: mapping.sampler.map(slot).transpose()?,
                });
            }
            let mut uniform_blocks = Vec::new();
            for (handle, name) in reflection.uniforms {
                uniform_blocks.push(GlslEsBinding {
                    name,
                    slot: slot(handle)?,
                    sampler: None,
                });
            }
            // Reflection uses hash maps. Keep manifests reproducible even when
            // the same resource appears in multiple independent entry points.
            for bindings in [&mut textures, &mut uniform_blocks] {
                bindings.sort_by_key(|item| (item.slot.group, item.slot.binding));
            }
            // Indexing the original module avoids case-insensitive collisions
            // and preserves a direct link to the shared entry_points array.
            let file = format!("{stem}.{index}.{suffix}.glsl");
            entries.push(GlslEsEntry {
                source_name: entry.name.clone(),
                stage,
                file: file.clone(),
                textures,
                uniform_blocks,
            });
            shaders.push(GlslEsShader { file, source });
        }
        if shaders.is_empty() {
            return Err(GpuError::with_context(
                GpuErrorKind::BackendEmit,
                &self.manifest.module_name,
                "WebGL2 requires a vertex or fragment shader. Use WebGPU for compute kernels.",
            ));
        }
        self.manifest.glsl_es = entries;
        Ok(shaders)
    }
}

fn write_bindings(out: &mut String, bindings: &[GlslEsBinding]) {
    out.push('[');
    for (i, item) in bindings.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        out.push_str(r#"{"name":"#);
        push_json_str(out, &item.name);
        let _ = write!(
            out,
            r#","group":{},"binding":{}"#,
            item.slot.group, item.slot.binding
        );
        if let Some(sampler) = &item.sampler {
            let _ = write!(
                out,
                r#","sampler_group":{},"sampler_binding":{}"#,
                sampler.group, sampler.binding
            );
        }
        out.push('}');
    }
    out.push(']');
}

pub(crate) fn write_manifest(out: &mut String, entries: &[GlslEsEntry]) {
    out.push_str(r#","glsl_es":{"version":300,"clip_space":"preserve","entry_points":["#);
    for (i, entry) in entries.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        out.push_str(r#"{"source_name":"#);
        push_json_str(out, &entry.source_name);
        out.push_str(r#","stage":"#);
        push_json_str(out, entry.stage);
        out.push_str(r#","entry":"main","file":"#);
        push_json_str(out, &entry.file);
        out.push_str(r#","textures":"#);
        write_bindings(out, &entry.textures);
        out.push_str(r#","uniform_blocks":"#);
        write_bindings(out, &entry.uniform_blocks);
        out.push('}');
    }
    out.push_str("]}");
}

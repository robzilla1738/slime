//! Vulkan combined descriptors for Slime's Naga output. Shader helpers have
//! already been specialized to globals, so each sample has two direct loads.
//! Keep the texture binding, including when several textures share a sampler.

use crate::{GpuError, GpuErrorKind};
use spirv::{Decoration, Op, StorageClass};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Bind a combined image sampler at the texture's original group and binding.
/// The sampler coordinates identify the logical sampler supplied by the host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpirvCombinedSampler {
    /// Vulkan descriptor set of the source texture.
    pub group: u32,
    /// Combined descriptor binding of the source texture.
    pub binding: u32,
    /// Original sampler group.
    pub sampler_group: u32,
    /// Original sampler binding.
    pub sampler_binding: u32,
    /// Exact SPIR-V entry names when the image slot is reused across entries.
    /// Empty for module-wide, unambiguous assignments.
    pub entries: Vec<String>,
}

fn error(message: impl Into<String>) -> GpuError {
    GpuError::with_context(
        GpuErrorKind::BackendEmit,
        "spirv combined samplers",
        message,
    )
}

/// SPIR-V before 1.4 omits descriptor globals from OpEntryPoint. Follow the
/// actual loads, including those in helpers, to distinguish aliased slots.
fn image_entries(
    instructions: &[(Op, &[u32])],
    images: &BTreeMap<u32, (u32, u32)>,
) -> Result<HashMap<u32, Vec<String>>, GpuError> {
    let mut roots = Vec::new();
    let mut function = 0;
    let mut calls: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut reads: HashMap<u32, Vec<u32>> = HashMap::new();
    for &(op, w) in instructions {
        match op {
            Op::EntryPoint => {
                let bytes = w[3..]
                    .iter()
                    .flat_map(|w| w.to_le_bytes())
                    .take_while(|b| *b != 0)
                    .collect();
                let name =
                    String::from_utf8(bytes).map_err(|_| error("invalid entry point name"))?;
                roots.push((w[2], name));
            }
            Op::Function => function = w[2],
            Op::FunctionCall => calls.entry(function).or_default().push(w[3]),
            Op::Load if images.contains_key(&w[3]) => reads.entry(function).or_default().push(w[3]),
            _ => {}
        }
    }
    let mut names: HashMap<u32, Vec<String>> = HashMap::new();
    for (root, name) in roots {
        let mut pending = vec![root];
        let mut seen = HashSet::new();
        let mut used = HashSet::new();
        while let Some(id) = pending.pop() {
            if seen.insert(id) {
                pending.extend(calls.get(&id).into_iter().flatten().copied());
                used.extend(reads.get(&id).into_iter().flatten().copied());
            }
        }
        for image in used {
            names.entry(image).or_default().push(name.clone());
        }
    }
    Ok(names)
}

pub(crate) fn combine_samplers(
    words: &mut Vec<u32>,
) -> Result<Vec<SpirvCombinedSampler>, GpuError> {
    // This consumes only trusted Naga output, never external SPIR-V.
    let mut body = &words[5..];
    let mut instructions = Vec::new();
    let mut sets = HashMap::new();
    let mut bindings = HashMap::new();
    let mut loads = HashMap::new();
    let mut images = BTreeMap::new();
    let mut samplers = HashSet::new();
    let mut sampled_types = HashMap::new();
    let mut raw_images = HashSet::new();
    while let Some(&header) = body.first() {
        let op = Op::from_u32(header & 0xffff).ok_or_else(|| error("unknown Naga opcode"))?;
        let (w, rest) = body.split_at((header >> 16) as usize);
        body = rest;
        instructions.push((op, w));
        match op {
            Op::Decorate if w[2] == Decoration::DescriptorSet as u32 => {
                sets.insert(w[1], w[3]);
            }
            Op::Decorate if w[2] == Decoration::Binding as u32 => {
                bindings.insert(w[1], w[3]);
            }
            Op::Load => {
                loads.insert(w[2], w[3]);
            }
            Op::TypeSampledImage => {
                sampled_types.insert(w[1], w[2]);
            }
            Op::SampledImage => {
                let (Some(&image), Some(&sampler)) = (loads.get(&w[3]), loads.get(&w[4])) else {
                    return Err(error("expected direct texture and sampler bindings"));
                };
                let pair = (sampler, w[1]);
                if images.insert(image, pair).is_some_and(|old| old != pair) {
                    return Err(error(format!(
                        "texture @binding({}, {}) uses multiple samplers. Use a separate texture binding per sampler or omit --spirv-combined-samplers",
                        sets[&image], bindings[&image]
                    )));
                }
                samplers.insert(sampler);
            }
            Op::ImageFetch
            | Op::ImageQuerySize
            | Op::ImageQuerySizeLod
            | Op::ImageQueryLevels
            | Op::ImageQuerySamples => {
                raw_images.insert(w[3]);
            }
            _ => {}
        }
    }
    if images.is_empty() {
        return Ok(Vec::new());
    }

    let mut slots = HashSet::new();
    let mut aliased = HashSet::new();
    for (&id, &binding) in &bindings {
        if let Some(&set) = sets.get(&id) {
            if !slots.insert((set, binding)) {
                aliased.insert((set, binding));
            }
        }
    }
    let mut entry_names = if aliased.is_empty() {
        HashMap::new()
    } else {
        image_entries(&instructions, &images)?
    };
    let mut entries = Vec::new();
    let mut next = words[3];
    let mut pointers = HashMap::new();
    for (&image, &(sampler, ty)) in &images {
        let coords = |id| match (sets.get(&id), bindings.get(&id)) {
            (Some(&set), Some(&binding)) => Ok((set, binding)),
            _ => Err(error(
                "expected a texture and sampler with descriptor bindings",
            )),
        };
        let (group, binding) = coords(image)?;
        let (sampler_group, sampler_binding) = coords(sampler)?;
        let users = if aliased.contains(&(group, binding)) {
            entry_names.remove(&image).unwrap_or_default()
        } else {
            Vec::new()
        };
        entries.push(SpirvCombinedSampler {
            entries: users,
            group,
            binding,
            sampler_group,
            sampler_binding,
        });
        pointers.entry(ty).or_insert_with(|| {
            next += 1;
            next - 1
        });
    }

    let mut out = words[..5].to_vec();
    let mut declared = HashSet::new();
    let mut removed = samplers.clone();
    for (&id, global) in &loads {
        if samplers.contains(global) {
            removed.insert(id);
        }
    }
    for (op, w) in instructions {
        match op {
            Op::Name | Op::Decorate if removed.contains(&w[1]) => {}
            Op::Variable | Op::Load if removed.contains(&w[2]) => {}
            Op::FunctionCall if w[4..].iter().any(|id| removed.contains(id)) => {
                return Err(error("sampler arguments must be specialized to globals"));
            }
            Op::EntryPoint => {
                // SPIR-V 1.4+ also lists descriptor globals after the nul-terminated name.
                let name_end = 4 + w[3..]
                    .iter()
                    .position(|word| word.to_le_bytes().contains(&0))
                    .ok_or_else(|| error("missing entry point name"))?;
                let start = out.len();
                out.extend_from_slice(&w[..name_end]);
                out.extend(w[name_end..].iter().filter(|id| !samplers.contains(id)));
                out[start] = ((out.len() - start) as u32) << 16 | op as u32;
            }
            Op::TypeSampledImage if pointers.contains_key(&w[1]) => {}
            Op::Variable if images.contains_key(&w[2]) => {
                let ty = images[&w[2]].1;
                let ptr = pointers[&ty];
                // Naga declares the sampled type after the original globals.
                // Move it before the first descriptor, once per image type.
                if declared.insert(ty) {
                    out.extend([
                        3 << 16 | Op::TypeSampledImage as u32,
                        ty,
                        sampled_types[&ty],
                    ]);
                    out.extend([
                        4 << 16 | Op::TypePointer as u32,
                        ptr,
                        StorageClass::UniformConstant as u32,
                        ty,
                    ]);
                }
                out.extend([w[0], ptr, w[2], w[3]]);
            }
            Op::Load if images.contains_key(&w[3]) => {
                // Preserve exact fetches and size queries on the same texture.
                if raw_images.contains(&w[2]) {
                    out.extend([4 << 16 | Op::Load as u32, images[&w[3]].1, next, w[3]]);
                    out.extend([4 << 16 | Op::Image as u32, w[1], w[2], next]);
                    next += 1;
                }
            }
            // Keep every original sampled result ID and every use of it,
            // including gradients, explicit LOD and depth comparison.
            Op::SampledImage => out.extend([4 << 16 | Op::Load as u32, w[1], w[2], loads[&w[3]]]),
            _ => out.extend_from_slice(w),
        }
    }
    out[3] = next;
    *words = out;
    Ok(entries)
}

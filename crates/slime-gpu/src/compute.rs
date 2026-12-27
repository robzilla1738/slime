//! Map GPU buffer bytes to the packed, four-byte fields used by Wasm kernels,
//! reading directly from the canonical `BindingManifest::buffer_layouts`.
use std::ops::Range;

use crate::{CompiledGpuBundle, UniformLayout};

impl CompiledGpuBundle {
    /// Canonical buffer layout description shared by CPU packing and shader emission.
    pub fn buffer_layout(&self, group: u32, slot: u32) -> Result<&UniformLayout, String> {
        if self
            .manifest
            .aliased_buffer_layouts
            .contains_key(&(group, slot))
        {
            return Err(format!(
                "binding {group}:{slot} requires a shader entry point"
            ));
        }
        self.manifest
            .buffer_layouts
            .get(&(group, slot))
            .ok_or_else(|| format!("missing shader binding {group}:{slot}"))
    }

    /// Resolve a buffer by the source entry name, including slots reused by other entries.
    pub fn buffer_layout_for_entry(
        &self,
        entry: &str,
        group: u32,
        slot: u32,
    ) -> Result<&UniformLayout, String> {
        let missing = || format!("missing shader binding {group}:{slot} for `{entry}`");
        if let Some(layouts) = self.manifest.aliased_buffer_layouts.get(&(group, slot)) {
            return layouts.get(entry).ok_or_else(missing);
        }
        let emitted = &self
            .manifest
            .entry_points
            .iter()
            .find(|e| e.source_name == entry)
            .ok_or_else(missing)?
            .shader_name;
        let used = self
            .manifest
            .uniforms
            .iter()
            .any(|u| u.group == group && u.binding == slot && u.entries.contains(emitted))
            || self
                .manifest
                .storage_columns
                .iter()
                .any(|s| s.group == group && s.binding == slot && s.entries.contains(emitted));
        if !used {
            return Err(missing());
        }
        self.buffer_layout(group, slot)
    }

    /// Live byte ranges of a single argument or result, in source field order.
    pub fn element_ranges(&self, group: u32, slot: u32) -> Result<Vec<Range<u32>>, String> {
        Ok(self.buffer_layout(group, slot)?.live_ranges.clone())
    }
}

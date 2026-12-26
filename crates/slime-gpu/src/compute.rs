//! Map GPU buffer bytes to the packed, four-byte fields used by Wasm kernels,
//! reading directly from the canonical `BindingManifest::buffer_layouts`.
use std::ops::Range;

use crate::{CompiledGpuBundle, UniformLayout};

impl CompiledGpuBundle {
    /// Canonical buffer layout description shared by CPU packing and shader emission.
    pub fn buffer_layout(&self, group: u32, slot: u32) -> Result<&UniformLayout, String> {
        self.manifest
            .buffer_layouts
            .get(&(group, slot))
            .ok_or_else(|| format!("missing shader binding {group}:{slot}"))
    }

    /// Live byte ranges of a single argument or result, in source field order.
    pub fn element_ranges(&self, group: u32, slot: u32) -> Result<Vec<Range<u32>>, String> {
        Ok(self.buffer_layout(group, slot)?.live_ranges.clone())
    }
}

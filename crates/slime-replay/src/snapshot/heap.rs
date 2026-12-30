//! 2-level 4 KiB CoW dirty-page heap, logical heap relocations, and GPU buffer snapshots.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::identity::sha256;
use crate::slimerun::{GpuMathModeRecord, LogicalHandle};
use crate::snapshot::{SnapshotError, MAX_SNAPSHOT_PAGES, SNAPSHOT_PAGE_SIZE};

/// Number of 4 KiB pages grouped into each L2 CoW chunk (`256 KiB` per chunk).
pub const CHUNK_PAGES: usize = 64;

/// One changed page inside a full or delta heap/GPU buffer snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyPage {
    pub page_index: u32,
    pub bytes: Vec<u8>,
}

/// Logical relocation target stored inside a heap object (zero raw pointers).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RelocTarget {
    HeapAlloc(u64),
    TaskFrame {
        task_id: u64,
        frame: u32,
        local: u32,
    },
    TableHandle {
        table_id: u32,
        slot: u32,
        gen: u32,
    },
    GpuBuffer(u64),
    ExternalEffect(LogicalHandle),
}

/// Single logical relocation entry inside a [`HeapObject`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapReloc {
    pub byte_offset: u64,
    pub target: RelocTarget,
}

/// Typed, pointer-free heap allocation tracked inside a snapshot heap image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapObject {
    pub alloc_id: u64,
    pub offset: u64,
    pub len: u64,
    pub type_hash: u64,
    pub relocations: Vec<HeapReloc>,
}

/// Serialized full or delta heap snapshot (only changed 4 KiB pages stored).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeapSnapshot {
    pub page_size: u32,
    pub total_bytes: u64,
    pub base_snapshot_id: u64,
    pub dirty_pages: Vec<DirtyPage>,
    pub objects: Vec<HeapObject>,
    pub content_sha256: Option<[u8; 32]>,
}

impl HeapSnapshot {
    pub fn empty() -> Self {
        Self {
            page_size: SNAPSHOT_PAGE_SIZE as u32,
            total_bytes: 0,
            base_snapshot_id: 0,
            dirty_pages: Vec::new(),
            objects: Vec::new(),
            content_sha256: Some(sha256(&[])),
        }
    }

    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.page_size as usize != SNAPSHOT_PAGE_SIZE {
            return Err(SnapshotError::InvalidData(format!(
                "unsupported heap page_size {} (expected {SNAPSHOT_PAGE_SIZE})",
                self.page_size
            )));
        }
        validate_dirty_pages(self.total_bytes, &self.dirty_pages, "heap")?;
        let mut seen_ids = BTreeSet::new();
        let mut prev_end = 0u64;
        for obj in &self.objects {
            if obj.alloc_id == 0 {
                return Err(SnapshotError::InvalidData(
                    "heap object alloc_id 0 is reserved".to_owned(),
                ));
            }
            if !seen_ids.insert(obj.alloc_id) {
                return Err(SnapshotError::InvalidData(format!(
                    "duplicate heap object alloc_id {}",
                    obj.alloc_id
                )));
            }
            let end = obj.offset.checked_add(obj.len).ok_or_else(|| {
                SnapshotError::InvalidData(format!("heap object {} overflow", obj.alloc_id))
            })?;
            if end > self.total_bytes {
                return Err(SnapshotError::InvalidData(format!(
                    "heap object {} extends past total_bytes ({end} > {})",
                    obj.alloc_id, self.total_bytes
                )));
            }
            if obj.offset < prev_end {
                return Err(SnapshotError::InvalidData(format!(
                    "heap object {} overlaps or is unsorted ({} < {prev_end})",
                    obj.alloc_id, obj.offset
                )));
            }
            prev_end = end;
            let mut prev_reloc_end = 0u64;
            for rel in &obj.relocations {
                if rel.byte_offset % 8 != 0 {
                    return Err(SnapshotError::InvalidData(format!(
                        "heap reloc in alloc {} offset {} is not 8-byte aligned",
                        obj.alloc_id, rel.byte_offset
                    )));
                }
                let rend = rel.byte_offset.checked_add(8).ok_or_else(|| {
                    SnapshotError::InvalidData("heap reloc offset overflow".to_owned())
                })?;
                if rend > obj.len {
                    return Err(SnapshotError::InvalidData(format!(
                        "heap reloc in alloc {} out of bounds ({rend} > {})",
                        obj.alloc_id, obj.len
                    )));
                }
                if rel.byte_offset < prev_reloc_end {
                    return Err(SnapshotError::InvalidData(format!(
                        "heap reloc in alloc {} overlaps or is unsorted",
                        obj.alloc_id
                    )));
                }
                prev_reloc_end = rend;
            }
        }
        Ok(())
    }
}

/// Element format tag for a portable GPU buffer snapshot.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GpuBufferFormat {
    Bytes = 0,
    U32 = 1,
    I32 = 2,
    F32 = 3,
    F64 = 4,
    Vec4 = 5,
    Struct = 6,
}

impl GpuBufferFormat {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Bytes),
            1 => Some(Self::U32),
            2 => Some(Self::I32),
            3 => Some(Self::F32),
            4 => Some(Self::F64),
            5 => Some(Self::Vec4),
            6 => Some(Self::Struct),
            _ => None,
        }
    }
}

/// Portable GPU buffer image with incremental 4 KiB dirty-page diffs and zero native handles.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuBufferSnapshot {
    pub buffer_id: u64,
    pub element_count: u64,
    pub stride_bytes: u32,
    pub format: GpuBufferFormat,
    pub usage_flags: u32,
    pub total_bytes: u64,
    pub math_mode: Option<GpuMathModeRecord>,
    pub page_size: u32,
    pub base_snapshot_id: u64,
    pub dirty_pages: Vec<DirtyPage>,
    pub content_sha256: Option<[u8; 32]>,
}

impl GpuBufferSnapshot {
    pub fn from_bytes(
        buffer_id: u64,
        element_count: u64,
        stride_bytes: u32,
        format: GpuBufferFormat,
        usage_flags: u32,
        bytes: &[u8],
        math_mode: Option<GpuMathModeRecord>,
    ) -> Result<Self, SnapshotError> {
        let expected = element_count
            .checked_mul(u64::from(stride_bytes))
            .ok_or_else(|| SnapshotError::InvalidData("GPU buffer size overflow".to_owned()))?;
        if expected != bytes.len() as u64 {
            return Err(SnapshotError::InvalidData(format!(
                "GPU buffer {buffer_id} byte length {} != {element_count} * {stride_bytes}",
                bytes.len()
            )));
        }
        let dirty_pages = non_zero_pages_from_slice(bytes);
        Ok(Self {
            buffer_id,
            element_count,
            stride_bytes,
            format,
            usage_flags,
            total_bytes: expected,
            math_mode,
            page_size: SNAPSHOT_PAGE_SIZE as u32,
            base_snapshot_id: 0,
            dirty_pages,
            content_sha256: Some(sha256(bytes)),
        })
    }

    /// Computes an incremental delta storing only 4 KiB pages that differ from `base`.
    pub fn delta_against(&self, base_snapshot_id: u64, base_bytes: &[u8], cur_bytes: &[u8]) -> Result<Self, SnapshotError> {
        if base_bytes.len() != cur_bytes.len() || cur_bytes.len() as u64 != self.total_bytes {
            return Err(SnapshotError::BaseMismatch(format!(
                "GPU buffer {} size changed ({} vs {} vs {})",
                self.buffer_id,
                base_bytes.len(),
                cur_bytes.len(),
                self.total_bytes
            )));
        }
        let mut dirty_pages = Vec::new();
        let n_pages = cur_bytes.len().div_ceil(SNAPSHOT_PAGE_SIZE);
        for p in 0..n_pages {
            let start = p * SNAPSHOT_PAGE_SIZE;
            let end = (start + SNAPSHOT_PAGE_SIZE).min(cur_bytes.len());
            if cur_bytes[start..end] != base_bytes[start..end] {
                dirty_pages.push(DirtyPage {
                    page_index: p as u32,
                    bytes: cur_bytes[start..end].to_vec(),
                });
            }
        }
        Ok(Self {
            buffer_id: self.buffer_id,
            element_count: self.element_count,
            stride_bytes: self.stride_bytes,
            format: self.format,
            usage_flags: self.usage_flags,
            total_bytes: self.total_bytes,
            math_mode: self.math_mode.clone(),
            page_size: SNAPSHOT_PAGE_SIZE as u32,
            base_snapshot_id,
            dirty_pages,
            content_sha256: Some(sha256(cur_bytes)),
        })
    }

    /// Materializes canonical little-endian bytes and verifies `content_sha256` if present.
    pub fn materialize(&self) -> Result<Vec<u8>, SnapshotError> {
        self.validate()?;
        if self.base_snapshot_id != 0 {
            return Err(SnapshotError::BaseMismatch(format!(
                "GPU buffer {} is a delta over snapshot {}",
                self.buffer_id, self.base_snapshot_id
            )));
        }
        let len = usize::try_from(self.total_bytes)
            .map_err(|_| SnapshotError::LimitExceeded("GPU buffer exceeds usize".to_owned()))?;
        let mut out = vec![0u8; len];
        apply_pages_into(&mut out, &self.dirty_pages)?;
        if let Some(want) = self.content_sha256 {
            if sha256(&out) != want {
                return Err(SnapshotError::ChecksumMismatch);
            }
        }
        Ok(out)
    }

    pub fn validate(&self) -> Result<(), SnapshotError> {
        if self.buffer_id == 0 {
            return Err(SnapshotError::InvalidData(
                "GPU buffer_id 0 is reserved".to_owned(),
            ));
        }
        if self.page_size as usize != SNAPSHOT_PAGE_SIZE {
            return Err(SnapshotError::InvalidData(format!(
                "unsupported GPU buffer page_size {}",
                self.page_size
            )));
        }
        let expected = self
            .element_count
            .checked_mul(u64::from(self.stride_bytes))
            .ok_or_else(|| SnapshotError::InvalidData("GPU buffer size overflow".to_owned()))?;
        if expected != self.total_bytes {
            return Err(SnapshotError::InvalidData(format!(
                "GPU buffer {} total_bytes {} != {expected}",
                self.buffer_id, self.total_bytes
            )));
        }
        validate_dirty_pages(self.total_bytes, &self.dirty_pages, "gpu_buffer")
    }
}

pub(crate) fn validate_dirty_pages(
    total_bytes: u64,
    pages: &[DirtyPage],
    label: &str,
) -> Result<(), SnapshotError> {
    if pages.len() > MAX_SNAPSHOT_PAGES {
        return Err(SnapshotError::LimitExceeded(format!(
            "{label} dirty_pages {} exceeds MAX_SNAPSHOT_PAGES ({MAX_SNAPSHOT_PAGES})",
            pages.len()
        )));
    }
    let page_sz = SNAPSHOT_PAGE_SIZE as u64;
    let max_total_bytes = (MAX_SNAPSHOT_PAGES as u64) * page_sz;
    if total_bytes > max_total_bytes {
        return Err(SnapshotError::LimitExceeded(format!(
            "{label} total_bytes {total_bytes} exceeds MAX_SNAPSHOT_PAGES * SNAPSHOT_PAGE_SIZE ({max_total_bytes})"
        )));
    }
    let max_pages = if total_bytes == 0 {
        0
    } else {
        total_bytes.div_ceil(page_sz)
    };
    let mut prev: Option<u32> = None;
    for dp in pages {
        if let Some(p) = prev {
            if dp.page_index <= p {
                return Err(SnapshotError::InvalidData(format!(
                    "{label} dirty page {} is duplicate or unsorted (prev {p})",
                    dp.page_index
                )));
            }
        }
        prev = Some(dp.page_index);
        let idx = u64::from(dp.page_index);
        if idx >= max_pages {
            return Err(SnapshotError::InvalidData(format!(
                "{label} dirty page {idx} out of range (max {max_pages})"
            )));
        }
        let start = idx * page_sz;
        let expected_len = (total_bytes - start).min(page_sz) as usize;
        if dp.bytes.len() != expected_len {
            return Err(SnapshotError::InvalidData(format!(
                "{label} dirty page {idx} length {} != expected {expected_len}",
                dp.bytes.len()
            )));
        }
    }
    Ok(())
}

pub(crate) fn merge_dirty_pages(
    total_bytes: u64,
    base: &[DirtyPage],
    delta: &[DirtyPage],
) -> Result<Vec<DirtyPage>, SnapshotError> {
    validate_dirty_pages(total_bytes, base, "base")?;
    validate_dirty_pages(total_bytes, delta, "delta")?;
    let mut out = Vec::with_capacity((base.len() + delta.len()).min(MAX_SNAPSHOT_PAGES));
    let (mut bi, mut di) = (0usize, 0usize);
    while bi < base.len() && di < delta.len() {
        match base[bi].page_index.cmp(&delta[di].page_index) {
            std::cmp::Ordering::Less => {
                out.push(base[bi].clone());
                bi += 1;
            }
            std::cmp::Ordering::Greater => {
                out.push(delta[di].clone());
                di += 1;
            }
            std::cmp::Ordering::Equal => {
                out.push(delta[di].clone());
                bi += 1;
                di += 1;
            }
        }
    }
    out.extend_from_slice(&base[bi..]);
    out.extend_from_slice(&delta[di..]);
    Ok(out)
}

pub(crate) fn apply_pages_into(dst: &mut [u8], pages: &[DirtyPage]) -> Result<(), SnapshotError> {
    for dp in pages {
        let start = (dp.page_index as usize)
            .checked_mul(SNAPSHOT_PAGE_SIZE)
            .ok_or_else(|| SnapshotError::InvalidData("dirty page offset overflow".to_owned()))?;
        let end = start
            .checked_add(dp.bytes.len())
            .ok_or_else(|| SnapshotError::InvalidData("dirty page end overflow".to_owned()))?;
        let slice = dst
            .get_mut(start..end)
            .ok_or_else(|| SnapshotError::InvalidData("dirty page out of bounds".to_owned()))?;
        slice.copy_from_slice(&dp.bytes);
    }
    Ok(())
}

fn non_zero_pages_from_slice(bytes: &[u8]) -> Vec<DirtyPage> {
    let n_pages = bytes.len().div_ceil(SNAPSHOT_PAGE_SIZE);
    let mut out = Vec::new();
    for p in 0..n_pages {
        let start = p * SNAPSHOT_PAGE_SIZE;
        let end = (start + SNAPSHOT_PAGE_SIZE).min(bytes.len());
        let chunk = &bytes[start..end];
        if chunk.iter().any(|&b| b != 0) {
            out.push(DirtyPage {
                page_index: p as u32,
                bytes: chunk.to_vec(),
            });
        }
    }
    out
}

#[derive(Clone)]
struct CowChunk {
    pages: [Arc<[u8; SNAPSHOT_PAGE_SIZE]>; CHUNK_PAGES],
}

/// 2-level 4 KiB CoW heap enabling sub-millisecond incremental snapshots of 100 MB+ heaps.
#[derive(Clone)]
pub struct CowPageHeap {
    total_bytes: usize,
    n_pages: usize,
    chunks: Vec<Arc<CowChunk>>,
    dirty_masks: Vec<u64>,
    last_dirty_count: usize,
}

impl CowPageHeap {
    pub fn zeroed(total_bytes: usize) -> Result<Self, SnapshotError> {
        let n_pages = total_bytes.div_ceil(SNAPSHOT_PAGE_SIZE);
        if n_pages > MAX_SNAPSHOT_PAGES {
            return Err(SnapshotError::LimitExceeded(format!(
                "heap size {total_bytes} ({n_pages} pages) exceeds MAX_SNAPSHOT_PAGES ({MAX_SNAPSHOT_PAGES})"
            )));
        }
        let n_chunks = n_pages.div_ceil(CHUNK_PAGES);
        let zero_page: Arc<[u8; SNAPSHOT_PAGE_SIZE]> = Arc::new([0u8; SNAPSHOT_PAGE_SIZE]);
        let zero_chunk = Arc::new(CowChunk {
            pages: std::array::from_fn(|_| Arc::clone(&zero_page)),
        });
        Ok(Self {
            total_bytes,
            n_pages,
            chunks: vec![zero_chunk; n_chunks],
            dirty_masks: vec![0u64; n_chunks],
            last_dirty_count: 0,
        })
    }

    pub fn len(&self) -> usize {
        self.total_bytes
    }

    pub fn is_empty(&self) -> bool {
        self.total_bytes == 0
    }

    pub fn last_dirty_count(&self) -> usize {
        self.last_dirty_count
    }

    pub fn dirty_page_count(&self) -> usize {
        self.dirty_masks.iter().map(|m| m.count_ones() as usize).sum()
    }

    pub fn write(&mut self, addr: usize, data: &[u8]) -> Result<(), SnapshotError> {
        let end = addr
            .checked_add(data.len())
            .ok_or_else(|| SnapshotError::InvalidData("heap write address overflow".to_owned()))?;
        if end > self.total_bytes {
            return Err(SnapshotError::InvalidData(format!(
                "heap write out of bounds: {end} > {}",
                self.total_bytes
            )));
        }
        let mut done = 0usize;
        while done < data.len() {
            let cur = addr + done;
            let pidx = cur / SNAPSHOT_PAGE_SIZE;
            let off = cur % SNAPSHOT_PAGE_SIZE;
            let take = (SNAPSHOT_PAGE_SIZE - off).min(data.len() - done);
            let cidx = pidx / CHUNK_PAGES;
            let coff = pidx % CHUNK_PAGES;
            let chunk = Arc::make_mut(&mut self.chunks[cidx]);
            let page = Arc::make_mut(&mut chunk.pages[coff]);
            page[off..off + take].copy_from_slice(&data[done..done + take]);
            self.dirty_masks[cidx] |= 1u64 << coff;
            done += take;
        }
        Ok(())
    }

    pub fn read(&self, addr: usize, len: usize) -> Result<Vec<u8>, SnapshotError> {
        let end = addr
            .checked_add(len)
            .ok_or_else(|| SnapshotError::InvalidData("heap read address overflow".to_owned()))?;
        if end > self.total_bytes {
            return Err(SnapshotError::InvalidData(format!(
                "heap read out of bounds: {end} > {}",
                self.total_bytes
            )));
        }
        let mut out = vec![0u8; len];
        let mut done = 0usize;
        while done < len {
            let cur = addr + done;
            let pidx = cur / SNAPSHOT_PAGE_SIZE;
            let off = cur % SNAPSHOT_PAGE_SIZE;
            let take = (SNAPSHOT_PAGE_SIZE - off).min(len - done);
            let cidx = pidx / CHUNK_PAGES;
            let coff = pidx % CHUNK_PAGES;
            out[done..done + take].copy_from_slice(&self.chunks[cidx].pages[coff][off..off + take]);
            done += take;
        }
        Ok(out)
    }

    fn page_slice(&self, pidx: usize) -> &[u8] {
        let start = pidx * SNAPSHOT_PAGE_SIZE;
        let len = (self.total_bytes - start).min(SNAPSHOT_PAGE_SIZE);
        &self.chunks[pidx / CHUNK_PAGES].pages[pidx % CHUNK_PAGES][..len]
    }

    /// Takes an O(dirty_pages + n_chunks) CoW snapshot checkpoint with zero full-heap copy.
    pub fn take_cow_checkpoint(&mut self) -> CowPageHeap {
        let mut dirty = 0usize;
        for m in &mut self.dirty_masks {
            dirty += m.count_ones() as usize;
            *m = 0;
        }
        self.last_dirty_count = dirty;
        Self {
            total_bytes: self.total_bytes,
            n_pages: self.n_pages,
            chunks: self.chunks.clone(),
            dirty_masks: vec![0u64; self.chunks.len()],
            last_dirty_count: dirty,
        }
    }

    /// Emits a full snapshot containing only non-zero pages (zero pages are implicit).
    pub fn snapshot_full(&mut self, objects: Vec<HeapObject>, compute_sha: bool) -> HeapSnapshot {
        let mut dirty_pages = Vec::new();
        for pidx in 0..self.n_pages {
            let s = self.page_slice(pidx);
            if s.iter().any(|&b| b != 0) {
                dirty_pages.push(DirtyPage {
                    page_index: pidx as u32,
                    bytes: s.to_vec(),
                });
            }
        }
        let content_sha256 = compute_sha.then(|| {
            let all = self.read(0, self.total_bytes).unwrap_or_default();
            sha256(&all)
        });
        self.dirty_masks.fill(0);
        self.last_dirty_count = dirty_pages.len();
        HeapSnapshot {
            page_size: SNAPSHOT_PAGE_SIZE as u32,
            total_bytes: self.total_bytes as u64,
            base_snapshot_id: 0,
            dirty_pages,
            objects,
            content_sha256,
        }
    }

    /// Emits an incremental delta containing ONLY pages dirtied since the last snapshot/clear.
    pub fn snapshot_delta(
        &mut self,
        base_snapshot_id: u64,
        objects: Vec<HeapObject>,
    ) -> Result<HeapSnapshot, SnapshotError> {
        if base_snapshot_id == 0 {
            return Err(SnapshotError::InvalidData(
                "delta snapshot requires non-zero base_snapshot_id".to_owned(),
            ));
        }
        let mut dirty_pages = Vec::new();
        for cidx in 0..self.dirty_masks.len() {
            let mut m = self.dirty_masks[cidx];
            self.dirty_masks[cidx] = 0;
            while m != 0 {
                let bit = m.trailing_zeros() as usize;
                let pidx = cidx * CHUNK_PAGES + bit;
                if pidx < self.n_pages {
                    dirty_pages.push(DirtyPage {
                        page_index: pidx as u32,
                        bytes: self.page_slice(pidx).to_vec(),
                    });
                }
                m &= m - 1;
            }
        }
        self.last_dirty_count = dirty_pages.len();
        Ok(HeapSnapshot {
            page_size: SNAPSHOT_PAGE_SIZE as u32,
            total_bytes: self.total_bytes as u64,
            base_snapshot_id,
            dirty_pages,
            objects,
            content_sha256: None,
        })
    }

    /// Reconstructs a `CowPageHeap` from a full `HeapSnapshot`.
    pub fn from_full_snapshot(snap: &HeapSnapshot) -> Result<Self, SnapshotError> {
        snap.validate()?;
        if snap.base_snapshot_id != 0 {
            return Err(SnapshotError::BaseMismatch(format!(
                "expected full heap snapshot, got delta over {}",
                snap.base_snapshot_id
            )));
        }
        let total = usize::try_from(snap.total_bytes)
            .map_err(|_| SnapshotError::LimitExceeded("heap size exceeds usize".to_owned()))?;
        let mut heap = Self::zeroed(total)?;
        for dp in &snap.dirty_pages {
            let addr = (dp.page_index as usize) * SNAPSHOT_PAGE_SIZE;
            heap.write(addr, &dp.bytes)?;
        }
        heap.dirty_masks.fill(0);
        heap.last_dirty_count = 0;
        if let Some(want) = snap.content_sha256 {
            let all = heap.read(0, total)?;
            if sha256(&all) != want {
                return Err(SnapshotError::ChecksumMismatch);
            }
        }
        Ok(heap)
    }
}

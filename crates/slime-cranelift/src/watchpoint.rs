//! Safe-Rust 4 KiB CoW dirty-page checkpoint ring and narrowed write-barrier watchpoint
//! provenance engine paired with compiled Cranelift JIT replay (T15 Phase B).

use std::sync::Arc;

/// Fixed 4 KiB CoW page size matching `runtime/slime-rt-checkpoint`.
pub const COW_PAGE_SIZE: usize = 4096;

/// Target memory byte range monitored by a narrowed write barrier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WatchTarget {
    /// Start byte offset.
    pub addr: usize,
    /// Byte length (non-zero to match).
    pub len: usize,
}

impl WatchTarget {
    /// Create a watch target over `[addr, addr + len)`.
    pub const fn new(addr: usize, len: usize) -> Self {
        Self { addr, len }
    }

    /// True if write `[w_addr, w_addr + w_len)` overlaps this watch range.
    pub fn intersects(&self, w_addr: usize, w_len: usize) -> bool {
        if self.len == 0 || w_len == 0 {
            return false;
        }
        let end = self.addr.saturating_add(self.len);
        let w_end = w_addr.saturating_add(w_len);
        w_addr < end && self.addr < w_end
    }
}

/// Recorded write-barrier event emitted during replayable execution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteRecord {
    /// Monotonic replay step.
    pub step: u64,
    /// Mutating task identifier.
    pub task_id: u32,
    /// Function identifier.
    pub func_id: u32,
    /// Enclosing source function name.
    pub func_name: String,
    /// 1-based source line.
    pub line: u32,
    /// 1-based source column.
    pub col: u32,
    /// Byte address written.
    pub addr: usize,
    /// Newly written payload bytes.
    pub data: Vec<u8>,
}

/// Complete `last-write` provenance result for a watched address range.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchHit {
    /// Exact step of the last overlapping write at or before `at_step`.
    pub step: u64,
    /// Task that performed the write.
    pub task_id: u32,
    /// Function identifier.
    pub func_id: u32,
    /// Enclosing function name.
    pub func_name: String,
    /// 1-based source line.
    pub line: u32,
    /// 1-based source column.
    pub col: u32,
    /// Byte address written.
    pub addr: usize,
    /// Bytes stored at `[addr..addr + new_bytes.len())` immediately before this write.
    pub prev_bytes: Vec<u8>,
    /// Newly written bytes.
    pub new_bytes: Vec<u8>,
}

/// Copy-on-write 4 KiB page image enabling O(dirty pages) checkpointing over large states (e.g. 256 MiB).
#[derive(Clone)]
pub struct CowMemory {
    len: usize,
    pages: Vec<Arc<[u8; COW_PAGE_SIZE]>>,
}

impl CowMemory {
    /// Allocate a zero-filled `len`-byte CoW memory image (sharing one zero page until mutated).
    pub fn zeroed(len: usize) -> Self {
        let num_pages = len.div_ceil(COW_PAGE_SIZE).max(1);
        let zero = Arc::new([0u8; COW_PAGE_SIZE]);
        Self {
            len,
            pages: vec![zero; num_pages],
        }
    }

    /// Total logical byte length.
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if logical byte length is zero.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Write `bytes` at `addr`, cloning only touched 4 KiB pages on demand.
    pub fn write(&mut self, addr: usize, bytes: &[u8]) -> Result<(), String> {
        let end = addr
            .checked_add(bytes.len())
            .ok_or_else(|| "write address overflow".to_owned())?;
        if end > self.len {
            return Err(format!("write out of bounds: {end} > {}", self.len));
        }
        let mut off = 0usize;
        while off < bytes.len() {
            let cur = addr + off;
            let p_idx = cur / COW_PAGE_SIZE;
            let p_off = cur % COW_PAGE_SIZE;
            let take = (COW_PAGE_SIZE - p_off).min(bytes.len() - off);
            let page = Arc::make_mut(&mut self.pages[p_idx]);
            page[p_off..p_off + take].copy_from_slice(&bytes[off..off + take]);
            off += take;
        }
        Ok(())
    }

    /// Read `len` bytes starting at `addr`.
    pub fn read(&self, addr: usize, len: usize) -> Result<Vec<u8>, String> {
        let end = addr
            .checked_add(len)
            .ok_or_else(|| "read address overflow".to_owned())?;
        if end > self.len {
            return Err(format!("read out of bounds: {end} > {}", self.len));
        }
        let mut out = vec![0u8; len];
        let mut off = 0usize;
        while off < len {
            let cur = addr + off;
            let p_idx = cur / COW_PAGE_SIZE;
            let p_off = cur % COW_PAGE_SIZE;
            let take = (COW_PAGE_SIZE - p_off).min(len - off);
            out[off..off + take].copy_from_slice(&self.pages[p_idx][p_off..p_off + take]);
            off += take;
        }
        Ok(out)
    }
}

/// Snapshot captured at a monotonic step and write-log cursor.
#[derive(Clone)]
pub struct CowCheckpoint {
    /// Step recorded at this checkpoint.
    pub step: u64,
    /// Index into `WriteBarrierLog::writes` at capture time.
    pub write_cursor: usize,
    /// CoW page snapshot (`Arc` clones).
    pub memory: CowMemory,
}

/// Replayable write-barrier log backed by CoW checkpoints for sub-millisecond `last-write` seeks.
pub struct WriteBarrierLog {
    active: CowMemory,
    checkpoints: Vec<CowCheckpoint>,
    writes: Vec<WriteRecord>,
}

impl WriteBarrierLog {
    /// Create a new write-barrier log over `mem_len` bytes, capturing an initial step-0 checkpoint.
    pub fn new(mem_len: usize) -> Self {
        let active = CowMemory::zeroed(mem_len);
        let init = CowCheckpoint {
            step: 0,
            write_cursor: 0,
            memory: active.clone(),
        };
        Self {
            active,
            checkpoints: vec![init],
            writes: Vec::new(),
        }
    }

    /// Apply a write and record its provenance metadata.
    pub fn record_write(&mut self, rec: WriteRecord) -> Result<(), String> {
        self.active.write(rec.addr, &rec.data)?;
        self.writes.push(rec);
        Ok(())
    }

    /// Capture a copy-on-write snapshot at `step`.
    pub fn snapshot(&mut self, step: u64) {
        self.checkpoints.push(CowCheckpoint {
            step,
            write_cursor: self.writes.len(),
            memory: self.active.clone(),
        });
    }

    /// Number of stored CoW checkpoints.
    pub fn checkpoint_count(&self) -> usize {
        self.checkpoints.len()
    }

    /// Locate the exact last write overlapping `target` at or before `at_step` by restoring
    /// the nearest preceding CoW checkpoint and replaying forward with a narrowed write barrier.
    pub fn find_last_write(&self, target: WatchTarget, at_step: u64) -> Option<WatchHit> {
        let start_idx = self
            .checkpoints
            .iter()
            .rposition(|c| c.step <= at_step)
            .unwrap_or(0);
        let mut upper = self.writes.len();

        for ckpt_idx in (0..=start_idx).rev() {
            let ckpt = &self.checkpoints[ckpt_idx];
            let mut mem = ckpt.memory.clone();
            let mut hit: Option<WatchHit> = None;
            for rec in &self.writes[ckpt.write_cursor..upper.min(self.writes.len())] {
                if rec.step > at_step {
                    break;
                }
                let matched = target.intersects(rec.addr, rec.data.len());
                let prev_bytes = if matched {
                    mem.read(rec.addr, rec.data.len()).unwrap_or_default()
                } else {
                    Vec::new()
                };
                if mem.write(rec.addr, &rec.data).is_err() {
                    continue;
                }
                if matched {
                    hit = Some(WatchHit {
                        step: rec.step,
                        task_id: rec.task_id,
                        func_id: rec.func_id,
                        func_name: rec.func_name.clone(),
                        line: rec.line,
                        col: rec.col,
                        addr: rec.addr,
                        prev_bytes,
                        new_bytes: rec.data.clone(),
                    });
                }
            }
            if hit.is_some() {
                return hit;
            }
            upper = ckpt.write_cursor;
        }
        None
    }
}

//! Backward write-barrier watchpoint provenance (`last-write`).

use crate::checkpoint::{SessionTrace, SourceLoc, TraceOp};

/// Memory address range or logical field path monitored by a write watchpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchRange {
    /// Start byte address.
    pub addr: usize,
    /// Byte length (0 matches only by `field_path`).
    pub len: usize,
    /// Optional logical field path filter (e.g. `store.stock["mug"]`).
    pub field_path: Option<String>,
}

impl WatchRange {
    /// Watch byte range `[addr..addr + len)`.
    pub fn bytes(addr: usize, len: usize) -> Self {
        Self {
            addr,
            len,
            field_path: None,
        }
    }

    /// Watch a named field path (and optionally its byte range).
    pub fn field(path: impl Into<String>, addr: usize, len: usize) -> Self {
        Self {
            addr,
            len,
            field_path: Some(path.into()),
        }
    }

    /// True if a write at `[w_addr..w_addr + w_len)` with optional `w_field` intersects this watch.
    pub fn matches(&self, w_addr: usize, w_len: usize, w_field: Option<&str>) -> bool {
        if let Some(fp) = &self.field_path {
            if w_field == Some(fp.as_str()) {
                return true;
            }
        }
        if self.len == 0 || w_len == 0 {
            return false;
        }
        let end = self.addr.saturating_add(self.len);
        let w_end = w_addr.saturating_add(w_len);
        w_addr < end && self.addr < w_end
    }
}

/// Complete provenance record for the last write to a watched location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteProvenance {
    /// Typed pre/post values if a scalar store was observed.
    pub scalar: Option<crate::checkpoint::ScalarStore>,
    /// Monotonic step of the mutating write.
    pub step: u64,
    /// Mutating task identifier.
    pub task_id: u32,
    /// Enclosing function name.
    pub func_name: String,
    /// Source file path.
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// Exact byte address written.
    pub addr: usize,
    /// Previous bytes stored at `[addr..addr + new_bytes.len())` before the write.
    pub prev_bytes: Vec<u8>,
    /// Newly written bytes.
    pub new_bytes: Vec<u8>,
    /// Optional logical field path.
    pub field_path: Option<String>,
    /// Call stack at the mutating write (innermost first).
    pub call_stack: Vec<SourceLoc>,
}

/// Find the exact last write overlapping `watch` at or before `at_step` by walking backward
/// across checkpoints and replaying each interval with narrowed write-barrier probing.
pub fn find_last_write(
    session: &SessionTrace,
    watch: &WatchRange,
    at_step: u64,
) -> Option<WriteProvenance> {
    if session.ops.is_empty() {
        return None;
    }
    let start_ckpt = session.checkpoint_index_for(at_step);
    let mut upper_op_idx = session.ops.len();
    for ckpt_idx in (0..=start_ckpt).rev() {
        let (mut mem, _tasks, op_idx, _step) = session.restore_checkpoint(ckpt_idx);
        let mut last_hit: Option<WriteProvenance> = None;
        let end = upper_op_idx.min(session.ops.len());
        for op in &session.ops[op_idx..end] {
            if op.step() > at_step {
                break;
            }
            if let TraceOp::Write(w) = op {
                let hit = watch.matches(w.addr, w.new_bytes.len(), w.field_path.as_deref());
                let scalar = session.scalars.get(&w.step);
                let prev_bytes = match (hit, scalar) {
                    (false, _) => Vec::new(),
                    (true, Some(s)) => s.before.map_or_else(Vec::new, |v| v.bytes()),
                    (true, None) => mem.read_bytes(w.addr, w.new_bytes.len()),
                };
                let _ = mem.write_bytes(w.addr, &w.new_bytes);
                if hit {
                    last_hit = Some(WriteProvenance {
                        scalar: scalar.cloned(),
                        step: w.step,
                        task_id: w.task_id,
                        func_name: w.loc.func.clone(),
                        file: w.loc.file.clone(),
                        line: w.loc.line,
                        col: w.loc.col,
                        addr: w.addr,
                        prev_bytes,
                        new_bytes: w.new_bytes.clone(),
                        field_path: w.field_path.clone(),
                        call_stack: w.call_stack.clone(),
                    });
                }
            }
        }
        if last_hit.is_some() {
            return last_hit;
        }
        upper_op_idx = op_idx;
        if op_idx == 0 {
            break;
        }
    }
    None
}

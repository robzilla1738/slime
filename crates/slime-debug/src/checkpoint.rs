//! Incremental 4 KiB CoW dirty-page checkpoint ring and fast-forward replay cursor.

use std::collections::BTreeMap;
use std::sync::Arc;

/// Fixed CoW page granularity (4 KiB).
pub const PAGE_SIZE: usize = 4096;

/// Source location attached to writes, traps, and stack frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceLoc {
    /// Source file path.
    pub file: String,
    /// 1-based line number.
    pub line: u32,
    /// 1-based column number.
    pub col: u32,
    /// Enclosing function name.
    pub func: String,
}

impl SourceLoc {
    /// Construct a source location.
    pub fn new(
        file: impl Into<String>,
        line: u32,
        col: u32,
        func: impl Into<String>,
    ) -> Self {
        Self {
            file: file.into(),
            line,
            col,
            func: func.into(),
        }
    }
}

/// Category of runtime trap recorded in a session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrapKind {
    /// Failed `assert` / post-condition.
    Assertion,
    /// Out-of-bounds index.
    Bounds,
    /// Integer arithmetic overflow.
    Overflow,
    /// Division by zero.
    DivZero,
    /// Unsynchronized data race.
    Race,
    /// Explicit panic / unreachable.
    Panic,
}

impl TrapKind {
    /// Short stable label.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Assertion => "assertion",
            Self::Bounds => "bounds",
            Self::Overflow => "overflow",
            Self::DivZero => "div_zero",
            Self::Race => "race",
            Self::Panic => "panic",
        }
    }
}

/// Recorded trap or assertion failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrapInfo {
    /// Execution step where the trap fired.
    pub step: u64,
    /// Task that trapped.
    pub task_id: u32,
    /// Trap category.
    pub kind: TrapKind,
    /// Human-readable message.
    pub message: String,
    /// Source location of the failing statement.
    pub loc: SourceLoc,
}

/// Recorded memory mutation emitted by write instrumentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteOp {
    /// Monotonic execution step.
    pub step: u64,
    /// Mutating task identifier.
    pub task_id: u32,
    /// Byte address in the linear session memory image.
    pub addr: usize,
    /// Bytes written to `[addr..addr + new_bytes.len())`.
    pub new_bytes: Vec<u8>,
    /// Optional logical field path (e.g. `store.stock["mug"]`).
    pub field_path: Option<String>,
    /// Exact mutating statement location.
    pub loc: SourceLoc,
    /// Call stack snapshot at the mutation site (innermost first).
    pub call_stack: Vec<SourceLoc>,
}

/// Recorded capability call outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CapEvent {
    /// Monotonic execution step.
    pub step: u64,
    /// Issuing task identifier.
    pub task_id: u32,
    /// Capability name (e.g. `Fs`, `Net`, `Clock`, `Random`).
    pub capability: String,
    /// Method name (e.g. `read`, `write`, `send`).
    pub method: String,
    /// Canonicalized argument representation.
    pub canonical_args: String,
    /// Recorded outcome or metadata token.
    pub outcome: String,
    /// True if payload originated from `Secret<T>` and must be scrubbed on export.
    pub is_secret: bool,
}

/// Snapshot of one resumable task frame at a checkpoint.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskFrameSnap {
    /// Task identifier.
    pub task_id: u32,
    /// State-machine resume tag.
    pub state_tag: u32,
    /// Captured local variable name/value pairs.
    pub locals: Vec<(String, String)>,
    /// Active call stack (innermost first).
    pub call_stack: Vec<SourceLoc>,
}

/// One recorded event inside a [`SessionTrace`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TraceOp {
    /// Memory write.
    Write(WriteOp),
    /// Capability boundary call.
    Cap(CapEvent),
    /// Context switch to another task.
    TaskSwitch {
        /// Monotonic step.
        step: u64,
        /// Newly scheduled task ID.
        task_id: u32,
    },
    /// Trap or assertion failure.
    Trap(TrapInfo),
}

impl TraceOp {
    /// Return the monotonic execution step of this operation.
    pub fn step(&self) -> u64 {
        match self {
            Self::Write(w) => w.step,
            Self::Cap(c) => c.step,
            Self::TaskSwitch { step, .. } => *step,
            Self::Trap(t) => t.step,
        }
    }

    /// Return the task ID responsible for this operation.
    pub fn task_id(&self) -> u32 {
        match self {
            Self::Write(w) => w.task_id,
            Self::Cap(c) => c.task_id,
            Self::TaskSwitch { task_id, .. } => *task_id,
            Self::Trap(t) => t.task_id,
        }
    }

    /// Return the source location if recorded on this op.
    pub fn loc(&self) -> Option<&SourceLoc> {
        match self {
            Self::Write(w) => Some(&w.loc),
            Self::Trap(t) => Some(&t.loc),
            Self::Cap(_) | Self::TaskSwitch { .. } => None,
        }
    }
}

/// Metadata header accompanying a recorded debug session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionMeta {
    /// Human-readable session identifier.
    pub session_id: String,
    /// Target triple where the trace was captured.
    pub target_triple: String,
    /// Deterministic RNG seed.
    pub seed: u64,
    /// Known `Secret<T>` values to scrub during minimization/export.
    pub secrets: Vec<String>,
}

/// Copy-on-write 4 KiB paged memory image supporting O(1)-page clones.
///
/// Cloning a 256 MiB image only duplicates 65,536 `Arc` pointers (~512 KiB),
/// making random backward/forward seeks orders of magnitude faster than full copies.
#[derive(Clone)]
pub struct PagedMemory {
    total_len: usize,
    zero_page: Arc<[u8; PAGE_SIZE]>,
    pages: Vec<Arc<[u8; PAGE_SIZE]>>,
}

impl PagedMemory {
    /// Allocate a zero-filled CoW memory image of `total_len` bytes.
    pub fn new(total_len: usize) -> Self {
        let num_pages = total_len.div_ceil(PAGE_SIZE);
        let zero_page = Arc::new([0u8; PAGE_SIZE]);
        let pages = vec![Arc::clone(&zero_page); num_pages];
        Self {
            total_len,
            zero_page,
            pages,
        }
    }

    /// Total addressable byte size.
    pub fn len(&self) -> usize {
        self.total_len
    }

    /// True if total addressable byte size is zero.
    pub fn is_empty(&self) -> bool {
        self.total_len == 0
    }

    /// Number of 4 KiB pages.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Return the shared immutable reference to `page_idx`.
    pub fn page(&self, page_idx: usize) -> Option<&Arc<[u8; PAGE_SIZE]>> {
        self.pages.get(page_idx)
    }

    /// Replace `page_idx` with a pre-built CoW page without copying bytes.
    pub fn set_page(&mut self, page_idx: usize, page: Arc<[u8; PAGE_SIZE]>) {
        if let Some(slot) = self.pages.get_mut(page_idx) {
            *slot = page;
        }
    }

    /// Scrub matching byte substrings across all non-zero pages (CoW-safe).
    pub(crate) fn scrub_substrings(&mut self, secrets: &[String]) {
        for pidx in 0..self.pages.len() {
            if Arc::ptr_eq(&self.pages[pidx], &self.zero_page) {
                continue;
            }
            let hit = secrets.iter().any(|s| {
                let sb = s.as_bytes();
                !sb.is_empty() && self.pages[pidx].windows(sb.len()).any(|w| w == sb)
            });
            if hit {
                let page = Arc::make_mut(&mut self.pages[pidx]);
                for s in secrets {
                    let sb = s.as_bytes();
                    if sb.is_empty() || sb.len() > page.len() {
                        continue;
                    }
                    let mut i = 0usize;
                    while i + sb.len() <= page.len() {
                        if &page[i..i + sb.len()] == sb {
                            page[i..i + sb.len()].fill(b'*');
                            i += sb.len();
                        } else {
                            i += 1;
                        }
                    }
                }
            }
        }
    }

    /// True if any non-zero page contains `needle`.
    pub(crate) fn contains_bytes(&self, needle: &[u8]) -> bool {
        if needle.is_empty() {
            return false;
        }
        self.pages.iter().any(|p| {
            !Arc::ptr_eq(p, &self.zero_page) && p.windows(needle.len()).any(|w| w == needle)
        })
    }

    /// Return true if `page_idx` still points to the shared zero page.
    pub fn is_zero_page(&self, page_idx: usize) -> bool {
        self.pages
            .get(page_idx)
            .is_some_and(|p| Arc::ptr_eq(p, &self.zero_page))
    }

    /// Read bytes from `[addr..addr + len)`.
    pub fn read_bytes(&self, addr: usize, len: usize) -> Vec<u8> {
        let end = addr.saturating_add(len).min(self.total_len);
        let mut out = Vec::with_capacity(end.saturating_sub(addr));
        let mut cur = addr;
        while cur < end {
            let pidx = cur / PAGE_SIZE;
            let off = cur % PAGE_SIZE;
            let take = (PAGE_SIZE - off).min(end - cur);
            out.extend_from_slice(&self.pages[pidx][off..off + take]);
            cur += take;
        }
        out
    }

    /// Write `data` at `addr` using copy-on-write per touched 4 KiB page.
    ///
    /// Returns the list of page indices touched by this write.
    pub fn write_bytes(&mut self, addr: usize, data: &[u8]) -> Vec<usize> {
        let mut touched = Vec::new();
        let mut cur = addr;
        let mut src_off = 0usize;
        let end = addr.saturating_add(data.len()).min(self.total_len);
        while cur < end {
            let pidx = cur / PAGE_SIZE;
            let off = cur % PAGE_SIZE;
            let take = (PAGE_SIZE - off).min(end - cur);
            let page = Arc::make_mut(&mut self.pages[pidx]);
            page[off..off + take].copy_from_slice(&data[src_off..src_off + take]);
            touched.push(pidx);
            cur += take;
            src_off += take;
        }
        touched
    }
}

/// One incremental checkpoint capturing only the 4 KiB pages dirtied since its predecessor.
#[derive(Clone)]
pub struct Checkpoint {
    /// Execution step at which this checkpoint was taken.
    pub step: u64,
    /// Index into `SessionTrace::ops` of the first op strictly after this checkpoint.
    pub op_index: usize,
    /// Resumable task frame snapshots at this checkpoint.
    pub task_frames: Vec<TaskFrameSnap>,
    /// Optional full CoW page-pointer snapshot (periodic keyframe for O(1) seek).
    full_pages: Option<PagedMemory>,
    /// Incremental CoW dirty pages `(page_idx, page_bytes)` relative to the prior checkpoint.
    pub dirty_pages: Vec<(usize, Arc<[u8; PAGE_SIZE]>)>,
}

impl Checkpoint {
    /// Scrub matching byte substrings across checkpoint keyframe and dirty pages.
    pub(crate) fn scrub_pages(&mut self, secrets: &[String]) {
        if let Some(fp) = self.full_pages.as_mut() {
            fp.scrub_substrings(secrets);
        }
        for (_, page) in &mut self.dirty_pages {
            let hit = secrets.iter().any(|s| {
                let sb = s.as_bytes();
                !sb.is_empty() && page.windows(sb.len()).any(|w| w == sb)
            });
            if hit {
                let buf = Arc::make_mut(page);
                for s in secrets {
                    let sb = s.as_bytes();
                    if sb.is_empty() || sb.len() > buf.len() {
                        continue;
                    }
                    let mut i = 0usize;
                    while i + sb.len() <= buf.len() {
                        if &buf[i..i + sb.len()] == sb {
                            buf[i..i + sb.len()].fill(b'*');
                            i += sb.len();
                        } else {
                            i += 1;
                        }
                    }
                }
            }
        }
    }

    /// True if any checkpoint keyframe or dirty page contains `needle`.
    pub(crate) fn pages_contain_bytes(&self, needle: &[u8]) -> bool {
        if needle.is_empty() {
            return false;
        }
        self.full_pages
            .as_ref()
            .is_some_and(|fp| fp.contains_bytes(needle))
            || self
                .dirty_pages
                .iter()
                .any(|(_, p)| p.windows(needle.len()).any(|w| w == needle))
    }

    /// Number of dirty 4 KiB pages recorded by this delta checkpoint.
    pub fn dirty_page_count(&self) -> usize {
        self.dirty_pages.len()
    }
}

/// Recorded execution trace backed by a CoW checkpoint ring.
#[derive(Clone)]
pub struct SessionTrace {
    /// VM scalar observations by event step. Native byte traces leave this empty.
    pub scalars: BTreeMap<u64, ScalarStore>,
    /// Session metadata.
    pub metadata: SessionMeta,
    /// Initial CoW memory image before step 0.
    pub initial_mem: PagedMemory,
    /// Ordered checkpoint ring (`cp.step` monotonically increasing).
    pub checkpoints: Vec<Checkpoint>,
    /// Ordered recorded operations.
    pub ops: Vec<TraceOp>,
}

/// Exact runtime values. Register and frame IDs are independent of addresses
/// assigned to the debugger's virtual memory image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScalarStore {
    /// Invocation that performed the write.
    pub frame: u64,
    /// Invocation that owns the storage, or zero for a global.
    pub owner: u64,
    /// Storage slot within the owning frame.
    pub slot: u32,
    /// Value immediately before the store, if initialized.
    pub before: Option<slime_replay::vm_trace::Scalar>,
    /// Value committed by the store.
    pub after: slime_replay::vm_trace::Scalar,
}

impl SessionTrace {
    /// Create a new trace with `mem_len` bytes of zero-initialized CoW memory.
    pub fn new(metadata: SessionMeta, mem_len: usize) -> Self {
        let initial_mem = PagedMemory::new(mem_len);
        Self {
            scalars: BTreeMap::new(),
            metadata,
            initial_mem,
            checkpoints: Vec::new(),
            ops: Vec::new(),
        }
    }

    /// Build checkpoints automatically from recorded ops using a fixed op stride and
    /// periodic full CoW keyframes (zero 256 MiB data duplication via `Arc`).
    pub fn build_checkpoints(&mut self, ops_per_ckpt: usize, keyframe_every: usize) {
        let stride = ops_per_ckpt.max(1);
        let kf = keyframe_every.max(1);
        let mut mem = self.initial_mem.clone();
        let mut dirty: BTreeMap<usize, bool> = BTreeMap::new();
        let mut tasks: BTreeMap<u32, TaskFrameSnap> = BTreeMap::new();
        let mut ckpts = Vec::new();

        // Always anchor step 0.
        ckpts.push(Checkpoint {
            step: 0,
            op_index: 0,
            task_frames: Vec::new(),
            full_pages: Some(mem.clone()),
            dirty_pages: Vec::new(),
        });

        for (idx, op) in self.ops.iter().enumerate() {
            apply_op_to_state(op, &mut mem, &mut tasks, Some(&mut dirty));
            if (idx + 1) % stride == 0 {
                let is_kf = (ckpts.len() % kf) == 0;
                let dirty_pages = dirty
                    .keys()
                    .filter_map(|&p| mem.page(p).map(|arc| (p, Arc::clone(arc))))
                    .collect();
                dirty.clear();
                ckpts.push(Checkpoint {
                    step: op.step(),
                    op_index: idx + 1,
                    task_frames: tasks.values().cloned().collect(),
                    full_pages: if is_kf { Some(mem.clone()) } else { None },
                    dirty_pages,
                });
            }
        }
        self.checkpoints = ckpts;
    }

    /// Highest execution step recorded in this trace.
    pub fn max_step(&self) -> u64 {
        self.ops.last().map_or(0, TraceOp::step)
    }

    /// Index of the latest checkpoint with `cp.step <= target_step`.
    pub fn checkpoint_index_for(&self, target_step: u64) -> usize {
        if self.checkpoints.is_empty() {
            return 0;
        }
        match self.checkpoints.binary_search_by_key(&target_step, |c| c.step) {
            Ok(i) => i,
            Err(0) => 0,
            Err(i) => i - 1,
        }
    }

    /// Index of the latest checkpoint with `cp.op_index <= target_op_idx`.
    pub fn checkpoint_index_for_op(&self, target_op_idx: usize) -> usize {
        if self.checkpoints.is_empty() {
            return 0;
        }
        match self
            .checkpoints
            .binary_search_by_key(&target_op_idx, |c| c.op_index)
        {
            Ok(i) => i,
            Err(0) => 0,
            Err(i) => i - 1,
        }
    }

    /// Restore the CoW memory image and task frames at checkpoint `ckpt_idx`.
    pub fn restore_checkpoint(&self, ckpt_idx: usize) -> (PagedMemory, BTreeMap<u32, TaskFrameSnap>, usize, u64) {
        let Some(target) = self.checkpoints.get(ckpt_idx) else {
            return (self.initial_mem.clone(), BTreeMap::new(), 0, 0);
        };
        // Walk back to the nearest full CoW pointer keyframe.
        let mut kf_idx = ckpt_idx;
        while kf_idx > 0 && self.checkpoints[kf_idx].full_pages.is_none() {
            kf_idx -= 1;
        }
        let mut mem = self.checkpoints[kf_idx]
            .full_pages
            .as_ref()
            .cloned()
            .unwrap_or_else(|| self.initial_mem.clone());
        for cp in &self.checkpoints[(kf_idx + 1)..=ckpt_idx] {
            for (pidx, page) in &cp.dirty_pages {
                mem.set_page(*pidx, Arc::clone(page));
            }
        }
        let mut tasks = BTreeMap::new();
        for tf in &target.task_frames {
            tasks.insert(tf.task_id, tf.clone());
        }
        (mem, tasks, target.op_index, target.step)
    }

    /// Collect all distinct task IDs seen across the trace.
    pub fn task_ids(&self) -> Vec<u32> {
        let mut ids: Vec<u32> = self.ops.iter().map(TraceOp::task_id).collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

fn apply_op_to_state(
    op: &TraceOp,
    mem: &mut PagedMemory,
    tasks: &mut BTreeMap<u32, TaskFrameSnap>,
    dirty_pages: Option<&mut BTreeMap<usize, bool>>,
) {
    match op {
        TraceOp::Write(w) => {
            let touched = mem.write_bytes(w.addr, &w.new_bytes);
            if let Some(d) = dirty_pages {
                for p in touched {
                    d.insert(p, true);
                }
            }
            let entry = tasks.entry(w.task_id).or_insert_with(|| TaskFrameSnap {
                task_id: w.task_id,
                state_tag: 0,
                locals: Vec::new(),
                call_stack: Vec::new(),
            });
            entry.call_stack.clone_from(&w.call_stack);
            if let Some(fp) = &w.field_path {
                let hex = hex_bytes(&w.new_bytes);
                if let Some(slot) = entry.locals.iter_mut().find(|(k, _)| k == fp) {
                    slot.1 = hex;
                } else {
                    entry.locals.push((fp.clone(), hex));
                }
            }
        }
        TraceOp::Cap(c) => {
            let entry = tasks.entry(c.task_id).or_insert_with(|| TaskFrameSnap {
                task_id: c.task_id,
                state_tag: 0,
                locals: Vec::new(),
                call_stack: Vec::new(),
            });
            entry.state_tag = entry.state_tag.saturating_add(1);
        }
        TraceOp::TaskSwitch { task_id, .. } => {
            tasks.entry(*task_id).or_insert_with(|| TaskFrameSnap {
                task_id: *task_id,
                state_tag: 0,
                locals: Vec::new(),
                call_stack: Vec::new(),
            });
        }
        TraceOp::Trap(t) => {
            let entry = tasks.entry(t.task_id).or_insert_with(|| TaskFrameSnap {
                task_id: t.task_id,
                state_tag: 0,
                locals: Vec::new(),
                call_stack: Vec::new(),
            });
            if entry.call_stack.is_empty() {
                entry.call_stack.push(t.loc.clone());
            }
        }
    }
}

/// Format bytes as lowercase hex for concise debug output.
pub fn hex_bytes(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0xf) as usize] as char);
    }
    s
}

/// Bidirectional time-travel cursor over a [`SessionTrace`].
pub struct ReplayCursor<'a> {
    session: &'a SessionTrace,
    current_step: u64,
    next_op_idx: usize,
    mem: PagedMemory,
    tasks: BTreeMap<u32, TaskFrameSnap>,
    last_trap: Option<TrapInfo>,
}

impl<'a> ReplayCursor<'a> {
    /// Open a cursor positioned at step 0.
    pub fn new(session: &'a SessionTrace) -> Self {
        let (mem, tasks, next_op_idx, current_step) = session.restore_checkpoint(0);
        Self {
            session,
            current_step,
            next_op_idx,
            mem,
            tasks,
            last_trap: None,
        }
    }

    /// Current execution step.
    pub fn step(&self) -> u64 {
        self.current_step
    }

    /// Index of the next op to execute.
    pub fn next_op_index(&self) -> usize {
        self.next_op_idx
    }

    /// Borrow the underlying CoW memory image at the current step.
    pub fn mem(&self) -> &PagedMemory {
        &self.mem
    }

    /// Borrow the active task frame snapshots at the current step.
    pub fn tasks(&self) -> &BTreeMap<u32, TaskFrameSnap> {
        &self.tasks
    }

    /// Return the trap encountered at or before the current step, if any.
    pub fn last_trap(&self) -> Option<&TrapInfo> {
        self.last_trap.as_ref()
    }

    /// Return the most recently executed operation, if any.
    pub fn current_op(&self) -> Option<&'a TraceOp> {
        self.next_op_idx
            .checked_sub(1)
            .and_then(|i| self.session.ops.get(i))
    }

    /// Seek forward or backward to `target_step` via nearest CoW checkpoint + fast-forward.
    pub fn seek_to_step(&mut self, target_step: u64) {
        let ckpt_idx = self.session.checkpoint_index_for(target_step);
        let (mem, tasks, op_idx, step) = self.session.restore_checkpoint(ckpt_idx);
        self.mem = mem;
        self.tasks = tasks;
        self.next_op_idx = op_idx;
        self.current_step = step;
        self.last_trap = None;
        while let Some(op) = self.session.ops.get(self.next_op_idx) {
            if op.step() > target_step {
                break;
            }
            self.apply_next();
        }
    }

    /// Execute one recorded operation forward.
    pub fn step_forward(&mut self) -> Option<&'a TraceOp> {
        if self.next_op_idx >= self.session.ops.len() {
            return None;
        }
        Some(self.apply_next())
    }

    /// Step backward by one recorded operation via nearest checkpoint restore + replay.
    pub fn step_back(&mut self) -> Option<&'a TraceOp> {
        let target_idx = self.next_op_idx.checked_sub(1)?;
        let ckpt_idx = self.session.checkpoint_index_for_op(target_idx);
        let (mem, tasks, op_idx, step) = self.session.restore_checkpoint(ckpt_idx);
        self.mem = mem;
        self.tasks = tasks;
        self.next_op_idx = op_idx;
        self.current_step = step;
        self.last_trap = None;
        while self.next_op_idx < target_idx {
            let _ = self.apply_next();
        }
        self.current_op()
    }

    fn apply_next(&mut self) -> &'a TraceOp {
        let op = &self.session.ops[self.next_op_idx];
        apply_op_to_state(op, &mut self.mem, &mut self.tasks, None);
        if let TraceOp::Trap(t) = op {
            self.last_trap = Some(t.clone());
        }
        self.current_step = op.step();
        self.next_op_idx += 1;
        op
    }
}

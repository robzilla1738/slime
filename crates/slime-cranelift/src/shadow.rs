//! Shadow allocation, initialized-byte, alignment, and active-epoch verifier
//! for Cranelift JIT execution (`--jit-verify` / `SLIME_JIT_VERIFY=1`).
//!
//! Zero `unsafe` code lives in this module; guarded buffer canary bytes are
//! inspected through [`crate::trampoline::AlignedBuf::verify_canary`].

use std::collections::{BTreeMap, VecDeque};

use slime_mir::{BlockId, FuncId, Module, Span};

/// Non-`TrapCode` status returned by JIT code when the shadow verifier traps.
/// Distinct from `slime_mir::TrapCode` (`1..=17`) so callers always distinguish
/// verifier faults from ordinary Slime language traps.
pub const JIT_VERIFY_TRAP_CODE: u32 = 0xFFFF_0001;

/// Byte width of each leading and trailing guard canary around a guarded buffer.
pub const GUARD_BYTES: usize = 16;

/// Maximum number of retired region tombstones retained for stale-epoch reports.
const RETIRED_CAP: usize = 4096;

/// Returns `true` when `SLIME_JIT_VERIFY` requests runtime shadow verification.
pub fn env_verify_memory() -> bool {
    std::env::var_os("SLIME_JIT_VERIFY")
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Specific memory-safety invariant violated under Cranelift shadow verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JitVerifyErrorKind {
    /// Access `[address, address + size)` escaped every live region (or wrapped).
    OutOfBounds,
    /// Access address did not satisfy the instruction/type alignment requirement.
    Misaligned {
        /// Required byte alignment (`> 1`).
        required_align: usize,
    },
    /// Read touched at least one byte that had not been initialized yet.
    UninitializedRead,
    /// Access targeted a retired/freed/reallocated region or mismatched epoch.
    StaleEpoch {
        /// Epoch expected by the access or recorded when the region was live.
        expected_epoch: u64,
        /// Current or retirement epoch observed by the verifier.
        actual_epoch: u64,
    },
    /// Write targeted a read-only shadow region (e.g. `StaticBytes` or live-edit literals).
    WriteToReadOnly,
    /// Leading or trailing guard canary byte was corrupted across the JIT/host boundary.
    CanaryCorrupted {
        /// Signed byte offset relative to the logical buffer base (`< 0` underflow, `>= len` overrun).
        byte_offset: isize,
    },
}

/// Diagnostic payload produced when `--jit-verify` catches a memory defect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JitVerifyError {
    /// Defect category.
    pub kind: JitVerifyErrorKind,
    /// Faulting byte address.
    pub address: usize,
    /// Faulting access size in bytes.
    pub size: usize,
    /// Expected active epoch when known.
    pub expected_epoch: Option<u64>,
    /// Actual/retirement epoch when known.
    pub actual_epoch: Option<u64>,
    /// Base address of the matched or nearest shadow region, if any.
    pub region_base: Option<usize>,
    /// Logical byte length of the matched or nearest shadow region, if any.
    pub region_len: Option<usize>,
    /// Active MIR function ID.
    pub func_id: FuncId,
    /// Active MIR function name.
    pub func_name: String,
    /// Active MIR basic block ID.
    pub block_id: BlockId,
    /// Source span associated with the faulting instruction.
    pub span: Span,
    /// Formatted diagnostic summary.
    pub message: String,
}

impl std::fmt::Display for JitVerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "jit-verify {:?}: {} (fn `{}` bb{} at {}, addr={:#x}, size={}",
            self.kind,
            self.message,
            self.func_name,
            self.block_id.0,
            self.span,
            self.address,
            self.size
        )?;
        if let (Some(exp), Some(act)) = (self.expected_epoch, self.actual_epoch) {
            write!(f, ", expected_epoch={exp}, actual_epoch={act}")?;
        }
        if let (Some(base), Some(len)) = (self.region_base, self.region_len) {
            write!(f, ", region=[{base:#x}..{:#x})", base.saturating_add(len))?;
        }
        f.write_str(")")
    }
}

impl std::error::Error for JitVerifyError {}

/// Category of a tracked shadow memory region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegionKind {
    StackSlot,
    HeapCell,
    BufferData,
    ColumnData,
    TableRowBorrow,
    SliceBacking,
    StaticLiteral,
    EditWords,
    HostBuffer,
}

/// Lifecycle transition that retired a shadow region.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RetireReason {
    Freed,
    Realloc,
    Shrink,
    ScopeExit,
}

/// Access mode passed by lowered Cranelift IR to `slime_rt_shadow_check_access`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AccessMode {
    ReadInit = 0,
    Write = 1,
    /// Reads a drop-safety zeroed handle/pointer sentinel without requiring prior init.
    ReadDropSentinel = 2,
}

impl AccessMode {
    pub(crate) fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::ReadInit),
            1 => Some(Self::Write),
            2 => Some(Self::ReadDropSentinel),
            _ => None,
        }
    }
}

/// Slot state transition passed by `StorageLive`, `StorageDead`, and move-zeroing.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SlotAction {
    /// Reset bytes to uninitialized while keeping the region live (`StorageLive`, `Move`).
    MarkUninit = 0,
    /// Mark bytes uninitialized and record a retirement tombstone + bump epoch (`StorageDead`).
    Dead = 1,
}

impl SlotAction {
    pub(crate) fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::MarkUninit),
            1 => Some(Self::Dead),
            _ => None,
        }
    }
}

/// Deterministic non-zero canary pattern bound to `(region_id, trailing)`.
pub(crate) fn canary_bytes(region_id: u64, trailing: bool) -> [u8; GUARD_BYTES] {
    let salt = if trailing {
        0xD6E8_FEB8_6659_FD93_u64
    } else {
        0xA5A5_5A5A_C3C3_3C3C_u64
    };
    let lo = region_id.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ salt;
    let hi = lo.rotate_left(17).wrapping_mul(0xBF58_476D_1CE4_E5B9) ^ 0xE77E_9119_2468_ACE1;
    let mut out = [0u8; GUARD_BYTES];
    out[..8].copy_from_slice(&lo.to_ne_bytes());
    out[8..].copy_from_slice(&hi.to_ne_bytes());
    out
}

#[derive(Clone, Debug)]
enum HeapInit {
    AllInit,
    Bits(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum IndexState {
    Empty,
    Indexed,
    Overlap,
}

#[derive(Clone, Debug)]
struct StackRegion {
    id: u64,
    base: usize,
    len: usize,
    epoch: u64,
    kind: RegionKind,
    writable: bool,
    indexed: bool,
    /// `None` means all bytes initialized; `Some((byte_off, bit_count))` indexes `init_bytes`.
    init_arena: Option<(usize, usize)>,
}

#[derive(Clone, Debug)]
struct HeapRegion {
    id: u64,
    base: usize,
    len: usize,
    epoch: u64,
    kind: RegionKind,
    writable: bool,
    index_state: IndexState,
    init: HeapInit,
}

#[derive(Clone, Copy, Debug)]
struct RetiredRegion {
    base: usize,
    len: usize,
    epoch: u64,
    retired_epoch: u64,
    kind: RegionKind,
    reason: RetireReason,
}

#[derive(Clone, Copy, Debug)]
struct FrameEntry {
    stack_mark: usize,
    init_mark: usize,
    func_id: FuncId,
    block_id: BlockId,
    span: Span,
}

/// Live shadow memory tracker owned by [`crate::runtime::JitHostState`].
pub(crate) struct ShadowVerifier {
    enabled: bool,
    current_epoch: u64,
    next_region_id: u64,
    stack_regions: Vec<StackRegion>,
    heap_regions: Vec<HeapRegion>,
    stack_index: BTreeMap<usize, usize>,
    heap_index: BTreeMap<usize, usize>,
    stack_overlaps: usize,
    heap_overlaps: usize,
    last_stack_idx: usize,
    last_heap_idx: usize,
    frames: Vec<FrameEntry>,
    init_bytes: Vec<u8>,
    retired: VecDeque<RetiredRegion>,
    last_error: Option<JitVerifyError>,
    /// Reusable scratch buffer for scoped host/callback literal & arg region IDs.
    pub(crate) scratch_ids: Vec<u64>,
}

impl ShadowVerifier {
    pub(crate) fn new(enabled: bool) -> Self {
        Self {
            enabled,
            current_epoch: 1,
            next_region_id: 1,
            stack_regions: if enabled {
                Vec::with_capacity(64)
            } else {
                Vec::new()
            },
            heap_regions: if enabled {
                Vec::with_capacity(32)
            } else {
                Vec::new()
            },
            stack_index: BTreeMap::new(),
            heap_index: BTreeMap::new(),
            stack_overlaps: 0,
            heap_overlaps: 0,
            last_stack_idx: 0,
            last_heap_idx: 0,
            frames: if enabled {
                Vec::with_capacity(16)
            } else {
                Vec::new()
            },
            init_bytes: if enabled {
                Vec::with_capacity(256)
            } else {
                Vec::new()
            },
            retired: if enabled {
                VecDeque::with_capacity(RETIRED_CAP)
            } else {
                VecDeque::new()
            },
            last_error: None,
            scratch_ids: Vec::new(),
        }
    }

    #[inline]
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    #[inline]
    pub(crate) fn current_epoch(&self) -> u64 {
        self.current_epoch
    }

    pub(crate) fn clear_error(&mut self) {
        self.last_error = None;
    }

    pub(crate) fn take_error(&mut self) -> Option<JitVerifyError> {
        self.last_error.take()
    }

    pub(crate) fn bump_epoch(&mut self) -> u64 {
        self.current_epoch = self.current_epoch.wrapping_add(1).max(1);
        self.current_epoch
    }

    pub(crate) fn next_guard_id(&mut self) -> Option<u64> {
        if !self.enabled {
            return None;
        }
        let id = self.next_region_id;
        self.next_region_id = self.next_region_id.wrapping_add(1).max(1);
        Some(id)
    }

    fn alloc_id(&mut self) -> u64 {
        let id = self.next_region_id;
        self.next_region_id = self.next_region_id.wrapping_add(1).max(1);
        id
    }

    #[cfg(test)]
    pub(crate) fn freed_bases(&self) -> Vec<usize> {
        self.retired
            .iter()
            .filter(|r| r.reason == RetireReason::Freed)
            .map(|r| r.base)
            .collect()
    }

    fn push_retired(&mut self, entry: RetiredRegion) {
        if self.retired.len() == RETIRED_CAP {
            self.retired.pop_front();
        }
        self.retired.push_back(entry);
    }

    fn active_loc(&self, module: &Module) -> (FuncId, String, BlockId, Span) {
        if let Some(frame) = self.frames.last() {
            let name = module
                .functions
                .get(frame.func_id.index())
                .map(|f| f.name.clone())
                .unwrap_or_else(|| format!("fn#{}", frame.func_id.0));
            (frame.func_id, name, frame.block_id, frame.span)
        } else {
            (FuncId(0), "<host>".to_string(), BlockId(0), Span::synthetic())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_error(
        &mut self,
        module: &Module,
        kind: JitVerifyErrorKind,
        address: usize,
        size: usize,
        expected_epoch: Option<u64>,
        actual_epoch: Option<u64>,
        region_base: Option<usize>,
        region_len: Option<usize>,
        span_override: Option<Span>,
        message: String,
    ) -> u32 {
        if self.last_error.is_none() {
            let (func_id, func_name, block_id, frame_span) = self.active_loc(module);
            let span = span_override.unwrap_or(frame_span);
            self.last_error = Some(JitVerifyError {
                kind,
                address,
                size,
                expected_epoch,
                actual_epoch,
                region_base,
                region_len,
                func_id,
                func_name,
                block_id,
                span,
                message,
            });
        }
        JIT_VERIFY_TRAP_CODE
    }

    pub(crate) fn push_frame(&mut self, func_id: FuncId, block_id: BlockId, span: Span) -> u32 {
        if !self.enabled {
            return 0;
        }
        if self.last_error.is_some() {
            return JIT_VERIFY_TRAP_CODE;
        }
        self.frames.push(FrameEntry {
            stack_mark: self.stack_regions.len(),
            init_mark: self.init_bytes.len(),
            func_id,
            block_id,
            span,
        });
        0
    }

    pub(crate) fn pop_frame(&mut self) -> u32 {
        if !self.enabled {
            return 0;
        }
        let Some(frame) = self.frames.pop() else {
            return 0;
        };
        let stack_mark = frame.stack_mark.min(self.stack_regions.len());
        if stack_mark < self.stack_regions.len() {
            let retired_epoch = self.bump_epoch();
            let mut idx = self.stack_regions.len();
            while idx > stack_mark {
                idx -= 1;
                if let Some(region) = self.stack_regions.pop() {
                    if region.indexed {
                        self.stack_index.remove(&region.base);
                    } else {
                        self.stack_overlaps = self.stack_overlaps.saturating_sub(1);
                    }
                    if region.len > 0 {
                        self.push_retired(RetiredRegion {
                            base: region.base,
                            len: region.len,
                            epoch: region.epoch,
                            retired_epoch,
                            kind: region.kind,
                            reason: RetireReason::ScopeExit,
                        });
                    }
                }
            }
        }
        self.init_bytes.truncate(frame.init_mark.min(self.init_bytes.len()));
        if self.last_error.is_some() {
            JIT_VERIFY_TRAP_CODE
        } else {
            0
        }
    }

    pub(crate) fn set_block(&mut self, block_id: BlockId) {
        if let Some(frame) = self.frames.last_mut() {
            frame.block_id = block_id;
        }
    }

    pub(crate) fn register_stack_slot(
        &mut self,
        base: usize,
        len: usize,
        writable: bool,
        initialized: bool,
        kind: RegionKind,
    ) {
        if !self.enabled || len == 0 {
            return;
        }
        let init_arena = if initialized {
            None
        } else {
            let off = self.init_bytes.len();
            let byte_count = len.div_ceil(8);
            self.init_bytes.resize(off + byte_count, 0);
            Some((off, len))
        };
        let id = self.alloc_id();
        let idx = self.stack_regions.len();
        let indexed = self.stack_overlaps == 0
            && !index_overlaps(&self.stack_index, base, len, |i| {
                (self.stack_regions[i].base, self.stack_regions[i].len)
            });
        if indexed {
            self.stack_index.insert(base, idx);
        } else {
            self.stack_overlaps += 1;
        }
        self.stack_regions.push(StackRegion {
            id,
            base,
            len,
            epoch: self.current_epoch,
            kind,
            writable,
            indexed,
            init_arena,
        });
        self.last_stack_idx = idx;
    }

    /// Registers a heap/host/explicit region and returns `(region_id, epoch)`.
    pub(crate) fn register_heap(
        &mut self,
        guard_id: Option<u64>,
        base: usize,
        len: usize,
        kind: RegionKind,
        writable: bool,
        initialized: bool,
    ) -> (u64, u64) {
        if !self.enabled {
            return (0, 0);
        }
        let id = guard_id.unwrap_or_else(|| self.alloc_id());
        let epoch = self.current_epoch;
        let init = if initialized || len == 0 {
            HeapInit::AllInit
        } else {
            HeapInit::Bits(vec![0u8; len.div_ceil(8)])
        };
        let idx = self.heap_regions.len();
        let index_state = if len == 0 {
            IndexState::Empty
        } else if self.heap_overlaps == 0
            && !index_overlaps(&self.heap_index, base, len, |i| {
                (self.heap_regions[i].base, self.heap_regions[i].len)
            })
        {
            self.heap_index.insert(base, idx);
            IndexState::Indexed
        } else {
            self.heap_overlaps += 1;
            IndexState::Overlap
        };
        self.heap_regions.push(HeapRegion {
            id,
            base,
            len,
            epoch,
            kind,
            writable,
            index_state,
            init,
        });
        if index_state == IndexState::Indexed {
            self.last_heap_idx = idx;
        }
        (id, epoch)
    }

    /// Updates the logical byte length of a live heap region (e.g. `Buffer::push`/`pop`/`retain_mut`).
    /// Shrinking bumps the active epoch and records a tombstone for the truncated tail.
    pub(crate) fn resize_heap(&mut self, region_id: u64, new_len: usize, initialized_tail: bool) {
        if !self.enabled || region_id == 0 {
            return;
        }
        let Some(pos) = self.heap_regions.iter().position(|r| r.id == region_id) else {
            return;
        };
        let old_len = self.heap_regions[pos].len;
        let base = self.heap_regions[pos].base;
        let old_epoch = self.heap_regions[pos].epoch;
        let kind = self.heap_regions[pos].kind;
        if new_len < old_len {
            let retired_epoch = self.bump_epoch();
            self.push_retired(RetiredRegion {
                base: base.saturating_add(new_len),
                len: old_len - new_len,
                epoch: old_epoch,
                retired_epoch,
                kind,
                reason: RetireReason::Shrink,
            });
            self.heap_regions[pos].epoch = retired_epoch;
        } else if new_len > old_len {
            if let HeapInit::Bits(ref mut bits) = self.heap_regions[pos].init {
                bits.resize(new_len.div_ceil(8), 0);
                if initialized_tail {
                    set_bits(bits, old_len, new_len);
                }
            }
            if self.heap_regions[pos].index_state == IndexState::Indexed {
                self.heap_index.remove(&base);
                self.heap_regions[pos].index_state = IndexState::Empty;
            }
            if self.heap_regions[pos].index_state == IndexState::Empty {
                if self.heap_overlaps == 0
                    && !index_overlaps(&self.heap_index, base, new_len, |i| {
                        (self.heap_regions[i].base, self.heap_regions[i].len)
                    })
                {
                    self.heap_index.insert(base, pos);
                    self.heap_regions[pos].index_state = IndexState::Indexed;
                } else {
                    self.heap_overlaps += 1;
                    self.heap_regions[pos].index_state = IndexState::Overlap;
                }
            }
        }
        self.heap_regions[pos].len = new_len;
    }

    pub(crate) fn retire_heap(&mut self, region_id: u64, reason: RetireReason) {
        if !self.enabled || region_id == 0 {
            return;
        }
        let Some(pos) = self.heap_regions.iter().position(|r| r.id == region_id) else {
            return;
        };
        let region = self.heap_regions.swap_remove(pos);
        match region.index_state {
            IndexState::Empty => {}
            IndexState::Indexed => {
                self.heap_index.remove(&region.base);
            }
            IndexState::Overlap => {
                self.heap_overlaps = self.heap_overlaps.saturating_sub(1);
            }
        }
        if let Some(swapped) = self.heap_regions.get(pos) {
            if swapped.index_state == IndexState::Indexed {
                self.heap_index.insert(swapped.base, pos);
            }
        }
        let retired_epoch = self.bump_epoch();
        if region.len > 0 {
            self.push_retired(RetiredRegion {
                base: region.base,
                len: region.len,
                epoch: region.epoch,
                retired_epoch,
                kind: region.kind,
                reason,
            });
        }
    }

    pub(crate) fn retire_heap_many(&mut self, ids: &[u64], reason: RetireReason) {
        if !self.enabled || ids.is_empty() {
            return;
        }
        let mut retired_any = false;
        let retired_epoch = self.current_epoch.wrapping_add(1).max(1);
        for &id in ids {
            if id == 0 {
                continue;
            }
            if let Some(pos) = self.heap_regions.iter().position(|r| r.id == id) {
                let region = self.heap_regions.swap_remove(pos);
                match region.index_state {
                    IndexState::Empty => {}
                    IndexState::Indexed => {
                        self.heap_index.remove(&region.base);
                    }
                    IndexState::Overlap => {
                        self.heap_overlaps = self.heap_overlaps.saturating_sub(1);
                    }
                }
                if let Some(swapped) = self.heap_regions.get(pos) {
                    if swapped.index_state == IndexState::Indexed {
                        self.heap_index.insert(swapped.base, pos);
                    }
                }
                retired_any = true;
                if region.len > 0 {
                    self.push_retired(RetiredRegion {
                        base: region.base,
                        len: region.len,
                        epoch: region.epoch,
                        retired_epoch,
                        kind: region.kind,
                        reason,
                    });
                }
            }
        }
        if retired_any {
            self.current_epoch = retired_epoch;
        }
    }

    pub(crate) fn mark_slot(&mut self, addr: usize, size: usize, action: SlotAction) {
        if !self.enabled || size == 0 {
            return;
        }
        let Some(end) = addr.checked_add(size) else {
            return;
        };
        for region in self.stack_regions.iter_mut().rev() {
            let r_end = region.base.saturating_add(region.len);
            if addr >= region.base && end <= r_end {
                let rel_start = addr - region.base;
                let rel_end = end - region.base;
                if action == SlotAction::Dead {
                    let retired_epoch = self.current_epoch.wrapping_add(1).max(1);
                    self.current_epoch = retired_epoch;
                    let old_epoch = region.epoch;
                    region.epoch = retired_epoch;
                    let entry = RetiredRegion {
                        base: addr,
                        len: size,
                        epoch: old_epoch,
                        retired_epoch,
                        kind: region.kind,
                        reason: RetireReason::ScopeExit,
                    };
                    if let Some((off, _)) = region.init_arena {
                        clear_bits(&mut self.init_bytes[off..], rel_start, rel_end);
                    } else {
                        let off = self.init_bytes.len();
                        let byte_count = region.len.div_ceil(8);
                        self.init_bytes.resize(off + byte_count, 0xFF);
                        clear_bits(&mut self.init_bytes[off..], rel_start, rel_end);
                        region.init_arena = Some((off, region.len));
                    }
                    self.push_retired(entry);
                    return;
                }
                match region.init_arena {
                    Some((off, _)) => clear_bits(&mut self.init_bytes[off..], rel_start, rel_end),
                    None => {
                        let off = self.init_bytes.len();
                        let byte_count = region.len.div_ceil(8);
                        self.init_bytes.resize(off + byte_count, 0xFF);
                        clear_bits(&mut self.init_bytes[off..], rel_start, rel_end);
                        region.init_arena = Some((off, region.len));
                    }
                }
                return;
            }
        }
        // Handle marking a heap slot uninitialized (rare; e.g. Move from Ref).
        for region in self.heap_regions.iter_mut().rev() {
            let r_end = region.base.saturating_add(region.len);
            if addr >= region.base && end <= r_end {
                let rel_start = addr - region.base;
                let rel_end = end - region.base;
                if let HeapInit::AllInit = region.init {
                    let mut bits = vec![0xFFu8; region.len.div_ceil(8)];
                    clear_bits(&mut bits, rel_start, rel_end);
                    region.init = HeapInit::Bits(bits);
                } else if let HeapInit::Bits(ref mut bits) = region.init {
                    clear_bits(bits, rel_start, rel_end);
                }
                return;
            }
        }
    }

    pub(crate) fn record_canary_error(
        &mut self,
        module: &Module,
        base: usize,
        len: usize,
        epoch: u64,
        byte_offset: isize,
    ) -> u32 {
        let addr = base.wrapping_add_signed(byte_offset);
        let msg = if byte_offset < 0 {
            format!("buffer underflow corrupted leading guard canary at offset {byte_offset}")
        } else {
            format!("buffer overrun corrupted trailing guard canary at offset +{byte_offset} (len={len})")
        };
        self.record_error(
            module,
            JitVerifyErrorKind::CanaryCorrupted { byte_offset },
            addr,
            1,
            Some(epoch),
            Some(self.current_epoch),
            Some(base),
            Some(len),
            None,
            msg,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn check_access(
        &mut self,
        module: &Module,
        addr: usize,
        size: usize,
        align: usize,
        mode: AccessMode,
        expected_epoch: u64,
        span: Option<Span>,
    ) -> u32 {
        if !self.enabled {
            return 0;
        }
        if let Some(frame) = self.frames.last_mut() {
            if let Some(sp) = span {
                frame.span = sp;
            }
        }
        if size == 0 {
            if expected_epoch != 0 && addr != 0 {
                return self.check_epoch_only(module, addr, expected_epoch, span);
            }
            return 0;
        }
        let Some(end) = addr.checked_add(size) else {
            return self.record_error(
                module,
                JitVerifyErrorKind::OutOfBounds,
                addr,
                size,
                None,
                Some(self.current_epoch),
                None,
                None,
                span,
                format!("address range overflows pointer width: {addr:#x} + {size}"),
            );
        };
        let is_write = mode == AccessMode::Write;
        let check_init = mode == AccessMode::ReadInit;

        // Search stack slots (newest frame first), then heap/persistent regions.
        if let Some(idx) = self.find_stack_containing(addr) {
            let (id, base, len, epoch, writable, init_arena) = {
                let r = &self.stack_regions[idx];
                (r.id, r.base, r.len, r.epoch, r.writable, r.init_arena)
            };
            let _ = id;
            let r_end = base.saturating_add(len);
            if end > r_end {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::OutOfBounds,
                    addr,
                    size,
                    Some(epoch),
                    Some(self.current_epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("access exceeds stack region end ({end:#x} > {r_end:#x})"),
                );
            }
            if expected_epoch != 0 && epoch != expected_epoch {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::StaleEpoch {
                        expected_epoch,
                        actual_epoch: epoch,
                    },
                    addr,
                    size,
                    Some(expected_epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("stale epoch on stack access (expected {expected_epoch}, live {epoch})"),
                );
            }
            if align > 1 && !addr.is_multiple_of(align) {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::Misaligned {
                        required_align: align,
                    },
                    addr,
                    size,
                    Some(epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("address {addr:#x} is not {align}-byte aligned"),
                );
            }
            if is_write && !writable {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::WriteToReadOnly,
                    addr,
                    size,
                    Some(epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    "write attempted to read-only stack/literal region".to_string(),
                );
            }
            let rel_start = addr - base;
            let rel_end = end - base;
            if is_write {
                if let Some((off, _)) = init_arena {
                    set_bits(&mut self.init_bytes[off..], rel_start, rel_end);
                }
                return 0;
            }
            if check_init {
                if let Some((off, _)) = init_arena {
                    if let Some(uninit_rel) = first_unset_bit(&self.init_bytes[off..], rel_start, rel_end) {
                        return self.record_error(
                            module,
                            JitVerifyErrorKind::UninitializedRead,
                            base.saturating_add(uninit_rel),
                            size,
                            Some(epoch),
                            Some(epoch),
                            Some(base),
                            Some(len),
                            span,
                            format!(
                                "read of uninitialized stack byte at offset +{uninit_rel} in {len}-byte slot"
                            ),
                        );
                    }
                }
            }
            return 0;
        }

        if let Some(idx) = self.find_heap_containing(addr) {
            let (base, len, epoch, kind, writable) = {
                let r = &self.heap_regions[idx];
                (r.base, r.len, r.epoch, r.kind, r.writable)
            };
            let r_end = base.saturating_add(len);
            if end > r_end {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::OutOfBounds,
                    addr,
                    size,
                    Some(epoch),
                    Some(self.current_epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("access exceeds {kind:?} region end ({end:#x} > {r_end:#x})"),
                );
            }
            if expected_epoch != 0 && epoch != expected_epoch {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::StaleEpoch {
                        expected_epoch,
                        actual_epoch: epoch,
                    },
                    addr,
                    size,
                    Some(expected_epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("stale epoch on {kind:?} access (expected {expected_epoch}, live {epoch})"),
                );
            }
            if align > 1 && !addr.is_multiple_of(align) {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::Misaligned {
                        required_align: align,
                    },
                    addr,
                    size,
                    Some(epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("address {addr:#x} is not {align}-byte aligned"),
                );
            }
            if is_write && !writable {
                return self.record_error(
                    module,
                    JitVerifyErrorKind::WriteToReadOnly,
                    addr,
                    size,
                    Some(epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("write attempted to read-only {kind:?} region"),
                );
            }
            let rel_start = addr - base;
            let rel_end = end - base;
            if is_write {
                if let HeapInit::Bits(ref mut bits) = self.heap_regions[idx].init {
                    set_bits(bits, rel_start, rel_end);
                }
                return 0;
            }
            if check_init {
                if let HeapInit::Bits(ref bits) = self.heap_regions[idx].init {
                    if let Some(uninit_rel) = first_unset_bit(bits, rel_start, rel_end) {
                        return self.record_error(
                            module,
                            JitVerifyErrorKind::UninitializedRead,
                            base.saturating_add(uninit_rel),
                            size,
                            Some(epoch),
                            Some(epoch),
                            Some(base),
                            Some(len),
                            span,
                            format!(
                                "read of uninitialized {kind:?} byte at offset +{uninit_rel} in {len}-byte region"
                            ),
                        );
                    }
                }
            }
            return 0;
        }

        // No live region contains `addr`: prefer reporting StaleEpoch when it matches a tombstone.
        if let Some(t) = self.find_retired_overlapping(addr, end) {
            return self.record_error(
                module,
                JitVerifyErrorKind::StaleEpoch {
                    expected_epoch: t.epoch,
                    actual_epoch: t.retired_epoch,
                },
                addr,
                size,
                Some(t.epoch),
                Some(t.retired_epoch),
                Some(t.base),
                Some(t.len),
                span,
                format!(
                    "stale-epoch access to {:?} retired by {:?} (region epoch {}, retired at epoch {})",
                    t.kind, t.reason, t.epoch, t.retired_epoch
                ),
            );
        }

        // Otherwise report OutOfBounds with the nearest live region if adjacent (e.g. off-by-one).
        let nearest = self.find_adjacent_live(addr, end);
        let (rbase, rlen, msg) = match nearest {
            Some((b, l)) => (
                Some(b),
                Some(l),
                format!(
                    "out-of-bounds access [{addr:#x}..{end:#x}) outside live region [{b:#x}..{:#x})",
                    b.saturating_add(l)
                ),
            ),
            None => (
                None,
                None,
                format!("access [{addr:#x}..{end:#x}) does not fall in any live shadow region"),
            ),
        };
        self.record_error(
            module,
            JitVerifyErrorKind::OutOfBounds,
            addr,
            size,
            if expected_epoch != 0 {
                Some(expected_epoch)
            } else {
                None
            },
            Some(self.current_epoch),
            rbase,
            rlen,
            span,
            msg,
        )
    }

    fn check_epoch_only(
        &mut self,
        module: &Module,
        addr: usize,
        expected_epoch: u64,
        span: Option<Span>,
    ) -> u32 {
        if let Some(idx) = self.find_stack_containing(addr) {
            let r = &self.stack_regions[idx];
            if r.epoch != expected_epoch {
                let (base, len, epoch) = (r.base, r.len, r.epoch);
                return self.record_error(
                    module,
                    JitVerifyErrorKind::StaleEpoch {
                        expected_epoch,
                        actual_epoch: epoch,
                    },
                    addr,
                    0,
                    Some(expected_epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("stale epoch on stack pointer (expected {expected_epoch}, live {epoch})"),
                );
            }
            return 0;
        }
        if let Some(idx) = self.find_heap_containing(addr) {
            let r = &self.heap_regions[idx];
            if r.epoch != expected_epoch {
                let (base, len, epoch, kind) = (r.base, r.len, r.epoch, r.kind);
                return self.record_error(
                    module,
                    JitVerifyErrorKind::StaleEpoch {
                        expected_epoch,
                        actual_epoch: epoch,
                    },
                    addr,
                    0,
                    Some(expected_epoch),
                    Some(epoch),
                    Some(base),
                    Some(len),
                    span,
                    format!("stale epoch on {kind:?} pointer (expected {expected_epoch}, live {epoch})"),
                );
            }
            return 0;
        }
        if let Some(t) = self.find_retired_overlapping(addr, addr.saturating_add(1)) {
            return self.record_error(
                module,
                JitVerifyErrorKind::StaleEpoch {
                    expected_epoch,
                    actual_epoch: t.retired_epoch,
                },
                addr,
                0,
                Some(expected_epoch),
                Some(t.retired_epoch),
                Some(t.base),
                Some(t.len),
                span,
                format!("stale pointer into retired {:?} region", t.kind),
            );
        }
        0
    }

    fn find_stack_containing(&mut self, addr: usize) -> Option<usize> {
        let idx = if self.stack_overlaps == 0 {
            if let Some(r) = self.stack_regions.get(self.last_stack_idx) {
                if addr >= r.base && addr < r.base.saturating_add(r.len) {
                    return Some(self.last_stack_idx);
                }
            }
            let (&_, &idx) = self.stack_index.range(..=addr).next_back()?;
            let r = self.stack_regions.get(idx)?;
            (addr >= r.base && addr < r.base.saturating_add(r.len)).then_some(idx)
        } else {
            self.stack_regions
                .iter()
                .rposition(|r| addr >= r.base && addr < r.base.saturating_add(r.len))
        };
        if let Some(i) = idx {
            self.last_stack_idx = i;
        }
        idx
    }

    fn find_heap_containing(&mut self, addr: usize) -> Option<usize> {
        let idx = if self.heap_overlaps == 0 {
            if let Some(r) = self.heap_regions.get(self.last_heap_idx) {
                if addr >= r.base && addr < r.base.saturating_add(r.len) {
                    return Some(self.last_heap_idx);
                }
            }
            let (&_, &idx) = self.heap_index.range(..=addr).next_back()?;
            let r = self.heap_regions.get(idx)?;
            (addr >= r.base && addr < r.base.saturating_add(r.len)).then_some(idx)
        } else {
            self.heap_regions
                .iter()
                .rposition(|r| addr >= r.base && addr < r.base.saturating_add(r.len))
        };
        if let Some(i) = idx {
            self.last_heap_idx = i;
        }
        idx
    }

    fn find_retired_overlapping(&self, addr: usize, end: usize) -> Option<RetiredRegion> {
        self.retired
            .iter()
            .rev()
            .copied()
            .find(|t| t.len > 0 && addr < t.base.saturating_add(t.len) && end > t.base)
    }

    fn find_adjacent_live(&self, addr: usize, end: usize) -> Option<(usize, usize)> {
        let mut best: Option<(usize, usize, usize)> = None;
        let check = |base: usize, len: usize, best: &mut Option<(usize, usize, usize)>| {
            let r_end = base.saturating_add(len);
            let dist = if addr >= r_end {
                addr - r_end
            } else {
                base.saturating_sub(end)
            };
            if dist <= 64 && best.is_none_or(|(_, _, d)| dist < d) {
                *best = Some((base, len, dist));
            }
        };
        for r in &self.heap_regions {
            check(r.base, r.len, &mut best);
        }
        for r in &self.stack_regions {
            check(r.base, r.len, &mut best);
        }
        best.map(|(b, l, _)| (b, l))
    }
}

fn index_overlaps(
    index: &BTreeMap<usize, usize>,
    base: usize,
    len: usize,
    bounds: impl Fn(usize) -> (usize, usize),
) -> bool {
    let end = base.saturating_add(len);
    if let Some((&_, &prev_idx)) = index.range(..=base).next_back() {
        let (pb, pl) = bounds(prev_idx);
        if pb.saturating_add(pl) > base {
            return true;
        }
    }
    if let Some((&next_base, _)) = index.range(base..).next() {
        if next_base < end {
            return true;
        }
    }
    false
}

fn set_bits(bits: &mut [u8], start: usize, end: usize) {
    if start >= end {
        return;
    }
    let first = start / 8;
    let last = (end - 1) / 8;
    let lo_mask = 0xFFu8 << (start % 8);
    let hi_mask = 0xFFu8 >> (7 - (end - 1) % 8);
    if first == last {
        if let Some(slot) = bits.get_mut(first) {
            *slot |= lo_mask & hi_mask;
        }
        return;
    }
    if let Some(slot) = bits.get_mut(first) {
        *slot |= lo_mask;
    }
    if let Some(mid) = bits.get_mut(first + 1..last) {
        mid.fill(0xFF);
    }
    if let Some(slot) = bits.get_mut(last) {
        *slot |= hi_mask;
    }
}

fn clear_bits(bits: &mut [u8], start: usize, end: usize) {
    if start >= end {
        return;
    }
    let first = start / 8;
    let last = (end - 1) / 8;
    let lo_mask = 0xFFu8 << (start % 8);
    let hi_mask = 0xFFu8 >> (7 - (end - 1) % 8);
    if first == last {
        if let Some(slot) = bits.get_mut(first) {
            *slot &= !(lo_mask & hi_mask);
        }
        return;
    }
    if let Some(slot) = bits.get_mut(first) {
        *slot &= !lo_mask;
    }
    if let Some(mid) = bits.get_mut(first + 1..last) {
        mid.fill(0x00);
    }
    if let Some(slot) = bits.get_mut(last) {
        *slot &= !hi_mask;
    }
}

fn first_unset_bit(bits: &[u8], start: usize, end: usize) -> Option<usize> {
    if start >= end {
        return None;
    }
    let first = start / 8;
    let last = (end - 1) / 8;
    let lo_mask = 0xFFu8 << (start % 8);
    let hi_mask = 0xFFu8 >> (7 - (end - 1) % 8);
    for byte in first..=last {
        let mask = match (byte == first, byte == last) {
            (true, true) => lo_mask & hi_mask,
            (true, false) => lo_mask,
            (false, true) => hi_mask,
            (false, false) => 0xFF,
        };
        let missing = !bits.get(byte).copied().unwrap_or(0) & mask;
        if missing != 0 {
            return Some(byte * 8 + missing.trailing_zeros() as usize);
        }
    }
    None
}

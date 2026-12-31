//! Unified bounded recording log joining plugin, capability, write, and fault events.

use std::collections::VecDeque;

use slime_mir::TrapCode;

use crate::trace::{WriteEvent, WriteTraceHook};
use crate::value::Value;

use super::InstanceId;

const MAX_SUMMARY_ITEMS: usize = 8;
const MAX_SUMMARY_CHARS: usize = 128;

/// Kind of recorded embedded-host event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CallRecordKind {
    GuestEntry,
    ReentrantEntry,
    Capability,
    CapabilityDenied,
    NativePlugin,
    HotReplace,
    Cancel,
    Fault,
    Write,
    Print,
}

/// Single event captured in [`PluginRecording`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostCallRecord {
    pub seq: u64,
    pub instance: InstanceId,
    pub generation: u64,
    pub reentrancy_depth: usize,
    pub kind: CallRecordKind,
    pub name: String,
    pub args_summary: Vec<String>,
    pub outcome: String,
    pub fuel_used: u64,
    pub tainted: bool,
}

#[derive(Clone, Debug)]
struct StageFilter {
    excluded: InstanceId,
    other_dropped: u64,
    other_tainted: bool,
}

/// Bounded FIFO recording buffer capturing all plugin activity across a host.
#[derive(Clone, Debug)]
pub struct PluginRecording {
    max_events: usize,
    next_seq: u64,
    events: VecDeque<HostCallRecord>,
    dropped: u64,
    tainted: bool,
    stage_filter: Option<StageFilter>,
}

impl Default for PluginRecording {
    fn default() -> Self {
        Self::new(8_192)
    }
}

impl PluginRecording {
    /// Creates a bounded recording retaining up to `max_events` entries.
    pub fn new(max_events: usize) -> Self {
        Self {
            max_events,
            next_seq: 1,
            events: VecDeque::new(),
            dropped: 0,
            tainted: false,
            stage_filter: None,
        }
    }

    /// Creates a staging recording that tracks evicted/tainted events for
    /// instances other than `excluded` so rollback never drops neighbor losses.
    pub(crate) fn new_staged(max_events: usize, excluded: InstanceId) -> Self {
        Self {
            max_events,
            next_seq: 1,
            events: VecDeque::new(),
            dropped: 0,
            tainted: false,
            stage_filter: Some(StageFilter {
                excluded,
                other_dropped: 0,
                other_tainted: false,
            }),
        }
    }

    /// Appends one event, evicting the oldest record when the bound is reached.
    #[allow(clippy::too_many_arguments)]
    pub fn push(
        &mut self,
        instance: InstanceId,
        generation: u64,
        reentrancy_depth: usize,
        kind: CallRecordKind,
        name: impl Into<String>,
        args_summary: Vec<String>,
        outcome: impl Into<String>,
        fuel_used: u64,
        tainted: bool,
    ) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        if tainted {
            self.tainted = true;
        }
        if self.max_events == 0 {
            self.dropped += 1;
            if let Some(filter) = &mut self.stage_filter {
                if instance != filter.excluded {
                    filter.other_dropped = filter.other_dropped.saturating_add(1);
                    filter.other_tainted |= tainted;
                }
            }
            return seq;
        }
        if self.events.len() >= self.max_events {
            if let Some(evicted) = self.events.pop_front() {
                if let Some(filter) = &mut self.stage_filter {
                    if evicted.instance != filter.excluded {
                        filter.other_dropped = filter.other_dropped.saturating_add(1);
                        filter.other_tainted |= evicted.tainted;
                    }
                }
            }
            self.dropped += 1;
        }
        self.events.push_back(HostCallRecord {
            seq,
            instance,
            generation,
            reentrancy_depth,
            kind,
            name: truncate_str(name.into(), MAX_SUMMARY_CHARS),
            args_summary,
            outcome: truncate_str(outcome.into(), MAX_SUMMARY_CHARS),
            fuel_used,
            tainted,
        });
        seq
    }

    /// All currently retained records in chronological order.
    pub fn records(&self) -> Vec<HostCallRecord> {
        self.events.iter().cloned().collect()
    }

    /// Retained records belonging to one instance.
    pub fn records_for(&self, instance: InstanceId) -> Vec<HostCallRecord> {
        self.events
            .iter()
            .filter(|r| r.instance == instance)
            .cloned()
            .collect()
    }

    /// Number of retained records.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// True when no records are currently retained.
    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Number of records evicted (or skipped when `max_events == 0`).
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// True if any recorded call crossed an unsandboxed native or `MutPtr` boundary.
    pub fn is_tainted(&self) -> bool {
        self.tainted
    }

    /// Clears retained records, dropped count, and taint flag.
    pub fn clear(&mut self) {
        self.events.clear();
        self.dropped = 0;
        self.tainted = false;
    }

    /// Appends staged records into `self`, assigning contiguous sequence numbers.
    pub(crate) fn absorb(&mut self, staged: PluginRecording) {
        let dropped = staged.dropped;
        let tainted = staged.tainted;
        self.absorb_excluding(staged, None);
        self.dropped = self.dropped.saturating_add(dropped);
        self.tainted |= tainted;
    }

    /// Appends staged records belonging to instances other than `excluded`,
    /// preserving neighbor/native records, evictions, and taint across rollback.
    pub(crate) fn absorb_excluding(
        &mut self,
        mut staged: PluginRecording,
        excluded: Option<InstanceId>,
    ) {
        for r in staged.events.drain(..) {
            if Some(r.instance) == excluded {
                continue;
            }
            self.push(
                r.instance,
                r.generation,
                r.reentrancy_depth,
                r.kind,
                r.name,
                r.args_summary,
                r.outcome,
                r.fuel_used,
                r.tainted,
            );
        }
        if let (Some(ex), Some(filter)) = (excluded, staged.stage_filter) {
            if filter.excluded == ex {
                self.dropped = self.dropped.saturating_add(filter.other_dropped);
                self.tainted |= filter.other_tainted;
            }
        }
    }

    /// Deterministic line-oriented digest format for offline parity checks.
    pub fn format_canonical(&self) -> String {
        let mut out = String::new();
        for r in &self.events {
            out.push_str(&format!(
                "{}|{}|g{}|d{}|{:?}|{}|[{}]|{}|f{}|t{}\n",
                r.seq,
                r.instance.0,
                r.generation,
                r.reentrancy_depth,
                r.kind,
                r.name,
                r.args_summary.join(","),
                r.outcome,
                r.fuel_used,
                u8::from(r.tainted),
            ));
        }
        out
    }
}

/// Bridges `Vm` [`WriteTraceHook`] events directly into a [`PluginRecording`].
pub(crate) struct RecordingTraceHook<'a> {
    pub(crate) recording: &'a mut PluginRecording,
    pub(crate) instance: InstanceId,
    pub(crate) generation: u64,
    pub(crate) reentrancy_depth: usize,
    pub(crate) redacted: bool,
    pub(crate) trace_writes: bool,
}

impl WriteTraceHook for RecordingTraceHook<'_> {
    fn wants_write(&mut self, temporary: bool, _value: &Value) -> bool {
        self.trace_writes && !temporary
    }

    fn on_write(&mut self, event: WriteEvent) {
        if !self.trace_writes {
            return;
        }
        let val = if self.redacted {
            "<redacted>".to_owned()
        } else {
            summarize_value(&event.new_value)
        };
        let label = format!("{}.{}", event.local_name, event.field_path);
        self.recording.push(
            self.instance,
            self.generation,
            self.reentrancy_depth,
            CallRecordKind::Write,
            label,
            vec![],
            val,
            0,
            false,
        );
    }

    fn on_capability(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Value],
        result: Result<&Value, TrapCode>,
    ) {
        let name = format!("{cap}.{method}");
        let arg_list = summarize_args(args, self.redacted);
        let outcome = match result {
            Ok(v) if self.redacted => {
                let _ = v;
                "ok:<redacted>".to_owned()
            }
            Ok(v) => format!("ok:{}", summarize_value(v)),
            Err(code) => format!("err:{code:?}"),
        };
        self.recording.push(
            self.instance,
            self.generation,
            self.reentrancy_depth,
            CallRecordKind::Capability,
            name,
            arg_list,
            outcome,
            0,
            false,
        );
    }

    fn on_print(&mut self, text: &str) {
        let summary = if self.redacted {
            "<redacted>".to_owned()
        } else {
            truncate_str(text.to_owned(), MAX_SUMMARY_CHARS)
        };
        self.recording.push(
            self.instance,
            self.generation,
            self.reentrancy_depth,
            CallRecordKind::Print,
            "Console.write",
            vec![summary],
            "ok",
            0,
            false,
        );
    }
}

pub(crate) fn summarize_args(args: &[Value], redacted: bool) -> Vec<String> {
    if redacted {
        return vec!["<redacted>".to_owned()];
    }
    let mut out = Vec::with_capacity(args.len().min(MAX_SUMMARY_ITEMS + 1));
    for arg in args.iter().take(MAX_SUMMARY_ITEMS) {
        out.push(summarize_value(arg));
    }
    if args.len() > MAX_SUMMARY_ITEMS {
        out.push(format!("+{}", args.len() - MAX_SUMMARY_ITEMS));
    }
    out
}

pub(crate) fn summarize_value(value: &Value) -> String {
    match value {
        Value::Unit => "unit".to_owned(),
        Value::Bool(b) => format!("bool:{b}"),
        Value::I32(x) => format!("i32:{x}"),
        Value::I64(x) => format!("i64:{x}"),
        Value::U32(x) => format!("u32:{x}"),
        Value::U64(x) => format!("u64:{x}"),
        Value::F32(x) => format!("f32:0x{:08x}", x.to_bits()),
        Value::F64(x) => format!("f64:0x{:016x}", x.to_bits()),
        Value::Vec2(v) => format!("vec2({},{})", v[0], v[1]),
        Value::Vec3(v) => format!("vec3({},{},{})", v[0], v[1], v[2]),
        Value::Vec4(v) => format!("vec4({},{},{},{})", v[0], v[1], v[2], v[3]),
        Value::Mat4(_) => "mat4".to_owned(),
        Value::Struct { id, fields } => format!("struct#{}({})", id.0, fields.len()),
        Value::Enum {
            id,
            variant,
            payload,
        } => format!("enum#{}::v{}({})", id.0, variant, payload.len()),
        Value::Tuple(items) => format!("tuple({})", items.len()),
        Value::Array(items) => format!("array({})", items.len()),
        Value::Table(tbl) => format!("table#{}({})", tbl.table_id, tbl.len()),
        Value::Columns(cols) => format!("columns#{}({})", cols.struct_id.map_or(0, |s| s.0), cols.len()),
        Value::ColumnsView { len, .. } => format!("columns_view({len})"),
        Value::Handle(h) => format!("handle({},{},{})", h.table_id, h.slot, h.gen),
        Value::Func(fid) => format!("func#{}", fid.0),
        Value::Ref(_) => "ref".to_owned(),
        Value::Slice { len, .. } => format!("slice({len})"),
    }
}

fn truncate_str(mut s: String, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s;
    }
    let cutoff = s
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(s.len());
    s.truncate(cutoff);
    s.push_str("...");
    s
}

#[cfg(test)]
mod stage_filter_tests {
    use super::*;

    #[test]
    fn staged_rollback_tracks_only_non_excluded_drops_and_taint() {
        let cand = InstanceId(1);
        let neighbor = InstanceId(2);

        let mut host = PluginRecording::new(16);
        let mut staged = PluginRecording::new_staged(1, cand);
        staged.push(cand, 2, 0, CallRecordKind::Capability, "c", vec![], "ok", 1, true);
        staged.push(neighbor, 1, 1, CallRecordKind::GuestEntry, "n", vec![], "ok", 1, false);
        host.absorb_excluding(staged, Some(cand));
        assert!(!host.is_tainted(), "excluded candidate taint must not leak");
        assert_eq!(host.dropped(), 0, "excluded candidate drop must not leak");
        assert_eq!(host.records_for(neighbor).len(), 1);

        let mut staged2 = PluginRecording::new_staged(1, cand);
        staged2.push(neighbor, 1, 1, CallRecordKind::GuestEntry, "n", vec![], "ok", 1, true);
        staged2.push(cand, 2, 0, CallRecordKind::Capability, "c", vec![], "ok", 1, false);
        host.absorb_excluding(staged2, Some(cand));
        assert!(host.is_tainted(), "evicted neighbor taint must be preserved");
        assert_eq!(host.dropped(), 1, "evicted neighbor drop must be preserved");

        let mut host_zero = PluginRecording::new(16);
        let mut staged_zero = PluginRecording::new_staged(0, cand);
        staged_zero.push(cand, 2, 0, CallRecordKind::Capability, "c", vec![], "ok", 1, true);
        host_zero.absorb_excluding(staged_zero, Some(cand));
        assert!(!host_zero.is_tainted());
        assert_eq!(host_zero.dropped(), 0);

        let mut staged_zero2 = PluginRecording::new_staged(0, cand);
        staged_zero2.push(neighbor, 1, 1, CallRecordKind::GuestEntry, "n", vec![], "ok", 1, true);
        host_zero.absorb_excluding(staged_zero2, Some(cand));
        assert!(host_zero.is_tainted());
        assert_eq!(host_zero.dropped(), 1);
    }
}

//! Inverted event/write/lineage index for sub-millisecond backward queries on
//! 10-minute recordings (`W02`).

use std::collections::{BTreeMap, HashMap};

use crate::checkpoint::PAGE_SIZE;

use super::{DbTxOutcome, EventKind, FlowKind, TimelineEvent, TimelineTarget, ValueFlowEdge};

/// Compact reverse adjacency edge `(from_event_idx, kind, flow_slice_idx)`.
pub(crate) type IncomingEdge = (usize, FlowKind, usize);

/// Precomputed inverted index over a [`super::Timeline`].
#[derive(Clone, Default)]
pub struct TimelineIndex {
    all_writes: Vec<usize>,
    writes_by_field: HashMap<String, Vec<usize>>,
    writes_by_page: HashMap<usize, Vec<usize>>,
    writes_by_db_table: HashMap<String, Vec<usize>>,
    writes_by_db_row: HashMap<(String, String), Vec<usize>>,
    writes_by_db_cell: HashMap<(String, String, String), Vec<usize>>,
    writes_by_kernel: HashMap<String, Vec<usize>>,
    writes_by_kernel_buf: HashMap<(String, String), Vec<usize>>,
    events_by_task: BTreeMap<u32, Vec<usize>>,
    tx_boundaries: HashMap<u64, Vec<(usize, DbTxOutcome)>>,
    step_pairs: Vec<(u64, usize)>,
    incoming_flows: Vec<Vec<IncomingEdge>>,
    outgoing_flows: Vec<Vec<usize>>,
}

impl TimelineIndex {
    /// Build the inverted index in a single linear pass over `events` and `flows`.
    pub fn build(events: &[TimelineEvent], flows: &[ValueFlowEdge]) -> Self {
        let mut idx = Self {
            step_pairs: Vec::with_capacity(events.len()),
            incoming_flows: vec![Vec::new(); events.len()],
            outgoing_flows: vec![Vec::new(); events.len()],
            ..Self::default()
        };

        for (i, ev) in events.iter().enumerate() {
            idx.step_pairs.push((ev.step, i));
            idx.events_by_task.entry(ev.task_id).or_default().push(i);
            match &ev.kind {
                EventKind::Write(w) => {
                    idx.all_writes.push(i);
                    if let Some(fp) = &w.field_path {
                        idx.writes_by_field.entry(fp.clone()).or_default().push(i);
                    }
                    if let Some(addr) = w.addr {
                        if !w.new_bytes.is_empty() {
                            let end = addr.saturating_add(w.new_bytes.len());
                            let first_page = addr / PAGE_SIZE;
                            let last_page = end.saturating_sub(1) / PAGE_SIZE;
                            for p in first_page..=last_page {
                                idx.writes_by_page.entry(p).or_default().push(i);
                            }
                        }
                    }
                    if let Some(db) = &w.db {
                        idx.writes_by_db_table
                            .entry(db.table.clone())
                            .or_default()
                            .push(i);
                        idx.writes_by_db_row
                            .entry((db.table.clone(), db.row_key.clone()))
                            .or_default()
                            .push(i);
                        if let Some(col) = &db.column {
                            idx.writes_by_db_cell
                                .entry((db.table.clone(), db.row_key.clone(), col.clone()))
                                .or_default()
                                .push(i);
                        }
                    }
                    if let Some(k) = &w.kernel {
                        idx.writes_by_kernel
                            .entry(k.kernel.clone())
                            .or_default()
                            .push(i);
                        idx.writes_by_kernel_buf
                            .entry((k.kernel.clone(), k.buffer.clone()))
                            .or_default()
                            .push(i);
                    }
                }
                EventKind::DbTxBoundary { tx_id, outcome, .. } => {
                    idx.tx_boundaries
                        .entry(*tx_id)
                        .or_default()
                        .push((i, *outcome));
                }
                _ => {}
            }
        }

        for (fi, edge) in flows.iter().enumerate() {
            if edge.from_event < events.len() && edge.to_event < events.len() {
                idx.incoming_flows[edge.to_event].push((edge.from_event, edge.kind, fi));
                idx.outgoing_flows[edge.from_event].push(edge.to_event);
            }
        }
        // Keep step_pairs sorted if backend emitted out-of-order steps.
        if !idx.step_pairs.windows(2).all(|w| w[0].0 <= w[1].0) {
            idx.step_pairs.sort_unstable();
        }
        idx
    }

    /// Return the index of the latest event with `step <= target_step`.
    pub fn event_idx_for_step(&self, target_step: u64) -> Option<usize> {
        let pos = self.step_pairs.partition_point(|&(s, _)| s <= target_step);
        pos.checked_sub(1).map(|i| self.step_pairs[i].1)
    }

    /// Incoming causal/dataflow edges targeting `event_idx`.
    pub(crate) fn incoming(&self, event_idx: usize) -> &[IncomingEdge] {
        self.incoming_flows
            .get(event_idx)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    /// Total number of indexed distinct field paths.
    pub fn field_count(&self) -> usize {
        self.writes_by_field.len()
    }

    /// Total number of indexed write events.
    pub fn write_count(&self) -> usize {
        self.all_writes.len()
    }

    /// Return all distinct task IDs recorded in ascending order.
    pub fn task_ids(&self) -> Vec<u32> {
        self.events_by_task.keys().copied().collect()
    }

    /// Return the latest event index for each task at or before `at_idx`.
    pub fn active_tasks_at(&self, at_idx: usize) -> Vec<(u32, usize)> {
        let mut out = Vec::with_capacity(self.events_by_task.len());
        for (&tid, list) in &self.events_by_task {
            let pos = list.partition_point(|&i| i <= at_idx);
            if let Some(last) = pos.checked_sub(1).map(|p| list[p]) {
                out.push((tid, last));
            }
        }
        out
    }

    /// Effective transaction outcome visible at `at_idx`.
    pub fn effective_tx_outcome(&self, tx_id: u64, fallback: DbTxOutcome, at_idx: usize) -> DbTxOutcome {
        if let Some(bounds) = self.tx_boundaries.get(&tx_id) {
            let pos = bounds.partition_point(|&(i, _)| i <= at_idx);
            if let Some(p) = pos.checked_sub(1) {
                return bounds[p].1;
            }
            return DbTxOutcome::Pending;
        }
        fallback
    }

    /// Find the latest write event index matching `target` at or before `at_idx`.
    ///
    /// Returns `(event_idx, optional_uncertain_tx)` so callers never mistake an
    /// uncertain transaction commit for either a committed write or a missing write.
    pub fn find_last_write(
        &self,
        events: &[TimelineEvent],
        target: &TimelineTarget,
        at_idx: usize,
        include_rolled_back: bool,
    ) -> (Option<usize>, Option<u64>) {
        match target {
            TimelineTarget::Any => {
                let mut pos = self.all_writes.partition_point(|&i| i <= at_idx);
                while pos > 0 {
                    pos -= 1;
                    let idx = self.all_writes[pos];
                    if let Some(ok) = self.accept_write(&events[idx], at_idx, include_rolled_back) {
                        return (Some(idx), ok);
                    }
                }
                (None, None)
            }
            TimelineTarget::Event { event_idx } => {
                if *event_idx <= at_idx && *event_idx < events.len() {
                    (Some(*event_idx), None)
                } else {
                    (None, None)
                }
            }
            TimelineTarget::Field {
                path,
                frame,
                owner,
                task_id,
            } => {
                let Some(list) = self.writes_by_field.get(path.as_str()) else {
                    return (None, None);
                };
                let mut pos = list.partition_point(|&i| i <= at_idx);
                while pos > 0 {
                    pos -= 1;
                    let idx = list[pos];
                    let ev = &events[idx];
                    if let EventKind::Write(w) = &ev.kind {
                        if frame.is_some_and(|f| w.frame != f)
                            || owner.is_some_and(|o| w.owner != o)
                            || task_id.is_some_and(|t| ev.task_id != t)
                        {
                            continue;
                        }
                        if let Some(unc) = self.accept_write(ev, at_idx, include_rolled_back) {
                            return (Some(idx), unc);
                        }
                    }
                }
                (None, None)
            }
            TimelineTarget::Bytes { addr, len } => {
                if *len == 0 {
                    return (None, None);
                }
                let end = addr.saturating_add(*len);
                let first_page = *addr / PAGE_SIZE;
                let last_page = end.saturating_sub(1) / PAGE_SIZE;
                let mut best: Option<usize> = None;
                let mut best_uncertain: Option<u64> = None;
                for page in first_page..=last_page {
                    let Some(list) = self.writes_by_page.get(&page) else {
                        continue;
                    };
                    let mut pos = list.partition_point(|&i| i <= at_idx);
                    while pos > 0 {
                        pos -= 1;
                        let idx = list[pos];
                        if best.is_some_and(|b| idx <= b) {
                            break;
                        }
                        let ev = &events[idx];
                        if let EventKind::Write(w) = &ev.kind {
                            if let Some(w_addr) = w.addr {
                                let w_end = w_addr.saturating_add(w.new_bytes.len());
                                if w_addr < end && *addr < w_end {
                                    if let Some(unc) =
                                        self.accept_write(ev, at_idx, include_rolled_back)
                                    {
                                        best = Some(idx);
                                        best_uncertain = unc;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                (best, best_uncertain)
            }
            TimelineTarget::DbRow {
                table,
                row_key,
                column,
            } => {
                let mut best: Option<usize> = None;
                let mut best_unc: Option<u64> = None;
                if let Some(col) = column {
                    if let Some(list) =
                        self.writes_by_db_cell
                            .get(&(table.clone(), row_key.clone(), col.clone()))
                    {
                        let (hit, unc) =
                            self.latest_db_match(events, list, at_idx, include_rolled_back);
                        best = hit;
                        best_unc = unc;
                    }
                    // Also check row-level Remove/Snapshot writes (which apply to every column).
                    if let Some(list) = self.writes_by_db_row.get(&(table.clone(), row_key.clone()))
                    {
                        let mut pos = list.partition_point(|&i| i <= at_idx);
                        while pos > 0 {
                            pos -= 1;
                            let idx = list[pos];
                            if best.is_some_and(|b| idx <= b) {
                                break;
                            }
                            let ev = &events[idx];
                            if let EventKind::Write(w) = &ev.kind {
                                if let Some(db) = &w.db {
                                    if db.column.is_none() {
                                        if let Some(unc) =
                                            self.accept_write(ev, at_idx, include_rolled_back)
                                        {
                                            best = Some(idx);
                                            best_unc = unc;
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    (best, best_unc)
                } else {
                    match self.writes_by_db_row.get(&(table.clone(), row_key.clone())) {
                        Some(list) => {
                            self.latest_db_match(events, list, at_idx, include_rolled_back)
                        }
                        None => (None, None),
                    }
                }
            }
            TimelineTarget::KernelSlot {
                kernel,
                dispatch_id,
                buffer,
                offset,
            } => {
                let Some(list) = self
                    .writes_by_kernel_buf
                    .get(&(kernel.clone(), buffer.clone()))
                else {
                    return (None, None);
                };
                let mut pos = list.partition_point(|&i| i <= at_idx);
                while pos > 0 {
                    pos -= 1;
                    let idx = list[pos];
                    let ev = &events[idx];
                    if let EventKind::Write(w) = &ev.kind {
                        if let Some(k) = &w.kernel {
                            if dispatch_id.is_some_and(|d| k.dispatch_id != d)
                                || offset.is_some_and(|o| k.offset != o)
                            {
                                continue;
                            }
                            return (Some(idx), None);
                        }
                    }
                }
                (None, None)
            }
        }
    }

    /// Collect all write event indices matching `target` within `[from_idx..=to_idx]`.
    pub fn history(
        &self,
        events: &[TimelineEvent],
        target: &TimelineTarget,
        from_idx: usize,
        to_idx: usize,
        include_rolled_back: bool,
    ) -> Vec<usize> {
        let mut out = Vec::new();
        let candidates: Vec<usize> = match target {
            TimelineTarget::Any => self.slice_range(&self.all_writes, from_idx, to_idx),
            TimelineTarget::Event { event_idx } => {
                if *event_idx >= from_idx && *event_idx <= to_idx && *event_idx < events.len() {
                    vec![*event_idx]
                } else {
                    Vec::new()
                }
            }
            TimelineTarget::Field { path, .. } => self
                .writes_by_field
                .get(path.as_str())
                .map(|l| self.slice_range(l, from_idx, to_idx))
                .unwrap_or_default(),
            TimelineTarget::Bytes { addr, len } => {
                if *len == 0 {
                    Vec::new()
                } else {
                    let end = addr.saturating_add(*len);
                    let first_page = *addr / PAGE_SIZE;
                    let last_page = end.saturating_sub(1) / PAGE_SIZE;
                    let mut merged = Vec::new();
                    for p in first_page..=last_page {
                        if let Some(l) = self.writes_by_page.get(&p) {
                            merged.extend(self.slice_range(l, from_idx, to_idx));
                        }
                    }
                    merged.sort_unstable();
                    merged.dedup();
                    merged
                }
            }
            TimelineTarget::DbRow {
                table,
                row_key,
                column,
            } => {
                let mut merged = Vec::new();
                if let Some(col) = column {
                    if let Some(l) =
                        self.writes_by_db_cell
                            .get(&(table.clone(), row_key.clone(), col.clone()))
                    {
                        merged.extend(self.slice_range(l, from_idx, to_idx));
                    }
                    if let Some(l) = self.writes_by_db_row.get(&(table.clone(), row_key.clone())) {
                        for idx in self.slice_range(l, from_idx, to_idx) {
                            if let EventKind::Write(w) = &events[idx].kind {
                                if w.db.as_ref().is_some_and(|d| d.column.is_none()) {
                                    merged.push(idx);
                                }
                            }
                        }
                    }
                    merged.sort_unstable();
                    merged.dedup();
                } else if let Some(l) =
                    self.writes_by_db_row.get(&(table.clone(), row_key.clone()))
                {
                    merged = self.slice_range(l, from_idx, to_idx);
                }
                merged
            }
            TimelineTarget::KernelSlot { kernel, buffer, .. } => self
                .writes_by_kernel_buf
                .get(&(kernel.clone(), buffer.clone()))
                .map(|l| self.slice_range(l, from_idx, to_idx))
                .unwrap_or_default(),
        };

        for idx in candidates {
            let ev = &events[idx];
            if !matches_target_filters(ev, target) {
                continue;
            }
            if matches!(target, TimelineTarget::Event { .. })
                || matches!(
                    self.accept_write(ev, to_idx, include_rolled_back),
                    Some(None)
                )
            {
                out.push(idx);
            }
        }
        out
    }

    fn slice_range(&self, list: &[usize], from_idx: usize, to_idx: usize) -> Vec<usize> {
        let start = list.partition_point(|&i| i < from_idx);
        let end = list.partition_point(|&i| i <= to_idx);
        if start < end {
            list[start..end].to_vec()
        } else {
            Vec::new()
        }
    }

    fn latest_db_match(
        &self,
        events: &[TimelineEvent],
        list: &[usize],
        at_idx: usize,
        include_rolled_back: bool,
    ) -> (Option<usize>, Option<u64>) {
        let mut pos = list.partition_point(|&i| i <= at_idx);
        while pos > 0 {
            pos -= 1;
            let idx = list[pos];
            if let Some(unc) = self.accept_write(&events[idx], at_idx, include_rolled_back) {
                return (Some(idx), unc);
            }
        }
        (None, None)
    }

    /// Return `None` to skip a rolled-back/pending DB write when `include_rolled_back == false`.
    /// Return `Some(Some(tx_id))` when the write belongs to an `Uncertain` transaction.
    fn accept_write(
        &self,
        ev: &TimelineEvent,
        at_idx: usize,
        include_rolled_back: bool,
    ) -> Option<Option<u64>> {
        let EventKind::Write(w) = &ev.kind else {
            return Some(None);
        };
        let Some(db) = &w.db else {
            return Some(None);
        };
        if db.op == DbRowOp::Snapshot {
            return Some(None);
        }
        let outcome = self.effective_tx_outcome(db.tx_id, db.outcome, at_idx);
        match outcome {
            DbTxOutcome::Committed => Some(None),
            DbTxOutcome::RolledBack | DbTxOutcome::Pending if include_rolled_back => Some(None),
            DbTxOutcome::RolledBack | DbTxOutcome::Pending => None,
            DbTxOutcome::Uncertain if include_rolled_back => Some(None),
            DbTxOutcome::Uncertain => Some(Some(db.tx_id)),
        }
    }
}

use super::DbRowOp;

fn matches_target_filters(ev: &TimelineEvent, target: &TimelineTarget) -> bool {
    match (target, &ev.kind) {
        (TimelineTarget::Event { event_idx }, _) => ev.event_idx == *event_idx,
        (
            TimelineTarget::Field {
                path,
                frame,
                owner,
                task_id,
            },
            EventKind::Write(w),
        ) => {
            w.field_path.as_deref() == Some(path.as_str())
                && frame.map_or(true, |f| w.frame == f)
                && owner.map_or(true, |o| w.owner == o)
                && task_id.map_or(true, |t| ev.task_id == t)
        }
        (TimelineTarget::Bytes { addr, len }, EventKind::Write(w)) => {
            w.addr.is_some_and(|w_addr| {
                let end = addr.saturating_add(*len);
                let w_end = w_addr.saturating_add(w.new_bytes.len());
                w_addr < end && *addr < w_end
            })
        }
        (
            TimelineTarget::DbRow {
                table,
                row_key,
                column,
            },
            EventKind::Write(w),
        ) => w.db.as_ref().is_some_and(|d| {
            d.table == *table
                && d.row_key == *row_key
                && column.as_ref().map_or(true, |c| {
                    d.column.as_ref() == Some(c) || d.column.is_none()
                })
        }),
        (
            TimelineTarget::KernelSlot {
                kernel,
                dispatch_id,
                buffer,
                offset,
            },
            EventKind::Write(w),
        ) => w.kernel.as_ref().is_some_and(|k| {
            k.kernel == *kernel
                && k.buffer == *buffer
                && dispatch_id.map_or(true, |d| k.dispatch_id == d)
                && offset.map_or(true, |o| k.offset == o)
        }),
        (TimelineTarget::Any, EventKind::Write(_)) => true,
        _ => false,
    }
}

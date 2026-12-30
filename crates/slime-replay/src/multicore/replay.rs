//! Cooperative any-core deterministic replay cursor and M:N worker scheduler.
//!
//! Replaying `R` recorded logical cores on `W` physical worker threads (including `W < R`
//! such as `64 -> 1` or `W > R` such as `1 -> 64`) never blocks a worker thread waiting on
//! another unscheduled core. Instead, when an event's resource ticket or happens-before
//! dependency has not yet completed, the logical core yields back to the shared ready queue.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Condvar, Mutex};

use super::codec::validate_archive;
use super::trusted::{verify_trusted_contracts, TrustedCheckResult};
use super::{MulticoreArchive, ReplayMismatch, ReplayVerdict, RunOutcome, SyncEvent, SyncOutcome};

/// Result of attempting to advance one recorded core by one synchronization event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepPoll {
    Advanced(SyncEvent),
    Wait,
    Done,
    Diverged(ReplayMismatch),
}

/// Deterministic causal cursor enforcing per-core order, per-resource tickets,
/// producer happens-before edges, message IDs, nonblocking outcomes, and values.
pub struct ReplayCursor<'a> {
    archive: &'a MulticoreArchive,
    core_id_to_slot: BTreeMap<u32, usize>,
    /// Keyed by `(trusted_sym_id, resource_id)` so trusted `point_id`s cannot collide
    /// across symbols or with regular runtime resource IDs (`trusted_sym_id == 0`).
    res_id_to_slot: BTreeMap<(u32, u32), usize>,
    next_core_idx: Vec<usize>,
    next_res_seq: Vec<u64>,
    events_replayed: usize,
    total_events: usize,
}

impl<'a> ReplayCursor<'a> {
    pub fn new(archive: &'a MulticoreArchive) -> Self {
        let core_id_to_slot = archive.core_index_map();
        let mut res_id_to_slot = BTreeMap::new();
        for s in &archive.core_streams {
            for ev in &s.events {
                let next_slot = res_id_to_slot.len();
                res_id_to_slot
                    .entry((ev.trusted_sym_id, ev.resource_id))
                    .or_insert(next_slot);
            }
        }
        let next_core_idx = vec![0usize; archive.core_streams.len()];
        let next_res_seq = vec![1u64; res_id_to_slot.len()];
        let total_events = archive.total_events();
        Self {
            archive,
            core_id_to_slot,
            res_id_to_slot,
            next_core_idx,
            next_res_seq,
            events_replayed: 0,
            total_events,
        }
    }

    pub fn archive(&self) -> &'a MulticoreArchive {
        self.archive
    }

    pub fn events_replayed(&self) -> usize {
        self.events_replayed
    }

    pub fn total_events(&self) -> usize {
        self.total_events
    }

    pub fn is_core_done(&self, core_slot: usize) -> bool {
        self.next_core_idx[core_slot] >= self.archive.core_streams[core_slot].events.len()
    }

    pub fn is_all_done(&self) -> bool {
        self.events_replayed == self.total_events
    }

    pub fn core_id_for_slot(&self, core_slot: usize) -> u32 {
        self.archive.core_streams[core_slot].core_id
    }

    /// Returns the next event for `core_slot` only when its resource ticket and
    /// explicit producer happens-before dependency are both satisfied.
    pub fn peek_if_ready(&self, core_slot: usize) -> Option<&'a SyncEvent> {
        let stream = &self.archive.core_streams[core_slot];
        let idx = self.next_core_idx[core_slot];
        let ev = stream.events.get(idx)?;
        let res_slot = *self.res_id_to_slot.get(&(ev.trusted_sym_id, ev.resource_id))?;
        if self.next_res_seq[res_slot] != ev.resource_seq {
            return None;
        }
        if let (Some(dc), Some(ds)) = (ev.dep_core, ev.dep_seq) {
            let dep_slot = *self.core_id_to_slot.get(&dc)?;
            // `core_seq` is strictly contiguous 1..=N in complete archives.
            if (ds as usize) > self.next_core_idx[dep_slot] {
                return None;
            }
        }
        Some(ev)
    }

    /// Advances `core_slot` after verifying `observed` matches the expected event verbatim.
    pub fn advance_matching(&mut self, core_slot: usize, observed: &SyncEvent) -> StepPoll {
        let stream = &self.archive.core_streams[core_slot];
        let idx = self.next_core_idx[core_slot];
        let Some(expected) = stream.events.get(idx) else {
            return StepPoll::Diverged(ReplayMismatch {
                core_id: stream.core_id,
                core_seq: observed.core_seq,
                resource_id: observed.resource_id,
                resource_seq: observed.resource_seq,
                field: "extra_event".to_owned(),
                expected: "end_of_stream".to_owned(),
                actual: observed.kind.as_str().to_owned(),
                detail: "replayed core emitted more sync events than recorded".to_owned(),
            });
        };
        let Some(ready) = self.peek_if_ready(core_slot) else {
            return StepPoll::Wait;
        };
        if let Some(mismatch) = compare_sync_event(expected, observed) {
            return StepPoll::Diverged(mismatch);
        }
        let res_slot = self.res_id_to_slot[&(ready.trusted_sym_id, ready.resource_id)];
        self.next_core_idx[core_slot] += 1;
        self.next_res_seq[res_slot] = self.next_res_seq[res_slot].saturating_add(1);
        self.events_replayed += 1;
        StepPoll::Advanced(ready.clone())
    }

    /// Advances `core_slot` directly using its next ready recorded event (for drivers that
    /// enforce the expected event directly and then verify the final outcome).
    pub fn advance_next_ready(&mut self, core_slot: usize) -> StepPoll {
        if self.is_core_done(core_slot) {
            return StepPoll::Done;
        }
        let Some(ev) = self.peek_if_ready(core_slot) else {
            return StepPoll::Wait;
        };
        let res_slot = self.res_id_to_slot[&(ev.trusted_sym_id, ev.resource_id)];
        self.next_core_idx[core_slot] += 1;
        self.next_res_seq[res_slot] = self.next_res_seq[res_slot].saturating_add(1);
        self.events_replayed += 1;
        StepPoll::Advanced(ev.clone())
    }

    /// Reports the first stuck core if no worker is active and the ready queue is empty.
    pub fn stuck_mismatch(&self) -> ReplayMismatch {
        for (slot, stream) in self.archive.core_streams.iter().enumerate() {
            if let Some(ev) = stream.events.get(self.next_core_idx[slot]) {
                return ReplayMismatch {
                    core_id: ev.core_id,
                    core_seq: ev.core_seq,
                    resource_id: ev.resource_id,
                    resource_seq: ev.resource_seq,
                    field: "deadlock".to_owned(),
                    expected: format!("ready (next res ticket {})", ev.resource_seq),
                    actual: format!(
                        "blocked (res ticket cursor {})",
                        self.next_res_seq[self.res_id_to_slot[&(ev.trusted_sym_id, ev.resource_id)]]
                    ),
                    detail: "no recorded core can make forward progress".to_owned(),
                };
            }
        }
        ReplayMismatch {
            core_id: 0,
            core_seq: 0,
            resource_id: 0,
            resource_seq: 0,
            field: "deadlock".to_owned(),
            expected: "complete".to_owned(),
            actual: "incomplete".to_owned(),
            detail: "scheduler stalled".to_owned(),
        }
    }
}

fn compare_sync_event(expected: &SyncEvent, actual: &SyncEvent) -> Option<ReplayMismatch> {
    let mk = |field: &str, exp: String, act: String, detail: &str| ReplayMismatch {
        core_id: expected.core_id,
        core_seq: expected.core_seq,
        resource_id: expected.resource_id,
        resource_seq: expected.resource_seq,
        field: field.to_owned(),
        expected: exp,
        actual: act,
        detail: detail.to_owned(),
    };
    if actual.outcome == SyncOutcome::Unspecified {
        return Some(mk(
            "outcome",
            expected.outcome.as_str().to_owned(),
            "unspecified".to_owned(),
            "missing nonblocking/sync outcome (E02)",
        ));
    }
    if expected.task_id != actual.task_id {
        return Some(mk(
            "task_id",
            expected.task_id.to_string(),
            actual.task_id.to_string(),
            "different task reached sync point",
        ));
    }
    if expected.resource_id != actual.resource_id {
        return Some(mk(
            "resource_id",
            expected.resource_id.to_string(),
            actual.resource_id.to_string(),
            "different sync resource accessed",
        ));
    }
    if expected.kind != actual.kind {
        return Some(mk(
            "kind",
            expected.kind.as_str().to_owned(),
            actual.kind.as_str().to_owned(),
            "different synchronization operation kind",
        ));
    }
    if expected.outcome != actual.outcome {
        return Some(mk(
            "outcome",
            format!("{:?}", expected.outcome),
            format!("{:?}", actual.outcome),
            "different synchronization outcome",
        ));
    }
    if expected.msg_id != actual.msg_id {
        return Some(mk(
            "msg_id",
            expected.msg_id.to_string(),
            actual.msg_id.to_string(),
            "different message identity crossed channel (E02)",
        ));
    }
    if expected.value != actual.value {
        return Some(mk(
            "value",
            expected.value.to_string(),
            actual.value.to_string(),
            "different observed atomic/clock/barrier value",
        ));
    }
    if expected.trusted_sym_id != actual.trusted_sym_id {
        return Some(mk(
            "trusted_sym_id",
            expected.trusted_sym_id.to_string(),
            actual.trusted_sym_id.to_string(),
            "different trusted primitive invoked",
        ));
    }
    None
}

/// Compares final outputs, stdout, optional trap, and SHA-256 `state_hash` byte-for-byte.
pub fn compare_outcomes(expected: &RunOutcome, actual: &RunOutcome) -> Option<ReplayMismatch> {
    let mk = |field: &str, exp: String, act: String, detail: &str| ReplayMismatch {
        core_id: 0,
        core_seq: 0,
        resource_id: 0,
        resource_seq: 0,
        field: field.to_owned(),
        expected: exp,
        actual: act,
        detail: detail.to_owned(),
    };
    if expected.trap != actual.trap {
        return Some(mk(
            "trap",
            format!("{:?}", expected.trap),
            format!("{:?}", actual.trap),
            "trap outcome differed on replay",
        ));
    }
    if expected.stdout != actual.stdout {
        return Some(mk(
            "stdout",
            format!("{} bytes", expected.stdout.len()),
            format!("{} bytes", actual.stdout.len()),
            "stdout bytes differed on replay",
        ));
    }
    if expected.outputs.len() != actual.outputs.len() {
        return Some(mk(
            "outputs_len",
            expected.outputs.len().to_string(),
            actual.outputs.len().to_string(),
            "output count differed on replay",
        ));
    }
    for (exp, act) in expected.outputs.iter().zip(&actual.outputs) {
        if exp != act {
            return Some(mk(
                "output",
                format!("{}={}B", exp.key, exp.value.len()),
                format!("{}={}B", act.key, act.value.len()),
                "named output bytes differed on replay",
            ));
        }
    }
    if expected.state_hash != actual.state_hash {
        return Some(mk(
            "state_hash",
            crate::mini_json::hex_encode(&expected.state_hash),
            crate::mini_json::hex_encode(&actual.state_hash),
            "final state SHA-256 differed on replay",
        ));
    }
    None
}

/// Validates an archive's replay preconditions: completeness, structure, and `trusted` contracts.
///
/// Coverage is checked before full-graph validation so dropped/partial archives report
/// [`ReplayVerdict::Inconclusive`] even when a dropped producer left a dangling consumer edge.
pub fn check_replay_preconditions(archive: &MulticoreArchive) -> Result<(), ReplayVerdict> {
    if let Some(reason) = archive.header.coverage.inconclusive_reason() {
        return Err(ReplayVerdict::Inconclusive { reason });
    }
    if !archive.is_complete() {
        return Err(ReplayVerdict::Inconclusive {
            reason: format!(
                "dropped {} sync events across core streams",
                archive.total_dropped_events()
            ),
        });
    }
    if let Err(err) = validate_archive(archive) {
        return Err(ReplayVerdict::Diverged(ReplayMismatch {
            core_id: 0,
            core_seq: 0,
            resource_id: 0,
            resource_seq: 0,
            field: "archive".to_owned(),
            expected: "valid SLMMCR01".to_owned(),
            actual: "invalid".to_owned(),
            detail: err.to_string(),
        }));
    }
    match verify_trusted_contracts(archive) {
        Ok(TrustedCheckResult::Ok) => Ok(()),
        Ok(TrustedCheckResult::Inconclusive { reason }) => {
            Err(ReplayVerdict::Inconclusive { reason })
        }
        Err(err) => Err(ReplayVerdict::Diverged(ReplayMismatch {
            core_id: 0,
            core_seq: 0,
            resource_id: 0,
            resource_seq: 0,
            field: "trusted_contract".to_owned(),
            expected: "declared and honored".to_owned(),
            actual: "violated".to_owned(),
            detail: err.to_string(),
        })),
    }
}

/// Cooperative M:N scheduler replaying a `SLMMCR01` archive on any number of OS worker threads.
pub struct ReplayScheduler;

impl ReplayScheduler {
    /// Replays all logical core streams across `replay_cores` worker threads (`1`, `4`, `64`, ...).
    ///
    /// `on_event` executes the replayed workload action for each linearized [`SyncEvent`] and may
    /// return `Err(ReplayMismatch)` to abort immediately on divergence.
    pub fn run_on_cores<F, O>(
        archive: &MulticoreArchive,
        replay_cores: usize,
        on_event: F,
        finalize: O,
    ) -> ReplayVerdict
    where
        F: Fn(&SyncEvent) -> Result<(), ReplayMismatch> + Sync,
        O: FnOnce() -> RunOutcome,
    {
        if replay_cores == 0 {
            return ReplayVerdict::Diverged(ReplayMismatch {
                core_id: 0,
                core_seq: 0,
                resource_id: 0,
                resource_seq: 0,
                field: "replay_cores".to_owned(),
                expected: ">= 1".to_owned(),
                actual: "0".to_owned(),
                detail: "cannot replay on zero cores".to_owned(),
            });
        }
        if let Err(verdict) = check_replay_preconditions(archive) {
            return verdict;
        }

        if replay_cores == 1 {
            if let Err(mismatch) = Self::run_single_threaded(archive, &on_event) {
                return ReplayVerdict::Diverged(mismatch);
            }
        } else if let Err(mismatch) =
            Self::run_multi_threaded(archive, replay_cores, &on_event)
        {
            return ReplayVerdict::Diverged(mismatch);
        }

        let actual_outcome = finalize();
        if let Some(mismatch) = compare_outcomes(&archive.expected_outcome, &actual_outcome) {
            return ReplayVerdict::Diverged(mismatch);
        }
        ReplayVerdict::ExactMatch {
            recorded_cores: archive.header.recorded_cores,
            replay_cores,
            events_replayed: archive.total_events(),
        }
    }

    fn run_single_threaded<F>(
        archive: &MulticoreArchive,
        on_event: &F,
    ) -> Result<(), ReplayMismatch>
    where
        F: Fn(&SyncEvent) -> Result<(), ReplayMismatch>,
    {
        let mut cursor = ReplayCursor::new(archive);
        let mut ready: VecDeque<usize> = (0..archive.core_streams.len())
            .filter(|&slot| !cursor.is_core_done(slot))
            .collect();
        while !cursor.is_all_done() {
            let mut progressed = false;
            let pending = ready.len();
            for _ in 0..pending {
                let Some(slot) = ready.pop_front() else {
                    break;
                };
                match cursor.advance_next_ready(slot) {
                    StepPoll::Advanced(ev) => {
                        on_event(&ev)?;
                        progressed = true;
                        if !cursor.is_core_done(slot) {
                            ready.push_back(slot);
                        }
                    }
                    StepPoll::Wait => {
                        ready.push_back(slot);
                    }
                    StepPoll::Done => {}
                    StepPoll::Diverged(m) => return Err(m),
                }
            }
            if !progressed {
                return Err(cursor.stuck_mismatch());
            }
        }
        Ok(())
    }

    fn run_multi_threaded<F>(
        archive: &MulticoreArchive,
        replay_cores: usize,
        on_event: &F,
    ) -> Result<(), ReplayMismatch>
    where
        F: Fn(&SyncEvent) -> Result<(), ReplayMismatch> + Sync,
    {
        struct State<'a> {
            cursor: ReplayCursor<'a>,
            pending_slots: VecDeque<usize>,
            in_flight_res: BTreeSet<(u32, u32)>,
            in_flight: usize,
            abort: Option<ReplayMismatch>,
            done: bool,
        }

        // Ensures sibling workers wake up and exit cleanly if `on_event` unwinds.
        struct InFlightGuard<'s, 'a> {
            shared: &'s (Mutex<State<'a>>, Condvar),
            res_key: (u32, u32),
            core_id: u32,
            core_seq: u64,
            armed: bool,
        }

        impl Drop for InFlightGuard<'_, '_> {
            fn drop(&mut self) {
                if !self.armed {
                    return;
                }
                let (lock, cv) = self.shared;
                let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                st.in_flight = st.in_flight.saturating_sub(1);
                st.in_flight_res.remove(&self.res_key);
                if st.abort.is_none() {
                    st.abort = Some(ReplayMismatch {
                        core_id: self.core_id,
                        core_seq: self.core_seq,
                        resource_id: self.res_key.1,
                        resource_seq: 0,
                        field: "worker_panic".to_owned(),
                        expected: "clean return".to_owned(),
                        actual: "panic".to_owned(),
                        detail: "replay callback panicked".to_owned(),
                    });
                }
                cv.notify_all();
            }
        }

        let initial_slots: VecDeque<usize> = (0..archive.core_streams.len())
            .filter(|&slot| !archive.core_streams[slot].events.is_empty())
            .collect();
        let all_empty = initial_slots.is_empty();
        let shared = (
            Mutex::new(State {
                cursor: ReplayCursor::new(archive),
                pending_slots: initial_slots,
                in_flight_res: BTreeSet::new(),
                in_flight: 0,
                abort: None,
                done: all_empty,
            }),
            Condvar::new(),
        );

        let worker_count = replay_cores.min(archive.core_streams.len().max(1));
        std::thread::scope(|scope| {
            for _ in 0..worker_count {
                scope.spawn(|| loop {
                    let next_event = {
                        let (lock, cv) = &shared;
                        let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if st.abort.is_some() || st.done {
                                return;
                            }
                            let mut picked = None;
                            let scan = st.pending_slots.len();
                            for _ in 0..scan {
                                let Some(slot) = st.pending_slots.pop_front() else {
                                    break;
                                };
                                // Keep `cursor` behind in-flight events so dependent cores and
                                // subsequent resource tickets only start after `on_event` finishes.
                                if let Some(ev) = st.cursor.peek_if_ready(slot) {
                                    let res_key = (ev.trusted_sym_id, ev.resource_id);
                                    if !st.in_flight_res.contains(&res_key) {
                                        let ev_owned = ev.clone();
                                        st.in_flight_res.insert(res_key);
                                        picked = Some((slot, ev_owned));
                                        break;
                                    }
                                }
                                if !st.cursor.is_core_done(slot) {
                                    st.pending_slots.push_back(slot);
                                }
                            }
                            if let Some((slot, ev)) = picked {
                                st.in_flight += 1;
                                break (slot, ev);
                            }
                            if st.in_flight == 0 {
                                if st.cursor.is_all_done() {
                                    st.done = true;
                                } else {
                                    st.abort = Some(st.cursor.stuck_mismatch());
                                }
                                cv.notify_all();
                                return;
                            }
                            st = cv.wait(st).unwrap_or_else(|e| e.into_inner());
                        }
                    };

                    let (slot, ev) = next_event;
                    let res_key = (ev.trusted_sym_id, ev.resource_id);
                    let mut guard = InFlightGuard {
                        shared: &shared,
                        res_key,
                        core_id: ev.core_id,
                        core_seq: ev.core_seq,
                        armed: true,
                    };
                    let res = on_event(&ev);
                    guard.armed = false;
                    let (lock, cv) = &shared;
                    let mut st = lock.lock().unwrap_or_else(|e| e.into_inner());
                    st.in_flight -= 1;
                    st.in_flight_res.remove(&res_key);
                    if let Err(m) = res {
                        if st.abort.is_none() {
                            st.abort = Some(m);
                        }
                        cv.notify_all();
                        return;
                    }
                    let _ = st.cursor.advance_next_ready(slot);
                    if !st.cursor.is_core_done(slot) {
                        st.pending_slots.push_back(slot);
                    }
                    if st.in_flight == 0 && st.cursor.is_all_done() {
                        st.done = true;
                    }
                    cv.notify_all();
                });
            }
        });

        let st = shared.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mismatch) = st.abort.clone() {
            return Err(mismatch);
        }
        if !st.cursor.is_all_done() {
            return Err(st.cursor.stuck_mismatch());
        }
        Ok(())
    }
}

//! Native differential edit-replay prototype (`fixed` | `still_broken` | `diverged`).

use crate::recorder::{fnv1a64, CapId, Event, EventKind, TaskRing, TraceArchive};

/// Three-valued differential replay verdict matching Slime v0.5 `slime prove`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Target passed its invariant and issued the exact recorded sequence of capability calls.
    Fixed {
        /// Total recorded capability events replayed and matched.
        replayed_events: usize,
    },
    /// Target failed with an invariant violation or trap on the recorded history.
    StillBroken {
        /// Step index where the failure occurred.
        step: usize,
        /// Plain-English description of the trap or violated invariant.
        reason: String,
    },
    /// Edited target issued an unrecorded or mismatched capability call.
    Diverged {
        /// Step index of the first capability mismatch.
        step: usize,
        /// Recorded call description (`None` if the trace already ended).
        expected: Option<String>,
        /// Actual call attempted by the edited code.
        actual: String,
    },
}

/// Variant of the target order-fulfillment function exercised in the edit-replay demo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PatchVariant {
    /// Original buggy code that permits overselling when `reserved` equals `stock`.
    OriginalBuggy,
    /// Partial/bogus fix that adds a logging check without closing the oversell condition.
    StillBrokenPatch,
    /// Genuine fix checking `available < qty` strictly before committing.
    GenuineFix,
    /// Edit that queries an unrecorded `Fs.read_config` capability before committing.
    DivergedExtraCall,
}

enum Caps<'a> {
    Live {
        ring: &'a mut TaskRing,
        stock_seq: &'a [i64],
        reserved_seq: &'a [i64],
        idx: usize,
    },
    Replay {
        events: &'a [Event],
        cursor: usize,
        step: usize,
    },
}

struct DivergeError {
    step: usize,
    expected: Option<String>,
    actual: String,
}

impl Caps<'_> {
    fn call(&mut self, cap: CapId, method: u16, args_hash: u64, live_val: u64) -> Result<u64, DivergeError> {
        match self {
            Caps::Live { ring, .. } => {
                ring.record_compact(0, EventKind::CapCall, cap as u16, method, args_hash, live_val);
                Ok(live_val)
            }
            Caps::Replay { events, cursor, step } => {
                let current_step = *step;
                *step += 1;
                let actual = format!("{}.m{method}(hash={args_hash:#x})", cap.name());
                let Some(ev) = events.get(*cursor) else {
                    return Err(DivergeError {
                        step: current_step,
                        expected: None,
                        actual,
                    });
                };
                if ev.kind != EventKind::CapCall
                    || ev.cap != cap as u16
                    || ev.method != method
                    || ev.args_hash != args_hash
                {
                    let expected = format!("kind={:?} cap={} m{} hash={:#x}", ev.kind, ev.cap, ev.method, ev.args_hash);
                    return Err(DivergeError {
                        step: current_step,
                        expected: Some(expected),
                        actual,
                    });
                }
                *cursor += 1;
                Ok(ev.payload.first().copied().unwrap_or(0))
            }
        }
    }

    fn read_inventory(&mut self, item: &str) -> Result<(i64, i64), DivergeError> {
        let item_hash = fnv1a64(item.as_bytes());
        let (live_stock, live_reserved) = match self {
            Caps::Live { stock_seq, reserved_seq, idx, .. } => {
                let i = *idx;
                *idx += 1;
                (stock_seq[i], reserved_seq[i])
            }
            Caps::Replay { .. } => (0, 0),
        };
        let stock = self.call(CapId::Fs, 10, item_hash, live_stock as u64)? as i64;
        let reserved = self.call(CapId::Fs, 11, item_hash, live_reserved as u64)? as i64;
        Ok((stock, reserved))
    }

    fn now_ms(&mut self) -> Result<u64, DivergeError> {
        self.call(CapId::Clock, 1, 0, 1_700_000_123)
    }

    fn read_discount_config(&mut self, item: &str) -> Result<u64, DivergeError> {
        self.call(CapId::Fs, 20, fnv1a64(item.as_bytes()), 0)
    }
}

fn process_orders(variant: PatchVariant, caps: &mut Caps<'_>, orders: &[(&str, i64)]) -> Verdict {
    for (step, &(item, qty)) in orders.iter().enumerate() {
        let (stock, reserved) = match caps.read_inventory(item) {
            Ok(pair) => pair,
            Err(d) => {
                return Verdict::Diverged {
                    step: d.step,
                    expected: d.expected,
                    actual: d.actual,
                };
            }
        };
        if variant == PatchVariant::DivergedExtraCall {
            if let Err(d) = caps.read_discount_config(item) {
                return Verdict::Diverged {
                    step: d.step,
                    expected: d.expected,
                    actual: d.actual,
                };
            }
        }
        let now = match caps.now_ms() {
            Ok(t) => t,
            Err(d) => {
                return Verdict::Diverged {
                    step: d.step,
                    expected: d.expected,
                    actual: d.actual,
                };
            }
        };
        let available = stock - reserved;
        let allow = match variant {
            PatchVariant::OriginalBuggy => stock >= qty,
            PatchVariant::StillBrokenPatch => stock >= qty && now > 0,
            PatchVariant::GenuineFix | PatchVariant::DivergedExtraCall => available >= qty,
        };
        if allow {
            let remaining = available - qty;
            if remaining < 0 {
                return Verdict::StillBroken {
                    step,
                    reason: format!(
                        "oversold '{item}': stock={stock} reserved={reserved} qty={qty} remaining={remaining}"
                    ),
                };
            }
        }
    }
    let replayed_events = match caps {
        Caps::Replay { cursor, .. } => *cursor,
        Caps::Live { .. } => 0,
    };
    Verdict::Fixed { replayed_events }
}

/// Records a real failing execution into a serialized [`TraceArchive`].
pub fn record_failing_order_run() -> (TraceArchive, Verdict) {
    let orders = [("mug", 2), ("mug", 3), ("mug", 2)];
    let stock_seq = [5, 3, 2];
    let reserved_seq = [0, 0, 1];
    let mut ring = TaskRing::new(0, 64 * 1024);
    let mut caps = Caps::Live {
        ring: &mut ring,
        stock_seq: &stock_seq,
        reserved_seq: &reserved_seq,
        idx: 0,
    };
    let verdict = process_orders(PatchVariant::OriginalBuggy, &mut caps, &orders);
    if matches!(verdict, Verdict::StillBroken { .. }) {
        ring.record_compact(0, EventKind::Trap, 0, 1, 2, u64::MAX);
    }
    let events = ring.decode_all().expect("64 KiB ring must not wrap");
    let archive = TraceArchive {
        seed: 0x0504_2026,
        target_hash: fnv1a64(b"process_orders_v0"),
        streams: vec![(0, events)],
    };
    (archive, verdict)
}

/// Replays a saved trace natively against an edited `PatchVariant`.
pub fn replay_order_patch(archive: &TraceArchive, variant: PatchVariant) -> Verdict {
    let orders = [("mug", 2), ("mug", 3), ("mug", 2)];
    let events = archive
        .streams
        .iter()
        .find(|(id, _)| *id == 0)
        .map(|(_, evs)| evs.as_slice())
        .unwrap_or(&[]);
    let mut caps = Caps::Replay {
        events,
        cursor: 0,
        step: 0,
    };
    process_orders(variant, &mut caps, &orders)
}

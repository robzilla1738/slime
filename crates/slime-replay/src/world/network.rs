//! Simulated multi-node packet and stream network with full fault injection.

use std::collections::BTreeMap;

use crate::prop::SeededRng;
use crate::sim::world::{NodeId, WorldError};

/// Maximum queued in-flight packets permitted in a [`SimNetwork`] (prevents runaway memory).
pub const MAX_IN_FLIGHT_PACKETS: usize = 65_536;

/// Base parameters governing packet delivery on a directed link `(from -> to)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkConfig {
    pub min_latency_ns: u64,
    pub max_latency_ns: u64,
    pub drop_permille: u16,
    pub duplicate_permille: u16,
    pub corrupt_permille: u16,
    pub reorder_permille: u16,
    pub reset_permille: u16,
    pub partial_fragment_bytes: usize,
}

impl Default for LinkConfig {
    fn default() -> Self {
        Self {
            min_latency_ns: 1_000_000, // 1 ms
            max_latency_ns: 5_000_000, // 5 ms
            drop_permille: 0,
            duplicate_permille: 0,
            corrupt_permille: 0,
            reorder_permille: 0,
            reset_permille: 0,
            partial_fragment_bytes: 0,
        }
    }
}

/// Live state for one directed link `(from -> to)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkState {
    pub up: bool,
    pub cfg: LinkConfig,
    /// Temporary extra delay injected by a `NetDelay` fault (ns).
    pub extra_delay_ns: u64,
    /// When `Some`, next `n` send attempts trigger forced drops (`NetDrop` burst).
    pub force_drop_next: u32,
    /// When `Some`, next `n` send attempts are duplicated (`NetDuplicate`).
    pub force_dup_next: u32,
    /// When `Some`, next `n` send attempts have a bit flipped (`NetCorrupt`).
    pub force_corrupt_next: u32,
    /// When `Some`, next `n` send attempts receive a connection reset (`NetReset`).
    pub force_reset_next: u32,
    /// Number of upcoming alternating up/down transitions for link flapping.
    pub flap_remaining: u32,
    /// Monotonic latest scheduled delivery timestamp on this link (for reorder).
    last_deliver_ns: u64,
}

impl LinkState {
    fn new(cfg: LinkConfig) -> Self {
        Self {
            up: true,
            cfg,
            extra_delay_ns: 0,
            force_drop_next: 0,
            force_dup_next: 0,
            force_corrupt_next: 0,
            force_reset_next: 0,
            flap_remaining: 0,
            last_deliver_ns: 0,
        }
    }
}

/// One framed packet or reset notification traversing [`SimNetwork`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetPacket {
    pub seq: u64,
    pub from: NodeId,
    pub to: NodeId,
    pub port: u16,
    pub sent_at_ns: u64,
    pub deliver_at_ns: u64,
    pub payload: Vec<u8>,
    pub corrupted: bool,
    pub duplicated: bool,
}

/// Event delivered to a receiving service when a network item arrives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NetEvent {
    Packet(NetPacket),
    Reset {
        from: NodeId,
        to: NodeId,
        port: u16,
        at_ns: u64,
    },
}

/// Outcome returned synchronously from [`SimNetwork::send`] for metrics/digest accounting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendOutcome {
    pub scheduled: Vec<(u64, NetEvent)>, // (deliver_at_ns, event)
    pub dropped: u64,
    pub duplicated: u64,
    pub corrupted: u64,
    pub reordered: u64,
    pub resets: u64,
}

/// Full directed mesh network connecting `node_count` services.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SimNetwork {
    node_count: usize,
    links: Vec<LinkState>, // indexed [from * node_count + to]
    next_seq: u64,
    in_flight: usize,
    /// Pending fragment queues for stream-style partial delivery per `(from, to, port)`.
    fragment_cursor: BTreeMap<(NodeId, NodeId, u16), u64>,
}

impl SimNetwork {
    pub fn new(node_count: usize, default_link: LinkConfig) -> Self {
        let links = vec![LinkState::new(default_link); node_count.saturating_mul(node_count)];
        Self {
            node_count,
            links,
            next_seq: 1,
            in_flight: 0,
            fragment_cursor: BTreeMap::new(),
        }
    }

    pub fn node_count(&self) -> usize {
        self.node_count
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    pub fn note_delivered(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
    }

    fn idx(&self, from: NodeId, to: NodeId) -> Result<usize, WorldError> {
        let f = from as usize;
        let t = to as usize;
        if f >= self.node_count || t >= self.node_count {
            return Err(WorldError::InvalidNode(if f >= self.node_count { from } else { to }));
        }
        Ok(f * self.node_count + t)
    }

    pub fn link(&self, from: NodeId, to: NodeId) -> Result<&LinkState, WorldError> {
        let i = self.idx(from, to)?;
        Ok(&self.links[i])
    }

    pub fn link_mut(&mut self, from: NodeId, to: NodeId) -> Result<&mut LinkState, WorldError> {
        let i = self.idx(from, to)?;
        Ok(&mut self.links[i])
    }

    pub fn set_partition_asym(&mut self, from: NodeId, to: NodeId, down: bool) -> Result<(), WorldError> {
        self.link_mut(from, to)?.up = !down;
        Ok(())
    }

    pub fn set_partition_sym(&mut self, a: NodeId, b: NodeId, down: bool) -> Result<(), WorldError> {
        self.link_mut(a, b)?.up = !down;
        self.link_mut(b, a)?.up = !down;
        Ok(())
    }

    pub fn heal_all(&mut self) {
        for link in &mut self.links {
            link.up = true;
            link.extra_delay_ns = 0;
            link.force_drop_next = 0;
            link.force_dup_next = 0;
            link.force_corrupt_next = 0;
            link.force_reset_next = 0;
            link.flap_remaining = 0;
        }
    }

    pub fn is_up(&self, from: NodeId, to: NodeId) -> bool {
        self.link(from, to).is_ok_and(|l| l.up)
    }

    pub fn active_partition_mask(&self) -> u64 {
        let mut mask = 0u64;
        let mut bit = 0u32;
        for f in 0..self.node_count.min(8) {
            for t in 0..self.node_count.min(8) {
                if f == t {
                    continue;
                }
                if !self.links[f * self.node_count + t].up && bit < 64 {
                    mask |= 1u64 << bit;
                }
                bit += 1;
            }
        }
        mask
    }

    /// Schedules delivery (or drop/reset/dup/corrupt/reorder/fragment) of one outbound packet.
    #[allow(clippy::too_many_arguments)]
    pub fn send(
        &mut self,
        from: NodeId,
        to: NodeId,
        port: u16,
        payload: Vec<u8>,
        now_ns: u64,
        rng: &mut SeededRng,
    ) -> Result<SendOutcome, WorldError> {
        let idx = self.idx(from, to)?;
        let mut out = SendOutcome {
            scheduled: Vec::new(),
            dropped: 0,
            duplicated: 0,
            corrupted: 0,
            reordered: 0,
            resets: 0,
        };
        if self.in_flight >= MAX_IN_FLIGHT_PACKETS {
            out.dropped = 1;
            return Ok(out);
        }

        // Loopback delivery is instant and lossless unless explicitly partitioned.
        if from == to {
            if !self.links[idx].up {
                out.dropped = 1;
                return Ok(out);
            }
            let seq = self.next_seq;
            self.next_seq = self.next_seq.wrapping_add(1);
            self.in_flight += 1;
            out.scheduled.push((
                now_ns,
                NetEvent::Packet(NetPacket {
                    seq,
                    from,
                    to,
                    port,
                    sent_at_ns: now_ns,
                    deliver_at_ns: now_ns,
                    payload,
                    corrupted: false,
                    duplicated: false,
                }),
            ));
            return Ok(out);
        }

        let link = &mut self.links[idx];
        if link.flap_remaining > 0 {
            link.up = !link.up;
            link.flap_remaining -= 1;
        }
        if !link.up {
            out.dropped = 1;
            return Ok(out);
        }

        // Forced or probabilistic reset.
        let do_reset = if link.force_reset_next > 0 {
            link.force_reset_next -= 1;
            true
        } else {
            link.cfg.reset_permille > 0 && (rng.next_u64() % 1000) < u64::from(link.cfg.reset_permille)
        };
        if do_reset {
            self.in_flight += 1;
            out.resets = 1;
            let delay = sample_delay_ns(&link.cfg, link.extra_delay_ns, rng);
            let at = now_ns.saturating_add(delay);
            out.scheduled.push((at, NetEvent::Reset { from, to, port, at_ns: at }));
            return Ok(out);
        }

        // Forced or probabilistic drop.
        let do_drop = if link.force_drop_next > 0 {
            link.force_drop_next -= 1;
            true
        } else {
            link.cfg.drop_permille > 0 && (rng.next_u64() % 1000) < u64::from(link.cfg.drop_permille)
        };
        if do_drop {
            out.dropped = 1;
            return Ok(out);
        }

        let base_delay = sample_delay_ns(&link.cfg, link.extra_delay_ns, rng);
        let mut deliver_at = now_ns.saturating_add(base_delay);
        let do_reorder = link.cfg.reorder_permille > 0
            && (rng.next_u64() % 1000) < u64::from(link.cfg.reorder_permille);
        if do_reorder && link.last_deliver_ns > now_ns {
            // Pull this packet slightly ahead of the previous in-flight packet to force reorder.
            let earlier = now_ns.saturating_add(link.cfg.min_latency_ns.min(base_delay));
            if earlier < link.last_deliver_ns {
                deliver_at = earlier;
                out.reordered = 1;
            }
        } else if deliver_at < link.last_deliver_ns {
            out.reordered = 1;
        }
        link.last_deliver_ns = link.last_deliver_ns.max(deliver_at);

        let mut body = payload;
        let do_corrupt = if link.force_corrupt_next > 0 {
            link.force_corrupt_next -= 1;
            true
        } else {
            link.cfg.corrupt_permille > 0
                && (rng.next_u64() % 1000) < u64::from(link.cfg.corrupt_permille)
        };
        let mut corrupted = false;
        if do_corrupt && !body.is_empty() {
            let byte_idx = rng.gen_range_usize(body.len());
            let bit = 1u8 << (rng.next_u64() % 8);
            body[byte_idx] ^= bit;
            corrupted = true;
            out.corrupted = 1;
        }

        let do_dup = if link.force_dup_next > 0 {
            link.force_dup_next -= 1;
            true
        } else {
            link.cfg.duplicate_permille > 0
                && (rng.next_u64() % 1000) < u64::from(link.cfg.duplicate_permille)
        };
        let frag = link.cfg.partial_fragment_bytes;
        let frags_per_copy = if frag > 0 && body.len() > frag {
            body.len().div_ceil(frag)
        } else {
            1
        };
        let copies = 1 + usize::from(do_dup);
        let needed_slots = frags_per_copy.saturating_mul(copies);
        // Never emit a silently truncated prefix near MAX_IN_FLIGHT_PACKETS.
        if self.in_flight.saturating_add(needed_slots) > MAX_IN_FLIGHT_PACKETS {
            out.dropped = 1;
            return Ok(out);
        }

        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);

        out.scheduled.reserve_exact(needed_slots);
        let mut push_copy = |base_at: u64, is_dup: bool, buf: std::borrow::Cow<'_, [u8]>| {
            if frag > 0 && buf.len() > frag {
                let mut offset = 0usize;
                let mut part = 0u64;
                while offset < buf.len() {
                    let end = (offset + frag).min(buf.len());
                    let at = base_at.saturating_add(part.saturating_mul(250_000));
                    self.in_flight += 1;
                    out.scheduled.push((
                        at,
                        NetEvent::Packet(NetPacket {
                            seq,
                            from,
                            to,
                            port,
                            sent_at_ns: now_ns,
                            deliver_at_ns: at,
                            payload: buf[offset..end].to_vec(),
                            corrupted,
                            duplicated: is_dup,
                        }),
                    ));
                    offset = end;
                    part += 1;
                }
                self.fragment_cursor.insert((from, to, port), seq);
            } else {
                self.in_flight += 1;
                out.scheduled.push((
                    base_at,
                    NetEvent::Packet(NetPacket {
                        seq,
                        from,
                        to,
                        port,
                        sent_at_ns: now_ns,
                        deliver_at_ns: base_at,
                        payload: buf.into_owned(),
                        corrupted,
                        duplicated: is_dup,
                    }),
                ));
            }
        };

        if do_dup {
            push_copy(deliver_at, false, std::borrow::Cow::Borrowed(&body));
            let dup_extra = 1_000_000 + rng.gen_range_u64(15_000_000);
            let dup_at = deliver_at.saturating_add(dup_extra);
            out.duplicated = 1;
            push_copy(dup_at, true, std::borrow::Cow::Owned(body));
        } else {
            push_copy(deliver_at, false, std::borrow::Cow::Owned(body));
        }

        Ok(out)
    }
}

fn sample_delay_ns(cfg: &LinkConfig, extra_delay_ns: u64, rng: &mut SeededRng) -> u64 {
    let span = cfg.max_latency_ns.saturating_sub(cfg.min_latency_ns);
    let jitter = if span == 0 {
        0
    } else {
        rng.gen_range_u64(span.saturating_add(1))
    };
    cfg.min_latency_ns
        .saturating_add(jitter)
        .saturating_add(extra_delay_ns)
}

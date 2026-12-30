//! S08 cross-check running a 3-node split `order_service` (`client -> service -> worker`)
//! directly inside W05's deterministic `World` simulator (`SimNetwork`, `SimDisk`, `NodeClock`),
//! verifying at-most-one effect per idempotency key under delay, duplicate, reorder, drop,
//! flap, wakeup reorder, and disk crash/restart, with bit-identical `.slimerun` replay.

use std::collections::BTreeMap;

use slime_replay::sim::world::{
    decode_world_faults_from_slimerun, shrink_world_faults_to_slimerun, LinkConfig, NetEvent,
    NodeId, ServiceContext, SimService, World, WorldConfig, WorldError, WorldFailure, WorldFault,
    WorldFaultKind, WorldFaultProfile,
};

const NODE_CLIENT: NodeId = 0;
const NODE_SERVICE: NodeId = 1;
const NODE_WORKER: NodeId = 2;
const RPC_PORT: u16 = 9108;

const MSG_IMPORT: u8 = 1;
const MSG_WORKER_APPLY: u8 = 2;
const MSG_WORKER_ACK: u8 = 3;
const MSG_CLIENT_ACK: u8 = 4;

fn encode_order_msg(kind: u8, req_id: u64, order_id: u64, cents: i64) -> Vec<u8> {
    let mut out = Vec::with_capacity(25);
    out.push(kind);
    out.extend_from_slice(&req_id.to_be_bytes());
    out.extend_from_slice(&order_id.to_be_bytes());
    out.extend_from_slice(&cents.to_be_bytes());
    out
}

fn decode_order_msg(bytes: &[u8]) -> Option<(u8, u64, u64, i64)> {
    if bytes.len() != 25 {
        return None;
    }
    Some((
        bytes[0],
        u64::from_be_bytes(bytes[1..9].try_into().ok()?),
        u64::from_be_bytes(bytes[9..17].try_into().ok()?),
        i64::from_be_bytes(bytes[17..25].try_into().ok()?),
    ))
}

struct ClientNode {
    pending: BTreeMap<u64, (u64, i64)>,
    acked: BTreeMap<u64, i64>,
}

impl ClientNode {
    fn new(requests: &[(u64, u64, i64)]) -> Self {
        let mut pending = BTreeMap::new();
        for &(req_id, order_id, cents) in requests {
            pending.insert(req_id, (order_id, cents));
        }
        Self {
            pending,
            acked: BTreeMap::new(),
        }
    }
}

impl SimService for ClientNode {
    fn on_start(&mut self, ctx: &mut ServiceContext<'_>) {
        ctx.set_timer(5_000_000, 1);
    }

    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>) {
        if let NetEvent::Packet(pkt) = ev {
            if pkt.corrupted {
                return;
            }
            if let Some((MSG_CLIENT_ACK, req_id, _order_id, total)) = decode_order_msg(&pkt.payload) {
                self.pending.remove(&req_id);
                self.acked.insert(req_id, total);
                ctx.ack_client(req_id, total.to_be_bytes().to_vec());
            }
        }
    }

    fn on_timer(&mut self, _timer_id: u64, ctx: &mut ServiceContext<'_>) {
        for (&req_id, &(order_id, cents)) in &self.pending {
            ctx.send(
                NODE_SERVICE,
                RPC_PORT,
                encode_order_msg(MSG_IMPORT, req_id, order_id, cents),
            );
        }
        if !self.pending.is_empty() {
            ctx.set_timer(20_000_000, 1);
        }
    }

    fn on_client_request(&mut self, _req_id: u64, _payload: Vec<u8>, _ctx: &mut ServiceContext<'_>) {}

    fn on_restart(&mut self, ctx: &mut ServiceContext<'_>) {
        ctx.set_timer(5_000_000, 1);
    }

    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError> {
        Ok(Vec::new())
    }

    fn restore_state(&mut self, _bytes: &[u8]) -> Result<(), WorldError> {
        Ok(())
    }
}

struct ServiceNode;

impl SimService for ServiceNode {
    fn on_start(&mut self, _ctx: &mut ServiceContext<'_>) {}

    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>) {
        let NetEvent::Packet(pkt) = ev else {
            return;
        };
        if pkt.corrupted {
            return;
        }
        let Some((kind, req_id, order_id, cents)) = decode_order_msg(&pkt.payload) else {
            return;
        };
        match kind {
            MSG_IMPORT if cents >= 0 => {
                ctx.send(
                    NODE_WORKER,
                    RPC_PORT,
                    encode_order_msg(MSG_WORKER_APPLY, req_id, order_id, cents),
                );
            }
            MSG_WORKER_ACK => {
                ctx.send(
                    NODE_CLIENT,
                    RPC_PORT,
                    encode_order_msg(MSG_CLIENT_ACK, req_id, order_id, cents),
                );
            }
            _ => {}
        }
    }

    fn on_timer(&mut self, _timer_id: u64, _ctx: &mut ServiceContext<'_>) {}

    fn on_client_request(&mut self, _req_id: u64, _payload: Vec<u8>, _ctx: &mut ServiceContext<'_>) {}

    fn on_restart(&mut self, _ctx: &mut ServiceContext<'_>) {}

    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError> {
        Ok(Vec::new())
    }

    fn restore_state(&mut self, _bytes: &[u8]) -> Result<(), WorldError> {
        Ok(())
    }
}

struct WorkerNode {
    dedup: BTreeMap<u64, i64>,
    orders: BTreeMap<u64, i64>,
    applied_writes: u64,
}

impl WorkerNode {
    fn new() -> Self {
        Self {
            dedup: BTreeMap::new(),
            orders: BTreeMap::new(),
            applied_writes: 0,
        }
    }

    fn persist(&mut self, ctx: &mut ServiceContext<'_>) {
        let mut buf = Vec::new();
        for (&req_id, &total) in &self.dedup {
            buf.extend_from_slice(&req_id.to_be_bytes());
            buf.extend_from_slice(&total.to_be_bytes());
        }
        buf.push(0xFF);
        for (&oid, &cents) in &self.orders {
            buf.extend_from_slice(&oid.to_be_bytes());
            buf.extend_from_slice(&cents.to_be_bytes());
        }
        if ctx.disk.write_atomic("worker.snap", &buf).is_ok() {
            let _ = ctx.disk.sync_dir();
        }
    }

    fn recover(&mut self, ctx: &mut ServiceContext<'_>) {
        let Ok(bytes) = ctx.disk.read_all("worker.snap") else {
            return;
        };
        self.dedup.clear();
        self.orders.clear();
        let mut pos = 0usize;
        while pos + 16 <= bytes.len() && bytes[pos] != 0xFF {
            let req_id = u64::from_be_bytes(bytes[pos..pos + 8].try_into().expect("req"));
            let total = i64::from_be_bytes(bytes[pos + 8..pos + 16].try_into().expect("tot"));
            self.dedup.insert(req_id, total);
            pos += 16;
        }
        if pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        while pos + 16 <= bytes.len() {
            let oid = u64::from_be_bytes(bytes[pos..pos + 8].try_into().expect("oid"));
            let cents = i64::from_be_bytes(bytes[pos + 8..pos + 16].try_into().expect("cents"));
            self.orders.insert(oid, cents);
            pos += 16;
        }
    }
}

impl SimService for WorkerNode {
    fn on_start(&mut self, ctx: &mut ServiceContext<'_>) {
        self.recover(ctx);
    }

    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>) {
        let NetEvent::Packet(pkt) = ev else {
            return;
        };
        if pkt.corrupted {
            return;
        }
        let Some((MSG_WORKER_APPLY, req_id, order_id, cents)) = decode_order_msg(&pkt.payload) else {
            return;
        };
        if let Some(&cached_total) = self.dedup.get(&req_id) {
            ctx.send(
                NODE_SERVICE,
                RPC_PORT,
                encode_order_msg(MSG_WORKER_ACK, req_id, order_id, cached_total),
            );
            return;
        }
        self.orders.entry(order_id).or_insert(cents);
        let total: i64 = self.orders.values().copied().sum();
        self.dedup.insert(req_id, total);
        self.applied_writes += 1;
        self.persist(ctx);
        ctx.send(
            NODE_SERVICE,
            RPC_PORT,
            encode_order_msg(MSG_WORKER_ACK, req_id, order_id, total),
        );
    }

    fn on_timer(&mut self, _timer_id: u64, _ctx: &mut ServiceContext<'_>) {}

    fn on_client_request(&mut self, _req_id: u64, _payload: Vec<u8>, _ctx: &mut ServiceContext<'_>) {}

    fn on_restart(&mut self, ctx: &mut ServiceContext<'_>) {
        self.recover(ctx);
    }

    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError> {
        Ok(Vec::new())
    }

    fn restore_state(&mut self, _bytes: &[u8]) -> Result<(), WorldError> {
        Ok(())
    }
}

fn run_split_world(seed: u64, faults: &[WorldFault]) -> (u64, u64, u64, Vec<u8>, usize) {
    let mut cfg = WorldConfig::new(3, seed);
    cfg.max_virtual_ns = 2_000_000_000;
    cfg.max_events = 20_000;
    cfg.default_link = LinkConfig {
        min_latency_ns: 1_000_000,
        max_latency_ns: 4_000_000,
        drop_permille: 120,
        duplicate_permille: 200,
        corrupt_permille: 80,
        reorder_permille: 200,
        reset_permille: 0,
        partial_fragment_bytes: 0,
    };
    cfg.fault_profile = WorldFaultProfile::none();
    cfg.scripted_faults = faults.to_vec();
    cfg.use_only_script = true;

    let requests = [
        (1u64, 70u64, 500i64),
        (2u64, 71u64, 1250i64),
        (3u64, 72u64, 250i64),
        (4u64, 70u64, 999i64), // conflict must not overwrite order 70
    ];
    let services: Vec<Box<dyn SimService>> = vec![
        Box::new(ClientNode::new(&requests)),
        Box::new(ServiceNode),
        Box::new(WorkerNode::new()),
    ];
    let mut world = World::new(cfg, services).expect("world new");
    let mut acked = BTreeMap::<u64, i64>::new();
    let failure = world.run_with_hooks(
        &mut |_| {},
        &mut |_node, req_id, resp, _w| {
            if resp.len() == 8 {
                let total = i64::from_be_bytes(resp.try_into().expect("8 bytes"));
                acked.insert(req_id, total);
            }
        },
        &mut |_| None,
    );
    assert!(failure.is_none(), "unexpected failure: {failure:?}");
    let snap = world.disks[NODE_WORKER as usize]
        .oracle_durable_bytes("worker.snap")
        .expect("durable worker.snap")
        .to_vec();
    (
        world.digest.value(),
        world.metrics.packets_duplicated,
        world.metrics.crashes,
        snap,
        acked.len(),
    )
}

#[test]
fn w05_world_split_order_service_fault_matrix_and_deterministic_replay() {
    let faults = vec![
        WorldFault {
            at_ns: 6_000_000,
            kind: WorldFaultKind::NetDelay {
                from: 0,
                to: 1,
                extra_delay_ns: 8_000_000,
            },
        },
        WorldFault {
            at_ns: 7_000_000,
            kind: WorldFaultKind::NetDuplicateBurst {
                from: 1,
                to: 2,
                count: 2,
            },
        },
        WorldFault {
            at_ns: 8_000_000,
            kind: WorldFaultKind::NetReorder {
                from: 1,
                to: 2,
                permille: 500,
            },
        },
        WorldFault {
            at_ns: 9_000_000,
            kind: WorldFaultKind::NetDropBurst {
                from: 2,
                to: 1,
                count: 1,
            },
        },
        WorldFault {
            at_ns: 10_000_000,
            kind: WorldFaultKind::NetFlap {
                from: 0,
                to: 1,
                transitions: 2,
            },
        },
        WorldFault {
            at_ns: 12_000_000,
            kind: WorldFaultKind::WakeupReorder { window_ns: 6_000_000 },
        },
        WorldFault {
            at_ns: 15_000_000,
            kind: WorldFaultKind::NodeCrash { node: 2 },
        },
        WorldFault {
            at_ns: 25_000_000,
            kind: WorldFaultKind::NodeRestart { node: 2 },
        },
    ];

    let r1 = run_split_world(20_260_808, &faults);
    let r2 = run_split_world(20_260_808, &faults);
    assert_eq!(r1, r2, "W05 split order_service must replay bit-identically from seed");
    assert!(r1.1 >= 2, "expected duplicates injected: {}", r1.1);
    assert_eq!(r1.2, 1, "expected worker crash");
    assert_eq!(r1.4, 4, "all 4 requests acknowledged after retries/recovery");

    // Verify durable worker snapshot contains exactly 3 distinct orders with zero double-apply.
    // Because NetReorder/WakeupReorder can deliver req_id=4 (70,999) before req_id=1 (70,500),
    // first-writer-wins yields either 2000 (500+1250+250) or 2499 (999+1250+250), never a merge/overwrite.
    let snap = &r1.3;
    let sep = snap.iter().position(|&b| b == 0xFF).expect("separator");
    let order_bytes = &snap[sep + 1..];
    assert_eq!(order_bytes.len(), 3 * 16, "exactly 3 orders expected");
    let mut total = 0i64;
    for chunk in order_bytes.as_chunks::<16>().0 {
        total += i64::from_be_bytes(chunk[8..16].try_into().expect("cents"));
    }
    assert!(
        total == 2000 || total == 2499,
        "expected first-writer-wins total 2000 or 2499, got {total}"
    );

    // Verify W05WLD01 .slimerun round-trip preserves the fault script.
    let (_min, _fail, slimerun) =
        shrink_world_faults_to_slimerun(20_260_808, 3, &faults, &mut |script| {
            if script.iter().any(|f| matches!(f.kind, WorldFaultKind::NodeCrash { .. })) {
                Some(WorldFailure {
                    seed: 20_260_808,
                    virtual_time_ns: 15_000_000,
                    wall_elapsed_ns: 0,
                    invariant: "probe_crash_present".into(),
                    detail: "test".into(),
                    events_processed: 1,
                    transcript_digest: 0,
                    fault_history: script.to_vec(),
                })
            } else {
                None
            }
        })
        .expect("shrink archive");
    let decoded = decode_world_faults_from_slimerun(&slimerun, 3).expect("decode W05WLD01");
    assert_eq!(decoded.len(), 1);
}

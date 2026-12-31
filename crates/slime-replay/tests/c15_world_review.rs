//! Independent W05 controls for repeated observations and effect ownership.
use slime_replay::sim::world::{
    fnv1a_u32, replicated_store::StoreNodeView, LinkConfig, NetEvent, ServiceContext, SimNetwork,
    SimService, StoreOracle, World, WorldConfig, WorldDigest, WorldError, MAX_IN_FLIGHT_PACKETS,
};
use slime_replay::SeededRng;

#[test]
fn every_unaligned_tail_matches_a_byte_at_a_time_and_zero_padded_little_endian() {
    let bytes: Vec<u8> = (0..100).map(|x| (53u8).wrapping_mul(x)).collect();
    let mut digest = WorldDigest::new();
    let basis = 0xcbf29ce484222325u64;
    let mut transcript = basis;
    let fold = |h: u64, x: u64| (h ^ x).wrapping_mul(1099511628211);
    for len in 0..=97 {
        let buf = &bytes[1..=len];
        let h = buf.iter().fold(basis, |h, b| fold(h, u64::from(*b)));
        assert_eq!(fnv1a_u32(buf), ((h >> 32) ^ h) as u32);
        digest.record_bytes(17, buf);
        transcript = fold(transcript, (17 << 32) ^ len as u64);
        for part in buf.chunks(8) {
            transcript = fold(
                transcript,
                part.iter().rev().fold(0, |w, b| (w << 8) | u64::from(*b)),
            );
        }
        assert_eq!(
            (digest.value(), digest.count()),
            (transcript, len as u64 + 1)
        );
    }
}

#[test]
fn one_bit_fault_is_shared_across_both_packets_and_all_fragment_sizes() {
    let original: Vec<u8> = (0..17).collect();
    let mut expected = None;
    for size in [0, 1, 7, 16, 17, 18] {
        let mut net = SimNetwork::new(
            2,
            LinkConfig {
                duplicate_permille: 1000,
                corrupt_permille: 1000,
                partial_fragment_bytes: size,
                ..Default::default()
            },
        );
        let mut rng = SeededRng::new(283);
        let out = net
            .send(0, 1, 5, original.clone(), 14, &mut rng)
            .expect("send");
        assert_eq!((out.duplicated, out.corrupted, out.dropped), (1, 1, 0));
        let n = if size == 0 {
            1
        } else {
            original.len().div_ceil(size)
        };
        assert_eq!(out.scheduled.len(), 2 * n);
        let mut copies = [Vec::new(), Vec::new()];
        for (i, (at, ev)) in out.scheduled.iter().enumerate() {
            let NetEvent::Packet(p) = ev else {
                panic!("unexpected reset")
            };
            assert_eq!(
                (p.seq, p.from, p.to, p.port, p.sent_at_ns),
                (1, 0, 1, 5, 14)
            );
            assert!(p.corrupted);
            assert_eq!(p.duplicated, i >= n);
            assert_eq!(*at, p.deliver_at_ns);
            assert_eq!(*at, out.scheduled[i / n * n].0 + (i % n) as u64 * 250_000);
            copies[i / n].extend_from_slice(&p.payload);
            net.note_delivered();
        }
        assert_eq!(net.in_flight(), 0);
        assert_eq!(copies[0].len(), original.len());
        assert_eq!(copies[0], copies[1]);
        let bits: u32 = original
            .iter()
            .zip(&copies[0])
            .map(|(x, y)| (x ^ y).count_ones())
            .sum();
        assert_eq!(bits, 1);
        let transcript = (
            copies,
            out.scheduled[0].0,
            out.scheduled[n].0,
            rng.next_u64(),
        );
        assert_eq!(
            expected.get_or_insert_with(|| transcript.clone()),
            &transcript
        );
        if size == 1 {
            let drop = net
                .send(
                    0,
                    1,
                    5,
                    vec![0; MAX_IN_FLIGHT_PACKETS / 2 + 1],
                    15,
                    &mut rng,
                )
                .expect("bounded");
            assert_eq!(
                (drop.dropped, drop.scheduled.len(), net.in_flight()),
                (1, 0, 0)
            );
        }
    }
}

struct Echo;
impl SimService for Echo {
    fn on_start(&mut self, _: &mut ServiceContext<'_>) {}
    fn on_restart(&mut self, _: &mut ServiceContext<'_>) {}
    fn on_timer(&mut self, id: u64, ctx: &mut ServiceContext<'_>) {
        ctx.ack_client(id, vec![]);
    }
    fn on_net_event(&mut self, ev: NetEvent, ctx: &mut ServiceContext<'_>) {
        let NetEvent::Packet(p) = ev else {
            panic!("packet")
        };
        ctx.ack_client(200, p.payload);
    }
    fn on_client_request(&mut self, id: u64, bytes: Vec<u8>, ctx: &mut ServiceContext<'_>) {
        ctx.send(1 - ctx.node_id, 2, bytes);
        ctx.set_timer(5, id + 10);
        ctx.ack_client(id, vec![42]);
    }
    fn snapshot_state(&self) -> Result<Vec<u8>, WorldError> {
        Ok(vec![])
    }
    fn restore_state(&mut self, _: &[u8]) -> Result<(), WorldError> {
        Ok(())
    }
}

fn cluster() -> World<'static> {
    let mut cfg = WorldConfig::new(2, 1);
    cfg.use_only_script = true;
    cfg.default_link.min_latency_ns = 1000;
    cfg.default_link.max_latency_ns = 1000;
    World::new(cfg, vec![Box::new(Echo), Box::new(Echo)]).expect("cluster")
}

#[test]
fn reuse_does_not_leak_between_services_timers_or_acks() {
    let mut world = cluster();
    world.schedule_client_request(50, 0, 7, vec![5; 11]);
    world.schedule_client_request(100, 1, 8, vec![3]);
    let mut events = Vec::new();
    assert!(world
        .run_with_hooks(
            &mut |_| {},
            &mut |node, id, msg, w| events.push((w.virtual_now_ns, node, id, msg.to_vec())),
            &mut |_| None
        )
        .is_none());
    assert_eq!(
        events,
        [
            (50, 0, 7, vec![42]),
            (55, 0, 17, vec![]),
            (100, 1, 8, vec![42]),
            (105, 1, 18, vec![]),
            (1050, 1, 200, vec![5; 11]),
            (1100, 0, 200, vec![3])
        ]
    );
    assert_eq!(
        (
            world.metrics.packets_sent,
            world.metrics.packets_delivered,
            world.network.in_flight()
        ),
        (2, 2, 0)
    );
}

#[test]
fn stale_vote_or_leadership_conflicts_survive_repetition_and_restart() {
    let world = cluster();
    let mut node = StoreNodeView {
        node_id: 0,
        term: 8,
        base_index: 0,
        commit_index: 0,
        last_index: 0,
        recovery_blocked: false,
        needs_snapshot_repair: false,
        just_restarted: false,
        last_vote_cast: None,
        last_elected_leader_term: None,
        applied_log: vec![],
    };
    for bounded in [false, true] {
        let mut oracle = StoreOracle::new(2, bounded);
        for term in [Some(6), Some(6), None, Some(8), Some(8)] {
            node.last_vote_cast = term.map(|t| (t, 0));
            node.last_elected_leader_term = term;
            node.just_restarted = term.is_none();
            assert_eq!(
                oracle.check_world(&world, std::slice::from_mut(&mut node)),
                None
            );
        }
        let mut rival = node.clone();
        rival.node_id = 1;
        rival.last_elected_leader_term = Some(6);
        assert_eq!(
            oracle
                .clone()
                .check_world(&world, &mut [rival])
                .expect("two leaders")
                .0,
            "single_leader_per_term"
        );
        node.last_vote_cast = Some((6, 1));
        assert_eq!(
            oracle
                .check_world(&world, std::slice::from_mut(&mut node))
                .expect("vote changed")
                .0,
            "durable_vote_single_per_term"
        );
    }
}

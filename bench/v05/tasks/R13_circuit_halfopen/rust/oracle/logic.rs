use crate::model::Breaker;
pub fn on_success(b: Breaker, need: i32) -> Breaker { if b.state == 2 && b.probe_ok + 1 < need { Breaker { probe_ok: b.probe_ok + 1, ..b } } else { Breaker { state: 0, failures: 0, probe_ok: 0 } } }

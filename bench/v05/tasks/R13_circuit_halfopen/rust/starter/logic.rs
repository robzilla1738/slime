use crate::model::Breaker;
pub fn on_success(_b: Breaker, _need: i32) -> Breaker { Breaker { state: 0, failures: 0, probe_ok: 0 } }

use crate::model::Filter;
pub fn step(f: Filter, raw: i32) -> i32 { let d = raw - f.prev; if d.abs() <= f.deadband { f.prev } else { f.prev + d.clamp(-f.max_step, f.max_step) } }

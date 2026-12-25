use crate::model::PlanChange;
pub fn due(p: PlanChange) -> i32 { (((p.new_cents - p.old_cents) * p.days_left) / p.cycle_days - p.credit).max(0) }

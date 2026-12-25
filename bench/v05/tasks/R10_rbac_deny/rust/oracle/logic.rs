use crate::model::Policy;
pub fn allowed(p: Policy, need: u32) -> bool { (p.deny_mask & need) == 0 && (p.allow_mask & need) == need }

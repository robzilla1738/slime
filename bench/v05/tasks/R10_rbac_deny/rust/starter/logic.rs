use crate::model::Policy;
pub fn allowed(p: Policy, need: u32) -> bool { (p.allow_mask & need) == need }

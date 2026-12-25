use crate::model::Cluster;
pub fn status(c: Cluster) -> i32 { if c.healthy >= c.total / 2 { 2 } else { 0 } }

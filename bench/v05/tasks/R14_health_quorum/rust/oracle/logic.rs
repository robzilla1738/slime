use crate::model::Cluster;
pub fn status(c: Cluster) -> i32 { if c.healthy * 2 > c.total { 2 } else if c.healthy > 0 { 1 } else { 0 } }

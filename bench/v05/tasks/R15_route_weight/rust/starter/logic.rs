use crate::model::Node;
pub fn select(a: Node, b: Node) -> i32 { if a.weight >= b.weight { a.id } else { b.id } }

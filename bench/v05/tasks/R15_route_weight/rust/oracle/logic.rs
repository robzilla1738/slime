use crate::model::Node;
pub fn select(a: Node, b: Node) -> i32 { let wa = if a.drained { -1 } else { a.weight.min(100) }; let wb = if b.drained { -1 } else { b.weight.min(100) }; if wa < 0 && wb < 0 { -1 } else if wa >= wb { a.id } else { b.id } }

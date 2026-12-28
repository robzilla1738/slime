// Native C ABI reference for the two functions exported by dispatch_score.
#![no_std]

#[repr(C)]
pub struct Point {
    id: u32,
    x: u32,
    y: u32,
    capacity: u32,
    closed: u32,
}

#[repr(C)]
pub struct Query {
    x: u32,
    y: u32,
    radius_squared: u32,
}

#[repr(C)]
pub struct Rank {
    distance: u32,
    id: u32,
}

#[unsafe(no_mangle)]
pub extern "C" fn score(p: Point, query: Query) -> Rank {
    let invalid = Rank {
        distance: u32::MAX,
        id: 0,
    };
    if p.capacity == 0 || p.closed != 0 || (p.x | p.y | query.x | query.y) > 32767 {
        return invalid;
    }
    let dx = p.x.abs_diff(query.x);
    let dy = p.y.abs_diff(query.y);
    let distance = dx * dx + dy * dy;
    if distance > query.radius_squared {
        return invalid;
    }
    Rank { distance, id: p.id }
}

#[unsafe(no_mangle)]
pub extern "C" fn best(a: Rank, b: Rank) -> Rank {
    if (a.distance, a.id) <= (b.distance, b.id) {
        a
    } else {
        b
    }
}

#![forbid(unsafe_code)]

use dispatch_score::{score, Point, Query};

fn main() {
    let query = Query {
        x: 10,
        y: 10,
        radiusSquared: 1,
    };
    let rank = |id, x, capacity, closed| {
        score(
            Point {
                id,
                x,
                y: 10,
                capacity,
                closed,
            },
            query,
        )
    };
    let a = rank(11, 11, 1, 0);
    let b = rank(7, 9, 1, 0);
    let full = rank(3, 10, 0, 0);
    let closed = rank(5, 10, 1, 1);
    let winner = dispatch_score::best(
        dispatch_score::best(a, full),
        dispatch_score::best(b, closed),
    );
    println!(
        "{} {} {} {} {}",
        order_policy::decide_code_ffi(71, 1275, true, 1250),
        order_policy::decide_code_ffi(72, 900, true, 900),
        order_policy::decide_code_ffi(73, -50, false, 0),
        winner.id,
        winner.distance
    );
}

fn source(memo: &mut i32, found: bool) -> Option<usize> {
    *memo = *memo * 10 + 1;
    if found {
        Some(3)
    } else {
        None
    }
}

fn fallback(memo: &mut i32) -> usize {
    *memo = *memo * 10 + 2;
    5
}

fn larger(n: usize) -> usize {
    n + 1
}

fn choose(found: bool) -> usize {
    let mut memo = 0i32;
    let count = source(&mut memo, found).map_or(fallback(&mut memo), |n| {
        memo = memo * 10 + 3;
        n + 1
    });
    count + memo as usize
}

fn pair(input: Option<(usize, usize)>) -> usize {
    input.map_or(0, |(start, _)| start)
}

fn named(input: Option<usize>) -> usize {
    input.map_or(2, larger)
}

pub fn answer() -> usize {
    choose(true) + choose(false) + pair(Some((4, 9))) + pair(None) + named(Some(1)) + named(None)
}

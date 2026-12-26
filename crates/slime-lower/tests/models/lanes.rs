pub const SOURCE: &str = include_str!("../../../../bench/v06/conformance/lanes.slime");
pub const COUNT: usize = 67;

pub fn input(i: usize) -> [f32; 4] {
    [i as f32, 1.0, 2.0, -(i as f32)]
}

pub fn expected(name: &str, p: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|i| {
        let x = p[i];
        match name {
            "repeat_cell" => 0.75,
            "mirror" => 0.25 - x,
            "ratio" => 1.0 / (4.0 * x.abs() + 1.0),
            "blend" => 0.75 * x.clamp(-2.0, 2.0) + 0.25 * p[3 - i].clamp(-2.0, 2.0),
            "bands" => [0.0, 0.15625, 1.5, 1.84375][(x as i32).rem_euclid(4) as usize],
            _ => panic!("missing model for {name}"),
        }
    })
}

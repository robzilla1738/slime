// Matched Rust comparator for bench/l03/scene_graph.slime (zero unsafe).

#[derive(Clone, Copy)]
struct SceneNode {
    parent: i32,
    lx: f32,
    ly: f32,
    lz: f32,
    wx: f32,
    wy: f32,
    wz: f32,
    scale: f32,
}

fn main() {
    let count = 4096usize;
    let mut nodes = Vec::with_capacity(count);
    nodes.push(SceneNode { parent: -1, lx: 1.0, ly: 2.0, lz: 3.0, wx: 0.0, wy: 0.0, wz: 0.0, scale: 1.0 });
    for i in 1..count {
        nodes.push(SceneNode {
            parent: ((i - 1) / 2) as i32,
            lx: (i % 7) as f32 * 0.25,
            ly: (i % 5) as f32 * 0.5,
            lz: (i % 3) as f32 * 0.125,
            wx: 0.0, wy: 0.0, wz: 0.0, scale: 1.0,
        });
    }
    for frame in 0..200i32 {
        nodes[0].lx = frame as f32 * 0.01;
        for idx in 0..count {
            let p = nodes[idx].parent;
            if p < 0 {
                nodes[idx].wx = nodes[idx].lx;
                nodes[idx].wy = nodes[idx].ly;
                nodes[idx].wz = nodes[idx].lz;
            } else {
                let pu = p as usize;
                nodes[idx].wx = nodes[pu].wx + nodes[idx].lx * nodes[idx].scale;
                nodes[idx].wy = nodes[pu].wy + nodes[idx].ly * nodes[idx].scale;
                nodes[idx].wz = nodes[pu].wz + nodes[idx].lz * nodes[idx].scale;
            }
        }
    }
    let last = nodes[count - 1];
    println!("{}", (last.wx * 100.0) as i32);
    println!("{}", (last.wy * 100.0) as i32);
    println!("{}", (last.wz * 100.0) as i32);
}

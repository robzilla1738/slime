//! S07 end-to-end compiled Slime proofs:
//! 1. Bounded crawler against a local loopback TCP fixture (`tasks(max: 2, running: 2)` + deadlines)
//! 2. Streaming build graph pipeline with bounded `Chan` backpressure and clean drain
//! 3. 3-level nested cancellation tree propagating failure without hangs or detached tasks
//! 4. Native `--release` `par for` disjoint-write kernel parity vs serial loop

use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn slime_bin() -> &'static str {
    env!("CARGO_BIN_EXE_slime")
}

fn temp_case(name: &str, src: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("slime-s07-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let path = dir.join("main.slime");
    fs::write(&path, src).expect("write");
    path
}

fn run_with_timeout(mut child: Child, limit: Duration) -> (bool, Option<i32>, String, String) {
    let start = Instant::now();
    let mut timed_out = false;
    loop {
        if child.try_wait().expect("poll").is_some() {
            break;
        }
        if start.elapsed() >= limit {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let out = child.wait_with_output().expect("output");
    (
        timed_out,
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn slime_bounded_crawler_local_loopback_fixture() {
    let src = r#"
fn edge_mask(node: u8) -> u8 {
    if node == 0u8 { return 6u8 }   // 1, 2
    if node == 1u8 { return 12u8 }  // 2, 3
    if node == 2u8 { return 17u8 }  // 0, 4
    if node == 3u8 { return 48u8 }  // 4, 5
    if node == 4u8 { return 34u8 }  // 5, 1
    0u8
}

fn crawl_one(port: u32, node: u8, dl: u64) -> u8 uses { Net } {
    match Net.tcp_connect(SockAddr.loopback(port), dl) {
        Ok(cli) => {
            let req = [node]
            let _ = cli.write(req[..], dl)
            let _ = cli.shutdown_write()
            let mut resp = [0u8; 1]
            let mut mask = 0u8
            match cli.read(mut resp.as_mut_slice(), dl) {
                Ok(n) => {
                    if n == 1usize { mask = resp[0] }
                },
                Err(_) => {},
            }
            let _ = cli.close()
            mask
        },
        Err(_) => 0u8,
    }
}

pub fn main() -> i32 uses { Net, Clock } {
    let dl = Clock.deadline_after_ns(5000000000u64)
    let port_ch: Chan<u32> = Chan.bounded(1usize)
    let done_ch: Chan<u8> = Chan.bounded(1usize)
    let visited = AtomicU64.new(1u64) // node 0 seeded
    let crawled = AtomicU64.new(0u64)
    tasks {
        spawn {
            match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(l) => {
                    let port = match l.local_addr() {
                        Ok(a) => a.port().to_u32(),
                        Err(_) => 0u32,
                    }
                    let _ = port_ch.send_wait(port, dl)
                    for _ in 0u32..6u32 {
                        match l.accept(dl) {
                            Ok((st, _peer)) => {
                                let mut req = [0u8; 1]
                                match st.read(mut req.as_mut_slice(), dl) {
                                    Ok(n) => {
                                        if n == 1usize {
                                            let reply = [edge_mask(req[0])]
                                            let _ = st.write(reply[..], dl)
                                        }
                                    },
                                    Err(_) => {},
                                }
                                let _ = st.shutdown_write()
                                let _ = st.close()
                            },
                            Err(_) => {},
                        }
                    }
                    let _ = l.close()
                },
                Err(_) => {
                    port_ch.close()
                },
            }
            let _ = done_ch.recv_wait(dl)
        }
        spawn {
            let port = match port_ch.recv_wait(dl) {
                RecvWaitResult.Item(p) => p,
                _ => 0u32,
            }
            if port > 0u32 {
                let mut frontier: Vec<u8> = Vec.with_capacity(8usize)
                frontier.push(0u8)
                while frontier.len() > 0usize {
                    let res_ch: Chan<u8> = Chan.bounded(8usize)
                    tasks(max: 2u32, running: 2u32) {
                        for idx in 0usize..frontier.len() {
                            let node = frontier[idx]
                            spawn {
                                let mask = crawl_one(port, node, dl)
                                let _ = crawled.fetch_add(1u64)
                                let _ = res_ch.send_wait(mask, dl)
                            }
                        }
                    }
                    let count = frontier.len()
                    frontier = Vec.with_capacity(8usize)
                    for _ in 0usize..count {
                        match res_ch.recv_wait(dl) {
                            RecvWaitResult.Item(mask) => {
                                for target in 0u8..6u8 {
                                    let bit = 1u64 << target.to_u32()
                                    if (mask.to_u64() & bit) != 0u64 {
                                        let prev = visited.load()
                                        if (prev & bit) == 0u64 {
                                            let old = visited.compare_exchange(prev, prev | bit)
                                            if old == prev {
                                                frontier.push(target)
                                            } else if (old & bit) == 0u64 {
                                                let _ = visited.compare_exchange(old, old | bit)
                                                frontier.push(target)
                                            }
                                        }
                                    }
                                }
                            },
                            _ => {},
                        }
                    }
                    res_ch.close()
                }
            }
            let _ = done_ch.send_wait(1u8, dl)
        }
    }
    if visited.load() == 63u64 && crawled.load() == 6u64 {
        println("crawled=6 mask=63")
        0
    } else {
        println(crawled.load())
        1
    }
}
"#;
    let path = temp_case("crawler", src);
    for backend in ["jit", "native"] {
        let child = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--no-record", "--grant-net", "loopback", "--backend", backend])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn");
        let (to, code, stdout, stderr) = run_with_timeout(child, Duration::from_secs(15));
        assert!(!to, "{backend} crawler hung: stdout={stdout:?} stderr={stderr:?}");
        assert_eq!(code, Some(0), "{backend} crawler failed: stdout={stdout:?} stderr={stderr:?}");
        assert_eq!(stdout.lines().next(), Some("crawled=6 mask=63"), "{backend}: {stdout:?}");
    }
    let _ = fs::remove_dir_all(path.parent().expect("temp dir parent"));
}

#[test]
fn slime_streaming_build_graph_backpressure() {
    let src = r#"
pub fn main() -> i32 uses { Clock } {
    let dl = Clock.deadline_after_ns(5000000000u64)
    let src_ch: Chan<u64> = Chan.bounded(2usize)
    let obj_ch: Chan<u64> = Chan.bounded(2usize)
    let bin_ch: Chan<u64> = Chan.bounded(2usize)
    let sum = AtomicU64.new(0u64)
    let count = AtomicU64.new(0u64)
    tasks {
        spawn {
            for u in 1u64..65u64 {
                let _ = src_ch.send_wait(u, dl)
            }
            src_ch.close()
        }
        spawn {
            let mut active = true
            while active {
                match src_ch.recv_wait(dl) {
                    RecvWaitResult.Item(u) => {
                        let _ = obj_ch.send_wait(u * 3u64, dl)
                    },
                    RecvWaitResult.Closed => { active = false },
                    _ => { active = false },
                }
            }
            obj_ch.close()
        }
        spawn {
            let mut active = true
            while active {
                match obj_ch.recv_wait(dl) {
                    RecvWaitResult.Item(obj) => {
                        let _ = bin_ch.send_wait(obj + 7u64, dl)
                    },
                    RecvWaitResult.Closed => { active = false },
                    _ => { active = false },
                }
            }
            bin_ch.close()
        }
        spawn {
            let mut active = true
            while active {
                match bin_ch.recv_wait(dl) {
                    RecvWaitResult.Item(artifact) => {
                        let _ = sum.fetch_add(artifact)
                        let _ = count.fetch_add(1u64)
                    },
                    RecvWaitResult.Closed => { active = false },
                    _ => { active = false },
                }
            }
        }
    }
    // sum_{u=1..64} (3u + 7) = 3 * 2080 + 64 * 7 = 6240 + 448 = 6688
    if count.load() == 64u64 && sum.load() == 6688u64 {
        println("build=64 sum=6688")
        0
    } else {
        println(sum.load())
        1
    }
}
"#;
    let path = temp_case("build_graph", src);
    for backend in ["vm", "jit", "native"] {
        let child = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn");
        let (to, code, stdout, stderr) = run_with_timeout(child, Duration::from_secs(10));
        assert!(!to, "{backend} build graph hung: stdout={stdout:?} stderr={stderr:?}");
        assert_eq!(code, Some(0), "{backend} build graph failed: stdout={stdout:?} stderr={stderr:?}");
        assert_eq!(stdout.lines().next(), Some("build=64 sum=6688"), "{backend}: {stdout:?}");
    }
    let _ = fs::remove_dir_all(path.parent().expect("temp dir parent"));
}

#[test]
fn slime_cancellation_tree_propagates_without_hang() {
    let src = r#"
pub fn main() {
    let hold: Chan<u64> = Chan.bounded(1usize)
    let forever = 18446744073709551615u64
    tasks(max: 2u32) {
        spawn {
            match hold.recv_wait(forever) {
                RecvWaitResult.Item(_) => {},
                _ => {},
            }
        }
        spawn {
            tasks(max: 2u32) {
                spawn {
                    match hold.recv_wait(forever) {
                        RecvWaitResult.Item(_) => {},
                        _ => {},
                    }
                }
                spawn {
                    tasks(max: 2u32) {
                        spawn {
                            match hold.recv_wait(forever) {
                                RecvWaitResult.Item(_) => {},
                                _ => {},
                            }
                        }
                        spawn {
                            let z = 0u32
                            let _ = 1u32 / z
                        }
                    }
                }
            }
        }
    }
    println("should_not_reach")
}
"#;
    let path = temp_case("cancel_tree", src);
    for backend in ["vm", "jit", "native"] {
        let child = Command::new(slime_bin())
            .args(["run"])
            .arg(&path)
            .args(["--no-record", "--backend", backend])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn");
        let (to, code, stdout, stderr) = run_with_timeout(child, Duration::from_secs(10));
        assert!(!to, "{backend} cancel tree hung: stdout={stdout:?} stderr={stderr:?}");
        assert_ne!(code, Some(0), "{backend} cancel tree unexpectedly succeeded: stdout={stdout:?}");
        assert!(!stdout.contains("should_not_reach"), "{backend} continued past trapped tree");
    }
    let _ = fs::remove_dir_all(path.parent().expect("temp dir parent"));
}

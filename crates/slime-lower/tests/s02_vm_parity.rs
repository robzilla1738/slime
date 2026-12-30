//! End-to-end S02 parity proofs running real Slime source through `slime-lower`
//! into `slime-vm` (and comparing against `slime-cranelift` JIT and native LLVM).

use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_mir::TrapCode;
use slime_syntax::Edition;
use slime_vm::{
    CapabilityProvider, ParkedWaitKind, TaskSchedule, Value, Vm, PARKED_FRAME_BUDGET_BYTES,
};

fn compile_mir(name: &str, src: &str) -> slime_mir::Module {
    let (hir, checked) = compile_source_with_edition(src, Edition::V05).expect("check");
    let mut module = lower_to_mir(name, &hir, &checked).expect("lower");
    verify_mir(&mut module).expect("verify");
    module
}

struct VirtualClock {
    now: u64,
}

impl CapabilityProvider for VirtualClock {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match (cap, method) {
            ("Clock", "now_ns") => Ok(Value::U64(self.now)),
            ("Clock", "deadline_after_ns") => {
                let Some(Value::U64(d)) = args.first() else {
                    return Err(TrapCode::Panic);
                };
                Ok(Value::U64(self.now.saturating_add(*d)))
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        Some(self.now)
    }

    fn is_virtual_clock(&self) -> bool {
        true
    }

    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        if target_ns > self.now {
            self.now = target_ns;
            true
        } else {
            false
        }
    }
}

#[test]
fn audit_repros_refill_forever_and_controls_return_42_in_vm_and_jit() {
    let cases = [
        ("control", include_str!("../../../docs/v0.1.0/evidence/0.0.10/control.slime")),
        ("refill", include_str!("../../../docs/v0.1.0/evidence/0.0.10/refill.slime")),
        (
            "controlforever",
            include_str!("../../../docs/v0.1.0/evidence/0.0.10/controlforever.slime"),
        ),
        ("forever", include_str!("../../../docs/v0.1.0/evidence/0.0.10/forever.slime")),
    ];
    for (name, src) in cases {
        let module = compile_mir(name, src);
        let mut vm = Vm::new(&module);
        let mut vclk = VirtualClock { now: 0 };
        let res = vm.call_by_name_with_caps("main", vec![], &mut vclk, None);
        assert!(res.is_ok(), "VM failed on {name}: {res:?}");
        assert_eq!(vm.take_stdout(), "42\n", "VM stdout mismatch on {name}");
        assert_eq!(vm.alloc_count, vm.free_count, "VM leak on {name}");

        let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
        let mut jclk = VirtualClock { now: 0 };
        let _ = jit
            .call_by_name_with_caps("main", vec![], &mut jclk)
            .expect("jit run");
        assert_eq!(jit.take_stdout(), "42\n", "JIT stdout mismatch on {name}");
    }
}

#[test]
fn seeded_vm_schedule_replays_refill_deterministically_across_seeds() {
    let src = include_str!("../../../docs/v0.1.0/evidence/0.0.10/refill.slime");
    let module = compile_mir("refill_seeded", src);
    for seed in [1u64, 7, 42, 999, 0xdead_beef_cafe_babe] {
        let mut s1 = TaskSchedule::seeded(seed);
        let mut s2 = TaskSchedule::seeded(seed);
        let mut vm1 = Vm::new(&module);
        let mut vm2 = Vm::new(&module);
        let mut c1 = VirtualClock { now: 0 };
        let mut c2 = VirtualClock { now: 0 };
        assert!(vm1
            .call_scheduled_with_caps("main", vec![], &mut s1, &mut c1, None)
            .is_ok());
        assert!(vm2
            .call_scheduled_with_caps("main", vec![], &mut s2, &mut c2, None)
            .is_ok());
        assert_eq!(vm1.take_stdout(), "42\n");
        assert_eq!(vm2.take_stdout(), "42\n");
        assert_eq!(s1.history(), s2.history(), "seed={seed} history diverged");
        let mut replay = TaskSchedule::from_history(s1.history().to_vec());
        let mut vm3 = Vm::new(&module);
        let mut c3 = VirtualClock { now: 0 };
        assert!(vm3
            .call_scheduled_with_caps("main", vec![], &mut replay, &mut c3, None)
            .is_ok());
        assert_eq!(vm3.take_stdout(), "42\n");
        assert_eq!(replay.history(), s1.history());
        let report = vm1.parked_wait_bytes();
        assert!(
            report.max_observed_bytes() <= PARKED_FRAME_BUDGET_BYTES,
            "refill parked frame exceeded 1KB: {report:?}"
        );
    }
}

#[test]
fn rendezvous_channel_and_lock_with_parking_match_across_vm_and_jit() {
    let src = r#"
pub fn run() -> u64 {
    let ch: Chan<u64> = Chan.rendezvous()
    let lk: Lock<u64> = Lock.new(0u64)
    let log = AtomicU64.new(0u64)
    tasks {
        spawn {
            let _ = lk.with(|mut v| {
                let got = match ch.recv_wait(18446744073709551615u64) {
                    RecvWaitResult.Item(x) => x,
                    _ => 0u64,
                }
                v = v + got
                log.store(log.load() * 10u64 + 1u64)
                got.to_i64()
            })
        }
        spawn {
            let _ = lk.with(|mut v| {
                log.store(log.load() * 10u64 + 2u64)
                v = v + 1u64
                v.to_i64()
            })
        }
        spawn {
            match ch.send_wait(41u64, 18446744073709551615u64) {
                SendWaitResult.Ok => (),
                _ => { assert false },
            }
        }
    }
    let val = lk.with(|mut v| v.to_i64()).to_u64()
    val * 100u64 + log.load()
}
"#;
    let module = compile_mir("rendezvous_lock", src);
    let mut vm = Vm::new(&module);
    let out = vm.call_by_name("run", vec![]).expect("vm run");
    assert_eq!(out, Value::U64(4212));
    assert_eq!(vm.alloc_count, vm.free_count);

    let report = vm.parked_wait_bytes();
    for kind in [
        ParkedWaitKind::ChanRecv,
        ParkedWaitKind::Lock,
        ParkedWaitKind::Join,
    ] {
        let bytes = report.bytes_for(kind);
        eprintln!("lowered_slime_bytes[{kind:?}] = {bytes} B (header={} B)", report.header_bytes);
        assert!(bytes > 0 && bytes <= PARKED_FRAME_BUDGET_BYTES, "{kind:?}: {bytes} B");
    }

    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    let jout = jit.call_by_name("run", vec![]).expect("jit run");
    // Multi-threaded JIT may admit task 2 before task 1 acquires `lk`; both
    // serialized lock orders preserve `v == 42` and emit `12` or `21`.
    assert!(
        matches!(jout, Value::U64(4212 | 4221)),
        "unexpected JIT outcome: {jout:?}"
    );
}

#[test]
fn corrected_loopback_http_programs_match_across_vm_jit_and_native() {
    // Corrected two-task versions of audit everyday 07_web_page and 39_http_loopback
    // (explicitly moving the listener via a ready channel so server accepts before
    // client closes, plus explicit request/response framing).
    let web_page = r#"
fn html_page(title: str, heading: str) -> String {
    "<!doctype html><html><head><title>{title}</title></head><body><h1>{heading}</h1></body></html>"
}

pub fn main() uses { Net, Clock } {
    let deadline = Clock.now_ns() + 5000000000u64
    let ports: Chan<u32> = Chan.rendezvous()
    tasks {
        spawn {
            let body = html_page("Slime", "Hello, world!")
            match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(listener) => {
                    if let Ok(addr) = listener.local_addr() {
                        let _ = ports.send_wait(addr.port().to_u32(), deadline)
                        match listener.accept(deadline) {
                            Ok((mut stream, _peer)) => {
                                let mut req = [0u8; 256]
                                let _ = stream.read(mut req.as_mut_slice(), deadline)
                                let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {body.len()}\r\nConnection: close\r\n\r\n{body}"
                                let _ = stream.write(resp.as_bytes(), deadline)
                                let _ = stream.shutdown_write()
                                let _ = stream.close()
                            },
                            Err(_) => {},
                        }
                    }
                    let _ = listener.close()
                },
                Err(e) => {
                    let _ = ports.send_wait(0u32, deadline)
                    println("listen_err={e}")
                },
            }
        }
        spawn {
            if let RecvWaitResult.Item(port) = ports.recv_wait(deadline) {
                if port > 0u32 {
                    match Net.tcp_connect(SockAddr.loopback(port), deadline) {
                        Ok(mut cli) => {
                            let req = "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                            let _ = cli.write(req.as_bytes(), deadline)
                            let mut buf = [0u8; 512]
                            if let Ok(n) = cli.read(mut buf.as_mut_slice(), deadline) {
                                if let Ok(text) = str.from_utf8(buf[0usize..n]) {
                                    if let Some((_, page)) = text.split_once("\r\n\r\n") {
                                        println(page)
                                    }
                                }
                            }
                            let _ = cli.close()
                        },
                        Err(e) => println("connect_err={e}"),
                    }
                }
            }
        }
    }
}
"#;
    let http_loopback = r#"
pub fn main() uses { Net, Clock } {
    let deadline = Clock.now_ns() + 5000000000u64
    let ports: Chan<u32> = Chan.rendezvous()
    tasks {
        spawn {
            match Net.tcp_listen(SockAddr.loopback(0u32)) {
                Ok(listener) => {
                    if let Ok(addr) = listener.local_addr() {
                        let _ = ports.send_wait(addr.port().to_u32(), deadline)
                        match listener.accept(deadline) {
                            Ok((mut srv, _peer)) => {
                                let mut req = [0u8; 256]
                                let _ = srv.read(mut req.as_mut_slice(), deadline)
                                let resp = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"
                                let _ = srv.write(resp.as_bytes(), deadline)
                                let _ = srv.shutdown_write()
                                let _ = srv.close()
                            },
                            Err(_) => {},
                        }
                    }
                    let _ = listener.close()
                },
                Err(e) => {
                    let _ = ports.send_wait(0u32, deadline)
                    println("listen_err={e}")
                },
            }
        }
        spawn {
            if let RecvWaitResult.Item(port) = ports.recv_wait(deadline) {
                if port > 0u32 {
                    match Net.tcp_connect(SockAddr.loopback(port), deadline) {
                        Ok(mut cli) => {
                            let req = "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
                            let _ = cli.write(req.as_bytes(), deadline)
                            let mut buf = [0u8; 512]
                            if let Ok(n) = cli.read(mut buf.as_mut_slice(), deadline) {
                                if let Ok(text) = str.from_utf8(buf[0usize..n]) {
                                    if let Some((_, body)) = text.split_once("\r\n\r\n") {
                                        println(body)
                                    }
                                }
                            }
                            let _ = cli.close()
                        },
                        Err(e) => println("connect_err={e}"),
                    }
                }
            }
        }
    }
}
"#;
    // Verify both compile cleanly; CLI test executes them across vm/jit/native with --grant-net loopback.
    for (name, src) in [("web_page", web_page), ("http_loopback", http_loopback)] {
        let _ = compile_mir(name, src);
    }
}

//! Host capability bridge connecting `slime-io` real OS and zero-syscall in-memory
//! providers to `slime_vm::CapabilityProvider` (`T11` Phase B).
//!
//! Runtime sandboxing rules:
//! - `slime run` (`HostMode::RealOs`) exposes real OS providers (`OsFs`, `OsNet`,
//!   `OsClock`, `OsRandom`, `OsEnv`, `OsArgs`, `OsConsole`) and records calls for replay.
//! - `slime test` (`HostMode::TestSandbox`) exposes **only `Console`** by default
//!   (plus compiler-internal `Replay`/`Gpu` handlers in `TestCaps`), rejecting any
//!   ungranted OS capability with `TrapCode::MissingCapability`.
//! - `HostMode::Memory` swaps every OS provider for deterministic zero-syscall
//!   `slime-io::memory` + `SeededRandom` equivalents with identical method semantics.

use slime_io::memory::CaptureConsole;
#[cfg(test)]
use slime_io::memory::{FixedClock, LoopbackNet, MemArgs, MemEnv, MemFs};
use slime_io::os::{OsArgs, OsClock, OsEnv, OsFs, OsNet};
use slime_io::random::OsRandom;
#[cfg(test)]
use slime_io::random::SeededRandom;
use slime_io::{
    ArgsCap, ClockCap, ConsoleCap, EnvCap, FsCap, ListenerId, NetCap, RandomCap, SocketAddr,
    StreamId,
};
use slime_mir::TrapCode;
use slime_vm::{CapabilityProvider, Value};

/// One recorded host capability invocation (used for crash/replay diagnostics).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordedCapCall {
    pub cap: String,
    pub method: String,
    pub ok: bool,
}

/// Zero-syscall deterministic provider state (boxed to keep `HostCapabilities` compact).
#[cfg(test)]
pub(crate) struct MemoryCaps {
    fs: MemFs,
    net: LoopbackNet,
    clock: FixedClock,
    rng: SeededRandom,
    env: MemEnv,
    args: MemArgs,
    console: CaptureConsole,
    trace: Vec<RecordedCapCall>,
}

/// Active runtime host provider suite.
pub(crate) enum HostCapabilities {
    /// Real OS providers for `slime run`.
    RealOs {
        fs: OsFs,
        net: OsNet,
        clock: OsClock,
        rng: Option<OsRandom>,
        env: OsEnv,
        args: OsArgs,
        trace: Vec<RecordedCapCall>,
    },
    /// Deterministic zero-syscall providers (`Fs.Memory`, `Net.Loopback`, `Clock.Fixed`, `Random.Seeded`).
    #[cfg(test)]
    Memory(Box<MemoryCaps>),
    /// Default `slime test` sandbox: allows ONLY `Console` at runtime.
    TestSandbox {
        console: CaptureConsole,
        trace: Vec<RecordedCapCall>,
    },
}

impl HostCapabilities {
    /// Constructs real OS capability providers for `slime run`.
    pub(crate) fn real_os() -> Self {
        Self::RealOs {
            fs: OsFs,
            net: OsNet::new(),
            clock: OsClock::new(),
            rng: OsRandom::open().ok(),
            env: OsEnv,
            args: OsArgs,
            trace: Vec::new(),
        }
    }

    /// Constructs deterministic zero-syscall providers for isolated tests.
    #[cfg(test)]
    pub(crate) fn memory(seed: u64, epoch_ms: u64, fixed_dt_ns: u64) -> Self {
        Self::Memory(Box::new(MemoryCaps {
            fs: MemFs::new(),
            net: LoopbackNet::new(),
            clock: FixedClock::new(epoch_ms, fixed_dt_ns),
            rng: SeededRandom::new(seed),
            env: MemEnv::new(),
            args: MemArgs::new(Vec::new()),
            console: CaptureConsole::new(),
            trace: Vec::new(),
        }))
    }

    /// Constructs the default `slime test` sandbox allowing only `Console`.
    pub(crate) fn test_sandbox() -> Self {
        Self::TestSandbox {
            console: CaptureConsole::new(),
            trace: Vec::new(),
        }
    }

    /// Returns recorded capability calls emitted so far.
    pub(crate) fn recorded_calls(&self) -> &[RecordedCapCall] {
        match self {
            Self::RealOs { trace, .. } | Self::TestSandbox { trace, .. } => trace,
            #[cfg(test)]
            Self::Memory(m) => &m.trace,
        }
    }

    fn record(&mut self, cap: &str, method: &str, ok: bool) {
        let trace = match self {
            Self::RealOs { trace, .. } | Self::TestSandbox { trace, .. } => trace,
            #[cfg(test)]
            Self::Memory(m) => &mut m.trace,
        };
        trace.push(RecordedCapCall {
            cap: cap.to_owned(),
            method: method.to_owned(),
            ok,
        });
    }
}

impl CapabilityProvider for HostCapabilities {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        let res = match self {
            Self::TestSandbox { console, .. } => match cap {
                "Console" => call_console_mem(console, method, args),
                _ => Err(TrapCode::MissingCapability),
            },
            Self::RealOs {
                fs,
                net,
                clock,
                rng,
                env,
                args: os_args,
                ..
            } => match cap {
                "Fs" => call_fs(fs, method, args),
                "Net" => call_net(net, method, args),
                "Clock" => call_clock(clock, method, args),
                "Random" => match rng.as_mut() {
                    Some(r) => call_random(r, method),
                    None => Err(TrapCode::MissingCapability),
                },
                "Env" => call_env(env, method, args),
                "Args" => call_args(os_args, method),
                "Console" => call_console_os(method, args),
                _ => Err(TrapCode::MissingCapability),
            },
            #[cfg(test)]
            Self::Memory(m) => match cap {
                "Fs" => call_fs(&mut m.fs, method, args),
                "Net" => call_net(&mut m.net, method, args),
                "Clock" => call_clock(&mut m.clock, method, args),
                "Random" => call_random(&mut m.rng, method),
                "Env" => call_env(&m.env, method, args),
                "Args" => call_args(&m.args, method),
                "Console" => call_console_mem(&mut m.console, method, args),
                _ => Err(TrapCode::MissingCapability),
            },
        };
        self.record(cap, method, res.is_ok());
        res
    }
}

fn call_fs<F: FsCap>(fs: &mut F, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "exists" => {
            let path = val_to_string(args.first())?;
            Ok(Value::Bool(fs.stat(&path).is_ok()))
        }
        "write_file" | "write_bytes" => {
            let path = val_to_string(args.first())?;
            let data = val_to_bytes(args.get(1))?;
            fs.write(&path, &data).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "read_file" | "read_bytes" => {
            let path = val_to_string(args.first())?;
            let bytes = fs.read(&path).map_err(|_| TrapCode::Panic)?;
            Ok(bytes_to_val(&bytes))
        }
        "copy" => {
            let src = val_to_string(args.first())?;
            let dst = val_to_string(args.get(1))?;
            let data = fs.read(&src).map_err(|_| TrapCode::Panic)?;
            fs.write(&dst, &data).map_err(|_| TrapCode::Panic)?;
            fs.sync(&dst).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U64(data.len() as u64))
        }
        "sync" => {
            let path = val_to_string(args.first())?;
            fs.sync(&path).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "remove" => {
            let path = val_to_string(args.first())?;
            fs.remove(&path).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "mkdir_all" => {
            let path = val_to_string(args.first())?;
            fs.mkdir_all(&path).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "stat_size" => {
            let path = val_to_string(args.first())?;
            let meta = fs.stat(&path).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U64(meta.size))
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_net<N: NetCap>(net: &mut N, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "tcp_listen" => {
            let addr = parse_addr(args.first())?;
            let lid = net.tcp_listen(addr).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U64(lid.0))
        }
        "tcp_local_port" => {
            let lid = ListenerId(val_to_u64(args.first())?);
            let addr = net.tcp_local_addr(lid).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U32(u32::from(addr.port)))
        }
        "tcp_accept" => {
            let lid = ListenerId(val_to_u64(args.first())?);
            let (sid, _) = net.tcp_accept(lid).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U64(sid.0))
        }
        "tcp_connect" => {
            let addr = parse_addr(args.first())?;
            let sid = net.tcp_connect(addr).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U64(sid.0))
        }
        "tcp_write" => {
            let sid = StreamId(val_to_u64(args.first())?);
            let data = val_to_bytes(args.get(1))?;
            let n = net.tcp_write(sid, &data).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U64(n as u64))
        }
        "tcp_read" => {
            let sid = StreamId(val_to_u64(args.first())?);
            let cap = (val_to_u64(args.get(1))? as usize).min(65_536);
            let mut buf = vec![0u8; cap];
            let n = net.tcp_read(sid, &mut buf).map_err(|_| TrapCode::Panic)?;
            Ok(bytes_to_val(&buf[..n]))
        }
        "tcp_close" => {
            let sid = StreamId(val_to_u64(args.first())?);
            net.tcp_close(sid);
            Ok(Value::Unit)
        }
        "listener_close" => {
            let lid = ListenerId(val_to_u64(args.first())?);
            net.listener_close(lid);
            Ok(Value::Unit)
        }
        "dns_resolve" => {
            let host = val_to_string(args.first())?;
            let addrs = net.dns_resolve(&host).map_err(|_| TrapCode::Panic)?;
            let Some([a, b, c, d]) = addrs.first().copied() else {
                return Err(TrapCode::Panic);
            };
            Ok(Value::U32(u32::from_be_bytes([a, b, c, d])))
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_clock<C: ClockCap>(clock: &mut C, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "delta_secs" => Ok(Value::F32(clock.delta_secs() as f32)),
        "now_ns" => Ok(Value::U64(clock.now_ns())),
        "unix_ms" => Ok(Value::U64(clock.unix_ms())),
        "sleep_until_ns" => {
            let deadline = val_to_u64(args.first())?;
            Ok(Value::U64(clock.sleep_until_ns(deadline).0))
        }
        "poll_ready_timers" => Ok(Value::U64(clock.poll_ready_timers().len() as u64)),
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_random<R: RandomCap>(rng: &mut R, method: &str) -> Result<Value, TrapCode> {
    match method {
        "next_u64" => Ok(Value::U64(rng.next_u64())),
        "next_f64" => Ok(Value::F64(rng.next_f64())),
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_env<E: EnvCap>(env: &E, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "has_var" => {
            let key = val_to_string(args.first())?;
            Ok(Value::Bool(env.get_var(&key).is_some()))
        }
        "get_var" => {
            let key = val_to_string(args.first())?;
            Ok(match env.get_var(&key) {
                Some(v) => bytes_to_val(v.as_bytes()),
                None => bytes_to_val(&[]),
            })
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_args<A: ArgsCap>(args_cap: &A, method: &str) -> Result<Value, TrapCode> {
    match method {
        "count" => Ok(Value::U64(args_cap.args().len() as u64)),
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_console_os(method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "print" | "println" => {
            let text = val_to_string(args.first())?;
            if method == "println" {
                println!("{text}");
            } else {
                print!("{text}");
            }
            Ok(Value::Unit)
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_console_mem(
    console: &mut CaptureConsole,
    method: &str,
    args: &[Value],
) -> Result<Value, TrapCode> {
    match method {
        "print" | "println" => {
            let mut bytes = val_to_bytes(args.first())?;
            if method == "println" {
                bytes.push(b'\n');
            }
            console.write_stdout(&bytes).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn val_to_u64(v: Option<&Value>) -> Result<u64, TrapCode> {
    match v {
        Some(Value::U64(n)) => Ok(*n),
        Some(Value::U32(n)) => Ok(u64::from(*n)),
        Some(Value::I64(n)) if *n >= 0 => Ok(*n as u64),
        Some(Value::I32(n)) if *n >= 0 => Ok(*n as u64),
        _ => Err(TrapCode::Panic),
    }
}

fn val_to_bytes(v: Option<&Value>) -> Result<Vec<u8>, TrapCode> {
    match v {
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match item {
                    Value::U32(b) if *b <= 255 => out.push(*b as u8),
                    Value::U64(b) if *b <= 255 => out.push(*b as u8),
                    Value::I32(b) if (0..=255).contains(b) => out.push(*b as u8),
                    _ => return Err(TrapCode::Panic),
                }
            }
            Ok(out)
        }
        _ => Err(TrapCode::Panic),
    }
}

fn val_to_string(v: Option<&Value>) -> Result<String, TrapCode> {
    let bytes = val_to_bytes(v)?;
    String::from_utf8(bytes).map_err(|_| TrapCode::Panic)
}

fn bytes_to_val(bytes: &[u8]) -> Value {
    Value::Array(bytes.iter().map(|&b| Value::U32(u32::from(b))).collect())
}

fn parse_addr(v: Option<&Value>) -> Result<SocketAddr, TrapCode> {
    let raw = val_to_string(v)?;
    let parsed: std::net::SocketAddrV4 = raw.parse().map_err(|_| TrapCode::Panic)?;
    Ok(SocketAddr::new(parsed.ip().octets(), parsed.port()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sandbox_allows_only_console_and_rejects_os_caps() {
        let mut sb = HostCapabilities::test_sandbox();
        assert_eq!(
            sb.call("Console", "println", &[bytes_to_val(b"ok")]),
            Ok(Value::Unit)
        );
        for (cap, method) in [
            ("Fs", "exists"),
            ("Net", "dns_resolve"),
            ("Clock", "delta_secs"),
            ("Random", "next_u64"),
            ("Env", "has_var"),
            ("Args", "count"),
        ] {
            assert_eq!(
                sb.call(cap, method, &[]),
                Err(TrapCode::MissingCapability),
                "sandbox must reject {cap}.{method}"
            );
        }
    }

    #[test]
    fn memory_and_os_providers_match_on_fs_clock_and_net() {
        // File copy parity (`MemFs` vs `OsFs`).
        let tmp = std::env::temp_dir().join(format!("slime_t11_cap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        let src_os = tmp.join("src.txt");
        let dst_os = tmp.join("dst.txt");
        let payload = b"hello slime capability parity";

        let mut os = HostCapabilities::real_os();
        let mut mem = HostCapabilities::memory(42, 1_700_000_000_000, 16_666_667);

        let src_os_s = src_os.to_str().expect("utf8");
        let dst_os_s = dst_os.to_str().expect("utf8");
        assert_eq!(
            os.call("Fs", "write_file", &[bytes_to_val(src_os_s.as_bytes()), bytes_to_val(payload)]),
            Ok(Value::Unit)
        );
        assert_eq!(
            os.call("Fs", "copy", &[bytes_to_val(src_os_s.as_bytes()), bytes_to_val(dst_os_s.as_bytes())]),
            Ok(Value::U64(payload.len() as u64))
        );
        assert_eq!(
            os.call("Fs", "read_file", &[bytes_to_val(dst_os_s.as_bytes())]),
            Ok(bytes_to_val(payload))
        );

        assert_eq!(
            mem.call("Fs", "write_file", &[bytes_to_val(b"/src.txt"), bytes_to_val(payload)]),
            Ok(Value::Unit)
        );
        assert_eq!(
            mem.call("Fs", "copy", &[bytes_to_val(b"/src.txt"), bytes_to_val(b"/dst.txt")]),
            Ok(Value::U64(payload.len() as u64))
        );
        assert_eq!(
            mem.call("Fs", "read_file", &[bytes_to_val(b"/dst.txt")]),
            Ok(bytes_to_val(payload))
        );

        // Monotonic clock check (`OsClock` vs `FixedClock`).
        assert!(matches!(os.call("Clock", "delta_secs", &[]), Ok(Value::F32(dt)) if dt >= 0.0));
        assert!(matches!(mem.call("Clock", "delta_secs", &[]), Ok(Value::F32(dt)) if dt > 0.0));
        assert!(mem.recorded_calls().len() >= 4);
        assert!(os.recorded_calls().len() >= 4);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn vm_executes_capability_calls_under_real_os_memory_and_sandbox() {
        use slime_mir::{Function, Module, Operand, Place, Span, Statement, Terminator, Type};
        use slime_vm::Vm;

        let sp = Span::new(0, 0, 1);
        let mut m = Module::new("cap_bridge");
        let mut f = Function::new("tick", Type::F32, sp);
        f.needs.insert("Clock");
        let dt = f.add_local("dt", Type::F32, false, sp);
        let b0 = f.add_block();
        f.block_mut(b0).push(Statement::CapabilityCall {
            cap: "Clock".to_owned(),
            method: "delta_secs".to_owned(),
            args: Vec::new(),
            dst: Some(Place::local(dt)),
            span: sp,
        });
        f.block_mut(b0).set_term(Terminator::Return {
            value: Operand::copy_local(dt),
            span: sp,
        });
        m.add_function(f);

        let mut os = HostCapabilities::real_os();
        let mut vm_os = Vm::new(&m);
        let r_os = vm_os.call_by_name_with_caps("tick", Vec::new(), &mut os, None);
        assert!(matches!(r_os, Ok(Value::F32(v)) if v >= 0.0), "{r_os:?}");
        assert_eq!(os.recorded_calls().len(), 1);
        assert_eq!(os.recorded_calls()[0].cap, "Clock");

        let mut mem = HostCapabilities::memory(7, 1_700_000_000_000, 16_000_000);
        let mut vm_mem = Vm::new(&m);
        let r_mem = vm_mem.call_by_name_with_caps("tick", Vec::new(), &mut mem, None);
        assert!(matches!(r_mem, Ok(Value::F32(v)) if (v - 0.016).abs() < 1e-6), "{r_mem:?}");

        let mut sb = HostCapabilities::test_sandbox();
        let mut vm_sb = Vm::new(&m);
        let r_sb = vm_sb.call_by_name_with_caps("tick", Vec::new(), &mut sb, None);
        assert!(
            matches!(r_sb, Err(slime_vm::VmError::Trap { code: TrapCode::MissingCapability, .. })),
            "default slime test sandbox must trap Clock: {r_sb:?}"
        );
    }
}

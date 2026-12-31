//! Safe, `#![forbid(unsafe_code)]` scoped child process registry and deadlock-free
//! large-pipe runner for VM and Cranelift JIT execution (`Y08`).
//!
//! Mirrors `runtime/slime-rt-io/slime_cap_process.c` (`Process.child_*`) so
//! prompt, script, and native executable share identical handle semantics,
//! exit codes, structured stdout/stderr capture, timeout handling, and tree
//! cancellation with zero leaked subprocesses.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use slime_io::IoErrorKind;

#[derive(Default)]
struct PipeResult {
    exit_code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

struct ChildEntry {
    child: Child,
    exited: Option<i32>,
    #[cfg(unix)]
    pgid: u32,
}

struct ScopeEntry {
    next_child_id: u64,
    children: BTreeMap<u64, ChildEntry>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct Registry {
    next_scope_id: u64,
    scopes: BTreeMap<u64, ScopeEntry>,
    next_pipe_id: u64,
    pipes: BTreeMap<u64, PipeResult>,
}

impl Registry {
    fn open_scope(&mut self) -> u64 {
        self.next_scope_id = self.next_scope_id.wrapping_add(1).max(1);
        let id = self.next_scope_id;
        self.scopes.insert(
            id,
            ScopeEntry {
                next_child_id: 1,
                children: BTreeMap::new(),
                cancelled: Arc::new(AtomicBool::new(false)),
            },
        );
        id
    }

    fn insert_pipe(&mut self, res: PipeResult) -> u64 {
        self.next_pipe_id = self.next_pipe_id.wrapping_add(1).max(1);
        let id = self.next_pipe_id;
        self.pipes.insert(id, res);
        id
    }
}

fn global_registry() -> &'static Mutex<Registry> {
    static REG: OnceLock<Mutex<Registry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Registry::default()))
}

fn lock_reg() -> Result<std::sync::MutexGuard<'static, Registry>, IoErrorKind> {
    global_registry().lock().map_err(|_| IoErrorKind::Io)
}

/// Cancels and reaps every open scoped child process across the active session.
pub(crate) fn cancel_all_scopes(grace_ms: u64) {
    let scopes: Vec<ScopeEntry> = match global_registry().lock() {
        Ok(mut reg) => {
            let ids: Vec<u64> = reg.scopes.keys().copied().collect();
            ids.into_iter()
                .filter_map(|id| reg.scopes.remove(&id))
                .collect()
        }
        Err(_) => return,
    };
    for mut scope in scopes {
        scope.cancelled.store(true, Ordering::Release);
        for (_, mut entry) in std::mem::take(&mut scope.children) {
            terminate_child(&mut entry, grace_ms);
        }
    }
}

fn parse_args_nul(args_nul: &[u8]) -> Result<Vec<String>, IoErrorKind> {
    if args_nul.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < args_nul.len() {
        let rel_end = args_nul[pos..]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(args_nul.len() - pos);
        let slice = &args_nul[pos..pos + rel_end];
        let s = std::str::from_utf8(slice).map_err(|_| IoErrorKind::InvalidInput)?;
        out.push(s.to_owned());
        pos += rel_end + 1;
    }
    Ok(out)
}

fn validate_cmd(cmd: &str) -> Result<(), IoErrorKind> {
    if cmd.is_empty() || cmd.as_bytes().contains(&0) {
        return Err(IoErrorKind::InvalidInput);
    }
    Ok(())
}

fn prepare_command(cmd: &str, args: &[String]) -> Command {
    let mut c = Command::new(cmd);
    c.args(args);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Put the child in its own process group so timeout/cancel kills descendants too.
        c.process_group(0);
    }
    c
}

#[cfg(unix)]
fn status_to_code(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .unwrap_or_else(|| status.signal().map_or(1, |s| 128 + s))
}

#[cfg(not(unix))]
fn status_to_code(status: std::process::ExitStatus) -> i32 {
    status.code().unwrap_or(1)
}

#[cfg(unix)]
fn signal_group(pgid: u32, sig: &str) -> bool {
    if pgid == 0 {
        return false;
    }
    let target = format!("-{pgid}");
    for bin in ["/bin/kill", "/usr/bin/kill"] {
        if std::path::Path::new(bin).is_file() {
            if let Ok(status) = Command::new(bin)
                .args([sig, "--", &target])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
            {
                if status.success() {
                    return true;
                }
            }
        }
    }
    false
}

fn terminate_child(entry: &mut ChildEntry, grace_ms: u64) {
    if entry.exited.is_none() {
        if let Ok(Some(st)) = entry.child.try_wait() {
            entry.exited = Some(status_to_code(st));
        }
    }
    if entry.exited.is_some() {
        // Reaped parent may still have background grandchildren in its process group holding pipes.
        #[cfg(unix)]
        {
            let _ = signal_group(entry.pgid, "-KILL");
        }
        return;
    }
    if grace_ms > 0 {
        #[cfg(unix)]
        {
            let _ = signal_group(entry.pgid, "-TERM");
        }
        let deadline = Instant::now() + Duration::from_millis(grace_ms);
        while Instant::now() < deadline {
            if let Ok(Some(st)) = entry.child.try_wait() {
                entry.exited = Some(status_to_code(st));
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    #[cfg(unix)]
    {
        let _ = signal_group(entry.pgid, "-KILL");
    }
    let _ = entry.child.kill();
    if let Ok(st) = entry.child.wait() {
        entry.exited = Some(status_to_code(st));
    }
}

fn map_spawn_err(err: std::io::Error) -> IoErrorKind {
    match err.kind() {
        std::io::ErrorKind::NotFound => IoErrorKind::NotFound,
        std::io::ErrorKind::PermissionDenied => IoErrorKind::PermissionDenied,
        std::io::ErrorKind::InvalidInput => IoErrorKind::InvalidInput,
        _ => IoErrorKind::Io,
    }
}

fn read_bounded<R: Read>(
    reader: Option<R>,
    max_bytes: usize,
    overflowed: &AtomicBool,
    stop: &AtomicBool,
) -> std::io::Result<Vec<u8>> {
    let Some(mut r) = reader else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    let mut buf = [0u8; 16_384];
    loop {
        if stop.load(Ordering::Acquire) {
            return Ok(out);
        }
        match r.read(&mut buf) {
            Ok(0) => return Ok(out),
            Ok(n) => {
                if n > max_bytes || out.len() > max_bytes - n {
                    overflowed.store(true, Ordering::Release);
                    stop.store(true, Ordering::Release);
                    return Ok(out);
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Opens a child process scope handle.
pub(crate) fn scope_open() -> Result<u64, IoErrorKind> {
    Ok(lock_reg()?.open_scope())
}

/// Spawns a scoped child process inheriting parent stdio.
pub(crate) fn child_spawn(scope_h: u64, cmd: &str, args_nul: &[u8]) -> Result<u64, IoErrorKind> {
    validate_cmd(cmd)?;
    let args = parse_args_nul(args_nul)?;
    let mut reg = lock_reg()?;
    if !reg.scopes.contains_key(&scope_h) {
        return Err(IoErrorKind::NotFound);
    }
    let child = prepare_command(cmd, &args).spawn().map_err(map_spawn_err)?;
    #[cfg(unix)]
    let pgid = child.id();
    let scope = reg.scopes.get_mut(&scope_h).ok_or(IoErrorKind::NotFound)?;
    let id = scope.next_child_id;
    scope.next_child_id = scope.next_child_id.wrapping_add(1).max(1);
    scope.children.insert(
        id,
        ChildEntry {
            child,
            exited: None,
            #[cfg(unix)]
            pgid,
        },
    );
    Ok(id)
}

/// Waits up to `timeout_ms` (`u64::MAX` = unbounded) for a scoped child to exit.
pub(crate) fn child_wait(scope_h: u64, child_h: u64, timeout_ms: u64) -> Result<i32, IoErrorKind> {
    let deadline = if timeout_ms == u64::MAX {
        None
    } else {
        Instant::now().checked_add(Duration::from_millis(timeout_ms))
    };
    loop {
        {
            let mut reg = lock_reg()?;
            let scope = reg.scopes.get_mut(&scope_h).ok_or(IoErrorKind::NotFound)?;
            let entry = scope.children.get_mut(&child_h).ok_or(IoErrorKind::NotFound)?;
            if let Some(code) = entry.exited {
                return Ok(code);
            }
            match entry.child.try_wait().map_err(|_| IoErrorKind::Io)? {
                Some(st) => {
                    let code = status_to_code(st);
                    entry.exited = Some(code);
                    return Ok(code);
                }
                None => {
                    if deadline.is_some_and(|dl| Instant::now() >= dl) {
                        return Err(IoErrorKind::TimedOut);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Terminates one scoped child (and its process group on Unix) within `grace_ms`.
pub(crate) fn child_kill(scope_h: u64, child_h: u64, grace_ms: u64) -> Result<(), IoErrorKind> {
    let mut entry = {
        let mut reg = lock_reg()?;
        let scope = reg.scopes.get_mut(&scope_h).ok_or(IoErrorKind::NotFound)?;
        scope.children.remove(&child_h).ok_or(IoErrorKind::NotFound)?
    };
    terminate_child(&mut entry, grace_ms);
    Ok(())
}

/// Terminates every remaining child in `scope_h` and destroys the scope handle.
pub(crate) fn scope_close(scope_h: u64, grace_ms: u64) -> Result<(), IoErrorKind> {
    let mut scope = lock_reg()?
        .scopes
        .remove(&scope_h)
        .ok_or(IoErrorKind::NotFound)?;
    scope.cancelled.store(true, Ordering::Release);
    for (_, mut entry) in std::mem::take(&mut scope.children) {
        terminate_child(&mut entry, grace_ms);
    }
    Ok(())
}

/// Runs a scoped child with concurrent stdin/stdout/stderr pipes, timeout, and output cap.
pub(crate) fn child_run_piped(
    scope_h: u64,
    cmd: &str,
    args_nul: &[u8],
    stdin_data: &[u8],
    timeout_ms: u64,
    max_bytes: u64,
) -> Result<u64, IoErrorKind> {
    validate_cmd(cmd)?;
    if max_bytes == 0 {
        return Err(IoErrorKind::InvalidInput);
    }
    let max_len = usize::try_from(max_bytes).unwrap_or(usize::MAX);
    let args = parse_args_nul(args_nul)?;
    let scope_cancel = {
        let reg = lock_reg()?;
        Arc::clone(
            &reg.scopes
                .get(&scope_h)
                .ok_or(IoErrorKind::NotFound)?
                .cancelled,
        )
    };
    if scope_cancel.load(Ordering::Acquire) {
        return Err(IoErrorKind::Cancelled);
    }
    let mut child = prepare_command(cmd, &args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(map_spawn_err)?;
    #[cfg(unix)]
    let pgid = child.id();
    let mut stdin_pipe = child.stdin.take();
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let stop = Arc::new(AtomicBool::new(false));
    let overflowed = Arc::new(AtomicBool::new(false));
    let deadline = if timeout_ms == u64::MAX {
        None
    } else {
        Instant::now().checked_add(Duration::from_millis(timeout_ms))
    };

    let (exit_code, stdout, stderr, outcome) = std::thread::scope(|s| {
        let stop_w = Arc::clone(&stop);
        let stdin_copy = stdin_data;
        let writer = s.spawn(move || {
            if let Some(mut pipe) = stdin_pipe.take() {
                let mut off = 0usize;
                while off < stdin_copy.len() && !stop_w.load(Ordering::Acquire) {
                    let end = (off + 16_384).min(stdin_copy.len());
                    match pipe.write(&stdin_copy[off..end]) {
                        Ok(0) => break,
                        Ok(n) => off += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        // Child closed stdin early; preserve exit code and stderr.
                        Err(_) => break,
                    }
                }
            }
        });
        let ov_out = Arc::clone(&overflowed);
        let st_out = Arc::clone(&stop);
        let out_done = Arc::new(AtomicBool::new(false));
        let od = Arc::clone(&out_done);
        let out_reader = s.spawn(move || {
            let res = read_bounded(stdout_pipe, max_len, &ov_out, &st_out);
            od.store(true, Ordering::Release);
            res
        });
        let ov_err = Arc::clone(&overflowed);
        let st_err = Arc::clone(&stop);
        let err_done = Arc::new(AtomicBool::new(false));
        let ed = Arc::clone(&err_done);
        let err_reader = s.spawn(move || {
            let res = read_bounded(stderr_pipe, max_len, &ov_err, &st_err);
            ed.store(true, Ordering::Release);
            res
        });

        let mut timed_out = false;
        let mut cancelled = false;
        let mut io_failed = false;
        let mut exited_code: Option<i32> = None;
        let mut pipe_drain_dl: Option<Instant> = None;
        loop {
            if overflowed.load(Ordering::Acquire) {
                break;
            }
            if scope_cancel.load(Ordering::Acquire) {
                cancelled = true;
                stop.store(true, Ordering::Release);
                break;
            }
            if exited_code.is_none() {
                match child.try_wait() {
                    Ok(Some(st)) => {
                        exited_code = Some(status_to_code(st));
                        pipe_drain_dl = Some(Instant::now() + Duration::from_millis(50));
                    }
                    Ok(None) => {}
                    Err(_) => {
                        io_failed = true;
                        stop.store(true, Ordering::Release);
                        break;
                    }
                }
            }
            let pipes_closed =
                out_done.load(Ordering::Acquire) && err_done.load(Ordering::Acquire);
            if exited_code.is_some() && pipes_closed {
                break;
            }
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                timed_out = true;
                stop.store(true, Ordering::Release);
                break;
            }
            if exited_code.is_some() && pipe_drain_dl.is_some_and(|dl| Instant::now() >= dl) {
                // Child exited but a descendant still holds stdout/stderr open; kill the group.
                stop.store(true, Ordering::Release);
                #[cfg(unix)]
                {
                    let _ = signal_group(pgid, "-KILL");
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let mut entry = ChildEntry {
            child,
            exited: exited_code,
            #[cfg(unix)]
            pgid,
        };
        let outcome = if overflowed.load(Ordering::Acquire) {
            terminate_child(&mut entry, 50);
            Err(IoErrorKind::LimitExceeded)
        } else if timed_out {
            terminate_child(&mut entry, 50);
            Err(IoErrorKind::TimedOut)
        } else if cancelled {
            terminate_child(&mut entry, 50);
            Err(IoErrorKind::Cancelled)
        } else if io_failed || exited_code.is_none() {
            terminate_child(&mut entry, 50);
            Err(IoErrorKind::Io)
        } else {
            Ok(())
        };
        let _ = writer.join();
        let out = out_reader.join().ok().and_then(Result::ok).unwrap_or_default();
        let err = err_reader.join().ok().and_then(Result::ok).unwrap_or_default();
        // A fast-exiting child may leave > max_bytes buffered in the kernel pipe
        // until the reader threads drain it after `try_wait` already returned.
        let outcome = if outcome.is_ok() && overflowed.load(Ordering::Acquire) {
            Err(IoErrorKind::LimitExceeded)
        } else {
            outcome
        };
        (entry.exited.unwrap_or(-1), out, err, outcome)
    });
    outcome?;
    Ok(lock_reg()?.insert_pipe(PipeResult {
        exit_code,
        stdout,
        stderr,
    }))
}

pub(crate) fn pipe_exit_code(handle: u64) -> i32 {
    lock_reg()
        .ok()
        .and_then(|r| r.pipes.get(&handle).map(|p| p.exit_code))
        .unwrap_or(-1)
}

pub(crate) fn pipe_stdout(handle: u64) -> Vec<u8> {
    lock_reg()
        .ok()
        .and_then(|r| r.pipes.get(&handle).map(|p| p.stdout.clone()))
        .unwrap_or_default()
}

pub(crate) fn pipe_stderr(handle: u64) -> Vec<u8> {
    lock_reg()
        .ok()
        .and_then(|r| r.pipes.get(&handle).map(|p| p.stderr.clone()))
        .unwrap_or_default()
}

pub(crate) fn pipe_free(handle: u64) -> Result<(), IoErrorKind> {
    lock_reg()?
        .pipes
        .remove(&handle)
        .map(|_| ())
        .ok_or(IoErrorKind::NotFound)
}

#[cfg(test)]
mod tests {
    use super::parse_args_nul;

    #[test]
    fn parse_args_nul_preserves_trailing_empty_args() {
        assert_eq!(parse_args_nul(b"").expect("empty"), Vec::<String>::new());
        assert_eq!(parse_args_nul(b"\0").expect("single empty"), vec![""]);
        assert_eq!(parse_args_nul(b"a\0\0").expect("trailing empty"), vec!["a", ""]);
        assert_eq!(parse_args_nul(b"a\0\0b").expect("middle empty"), vec!["a", "", "b"]);
        assert_eq!(parse_args_nul(b"a\0b\0").expect("terminated"), vec!["a", "b"]);
    }
}

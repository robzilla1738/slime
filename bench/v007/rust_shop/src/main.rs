//! Independent native Rust Shop reference server (std + system libsqlite3, zero crates).

mod db;
mod http;
mod json;

use std::io::{self, Write};
use std::net::TcpListener;
use std::os::raw::c_int;
use std::os::unix::io::AsRawFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

const MAX_ACTIVE_WORKERS: usize = 64;
const SIGINT: c_int = 2;
const SIGTERM: c_int = 15;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);

extern "C" {
    fn signal(sig: c_int, handler: extern "C" fn(c_int)) -> usize;
}

extern "C" fn on_signal(_: c_int) {
    SHUTDOWN.store(true, Ordering::SeqCst);
}

struct Config {
    db: String,
    port: u16,
    timeout: Duration,
    stop: String,
    recovery_stop: String,
}

fn parse_args() -> Result<Config, String> {
    let mut db = None;
    let mut port = 0u16;
    let mut timeout_s = 3.0f64;
    let mut stop = "none".to_string();
    let mut recovery_stop = "none".to_string();

    let mut args = std::env::args().skip(1);
    while let Some(flag) = args.next() {
        let val = args.next().ok_or_else(|| format!("missing value for {}", flag))?;
        match flag.as_str() {
            "--db" => db = Some(val),
            "--port" => port = val.parse().map_err(|_| format!("invalid --port: {}", val))?,
            "--timeout" => {
                timeout_s = val.parse().map_err(|_| format!("invalid --timeout: {}", val))?;
                if !timeout_s.is_finite() || timeout_s <= 0.0 {
                    return Err(format!("--timeout must be positive finite seconds: {}", val));
                }
            }
            "--stop" => stop = val,
            "--recovery-stop" => recovery_stop = val,
            _ => return Err(format!("unknown flag: {}", flag)),
        }
    }
    Ok(Config {
        db: db.ok_or_else(|| "missing --db".to_string())?,
        port,
        timeout: Duration::from_secs_f64(timeout_s),
        stop,
        recovery_stop,
    })
}

fn main() {
    let cfg = match parse_args() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("rust_shop: {}", err);
            std::process::exit(2);
        }
    };
    unsafe {
        signal(SIGINT, on_signal);
        signal(SIGTERM, on_signal);
    }
    let store = match db::init_database(&cfg.db, &cfg.recovery_stop) {
        Ok(store) => Arc::new(Mutex::new(store)),
        Err(err) => {
            eprintln!("rust_shop init failed: {}", err);
            std::process::exit(1);
        }
    };
    let listener = match TcpListener::bind(("127.0.0.1", cfg.port)) {
        Ok(l) => l,
        Err(err) => {
            eprintln!("rust_shop bind failed: {}", err);
            std::process::exit(1);
        }
    };
    let bound_port = listener.local_addr().expect("local_addr").port();
    let _ = listener.set_nonblocking(true);

    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{}", bound_port);
    let _ = out.flush();
    drop(out);

    let active = Arc::new((Mutex::new(0usize), Condvar::new()));
    let stop = Arc::new(cfg.stop);
    let timeout = cfg.timeout;

    while !SHUTDOWN.load(Ordering::SeqCst) {
        if !http::wait_readable(listener.as_raw_fd(), 50) {
            continue;
        }
        match listener.accept() {
            Ok((stream, _)) => {
                let _ = stream.set_nonblocking(false);
                {
                    let (lock, cvar) = &*active;
                    let mut count = lock.lock().unwrap();
                    while *count >= MAX_ACTIVE_WORKERS {
                        count = cvar.wait(count).unwrap();
                    }
                    *count += 1;
                }
                let active_c = Arc::clone(&active);
                let store_c = Arc::clone(&store);
                let stop_c = Arc::clone(&stop);
                thread::spawn(move || {
                    http::serve_connection(stream, &store_c, &stop_c, timeout);
                    let (lock, cvar) = &*active_c;
                    let mut count = lock.lock().unwrap();
                    *count -= 1;
                    cvar.notify_one();
                });
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(_) => continue,
        }
    }

    let (lock, cvar) = &*active;
    let mut count = lock.lock().unwrap();
    while *count > 0 {
        count = cvar.wait(count).unwrap();
    }
}

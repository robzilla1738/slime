//! Host capability bridge connecting `slime-io` and `slime_store_v1` providers
//! to `slime_vm::CapabilityProvider` across VM and Cranelift JIT.
//!
//! Runtime sandboxing rules (deny-by-default):
//! - Ambient `Fs`, `Net`, and `Db` are DENIED unless explicit narrow grants
//!   (`--grant-fs`, `--grant-net`, `--grant-db`) are supplied.
//! - `IoMode::Os` uses `RootedOsFs`, `OsNet`, `OsClock`, and `DbRpcClient`.
//! - `IoMode::Memory` uses `MemFs`, `LoopbackNet`, `FixedClock`, and `:memory:` SQLite.
//! - `IoMode::Recorded` replays a captured JSONL/TSV transcript offline (zero live I/O).

mod h3;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::PathBuf;

use slime_io::memory::{CaptureConsole, FixedClock, LoopbackNet, MemArgs, MemEnv, MemFs};
use slime_io::os::{OsArgs, OsClock, OsEnv, OsNet, RootedOsFs};
use slime_io::random::{OsRandom, SeededRandom};
use slime_io::{
    AdmissionBudget, ArgsCap, CancelToken, ClockCap, ConsoleCap, Deadline, EnvCap, FileHandle,
    FsCap, FsGrant, FsHandleCap, HandleId, IoErrorKind, ListenerHandle, ListenerId, NetCap,
    NetGrant, NetHandleCap, OpenMode, RandomCap, SocketAddr, StreamHandle, StreamId,
};
use slime_mir::{EnumId, TrapCode};
use slime_net::http1::{Http1Config, Http1Error, Http1Request, Http1Response};
use slime_vm::{CapabilityProvider, Value};

use crate::db_rpc::DbRpcClient;
use crate::net_tls_rpc::NetTlsRpcClient;

/// I/O provider mode for `slime run`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum IoMode {
    #[default]
    Os,
    Memory,
    Recorded,
    Failing,
}

/// Explicit narrow runtime grants (all denied when omitted).
#[derive(Clone, Debug, Default)]
pub(crate) struct RunIoConfig {
    pub mode: IoMode,
    pub fs_root: Option<(PathBuf, bool)>,
    pub net_grant: Vec<String>,
    pub db_grant: Option<String>,
    pub record_io: Option<PathBuf>,
    pub replay_io: Option<PathBuf>,
    /// Route `Net` and `Tls` through the C11 OpenSSL RPC helper when a VM/JIT run uses `Tls`.
    pub use_native_net_tls: bool,
    /// Script argv exposed through `Process.arg_count`/`Process.arg` on VM/JIT.
    pub process_args: Option<Vec<String>>,
}

impl RunIoConfig {
    pub(crate) fn net_grant(&self) -> Result<NetGrant, String> {
        NetGrant::parse_many(&self.net_grant, 256).map_err(|e| e.message)
    }

    pub(crate) fn apply_native_env(&self, cmd: &mut std::process::Command) {
        cmd.env_remove("SLIME_GRANT_FS_ROOT")
            .env_remove("SLIME_GRANT_FS_RO")
            .env_remove("SLIME_GRANT_NET")
            .env_remove("SLIME_GRANT_DB");
        if let Some((root, ro)) = &self.fs_root {
            cmd.env("SLIME_GRANT_FS_ROOT", root);
            if *ro {
                cmd.env("SLIME_GRANT_FS_RO", "1");
            }
        }
        if !self.net_grant.is_empty() {
            cmd.env("SLIME_GRANT_NET", self.net_grant.join(","));
        }
        if let Some(db) = &self.db_grant {
            cmd.env("SLIME_GRANT_DB", db);
        }
    }
}

/// One recorded host capability invocation (used for crash/replay diagnostics).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RecordedCapCall {
    pub cap: String,
    pub method: String,
    pub ok: bool,
}

/// Deterministic offline state for built-in `Input` (`Input.Scripted`).
#[derive(Clone, Debug, Default)]
pub(crate) struct ScriptedInput {
    pub(crate) pressed: BTreeSet<u64>,
    pub(crate) held: BTreeSet<u64>,
    pub(crate) released: BTreeSet<u64>,
}

impl ScriptedInput {
    fn key_id(args: &[Value]) -> u64 {
        match args.first() {
            Some(Value::U64(n)) => *n,
            Some(Value::U32(n)) => u64::from(*n),
            Some(Value::I32(n)) => *n as u64,
            Some(Value::I64(n)) => *n as u64,
            Some(Value::Enum { variant, .. }) => u64::from(*variant),
            _ => 0,
        }
    }

    fn call(&self, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        let key = Self::key_id(args);
        match method {
            "pressed" => Ok(Value::Bool(self.pressed.contains(&key))),
            "held" => Ok(Value::Bool(self.held.contains(&key))),
            "released" => Ok(Value::Bool(self.released.contains(&key))),
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

/// Deterministic offline state for built-in `Window` (`Window.Virtual`).
#[derive(Clone, Debug)]
pub(crate) struct VirtualWindow {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) open: bool,
}

impl Default for VirtualWindow {
    fn default() -> Self {
        Self {
            width: 800,
            height: 600,
            open: true,
        }
    }
}

impl VirtualWindow {
    fn call(&mut self, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match method {
            "open" => {
                if let (Some(Value::U32(w)), Some(Value::U32(h))) = (args.first(), args.get(1)) {
                    self.width = *w;
                    self.height = *h;
                }
                self.open = true;
                Ok(Value::Unit)
            }
            "close" => {
                self.open = false;
                Ok(Value::Unit)
            }
            "width" => Ok(Value::U32(self.width)),
            "height" => Ok(Value::U32(self.height)),
            "is_open" => Ok(Value::Bool(self.open)),
            "size" => Ok(Value::Tuple(vec![Value::U32(self.width), Value::U32(self.height)])),
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

/// Deterministic offline state for built-in `Audio` (`Audio.Capture`).
#[derive(Clone, Debug)]
pub(crate) struct CaptureAudio {
    pub(crate) sample_rate: u32,
    pub(crate) samples: VecDeque<f32>,
}

impl Default for CaptureAudio {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            samples: VecDeque::new(),
        }
    }
}

impl CaptureAudio {
    fn call(&mut self, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match method {
            "sample_rate" => Ok(Value::U32(self.sample_rate)),
            "next_sample" => Ok(Value::F32(self.samples.pop_front().unwrap_or(0.0))),
            "push_sample" => {
                if let Some(Value::F32(s)) = args.first() {
                    self.samples.push_back(*s);
                }
                Ok(Value::Unit)
            }
            "buffered" => Ok(Value::U64(self.samples.len() as u64)),
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

/// Deterministic zero-syscall provider state.
pub(crate) struct MemoryCaps {
    fs: MemFs,
    net: LoopbackNet,
    clock: FixedClock,
    rng: SeededRandom,
    env: MemEnv,
    args: MemArgs,
    console: CaptureConsole,
    db: DbRpcClient,
    http: HttpCaps,
    desktop: HeadlessDesktop,
    input: ScriptedInput,
    window: VirtualWindow,
    audio: CaptureAudio,
    trace: Vec<RecordedCapCall>,
    io_log: Option<Vec<String>>,
}

struct ParsedHttp {
    status: u32,
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    keep_alive: bool,
    chunked: bool,
    consumed: u64,
    body_offset: u64,
}

#[derive(Default)]
struct HttpCaps {
    next_id: u64,
    entries: BTreeMap<u64, ParsedHttp>,
}

impl HttpCaps {
    fn insert(&mut self, entry: ParsedHttp) -> u64 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let id = self.next_id;
        self.entries.insert(id, entry);
        id
    }

    fn cfg_from_args(args: &[Value]) -> Http1Config {
        let mut cfg = Http1Config::default();
        if let Ok(mh) = val_to_u64(args.get(1)) {
            if mh > 0 { cfg.max_headers = mh as usize; }
        }
        if let Ok(mhb) = val_to_u64(args.get(2)) {
            if mhb > 0 { cfg.max_header_bytes = mhb as usize; }
        }
        if let Ok(mbb) = val_to_u64(args.get(3)) {
            if mbb > 0 { cfg.max_body_bytes = mbb as usize; }
        }
        cfg
    }

    fn map_err(e: Http1Error) -> i32 {
        match e {
            Http1Error::Incomplete => -1,
            Http1Error::Malformed(_) => -2,
            Http1Error::HeaderLimit => -3,
            Http1Error::BodyLimit => -4,
            Http1Error::DeadlineExceeded => -5,
        }
    }

    fn header_end_offset(raw: &[u8]) -> u64 {
        raw.windows(4).position(|w| w == b"\r\n\r\n").map_or(0, |i| (i + 4) as u64)
    }

    fn parse_extra_headers(raw: &[u8]) -> Result<Vec<(String, String)>, i32> {
        let mut out = Vec::new();
        let mut pos = 0usize;
        while pos < raw.len() {
            let mut end = pos;
            while end < raw.len() && raw[end] != b'\r' && raw[end] != b'\n' {
                end += 1;
            }
            if end == pos || out.len() >= 64 {
                return Err(-7);
            }
            let line = &raw[pos..end];
            let Some(colon) = line.iter().position(|&b| b == b':') else { return Err(-7) };
            if colon == 0 { return Err(-7); }
            let name = std::str::from_utf8(&line[..colon]).map_err(|_| -7)?;
            let mut vstart = colon + 1;
            while vstart < line.len() && (line[vstart] == b' ' || line[vstart] == b'\t') {
                vstart += 1;
            }
            let val = std::str::from_utf8(&line[vstart..]).map_err(|_| -7)?;
            out.push((name.to_owned(), val.to_owned()));
            if end < raw.len() {
                if raw[end] != b'\r' || end + 1 >= raw.len() || raw[end + 1] != b'\n' {
                    return Err(-7);
                }
                pos = end + 2;
            } else {
                pos = end;
            }
        }
        Ok(out)
    }

    fn call(&mut self, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        match method {
            "parse_request" => {
                let raw = val_to_bytes(args.first())?;
                let cfg = Self::cfg_from_args(args);
                match Http1Request::parse(&raw, &cfg, None) {
                    Ok(req) => {
                        let id = self.insert(ParsedHttp {
                            status: 0,
                            method: req.method.to_owned(),
                            path: req.target.to_owned(),
                            headers: req.headers.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
                            body: req.body,
                            keep_alive: req.keep_alive,
                            chunked: req.chunked,
                            consumed: req.consumed as u64,
                            body_offset: Self::header_end_offset(&raw),
                        });
                        Ok(res_ok(Value::U64(id)))
                    }
                    Err(e) => Ok(i32_res_err(Self::map_err(e))),
                }
            }
            "parse_response" | "parse_response_eof" => {
                let raw = val_to_bytes(args.first())?;
                let cfg = Self::cfg_from_args(args);
                let eof = method == "parse_response_eof";
                match Http1Response::parse_with_eof(&raw, &cfg, eof) {
                    Ok((resp, consumed)) => {
                        let id = self.insert(ParsedHttp {
                            status: u32::from(resp.status),
                            method: String::new(),
                            path: String::new(),
                            headers: resp.headers,
                            body: resp.body,
                            keep_alive: resp.keep_alive,
                            chunked: resp.chunked,
                            consumed: consumed as u64,
                            body_offset: Self::header_end_offset(&raw),
                        });
                        Ok(res_ok(Value::U64(id)))
                    }
                    Err(e) => Ok(i32_res_err(Self::map_err(e))),
                }
            }
            "encode_response" => {
                let status_u64 = val_to_u64(args.first())?;
                if !(100..=599).contains(&status_u64) {
                    return Ok(i32_res_err(-7));
                }
                let status = status_u64 as u16;
                let reason = val_to_string(args.get(1))?;
                let ct = val_to_string(args.get(2))?;
                let eh = val_to_bytes(args.get(3))?;
                let body = val_to_bytes(args.get(4))?;
                let keep_alive = val_to_bool(args.get(5))?;
                let mut headers = Vec::new();
                if !ct.is_empty() {
                    headers.push(("Content-Type".to_owned(), ct));
                }
                if !eh.is_empty() {
                    match Self::parse_extra_headers(&eh) {
                        Ok(extra) => headers.extend(extra),
                        Err(code) => return Ok(i32_res_err(code)),
                    }
                }
                if headers.len() > 64 {
                    return Ok(i32_res_err(-7));
                }
                let mut resp = Http1Response::new(status, reason, body);
                resp.headers = headers;
                resp.keep_alive = keep_alive;
                match resp.encode_checked() {
                    Ok(wire) => Ok(res_ok(bytes_to_val(&wire))),
                    Err(_) => Ok(i32_res_err(-7)),
                }
            }
            "httpreq_status" => Ok(Value::U32(self.entries.get(&val_to_u64(args.first())?).map_or(0, |r| r.status))),
            "httpreq_method" => Ok(bytes_to_val(self.entries.get(&val_to_u64(args.first())?).map_or("", |r| r.method.as_str()).as_bytes())),
            "httpreq_path" => Ok(bytes_to_val(self.entries.get(&val_to_u64(args.first())?).map_or("", |r| r.path.as_str()).as_bytes())),
            "httpreq_header" => {
                let h = val_to_u64(args.first())?;
                let name = val_to_string(args.get(1))?;
                Ok(match self.entries.get(&h).and_then(|r| r.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(&name))) {
                    Some((_, v)) => opt_some_bytes(v.as_bytes()),
                    None => opt_none(),
                })
            }
            "httpreq_body" => Ok(bytes_to_val(self.entries.get(&val_to_u64(args.first())?).map_or(&[][..], |r| r.body.as_slice()))),
            "httpreq_content_length" => Ok(Value::U64(self.entries.get(&val_to_u64(args.first())?).map_or(0, |r| r.body.len() as u64))),
            "httpreq_keep_alive" => Ok(Value::Bool(self.entries.get(&val_to_u64(args.first())?).is_some_and(|r| r.keep_alive))),
            "httpreq_chunked" => Ok(Value::Bool(self.entries.get(&val_to_u64(args.first())?).is_some_and(|r| r.chunked))),
            "httpreq_consumed" => Ok(Value::U64(self.entries.get(&val_to_u64(args.first())?).map_or(0, |r| r.consumed))),
            "httpreq_body_offset" => Ok(Value::U64(self.entries.get(&val_to_u64(args.first())?).map_or(0, |r| r.body_offset))),
            "httpreq_free" => {
                if self.entries.remove(&val_to_u64(args.first())?).is_some() {
                    Ok(res_ok(Value::Unit))
                } else {
                    Ok(i32_res_err(-8))
                }
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

const DESKTOP_CLIPBOARD_MAX_BYTES: usize = 64 * 1024 * 1024;

struct HeadlessPickedFile {
    is_save: bool,
    display_name: String,
    committed: Vec<u8>,
    staged: Vec<u8>,
    save_started: bool,
}

/// Minimal deterministic virtual-screen `Desktop` state for VM & Cranelift JIT.
#[derive(Default)]
struct HeadlessDesktop {
    allowed: bool,
    next_win: u64,
    windows: std::collections::BTreeMap<u64, (u32, u32, String)>,
    next_file: u64,
    files: std::collections::BTreeMap<u64, HeadlessPickedFile>,
    last_saved: Vec<u8>,
    a11y_nodes: Vec<(u64, String)>,
    menu_items: Vec<(u64, String)>,
}

impl HeadlessDesktop {
    fn new(allowed: bool) -> Self {
        Self { allowed, next_win: 1, next_file: 1, ..Self::default() }
    }

    fn set_clipboard(&mut self, win_id: u64, bytes: &[u8]) -> Value {
        let Some((_, _, clip)) = self.windows.get_mut(&win_id) else {
            return res_err(IoErrorKind::StaleHandle);
        };
        if bytes.len() > DESKTOP_CLIPBOARD_MAX_BYTES {
            return res_err(IoErrorKind::LimitExceeded);
        }
        let Ok(txt) = std::str::from_utf8(bytes) else {
            return res_err(IoErrorKind::InvalidInput);
        };
        txt.clone_into(clip);
        res_ok(Value::Unit)
    }

    fn call(&mut self, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if !self.allowed {
            return match method {
                "desktopwindow_event_u32" => Ok(Value::U32(0)),
                "desktopwindow_event_f32" | "desktopwindow_text_width" => Ok(Value::F32(0.0)),
                "desktopwindow_event_text" => Ok(bytes_to_val(b"")),
                "desktopwindow_a11y_begin"
                | "desktopwindow_a11y_push"
                | "desktopwindow_menu_begin"
                | "desktopwindow_menu_push" => Ok(Value::Unit),
                _ => Ok(res_err(IoErrorKind::PermissionDenied)),
            };
        }
        match method {
            "open" => {
                let w = val_to_u64(args.get(1))? as u32;
                let h = val_to_u64(args.get(2))? as u32;
                if w == 0 || h == 0 || w > 16384 || h > 16384 {
                    return Ok(res_err(IoErrorKind::InvalidInput));
                }
                let id = self.next_win;
                self.next_win += 1;
                self.windows.insert(id, (w, h, String::new()));
                Ok(res_ok(Value::U64(id)))
            }
            "desktopwindow_close" => {
                let id = val_to_u64(args.first())?;
                if self.windows.remove(&id).is_some() {
                    Ok(res_ok(Value::Unit))
                } else {
                    Ok(res_err(IoErrorKind::StaleHandle))
                }
            }
            "desktopwindow_next_event" => {
                let id = val_to_u64(args.first())?;
                if !self.windows.contains_key(&id) {
                    return Ok(res_err(IoErrorKind::StaleHandle));
                }
                // Headless VM/JIT returns `EV_NONE` (0) cleanly without blocking.
                Ok(res_ok(Value::U32(0)))
            }
            "desktopwindow_event_u32" => Ok(Value::U32(0)),
            "desktopwindow_event_f32" => Ok(Value::F32(0.0)),
            "desktopwindow_text_width" => {
                let id = val_to_u64(args.first())?;
                let Some(Value::F32(px)) = args.get(2) else {
                    return Err(TrapCode::Panic);
                };
                let width = if self.windows.contains_key(&id) {
                    val_to_string(args.get(1))?.chars().count() as f32 * px * 0.55
                } else {
                    0.0
                };
                Ok(Value::F32(width))
            }
            "desktopwindow_event_text" => Ok(bytes_to_val(b"")),
            "desktopwindow_get_size" => {
                let id = val_to_u64(args.first())?;
                match self.windows.get(&id) {
                    Some((w, h, _)) => Ok(res_ok(Value::U64((u64::from(*w) << 32) | u64::from(*h)))),
                    None => Ok(res_err(IoErrorKind::StaleHandle)),
                }
            }
            "desktopwindow_begin_frame" => Ok(res_ok(Value::U64(16_666_667))),
            "desktopwindow_clipboard_get" => {
                let id = val_to_u64(args.first())?;
                match self.windows.get(&id) {
                    Some((_, _, clip)) => Ok(res_ok(bytes_to_val(clip.as_bytes()))),
                    None => Ok(res_err(IoErrorKind::StaleHandle)),
                }
            }
            "desktopwindow_clipboard_set" => {
                let id = val_to_u64(args.first())?;
                let bytes = val_to_bytes(args.get(1))?;
                Ok(self.set_clipboard(id, &bytes))
            }
            "desktopwindow_open_file_dialog" | "desktopwindow_save_file_dialog" => {
                let id = val_to_u64(args.first())?;
                if !self.windows.contains_key(&id) {
                    return Ok(res_err(IoErrorKind::StaleHandle));
                }
                let fh = self.next_file;
                self.next_file += 1;
                let is_save = method == "desktopwindow_save_file_dialog";
                let raw_name = val_to_string(args.get(1))?;
                let display_name = raw_name.rsplit(['/', '\\']).next().unwrap_or("").to_owned();
                self.files.insert(fh, HeadlessPickedFile {
                    is_save,
                    display_name,
                    committed: Vec::new(),
                    staged: Vec::new(),
                    save_started: false,
                });
                Ok(res_ok(Value::U64(fh)))
            }
            "pickedfile_display_name" => {
                let fh = val_to_u64(args.first())?;
                match self.files.get(&fh) {
                    Some(file) => Ok(res_ok(bytes_to_val(file.display_name.as_bytes()))),
                    None => Ok(res_err(IoErrorKind::StaleHandle)),
                }
            }
            "pickedfile_read" => {
                let fh = val_to_u64(args.first())?;
                let off = val_to_u64(args.get(1))? as usize;
                let lim = val_to_u64(args.get(2))? as usize;
                match self.files.get(&fh) {
                    Some(file) if file.is_save => Ok(res_err(IoErrorKind::PermissionDenied)),
                    Some(file) => {
                        let buf = &file.committed;
                        let slice = if off >= buf.len() {
                            &[][..]
                        } else {
                            let end = buf.len().min(off.saturating_add(lim));
                            &buf[off..end]
                        };
                        Ok(res_ok(bytes_to_val(slice)))
                    }
                    None => Ok(res_err(IoErrorKind::StaleHandle)),
                }
            }
            "pickedfile_write" => {
                let fh = val_to_u64(args.first())?;
                let data = val_to_bytes(args.get(1))?;
                match self.files.get_mut(&fh) {
                    Some(file) if !file.is_save => Ok(res_err(IoErrorKind::PermissionDenied)),
                    Some(file) => {
                        let n = data.len();
                        file.save_started = true;
                        file.staged.extend_from_slice(&data);
                        Ok(res_ok(Value::U64(n as u64)))
                    }
                    None => Ok(res_err(IoErrorKind::StaleHandle)),
                }
            }
            "pickedfile_close" => {
                let fh = val_to_u64(args.first())?;
                if let Some(file) = self.files.remove(&fh) {
                    if file.is_save && file.save_started {
                        self.last_saved = file.staged;
                    }
                    Ok(res_ok(Value::Unit))
                } else {
                    Ok(res_err(IoErrorKind::StaleHandle))
                }
            }
            "desktopwindow_a11y_begin" => {
                self.a11y_nodes.clear();
                Ok(Value::Unit)
            }
            "desktopwindow_a11y_push" => {
                let id = val_to_u64(args.get(1))?;
                let name = val_to_string(args.get(5))?;
                self.a11y_nodes.push((id, name));
                Ok(Value::Unit)
            }
            "desktopwindow_menu_begin" => {
                self.menu_items.clear();
                Ok(Value::Unit)
            }
            "desktopwindow_menu_push" => {
                let id = val_to_u64(args.get(1))?;
                let label = val_to_string(args.get(3))?;
                self.menu_items.push((id, label));
                Ok(Value::Unit)
            }
            "desktopwindow_end_frame"
            | "desktopwindow_clear_color"
            | "desktopwindow_fill_rect"
            | "desktopwindow_stroke_rect"
            | "desktopwindow_draw_line"
            | "desktopwindow_fill_circle"
            | "desktopwindow_push_clip"
            | "desktopwindow_pop_clip"
            | "desktopwindow_draw_text"
            | "desktopwindow_text_input_start"
            | "desktopwindow_text_input_stop"
            | "desktopwindow_a11y_commit"
            | "desktopwindow_menu_commit" => {
                let id = val_to_u64(args.first())?;
                if self.windows.contains_key(&id) {
                    Ok(res_ok(Value::Unit))
                } else {
                    Ok(res_err(IoErrorKind::StaleHandle))
                }
            }
            _ => Err(TrapCode::MissingCapability),
        }
    }
}

/// Offline recorded provider state (zero live I/O).
pub(crate) struct RecordedCaps {
    entries: VecDeque<(String, String, Value)>,
    console: CaptureConsole,
    trace: Vec<RecordedCapCall>,
}

/// OS resources exist only for a real host.
pub(crate) struct OsProviders {
    fs: RootedOsFs,
    net: OsNet,
    h3: h3::Http3,
    clock: OsClock,
    rng: Option<OsRandom>,
    env: OsEnv,
    args: OsArgs,
    db: DbRpcClient,
    http: HttpCaps,
    net_tls: Option<NetTlsRpcClient>,
    desktop: HeadlessDesktop,
    input: ScriptedInput,
    window: VirtualWindow,
    audio: CaptureAudio,
    process_args: Option<Vec<String>>,
    // Keep the actual provider that refused the operation. Fs and Net share
    // an IoError code, and the return value alone cannot distinguish them.
    denied: std::collections::BTreeSet<(u32, &'static str)>,
}

/// Active runtime host provider suite.
pub(crate) enum HostCapabilities {
    /// OS providers with explicit narrow grants (ambient `Fs`/`Net`/`Db` denied by default).
    RealOs {
        providers: Box<OsProviders>,
        trace: Vec<RecordedCapCall>,
        io_log: Option<Vec<String>>,
    },
    /// Deterministic zero-syscall providers (`MemFs`, `LoopbackNet`, `FixedClock`, `:memory:` DB).
    Memory(Box<MemoryCaps>),
    /// Offline recorded transcript replay (zero live I/O).
    Recorded(Box<RecordedCaps>),
    /// Deterministic failing provider returning clean errors with zero OS I/O.
    Failing {
        trace: Vec<RecordedCapCall>,
    },
    /// Test-local providers. No system clock unless explicitly granted.
    TestSandbox {
        clock: Option<OsClock>,
        console: CaptureConsole,
        input: ScriptedInput,
        window: VirtualWindow,
        audio: CaptureAudio,
        trace: Vec<RecordedCapCall>,
    },
}

impl HostCapabilities {
    /// Constructs OS providers denying ambient `Fs`, `Net`, and `Db` by default.
    #[cfg(test)]
    pub(crate) fn real_os() -> Self {
        Self::RealOs {
            providers: Box::new(OsProviders {
                fs: RootedOsFs::denied(),
                net: OsNet::denied(),
                h3: h3::Http3::new(NetGrant::denied()),
                clock: OsClock::new(),
                rng: OsRandom::open().ok(),
                env: OsEnv,
                args: OsArgs,
                db: DbRpcClient::denied(),
                http: HttpCaps::default(),
                net_tls: None,
                desktop: HeadlessDesktop::new(false),
                input: ScriptedInput::default(),
                window: VirtualWindow::default(),
                audio: CaptureAudio::default(),
                process_args: None,
                denied: Default::default(),
            }),
            trace: Vec::new(),
            io_log: None,
        }
    }

    /// Constructs the configured host provider (`os`, `memory`, or `recorded`).
    pub(crate) fn from_config(cfg: &RunIoConfig) -> Result<Self, String> {
        let io_log = cfg.record_io.as_ref().map(|_| Vec::new());
        match cfg.mode {
            IoMode::Os => {
                let fs = match &cfg.fs_root {
                    Some((root, false)) => RootedOsFs::with_grant(FsGrant::rooted_rw(root))
                        .map_err(|e| format!("invalid `--grant-fs`: {e}"))?,
                    Some((root, true)) => RootedOsFs::with_grant(FsGrant::rooted_ro(root))
                        .map_err(|e| format!("invalid `--grant-fs`: {e}"))?,
                    None => RootedOsFs::denied(),
                };
                let grant = cfg.net_grant()?;
                let budget = AdmissionBudget::new(grant.max_connections, grant.max_connections.min(4));
                let net = OsNet::with_grant_and_budget(grant.clone(), budget.clone());
                let db = match &cfg.db_grant {
                    Some(g) => DbRpcClient::with_grant(g.clone()),
                    None => DbRpcClient::denied(),
                };
                let desktop_ok = std::env::var_os("SLIME_DESKTOP_HEADLESS")
                    .is_some_and(|v| !v.is_empty() && v != "0");
                let net_tls = cfg
                    .use_native_net_tls
                    .then(|| NetTlsRpcClient::new(cfg.net_grant.clone()));
                Ok(Self::RealOs {
                    providers: Box::new(OsProviders {
                        fs,
                        net,
                        h3: h3::Http3::with_budget(grant, budget),
                        clock: OsClock::new(),
                        rng: OsRandom::open().ok(),
                        env: OsEnv,
                        args: OsArgs,
                        db,
                        http: HttpCaps::default(),
                        net_tls,
                        desktop: HeadlessDesktop::new(desktop_ok),
                        input: ScriptedInput::default(),
                        window: VirtualWindow::default(),
                        audio: CaptureAudio::default(),
                        process_args: cfg.process_args.clone(),
                        denied: Default::default(),
                    }),
                    trace: Vec::new(),
                    io_log,
                })
            }
            IoMode::Memory => {
                let fs_grant = match &cfg.fs_root {
                    Some((root, false)) => FsGrant::rooted_rw(root),
                    Some((root, true)) => FsGrant::rooted_ro(root),
                    None => FsGrant::rooted_rw("/"),
                };
                let net_grant = if !cfg.net_grant.is_empty() {
                    cfg.net_grant()?
                } else {
                    NetGrant::loopback(256)
                };
                let db = match cfg.db_grant.as_deref() {
                    None | Some(":memory:") => DbRpcClient::with_grant(":memory:".to_owned()),
                    Some(other) => {
                        return Err(format!(
                            "`--io-mode memory` only supports `--grant-db :memory:` (got `{other}`)"
                        ));
                    }
                };
                Ok(Self::Memory(Box::new(MemoryCaps {
                    fs: MemFs::with_grant(fs_grant),
                    net: LoopbackNet::with_grant(net_grant),
                    clock: FixedClock::new(1_700_000_000_000, 1_000_000),
                    rng: SeededRandom::new(0x2026_0007),
                    env: MemEnv::new(),
                    args: MemArgs::new(Vec::new()),
                    console: CaptureConsole::new(),
                    db,
                    http: HttpCaps::default(),
                    desktop: HeadlessDesktop::new(true),
                    input: ScriptedInput::default(),
                    window: VirtualWindow::default(),
                    audio: CaptureAudio::default(),
                    trace: Vec::new(),
                    io_log,
                })))
            }
            IoMode::Recorded => {
                let path = cfg
                    .replay_io
                    .as_ref()
                    .ok_or_else(|| "--io-mode recorded requires `--replay-io <path>`".to_owned())?;
                let text = fs::read_to_string(path)
                    .map_err(|e| format!("failed to read replay file `{}`: {e}", path.display()))?;
                let entries = parse_io_transcript(&text)?;
                Ok(Self::Recorded(Box::new(RecordedCaps {
                    entries,
                    console: CaptureConsole::new(),
                    trace: Vec::new(),
                })))
            }
            IoMode::Failing => Ok(Self::failing()),
        }
    }

    /// Writes captured I/O transcript lines if `--record-io` was specified.
    pub(crate) fn flush_io_log(&self, cfg: &RunIoConfig) -> Result<(), String> {
        let Some(path) = &cfg.record_io else {
            return Ok(());
        };
        let log = match self {
            Self::RealOs { io_log, .. } => io_log.as_deref(),
            Self::Memory(m) => m.io_log.as_deref(),
            _ => None,
        };
        if let Some(lines) = log {
            let body = lines.join("\n") + if lines.is_empty() { "" } else { "\n" };
            fs::write(path, body)
                .map_err(|e| format!("failed to write io record `{}`: {e}", path.display()))?;
        }
        Ok(())
    }

    /// Constructs deterministic zero-syscall providers for isolated tests.
    #[cfg(test)]
    pub(crate) fn memory(seed: u64, epoch_ms: u64, fixed_dt_ns: u64) -> Self {
        Self::Memory(Box::new(MemoryCaps {
            fs: MemFs::with_grant(FsGrant::rooted_rw("/")),
            net: LoopbackNet::with_grant(NetGrant::loopback_with_dns(256)),
            clock: FixedClock::new(epoch_ms, fixed_dt_ns),
            rng: SeededRandom::new(seed),
            env: MemEnv::new(),
            args: MemArgs::new(Vec::new()),
            console: CaptureConsole::new(),
            db: DbRpcClient::with_grant(":memory:".to_owned()),
            http: HttpCaps::default(),
            desktop: HeadlessDesktop::new(true),
            input: ScriptedInput::default(),
            window: VirtualWindow::default(),
            audio: CaptureAudio::default(),
            trace: Vec::new(),
            io_log: None,
        }))
    }

    /// Constructs a deterministic failing provider returning clean errors with zero OS I/O.
    pub(crate) fn failing() -> Self {
        Self::Failing { trace: Vec::new() }
    }

    #[cfg(test)]
    pub(crate) fn test_sandbox() -> Self {
        Self::test_providers(false)
    }

    /// Construct a fresh isolated sandbox per test, including parallel workers.
    pub(crate) fn test_providers(allow_clock: bool) -> Self {
        Self::TestSandbox {
            clock: allow_clock.then(OsClock::new),
            console: CaptureConsole::new(),
            input: ScriptedInput::default(),
            window: VirtualWindow::default(),
            audio: CaptureAudio::default(),
            trace: Vec::new(),
        }
    }

    /// Explain a permission failure propagated out of the entry function.
    /// A handled error, in-memory run or replay should not suggest more access.
    pub(crate) fn report_denied_grants(&self, returned: &Value) {
        let Self::RealOs { providers, .. } = self else { return };
        let Value::Enum { variant: 1, payload, .. } = returned else { return };
        let [Value::U32(code)] = payload.as_slice() else { return };
        for (denied, hint) in &providers.denied {
            if denied == code {
                eprintln!("{hint}");
            }
        }
    }

    /// Returns recorded capability calls emitted so far.
    pub(crate) fn recorded_calls(&self) -> &[RecordedCapCall] {
        match self {
            Self::RealOs { trace, .. } | Self::TestSandbox { trace, .. } | Self::Failing { trace } => trace,
            Self::Memory(m) => &m.trace,
            Self::Recorded(r) => &r.trace,
        }
    }

    fn record(&mut self, cap: &str, method: &str, res: &Result<Value, TrapCode>) {
        match self {
            Self::RealOs { trace, io_log, .. } => {
                trace.push(RecordedCapCall { cap: cap.to_owned(), method: method.to_owned(), ok: res.is_ok() });
                if let (Some(log), Ok(v)) = (io_log.as_mut(), res) {
                    if let Some(line) = encode_io_entry(cap, method, v) {
                        log.push(line);
                    }
                }
            }
            Self::Memory(m) => {
                m.trace.push(RecordedCapCall { cap: cap.to_owned(), method: method.to_owned(), ok: res.is_ok() });
                if let (Some(log), Ok(v)) = (m.io_log.as_mut(), res) {
                    if let Some(line) = encode_io_entry(cap, method, v) {
                        log.push(line);
                    }
                }
            }
            Self::Recorded(r) => {
                r.trace.push(RecordedCapCall { cap: cap.to_owned(), method: method.to_owned(), ok: res.is_ok() });
            }
            Self::TestSandbox { trace, .. } => {
                trace.push(RecordedCapCall { cap: cap.to_owned(), method: method.to_owned(), ok: res.is_ok() });
            }
            Self::Failing { trace } => {
                trace.push(RecordedCapCall { cap: cap.to_owned(), method: method.to_owned(), ok: res.is_ok() });
            }
        }
    }
}

impl CapabilityProvider for HostCapabilities {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        if cap == "RecordCap" {
            let Some((real_cap, real_method)) = method.split_once('.') else {
                return Err(TrapCode::MissingCapability);
            };
            let val = args.first().unwrap_or(&Value::Unit);
            match self {
                Self::RealOs { trace, io_log, .. } => {
                    trace.push(RecordedCapCall {
                        cap: real_cap.to_owned(),
                        method: real_method.to_owned(),
                        ok: true,
                    });
                    if let Some(log) = io_log.as_mut() {
                        if let Some(line) = encode_io_entry(real_cap, real_method, val) {
                            log.push(line);
                        }
                    }
                }
                Self::Memory(m) => {
                    m.trace.push(RecordedCapCall {
                        cap: real_cap.to_owned(),
                        method: real_method.to_owned(),
                        ok: true,
                    });
                    if let Some(log) = m.io_log.as_mut() {
                        if let Some(line) = encode_io_entry(real_cap, real_method, val) {
                            log.push(line);
                        }
                    }
                }
                _ => {}
            }
            return Ok(Value::Unit);
        }
        let res = match self {
            Self::Failing { .. } => match cap {
                "Fs" | "Net" | "Http" | "Tls" | "Desktop" => {
                    Ok(res_err(IoErrorKind::PermissionDenied))
                }
                "Db" => Ok(db_res_err(18)),
                "Stdio" => Ok(res_err(IoErrorKind::Io)),
                _ => Err(TrapCode::MissingCapability),
            },
            Self::TestSandbox { console, input, window, audio, clock, .. } => match cap {
                "Clock" => clock.as_mut().ok_or(TrapCode::MissingCapability).and_then(|c| call_clock(c, method, args)),
                "Console" => call_console_mem(console, method, args),
                "Stdio" => call_stdio(method, args, false),
                "Input" => input.call(method, args),
                "Window" => window.call(method, args),
                "Audio" => audio.call(method, args),
                _ => Err(TrapCode::MissingCapability),
            },
            Self::Recorded(r) => match cap {
                "Console" => call_console_mem(&mut r.console, method, args),
                "Net" if method == "tcp_connect_host" || method == "tcp_connect_host_phased" => {
                    let recorded_dns = match r.entries.front() {
                        Some((rcap, rmethod, _)) if rcap == "Net" && rmethod == "dns_lookup" => {
                            r.entries.pop_front().map(|(_, _, v)| v)
                        }
                        _ => None,
                    };
                    let val = match r.entries.pop_front() {
                        Some((rcap, rmethod, val)) if rcap == "Net" && rmethod == method => val,
                        _ => return Err(TrapCode::MissingCapability),
                    };
                    if let (Some(dns_val), Value::Enum { variant: 0, .. }) = (recorded_dns, &val) {
                        verify_recorded_dns_public(&dns_val)?;
                    }
                    Ok(val)
                }
                _ => match r.entries.pop_front() {
                    Some((rcap, rmethod, val)) if rcap == cap && rmethod == method => Ok(val),
                    _ => Err(TrapCode::MissingCapability),
                },
            },
            Self::RealOs { providers, io_log, .. } => {
                let OsProviders { fs, net, clock, rng, env, args: os_args, db, http, net_tls, desktop, input, window, audio, process_args, .. } = providers.as_mut();
                match cap {
                    "Fs" => call_fs_handle(fs, method, args),
                    "Desktop" => desktop.call(method, args),
                    "Http" => http.call(method, args),
                    "Tls" => net_tls
                        .as_mut()
                        .map_or(Err(TrapCode::MissingCapability), |rpc| call_tls_rpc(rpc, method, args)),
                    "Net" if method.starts_with("h3_") => providers.h3.call(method, args),
                    "Net" if net_tls.is_some() => call_net_rpc(net_tls.as_mut().expect("checked"), method, args),
                    "Net" if method == "resolve_host" => {
                        let host = val_to_string(args.first())?;
                        Ok(match net.resolve_host(&host) {
                            Ok(a) => res_ok(pack_sockaddr_val(a)),
                            Err(e) => res_err(e.kind),
                        })
                    }
                    "Net" if method == "tcp_connect_host" || method == "tcp_connect_host_phased" => {
                        let (res, dns_ips) = if method == "tcp_connect_host_phased" {
                            call_net_connect_host_phased_os(net, clock, args)
                        } else {
                            call_net_connect_host_os(net, clock, args)
                        };
                        if let (Some(log), Some(ips)) = (io_log.as_mut(), dns_ips) {
                            log.push(encode_dns_lookup(&ips));
                        }
                        res
                    }
                    "Net" => call_net_handle(net, clock, true, method, args),
                    "Clock" => call_clock(clock, method, args),
                    "Db" => call_db(db, true, method, args),
                    "Random" => rng.as_mut().map_or(Err(TrapCode::MissingCapability), |r| call_random(r, method)),
                    "Env" => call_env(env, method, args),
                    "Args" => call_args(os_args, method),
                    "Console" => call_console_os(method, args),
                    "Stdio" => call_stdio(method, args, true),
                    "Process" => call_process_os(method, args, process_args.as_deref()),
                    "Input" => input.call(method, args),
                    "Window" => window.call(method, args),
                    "Audio" => audio.call(method, args),
                    _ => Err(TrapCode::MissingCapability),
                }
            }
            Self::Memory(m) => match cap {
                "Net" if method.starts_with("h3_") => Ok(res_err(IoErrorKind::NotSupported)),
                "Fs" => call_fs_mem(&mut m.fs, method, args),
                "Desktop" => m.desktop.call(method, args),
                "Http" => m.http.call(method, args),
                "Net" if method == "resolve_host" => {
                    let host = val_to_string(args.first())?;
                    Ok(match m.net.resolve_host(&host) {
                        Ok(a) => res_ok(pack_sockaddr_val(a)),
                        Err(e) => res_err(e.kind),
                    })
                }
                "Net" if method == "tcp_connect_host" || method == "tcp_connect_host_phased" => {
                    let (res, dns_ips) = call_net_connect_host_mem(&mut m.net, args);
                    if let (Some(log), Some(ips)) = (m.io_log.as_mut(), dns_ips) {
                        log.push(encode_dns_lookup(&ips));
                    }
                    res
                }
                "Net" => call_net_mem(&mut m.net, &mut m.clock, method, args),
                "Clock" => call_clock(&mut m.clock, method, args),
                "Db" => call_db(&mut m.db, false, method, args),
                "Random" => call_random(&mut m.rng, method),
                "Env" => call_env(&m.env, method, args),
                "Args" => call_args(&m.args, method),
                "Console" => call_console_mem(&mut m.console, method, args),
                "Stdio" => call_stdio(method, args, false),
                "Process" => call_process_mem(&m.args, &m.env, method, args),
                "Input" => m.input.call(method, args),
                "Window" => m.window.call(method, args),
                "Audio" => m.audio.call(method, args),
                _ => Err(TrapCode::MissingCapability),
            },
        };
        if let (Self::RealOs { providers, .. }, Ok(Value::Enum { variant: 1, payload, .. })) = (&mut *self, &res) {
            if let [Value::U32(code)] = payload.as_slice() {
                let hint = match cap {
                    "Fs" if *code == IoErrorKind::PermissionDenied as u32 =>
                        Some("Fs returned IoError.PermissionDenied. Check --grant-fs DIR and whether --grant-fs-ro blocks writes."),
                    "Net" if *code == IoErrorKind::PermissionDenied as u32 =>
                        Some("Net returned IoError.PermissionDenied. Check --grant-net listen:IP:PORT, connect:HOST:PORT, 127.0.0.1:PORT, or loopback."),
                    "Db" if slime_check::Ty::DbError.error_code("PermissionDenied") == Some(*code) =>
                        Some("Db returned DbError.PermissionDenied. Check --grant-db PATH."),
                    _ => None,
                };
                if let Some(message) = hint {
                    providers.denied.insert((*code, message));
                }
            }
        }
        self.record(cap, method, &res);
        res
    }

    fn net_poll_plan(&mut self, method: &str, args: &[Value]) -> Option<Vec<(u64, i32, u8)>> {
        let Self::RealOs { providers, .. } = self else {
            return None;
        };
        if providers.net_tls.is_some() {
            return None;
        }
        let handle = match args.first() {
            Some(Value::U64(value)) => *value,
            _ => return None,
        };
        let (fd, events) = match method {
            "tcplistener_accept" => (
                providers.net.poll_fd_listener(ListenerHandle(HandleId(handle)))?,
                1u8,
            ),
            "tcpstream_read_into" => (
                providers.net.poll_fd_stream(StreamHandle(HandleId(handle)), false)?,
                1u8,
            ),
            "tcpstream_write" => (
                providers.net.poll_fd_stream(StreamHandle(HandleId(handle)), true)?,
                2u8,
            ),
            "tcpstream_poll_ready" => {
                let interest = match args.get(1) {
                    Some(Value::U32(value)) => *value,
                    Some(Value::U64(value)) => *value as u32,
                    _ => return None,
                };
                let mut events = 0u8;
                if interest & (slime_io::ready::READ | slime_io::ready::HUP | slime_io::ready::ERROR)
                    != 0
                {
                    events |= 1;
                }
                if interest & slime_io::ready::WRITE != 0 {
                    events |= 2;
                }
                if events == 0 {
                    return None;
                }
                (
                    providers.net.poll_fd_stream(StreamHandle(HandleId(handle)), false)?,
                    events,
                )
            }
            _ => return None,
        };
        Some(vec![(0, fd, events)])
    }

    fn net_wait_poll_plan(
        &mut self,
        listener: u64,
        streams: &[u64],
    ) -> Option<Vec<(u64, i32, u8)>> {
        let Self::RealOs { providers, .. } = self else {
            return None;
        };
        if providers.net_tls.is_some() {
            return None;
        }
        let mut plan = Vec::new();
        if listener != 0 {
            let fd = providers
                .net
                .poll_fd_listener(ListenerHandle(HandleId(listener)))?;
            plan.push((0, fd, 1));
        }
        for (index, &handle) in streams.iter().enumerate() {
            if handle == 0 {
                continue;
            }
            let fd = providers
                .net
                .poll_fd_stream(StreamHandle(HandleId(handle)), false)?;
            plan.push(((index as u64) + 1, fd, 1));
        }
        Some(plan)
    }

    fn clock_now_ns(&mut self) -> Option<u64> {
        match self {
            Self::RealOs { providers, .. } => Some(providers.clock.now_ns()),
            Self::Memory(m) => Some(m.clock.now_ns()),
            Self::TestSandbox { clock, .. } => clock.as_mut().map(ClockCap::now_ns),
            Self::Recorded(_) | Self::Failing { .. } => None,
        }
    }

    fn is_virtual_clock(&self) -> bool {
        matches!(self, Self::Memory(_))
    }

    fn advance_virtual_clock_to(&mut self, target_ns: u64) -> bool {
        let Self::Memory(m) = self else {
            return false;
        };
        let cur = m.clock.now_ns();
        if target_ns > cur {
            m.clock.advance_ns(target_ns - cur);
            true
        } else {
            false
        }
    }

    fn try_call_net_in_task(
        &mut self,
        _task_id: u32,
        method: &str,
        args: &[Value],
    ) -> Option<Result<Option<Value>, TrapCode>> {
        let dl_idx = match method {
            "tcp_connect" | "tcplistener_accept" => 1,
            "tcpstream_read_into" | "tcpstream_write" | "tcpstream_poll_ready" => 2,
            _ => return None,
        };
        let mut poll_args = args.to_vec();
        if let Some(slot) = poll_args.get_mut(dl_idx) {
            *slot = Value::U64(0);
        }
        let is_poll_ready = method == "tcpstream_poll_ready";
        let res = match self {
            Self::RealOs { providers, .. } if providers.net_tls.is_none() => {
                call_net_handle(&mut providers.net, &mut providers.clock, false, method, &poll_args)
            }
            Self::Memory(m) => call_net_mem(&mut m.net, &mut m.clock, method, &poll_args),
            _ => return None,
        };
        match res {
            Ok(Value::Enum { variant: 1, ref payload, .. })
                if matches!(
                    payload.first(),
                    Some(Value::U32(c))
                        if *c == IoErrorKind::WouldBlock as u32
                            || (is_poll_ready && *c == IoErrorKind::TimedOut as u32)
                ) =>
            {
                Some(Ok(None))
            }
            Ok(val) => {
                let r = Ok(val);
                self.record("Net", method, &r);
                Some(r.map(Some))
            }
            Err(code) => {
                let r: Result<Value, TrapCode> = Err(code);
                self.record("Net", method, &r);
                Some(Err(code))
            }
        }
    }

    fn wait_external_event(&mut self, timeout_ns: Option<u64>) -> bool {
        let Self::RealOs { .. } = self else {
            return false;
        };
        let sleep_ns = timeout_ns.unwrap_or(500_000).min(1_000_000);
        if sleep_ns > 0 {
            std::thread::sleep(std::time::Duration::from_nanos(sleep_ns));
        }
        true
    }
}

fn res_ok(v: Value) -> Value {
    Value::Enum { id: EnumId(0), variant: 0, payload: vec![v] }
}

fn res_err(code: IoErrorKind) -> Value {
    Value::Enum { id: EnumId(0), variant: 1, payload: vec![Value::U32(code as u32)] }
}

fn db_res_err(code: u32) -> Value {
    Value::Enum { id: EnumId(0), variant: 1, payload: vec![Value::U32(code)] }
}

fn i32_res_err(code: i32) -> Value {
    Value::Enum { id: EnumId(0), variant: 1, payload: vec![Value::I32(code)] }
}

fn pack_sockaddr_val(a: SocketAddr) -> Value {
    Value::Tuple(vec![Value::U32(u32::from_be_bytes(a.ip)), Value::U32(u32::from(a.port))])
}

fn parse_sockaddr_val(v: Option<&Value>) -> Result<SocketAddr, TrapCode> {
    match v {
        Some(Value::Tuple(elems)) if elems.len() == 2 => {
            let ip = val_to_u64(elems.first())? as u32;
            let port = val_to_u64(elems.get(1))?;
            if port > 65535 {
                return Err(TrapCode::Panic);
            }
            Ok(SocketAddr::new(ip.to_be_bytes(), port as u16))
        }
        _ => parse_addr(v),
    }
}

fn open_mode_from_bits(bits: u32) -> OpenMode {
    OpenMode {
        read: (bits & 1) != 0,
        write: (bits & 2) != 0,
        create: (bits & 4) != 0,
        truncate: (bits & 8) != 0,
        append: (bits & 16) != 0,
    }
}

fn call_fs_handle<F: FsHandleCap>(fs: &mut F, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "exists" => {
            let path = val_to_string(args.first())?;
            Ok(match fs.exists_rooted(&path) {
                Ok(found) => res_ok(Value::Bool(found)),
                Err(e) => res_err(e.kind),
            })
        }
        "read_bytes" => {
            let path = val_to_string(args.first())?;
            Ok(match fs.read_bytes_rooted(&path) {
                Ok(data) => res_ok(bytes_to_val(&data)),
                Err(e) => res_err(e.kind),
            })
        }
        "write_atomic" => {
            let path = val_to_string(args.first())?;
            let data = val_to_bytes(args.get(1))?;
            Ok(match fs.write_atomic_rooted(&path, &data) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "open" => {
            let path = val_to_string(args.first())?;
            let mode = open_mode_from_bits(val_to_u64(args.get(1))? as u32);
            Ok(match fs.open_file(&path, mode) {
                Ok(h) => res_ok(Value::U64(h.0.raw())),
                Err(e) => res_err(e.kind),
            })
        }
        "file_read_into" => {
            let h = FileHandle(HandleId(val_to_u64(args.first())?));
            let cap = (val_to_u64(args.get(1))? as usize).min(1_048_576);
            let mut buf = vec![0u8; cap];
            Ok(match fs.read_file(h, &mut buf) {
                Ok(n) => res_ok(bytes_to_val(&buf[..n])),
                Err(e) => res_err(e.kind),
            })
        }
        "file_write" => {
            let h = FileHandle(HandleId(val_to_u64(args.first())?));
            let data = val_to_bytes(args.get(1))?;
            Ok(match fs.write_file(h, &data) {
                Ok(n) => res_ok(Value::U64(n as u64)),
                Err(e) => res_err(e.kind),
            })
        }
        "file_sync" => {
            let h = FileHandle(HandleId(val_to_u64(args.first())?));
            Ok(match fs.sync_file(h) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "file_close" => {
            let h = FileHandle(HandleId(val_to_u64(args.first())?));
            Ok(match fs.close_file(h) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "stat" => {
            let path = val_to_string(args.first())?;
            Ok(match fs.stat_path(&path) {
                Ok(m) => res_ok(Value::Tuple(vec![
                    Value::U64(m.token.path_hash),
                    Value::U64(m.token.dev_inode),
                    Value::U64(m.token.size),
                    Value::U64(m.token.mtime_ns),
                ])),
                Err(e) => res_err(e.kind),
            })
        }
        "rename" => {
            let from = val_to_string(args.first())?;
            let to = val_to_string(args.get(1))?;
            Ok(match fs.rename_rooted(&from, &to) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "sync_dir" => {
            let path = val_to_string(args.first())?;
            Ok(match fs.sync_dir(&path) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "remove" => {
            let path = val_to_string(args.first())?;
            Ok(match fs.remove_rooted(&path) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "mkdir_all" | "mkdir_p" => {
            let path = val_to_string(args.first())?;
            let result = if method == "mkdir_p" { fs.mkdir_p_rooted(&path) } else { fs.mkdir_all_rooted(&path) };
            Ok(match result {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "read_dir" => {
            let path = val_to_string(args.first())?;
            Ok(match fs.read_dir_rooted(&path) {
                Ok(names) => res_ok(Value::Array(
                    names.into_iter().map(|n| bytes_to_val(n.as_bytes())).collect(),
                )),
                Err(e) => res_err(e.kind),
            })
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_fs_mem(fs: &mut MemFs, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "open" | "file_read_into" | "file_write" | "file_sync" | "file_close"
        | "stat" | "rename" | "sync_dir" | "remove" | "mkdir_all" | "read_dir"
        | "exists" | "read_bytes" | "write_atomic" | "mkdir_p" => {
            call_fs_handle(fs, method, args)
        }
        _ => call_fs_legacy(fs, method, args),
    }
}

fn wait_until_deadline<T, C: ClockCap>(
    clock: &mut C,
    allow_sleep: bool,
    dl: u64,
    mut op: impl FnMut() -> slime_io::IoResult<T>,
) -> slime_io::IoResult<T> {
    loop {
        match op() {
            Err(e) if e.kind == IoErrorKind::WouldBlock => {
                if dl == 0 {
                    return Err(e);
                }
                if dl != u64::MAX {
                    let now = clock.now_ns();
                    if now >= dl {
                        return Err(slime_io::IoError::new(IoErrorKind::TimedOut, "deadline exceeded"));
                    }
                    if !allow_sleep {
                        return Err(e);
                    }
                    let rem = dl - now;
                    std::thread::sleep(std::time::Duration::from_nanos(rem.min(1_000_000)));
                } else if allow_sleep {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                } else {
                    return Err(e);
                }
            }
            other => return other,
        }
    }
}

fn encode_dns_lookup(ips: &[std::net::IpAddr]) -> String {
    let text = ips
        .iter()
        .map(|ip| ip.to_string())
        .collect::<Vec<_>>()
        .join(",");
    format!("Net\tdns_lookup\tEB:{}", to_hex(text.as_bytes()))
}

fn verify_recorded_dns_public(dns_val: &Value) -> Result<(), TrapCode> {
    let Value::Enum { variant: 0, payload, .. } = dns_val else {
        return Err(TrapCode::MissingCapability);
    };
    let text = val_to_string(payload.first())?;
    let mut saw_ip = false;
    for part in text.split(',').filter(|s| !s.is_empty()) {
        let ip: std::net::IpAddr = part.parse().map_err(|_| TrapCode::MissingCapability)?;
        if slime_io::is_forbidden_resolved_ip(ip) {
            return Err(TrapCode::MissingCapability);
        }
        saw_ip = true;
    }
    if saw_ip { Ok(()) } else { Err(TrapCode::MissingCapability) }
}

fn parse_host_port_dl(args: &[Value]) -> Result<(String, Result<u16, IoErrorKind>, u64), TrapCode> {
    let host = val_to_string(args.first())?;
    let port_u64 = val_to_u64(args.get(1))?;
    let dl = val_to_u64(args.get(2))?;
    let port = if port_u64 == 0 || port_u64 > 65535 {
        Err(IoErrorKind::InvalidInput)
    } else {
        Ok(port_u64 as u16)
    };
    Ok((host, port, dl))
}

fn call_net_connect_host_os(
    net: &mut OsNet,
    clock: &mut OsClock,
    args: &[Value],
) -> (Result<Value, TrapCode>, Option<Vec<std::net::IpAddr>>) {
    let (host, port_res, dl) = match parse_host_port_dl(args) {
        Ok(t) => t,
        Err(e) => return (Err(e), None),
    };
    let port = match port_res {
        Ok(p) => p,
        Err(kind) => return (Ok(res_err(kind)), None),
    };
    let (res, ips) = net.connect_tcp_host_recorded(&host, port, Deadline::at_ns(dl), clock);
    let val = match res {
        Ok(h) => res_ok(Value::U64(h.0.raw())),
        Err(e) => res_err(e.kind),
    };
    (Ok(val), ips)
}

fn call_net_connect_host_phased_os(
    net: &mut OsNet,
    clock: &mut OsClock,
    args: &[Value],
) -> (Result<Value, TrapCode>, Option<Vec<std::net::IpAddr>>) {
    let (host, port_res, dns_dl) = match parse_host_port_dl(args) {
        Ok(t) => t,
        Err(e) => return (Err(e), None),
    };
    let conn_timeout_ns = match val_to_u64(args.get(3)) {
        Ok(v) => v,
        Err(e) => return (Err(e), None),
    };
    let port = match port_res {
        Ok(p) => p,
        Err(kind) => return (Ok(res_err(kind)), None),
    };
    let (res, ips) =
        net.connect_tcp_host_phased_recorded(&host, port, Deadline::at_ns(dns_dl), conn_timeout_ns, clock);
    let val = match res {
        Ok(h) => res_ok(Value::U64(h.0.raw())),
        Err(e) => res_err(e.kind),
    };
    (Ok(val), ips)
}

fn call_net_connect_host_mem(
    net: &mut LoopbackNet,
    args: &[Value],
) -> (Result<Value, TrapCode>, Option<Vec<std::net::IpAddr>>) {
    let (host, port_res, _) = match parse_host_port_dl(args) {
        Ok(t) => t,
        Err(e) => return (Err(e), None),
    };
    let port = match port_res {
        Ok(p) => p,
        Err(kind) => return (Ok(res_err(kind)), None),
    };
    let (res, ips) = net.connect_tcp_host_recorded(&host, port);
    let val = match res {
        Ok(h) => res_ok(Value::U64(h.0.raw())),
        Err(e) => res_err(e.kind),
    };
    (Ok(val), ips)
}

fn call_net_handle<N: NetHandleCap, C: ClockCap>(
    net: &mut N,
    clock: &mut C,
    allow_sleep: bool,
    method: &str,
    args: &[Value],
) -> Result<Value, TrapCode> {
    match method {
        "tcp_listen" => {
            let addr = parse_sockaddr_val(args.first())?;
            Ok(match net.bind_tcp(addr) {
                Ok(h) => res_ok(Value::U64(h.0.raw())),
                Err(e) => res_err(e.kind),
            })
        }
        "tcp_listen_addr" => {
            let addr = val_to_string(args.first())?;
            Ok(match net.bind_tcp_addr(&addr) {
                Ok(h) => res_ok(Value::U64(h.0.raw())),
                Err(e) => res_err(e.kind),
            })
        }
        "tcp_connect" => {
            let addr = parse_sockaddr_val(args.first())?;
            let dl = val_to_u64(args.get(1))?;
            Ok(match wait_until_deadline(clock, allow_sleep, dl, || net.connect_tcp(addr)) {
                Ok(h) => res_ok(Value::U64(h.0.raw())),
                Err(e) => res_err(e.kind),
            })
        }
        "tcplistener_local_addr" => {
            let h = ListenerHandle(HandleId(val_to_u64(args.first())?));
            Ok(match net.listener_local_addr(h) {
                Ok(a) => res_ok(pack_sockaddr_val(a)),
                Err(e) => res_err(e.kind),
            })
        }
        "tcpstream_peer_addr" => {
            let h = StreamHandle(HandleId(val_to_u64(args.first())?));
            Ok(match net.stream_peer_addr(h) {
                Ok(a) => res_ok(pack_sockaddr_val(a)),
                Err(e) => res_err(e.kind),
            })
        }
        "tcplistener_accept" => {
            let h = ListenerHandle(HandleId(val_to_u64(args.first())?));
            let dl = val_to_u64(args.get(1))?;
            Ok(match wait_until_deadline(clock, allow_sleep, dl, || net.accept_tcp(h)) {
                Ok((s, peer)) => res_ok(Value::Tuple(vec![Value::U64(s.0.raw()), pack_sockaddr_val(peer)])),
                Err(e) => res_err(e.kind),
            })
        }
        "tcplistener_close" => {
            let h = ListenerHandle(HandleId(val_to_u64(args.first())?));
            Ok(match net.close_listener(h) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "tcpstream_read_into" => {
            let h = StreamHandle(HandleId(val_to_u64(args.first())?));
            let cap = (val_to_u64(args.get(1))? as usize).min(1_048_576);
            let dl = val_to_u64(args.get(2))?;
            let mut buf = vec![0u8; cap];
            Ok(match wait_until_deadline(clock, allow_sleep, dl, || net.read_stream(h, &mut buf)) {
                Ok(n) => res_ok(bytes_to_val(&buf[..n])),
                Err(e) => res_err(e.kind),
            })
        }
        "tcpstream_write" => {
            let h = StreamHandle(HandleId(val_to_u64(args.first())?));
            let data = val_to_bytes(args.get(1))?;
            let dl = val_to_u64(args.get(2))?;
            Ok(match wait_until_deadline(clock, allow_sleep, dl, || net.write_stream(h, &data)) {
                Ok(n) => res_ok(Value::U64(n as u64)),
                Err(e) => res_err(e.kind),
            })
        }
        "tcpstream_poll_ready" => {
            let h = StreamHandle(HandleId(val_to_u64(args.first())?));
            let interest = val_to_u64(args.get(1))? as u32;
            let dl = Deadline::at_ns(val_to_u64(args.get(2))?);
            let cancel = CancelToken::new();
            Ok(match net.poll_ready(h, interest, dl, clock, &cancel) {
                Ok(ev) => res_ok(Value::U32(ev)),
                Err(e) => res_err(e.kind),
            })
        }
        "tcpstream_shutdown_write" => {
            let h = StreamHandle(HandleId(val_to_u64(args.first())?));
            Ok(match net.shutdown_write(h) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        "tcpstream_close" => {
            let h = StreamHandle(HandleId(val_to_u64(args.first())?));
            Ok(match net.close_stream(h) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e.kind),
            })
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_net_mem<C: ClockCap>(
    net: &mut LoopbackNet,
    clock: &mut C,
    method: &str,
    args: &[Value],
) -> Result<Value, TrapCode> {
    match method {
        "tcp_listen" | "tcp_listen_addr" | "tcp_connect" | "tcplistener_local_addr"
        | "tcplistener_accept" | "tcplistener_close" | "tcpstream_peer_addr" | "tcpstream_read_into"
        | "tcpstream_write" | "tcpstream_poll_ready" | "tcpstream_shutdown_write"
        | "tcpstream_close" => {
            call_net_handle(net, clock, false, method, args)
        }
        _ => call_net(net, method, args),
    }
}

fn call_net_rpc(rpc: &mut NetTlsRpcClient, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    let mut pay = Vec::new();
    let rd_u64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap_or([0; 8]));
    let rd_u32 = |b: &[u8], off: usize| u32::from_le_bytes(b[off..off + 4].try_into().unwrap_or([0; 4]));
    let dl_of = |v: Option<&Value>| -> Result<u64, TrapCode> {
        Ok(DbRpcClient::translate_deadline(val_to_u64(v)?))
    };
    let res = match method {
        "tcp_listen" => {
            let a = parse_sockaddr_val(args.first())?;
            pay.extend_from_slice(&u32::from_be_bytes(a.ip).to_le_bytes());
            pay.extend_from_slice(&u32::from(a.port).to_le_bytes());
            match rpc.call(1, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcp_listen_addr" => {
            pay.extend_from_slice(&val_to_bytes(args.first())?);
            match rpc.call(2, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcp_connect" => {
            let a = parse_sockaddr_val(args.first())?;
            pay.extend_from_slice(&u32::from_be_bytes(a.ip).to_le_bytes());
            pay.extend_from_slice(&u32::from(a.port).to_le_bytes());
            pay.extend_from_slice(&dl_of(args.get(1))?.to_le_bytes());
            match rpc.call(3, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcp_connect_host" => {
            let (host, port_res, dl) = parse_host_port_dl(args)?;
            let port = match port_res {
                Ok(p) => p,
                Err(kind) => return Ok(res_err(kind)),
            };
            pay.extend_from_slice(&u32::from(port).to_le_bytes());
            pay.extend_from_slice(&DbRpcClient::translate_deadline(dl).to_le_bytes());
            pay.extend_from_slice(host.as_bytes());
            match rpc.call(4, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcp_connect_host_phased" => {
            let (host, port_res, dns_dl) = parse_host_port_dl(args)?;
            let conn_timeout_ns = val_to_u64(args.get(3))?;
            let port = match port_res {
                Ok(p) => p,
                Err(kind) => return Ok(res_err(kind)),
            };
            pay.extend_from_slice(&u32::from(port).to_le_bytes());
            pay.extend_from_slice(&DbRpcClient::translate_deadline(dns_dl).to_le_bytes());
            pay.extend_from_slice(&conn_timeout_ns.to_le_bytes());
            pay.extend_from_slice(host.as_bytes());
            match rpc.call(14, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcpstream_peer_addr" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(13, &pay) {
                Ok((0, b)) => res_ok(Value::Tuple(vec![Value::U32(rd_u32(&b, 0)), Value::U32(rd_u32(&b, 4))])),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "resolve_host" => res_err(IoErrorKind::NotSupported),
        "tcplistener_local_addr" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(5, &pay) {
                Ok((0, b)) => res_ok(Value::Tuple(vec![Value::U32(rd_u32(&b, 0)), Value::U32(rd_u32(&b, 4))])),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcplistener_accept" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&dl_of(args.get(1))?.to_le_bytes());
            match rpc.call(6, &pay) {
                Ok((0, b)) => res_ok(Value::Tuple(vec![
                    Value::U64(rd_u64(&b, 0)),
                    Value::Tuple(vec![Value::U32(rd_u32(&b, 8)), Value::U32(rd_u32(&b, 12))]),
                ])),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcplistener_close" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(7, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcpstream_read_into" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(1))?.min(1_048_576) as u32).to_le_bytes());
            pay.extend_from_slice(&dl_of(args.get(2))?.to_le_bytes());
            match rpc.call(8, &pay) {
                Ok((0, b)) => res_ok(bytes_to_val(&b)),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcpstream_write" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&dl_of(args.get(2))?.to_le_bytes());
            pay.extend_from_slice(&val_to_bytes(args.get(1))?);
            match rpc.call(9, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcpstream_poll_ready" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(1))? as u32).to_le_bytes());
            pay.extend_from_slice(&dl_of(args.get(2))?.to_le_bytes());
            match rpc.call(10, &pay) {
                Ok((0, b)) => res_ok(Value::U32(rd_u32(&b, 0))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcpstream_shutdown_write" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(11, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "tcpstream_close" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(12, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        _ => return Err(TrapCode::MissingCapability),
    };
    Ok(res)
}

fn call_tls_rpc(rpc: &mut NetTlsRpcClient, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    let mut pay = Vec::new();
    let rd_u64 = |b: &[u8], off: usize| u64::from_le_bytes(b[off..off + 8].try_into().unwrap_or([0; 8]));
    let rd_u32 = |b: &[u8], off: usize| u32::from_le_bytes(b[off..off + 4].try_into().unwrap_or([0; 4]));
    let res = match method {
        "server_ctx" => {
            let cert = val_to_bytes(args.first())?;
            let key = val_to_bytes(args.get(1))?;
            let min_v = val_to_u64(args.get(2))? as u32;
            let alpn = val_to_bytes(args.get(3))?;
            pay.extend_from_slice(&min_v.to_le_bytes());
            pay.extend_from_slice(&(cert.len() as u32).to_le_bytes());
            pay.extend_from_slice(&(key.len() as u32).to_le_bytes());
            pay.extend_from_slice(&cert);
            pay.extend_from_slice(&key);
            pay.extend_from_slice(&alpn);
            match rpc.call(20, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "client_ctx" => {
            let ca = val_to_bytes(args.first())?;
            let use_sys = u8::from(val_to_bool(args.get(1))?);
            let min_v = val_to_u64(args.get(2))? as u32;
            let alpn = val_to_bytes(args.get(3))?;
            pay.extend_from_slice(&min_v.to_le_bytes());
            pay.push(use_sys);
            pay.extend_from_slice(&(ca.len() as u32).to_le_bytes());
            pay.extend_from_slice(&ca);
            pay.extend_from_slice(&alpn);
            match rpc.call(21, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsserverctx_rotate" => {
            let cert = val_to_bytes(args.get(1))?;
            let key = val_to_bytes(args.get(2))?;
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&(cert.len() as u32).to_le_bytes());
            pay.extend_from_slice(&cert);
            pay.extend_from_slice(&key);
            match rpc.call(22, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsserverctx_epoch" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(23, &pay) {
                Ok((0, b)) => Value::U64(rd_u64(&b, 0)),
                _ => Value::U64(0),
            }
        }
        "tlsserverctx_accept" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&val_to_u64(args.get(1))?.to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(2))? as u32).to_le_bytes());
            match rpc.call(24, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsserverctx_free" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(25, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsclientctx_connect" => {
            let sni = val_to_bytes(args.get(2))?;
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&val_to_u64(args.get(1))?.to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(3))? as u32).to_le_bytes());
            pay.extend_from_slice(&sni);
            match rpc.call(26, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsclientctx_free" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(27, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsstream_read_into" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(1))?.min(1_048_576) as u32).to_le_bytes());
            match rpc.call(28, &pay) {
                Ok((0, b)) => res_ok(bytes_to_val(&b)),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsstream_write" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&val_to_bytes(args.get(1))?);
            match rpc.call(29, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b, 0))),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsstream_set_timeout" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(1))? as u32).to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(2))? as u32).to_le_bytes());
            match rpc.call(30, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsstream_poll_ready" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            pay.extend_from_slice(&(val_to_u64(args.get(1))? as u32).to_le_bytes());
            pay.extend_from_slice(&DbRpcClient::translate_deadline(val_to_u64(args.get(2))?).to_le_bytes());
            match rpc.call(35, &pay) {
                Ok((0, b)) => res_ok(Value::U32(rd_u32(&b, 0))),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsstream_shutdown" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(31, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        "tlsstream_version" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(32, &pay) {
                Ok((0, b)) => Value::U32(rd_u32(&b, 0)),
                _ => Value::U32(0),
            }
        }
        "tlsstream_alpn" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(33, &pay) {
                Ok((0, b)) => bytes_to_val(&b),
                _ => bytes_to_val(b""),
            }
        }
        "tlsstream_close" => {
            pay.extend_from_slice(&val_to_u64(args.first())?.to_le_bytes());
            match rpc.call(34, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) => i32_res_err(rc as i32),
                Err(_) => i32_res_err(-4),
            }
        }
        _ => return Err(TrapCode::MissingCapability),
    };
    Ok(res)
}

fn call_db(db: &mut DbRpcClient, translate_dl: bool, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    let mut pay = Vec::new();
    let push_u64 = |buf: &mut Vec<u8>, v: u64| buf.extend_from_slice(&v.to_le_bytes());
    let dl_of = |v: Option<&Value>| -> Result<u64, TrapCode> {
        let raw = val_to_u64(v)?;
        Ok(if translate_dl { DbRpcClient::translate_deadline(raw) } else if raw == 0 || raw == u64::MAX { raw } else { 1 })
    };
    let push_u32 = |buf: &mut Vec<u8>, v: u32| buf.extend_from_slice(&v.to_le_bytes());
    let push_i32 = |buf: &mut Vec<u8>, v: i32| buf.extend_from_slice(&v.to_le_bytes());
    let rd_u64 = |b: &[u8]| u64::from_le_bytes(b[0..8].try_into().unwrap_or([0; 8]));
    let rd_u32 = |b: &[u8]| u32::from_le_bytes(b[0..4].try_into().unwrap_or([0; 4]));
    let res = match method {
        "open" => {
            let p = val_to_bytes(args.first())?;
            push_u64(&mut pay, dl_of(args.get(1))?);
            pay.extend_from_slice(&p);
            match db.call(1, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbconn_prepare" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            pay.extend_from_slice(&val_to_bytes(args.get(1))?);
            match db.call(2, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbconn_begin_tx" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u64(&mut pay, dl_of(args.get(1))?);
            match db.call(3, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbconn_set_busy_deadline" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u64(&mut pay, dl_of(args.get(1))?);
            match db.call(4, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbconn_schema_version" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            match db.call(5, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbconn_close" | "dbstmt_finalize" | "dbtx_commit" | "dbtx_rollback" | "dbrows_free" => {
            let op = match method {
                "dbconn_close" => 6,
                "dbstmt_finalize" => 14,
                "dbtx_commit" => 15,
                "dbtx_rollback" => 16,
                _ => 24,
            };
            push_u64(&mut pay, val_to_u64(args.first())?);
            match db.call(op, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbstmt_bind_i64" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_i32(&mut pay, val_to_i64(args.get(1))? as i32);
            pay.extend_from_slice(&val_to_i64(args.get(2))?.to_le_bytes());
            match db.call(7, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbstmt_bind_f64" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_i32(&mut pay, val_to_i64(args.get(1))? as i32);
            let Some(Value::F64(f)) = args.get(2) else { return Err(TrapCode::Panic); };
            pay.extend_from_slice(&f.to_le_bytes());
            match db.call(8, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbstmt_bind_text" | "dbstmt_bind_blob" => {
            let op = if method == "dbstmt_bind_text" { 9 } else { 10 };
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_i32(&mut pay, val_to_i64(args.get(1))? as i32);
            pay.extend_from_slice(&val_to_bytes(args.get(2))?);
            match db.call(op, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbstmt_bind_null" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_i32(&mut pay, val_to_i64(args.get(1))? as i32);
            match db.call(11, &pay) {
                Ok((0, _)) => res_ok(Value::Unit),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbstmt_query" | "dbstmt_exec" => {
            let op = if method == "dbstmt_query" { 12 } else { 13 };
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u64(&mut pay, dl_of(args.get(1))?);
            match db.call(op, &pay) {
                Ok((0, b)) => res_ok(Value::U64(rd_u64(&b))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbrows_col_count" | "dbrows_row_count" => {
            let op = if method == "dbrows_col_count" { 17 } else { 18 };
            push_u64(&mut pay, val_to_u64(args.first())?);
            match db.call(op, &pay) {
                Ok((0, b)) => Value::U32(rd_u32(&b)),
                _ => Value::U32(0),
            }
        }
        "dbrows_col_name" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u32(&mut pay, val_to_u64(args.get(1))? as u32);
            match db.call(19, &pay) {
                Ok((0, b)) => res_ok(bytes_to_val(&b)),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbrows_cell_type" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u32(&mut pay, val_to_u64(args.get(1))? as u32);
            push_u32(&mut pay, val_to_u64(args.get(2))? as u32);
            match db.call(20, &pay) {
                Ok((0, b)) => res_ok(Value::U32(rd_u32(&b))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbrows_cell_i64" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u32(&mut pay, val_to_u64(args.get(1))? as u32);
            push_u32(&mut pay, val_to_u64(args.get(2))? as u32);
            match db.call(21, &pay) {
                Ok((0, b)) => res_ok(Value::I64(rd_u64(&b) as i64)),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbrows_cell_f64" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u32(&mut pay, val_to_u64(args.get(1))? as u32);
            push_u32(&mut pay, val_to_u64(args.get(2))? as u32);
            match db.call(22, &pay) {
                Ok((0, b)) => res_ok(Value::F64(f64::from_bits(rd_u64(&b)))),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "dbrows_cell_bytes" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            push_u32(&mut pay, val_to_u64(args.get(1))? as u32);
            push_u32(&mut pay, val_to_u64(args.get(2))? as u32);
            match db.call(23, &pay) {
                Ok((0, b)) => res_ok(bytes_to_val(&b)),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "canon_json" => {
            pay.extend_from_slice(&val_to_bytes(args.first())?);
            match db.call(25, &pay) {
                Ok((0, b)) => res_ok(bytes_to_val(&b)),
                Ok((rc, _)) | Err(rc) => db_res_err(rc),
            }
        }
        "barrier" => res_ok(Value::Unit),
        "dbconn_last_error_detail" => {
            push_u64(&mut pay, val_to_u64(args.first())?);
            match db.call(26, &pay) {
                Ok((0, b)) => bytes_to_val(&b),
                _ => bytes_to_val(b""),
            }
        }
        _ => return Err(TrapCode::MissingCapability),
    };
    Ok(res)
}

fn call_fs_legacy<F: FsCap>(fs: &mut F, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "exists" => Ok(Value::Bool(fs.stat(&val_to_string(args.first())?).is_ok())),
        "write_file" | "write_bytes" => {
            fs.write(&val_to_string(args.first())?, &val_to_bytes(args.get(1))?).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "read_file" | "read_bytes" => {
            Ok(bytes_to_val(&fs.read(&val_to_string(args.first())?).map_err(|_| TrapCode::Panic)?))
        }
        "copy" => {
            let data = fs.read(&val_to_string(args.first())?).map_err(|_| TrapCode::Panic)?;
            let dst = val_to_string(args.get(1))?;
            fs.write(&dst, &data).map_err(|_| TrapCode::Panic)?;
            fs.sync(&dst).map_err(|_| TrapCode::Panic)?;
            Ok(Value::U64(data.len() as u64))
        }
        "sync" => {
            fs.sync(&val_to_string(args.first())?).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "remove" => {
            fs.remove(&val_to_string(args.first())?).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "mkdir_all" => {
            fs.mkdir_all(&val_to_string(args.first())?).map_err(|_| TrapCode::Panic)?;
            Ok(Value::Unit)
        }
        "stat_size" => Ok(Value::U64(fs.stat(&val_to_string(args.first())?).map_err(|_| TrapCode::Panic)?.size)),
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_net<N: NetCap>(net: &mut N, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "tcp_listen" => Ok(Value::U64(net.tcp_listen(parse_addr(args.first())?).map_err(|_| TrapCode::Panic)?.0)),
        "tcp_local_port" => Ok(Value::U32(u32::from(net.tcp_local_addr(ListenerId(val_to_u64(args.first())?)).map_err(|_| TrapCode::Panic)?.port))),
        "tcp_accept" => Ok(Value::U64(net.tcp_accept(ListenerId(val_to_u64(args.first())?)).map_err(|_| TrapCode::Panic)?.0 .0)),
        "tcp_connect" => Ok(Value::U64(net.tcp_connect(parse_addr(args.first())?).map_err(|_| TrapCode::Panic)?.0)),
        "tcp_write" => Ok(Value::U64(net.tcp_write(StreamId(val_to_u64(args.first())?), &val_to_bytes(args.get(1))?).map_err(|_| TrapCode::Panic)? as u64)),
        "tcp_read" => {
            let sid = StreamId(val_to_u64(args.first())?);
            let mut buf = vec![0u8; (val_to_u64(args.get(1))? as usize).min(65_536)];
            let n = net.tcp_read(sid, &mut buf).map_err(|_| TrapCode::Panic)?;
            Ok(bytes_to_val(&buf[..n]))
        }
        "tcp_close" => { net.tcp_close(StreamId(val_to_u64(args.first())?)); Ok(Value::Unit) }
        "listener_close" => { net.listener_close(ListenerId(val_to_u64(args.first())?)); Ok(Value::Unit) }
        "dns_resolve" => {
            let addrs = net.dns_resolve(&val_to_string(args.first())?).map_err(|_| TrapCode::Panic)?;
            let &[a, b, c, d] = addrs.first().ok_or(TrapCode::Panic)?;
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
        "sleep_until_ns" => Ok(Value::U64(clock.sleep_until_ns(val_to_u64(args.first())?).0)),
        "poll_ready_timers" => Ok(Value::U64(clock.poll_ready_timers().len() as u64)),
        "deadline_after_ns" => Ok(Value::U64(clock.now_ns().saturating_add(val_to_u64(args.first())?))),
        "is_expired" => {
            let dl = val_to_u64(args.first())?;
            Ok(Value::Bool(dl != u64::MAX && clock.now_ns() >= dl))
        }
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
        "has_var" => Ok(Value::Bool(env.get_var(&val_to_string(args.first())?).is_some())),
        "get_var" => Ok(bytes_to_val(env.get_var(&val_to_string(args.first())?).as_deref().unwrap_or("").as_bytes())),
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
        "print" | "println" | "eprintln" => {
            let text = val_to_string(args.first())?;
            match method {
                "println" => println!("{text}"),
                "eprintln" => eprintln!("{text}"),
                _ => print!("{text}"),
            }
            Ok(Value::Unit)
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_console_mem(console: &mut CaptureConsole, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "print" | "println" | "eprintln" => {
            let mut bytes = val_to_bytes(args.first())?;
            if method != "print" { bytes.push(b'\n'); }
            if method == "eprintln" {
                console.write_stderr(&bytes).map_err(|_| TrapCode::Panic)?;
            } else {
                console.write_stdout(&bytes).map_err(|_| TrapCode::Panic)?;
            }
            Ok(Value::Unit)
        }
        _ => Err(TrapCode::MissingCapability),
    }
}

fn opt_some_bytes(bytes: &[u8]) -> Value {
    Value::Enum { id: EnumId(0), variant: 1, payload: vec![bytes_to_val(bytes)] }
}

fn opt_none() -> Value {
    Value::Enum { id: EnumId(0), variant: 0, payload: Vec::new() }
}

// Never touch process streams from the deterministic memory/test providers.
fn call_stdio(method: &str, args: &[Value], os: bool) -> Result<Value, TrapCode> {
    use std::io::{self, Read, Write};
    let result = match method {
        "read_bytes" => {
            let n = val_to_u64(args.first())?;
            if n > 1_048_576 {
                return Ok(res_err(IoErrorKind::LimitExceeded));
            }
            if !os || n == 0 {
                return Ok(res_ok(bytes_to_val(&[])));
            }
            let mut buf = vec![0; n as usize];
            let mut input = io::stdin().lock();
            loop {
                match input.read(&mut buf) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    result => break result.map(|len| bytes_to_val(&buf[..len])),
                }
            }
        }
        "write_bytes" if os => io::stdout().lock().write_all(&val_to_bytes(args.first())?).map(|_| Value::Unit),
        "flush" if os => io::stdout().lock().flush().map(|_| Value::Unit),
        "write_bytes" | "flush" => Ok(Value::Unit),
        _ => return Err(TrapCode::MissingCapability),
    };
    Ok(match result {
        Ok(v) => res_ok(v),
        Err(_) => res_err(IoErrorKind::Io),
    })
}

fn call_process_os(method: &str, args: &[Value], argv_override: Option<&[String]>) -> Result<Value, TrapCode> {
    match method {
        "arg_count" => Ok(Value::U32(
            argv_override.map_or_else(|| std::env::args().count(), <[String]>::len) as u32,
        )),
        "arg" => {
            let idx = val_to_u64(args.first())? as usize;
            let s = match argv_override {
                Some(list) => list.get(idx).cloned().unwrap_or_default(),
                None => std::env::args().nth(idx).unwrap_or_default(),
            };
            Ok(bytes_to_val(s.as_bytes()))
        }
        "child_scope_open" => Ok(match crate::child_scope::scope_open() {
            Ok(h) => res_ok(Value::U64(h)),
            Err(e) => res_err(e),
        }),
        "child_spawn" => {
            let sc = val_to_u64(args.first())?;
            let cmd = val_to_string(args.get(1))?;
            let raw_args = val_to_bytes(args.get(2))?;
            Ok(match crate::child_scope::child_spawn(sc, &cmd, &raw_args) {
                Ok(h) => res_ok(Value::U64(h)),
                Err(e) => res_err(e),
            })
        }
        "child_wait" => {
            let sc = val_to_u64(args.first())?;
            let ch = val_to_u64(args.get(1))?;
            let ms = val_to_u64(args.get(2))?;
            Ok(match crate::child_scope::child_wait(sc, ch, ms) {
                Ok(code) => res_ok(Value::I32(code)),
                Err(e) => res_err(e),
            })
        }
        "child_kill" => {
            let sc = val_to_u64(args.first())?;
            let ch = val_to_u64(args.get(1))?;
            let ms = val_to_u64(args.get(2))?;
            Ok(match crate::child_scope::child_kill(sc, ch, ms) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e),
            })
        }
        "child_scope_close" => {
            let sc = val_to_u64(args.first())?;
            let ms = val_to_u64(args.get(1))?;
            Ok(match crate::child_scope::scope_close(sc, ms) {
                Ok(()) => res_ok(Value::Unit),
                Err(e) => res_err(e),
            })
        }
        "child_run_piped" => {
            let sc = val_to_u64(args.first())?;
            let cmd = val_to_string(args.get(1))?;
            let raw_args = val_to_bytes(args.get(2))?;
            let stdin_data = val_to_bytes(args.get(3))?;
            let ms = val_to_u64(args.get(4))?;
            let max_b = val_to_u64(args.get(5))?;
            Ok(match crate::child_scope::child_run_piped(sc, &cmd, &raw_args, &stdin_data, ms, max_b) {
                Ok(h) => res_ok(Value::U64(h)),
                Err(e) => res_err(e),
            })
        }
        "child_pipe_exit_code" => Ok(Value::I32(crate::child_scope::pipe_exit_code(val_to_u64(args.first())?))),
        "child_pipe_stdout" => Ok(bytes_to_val(&crate::child_scope::pipe_stdout(val_to_u64(args.first())?))),
        "child_pipe_stderr" => Ok(bytes_to_val(&crate::child_scope::pipe_stderr(val_to_u64(args.first())?))),
        "child_pipe_free" => Ok(match crate::child_scope::pipe_free(val_to_u64(args.first())?) {
            Ok(()) => res_ok(Value::Unit),
            Err(e) => res_err(e),
        }),
        "env" => {
            let name = val_to_string(args.first())?;
            Ok(match std::env::var(&name) {
                Ok(v) => opt_some_bytes(v.as_bytes()),
                Err(_) => opt_none(),
            })
        }
        "current_dir" => Ok(
            match std::env::current_dir()
                .ok()
                .and_then(|p| p.into_os_string().into_string().ok())
            {
                Some(dir) => opt_some_bytes(dir.as_bytes()),
                None => opt_none(),
            },
        ),
        // Typed POSIX/Windows signal delivery runs in the native C11 runtime
        // (`runtime/slime-rt-io/lifecycle/slime_lifecycle.c`); `slime-cli` enforces
        // `#![forbid(unsafe_code)]`, so VM/JIT runs expose safe lifecycle defaults
        // without installing OS signal handlers (see `slime_io::lifecycle`).
        "install_shutdown_signals" | "install_signals" | "set_shutdown_phase" | "mark_stopped" => {
            Ok(Value::Unit)
        }
        "shutdown_requested" | "shutdown_escalated" => Ok(Value::Bool(false)),
        "poll_signal" | "wait_signal" | "signal_count" | "shutdown_count" | "shutdown_reason"
        | "shutdown_phase" => Ok(Value::U32(0)),
        "stdin_readline" => {
            let mut line = String::new();
            Ok(match std::io::stdin().read_line(&mut line) {
                Ok(0) | Err(_) => opt_none(),
                Ok(_) => {
                    while line.ends_with('\n') || line.ends_with('\r') {
                        line.pop();
                    }
                    opt_some_bytes(line.as_bytes())
                }
            })
        }
        "exit" => std::process::exit(val_to_i64(args.first())? as i32),
        _ => Err(TrapCode::MissingCapability),
    }
}

fn call_process_mem(args_cap: &MemArgs, env_cap: &MemEnv, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
    match method {
        "arg_count" => Ok(Value::U32(args_cap.args().len() as u32)),
        "arg" => {
            let idx = val_to_u64(args.first())? as usize;
            let all = args_cap.args();
            let s = all.get(idx).map(String::as_str).unwrap_or("");
            Ok(bytes_to_val(s.as_bytes()))
        }
        "env" => {
            let name = val_to_string(args.first())?;
            Ok(match env_cap.get_var(&name) {
                Some(v) => opt_some_bytes(v.as_bytes()),
                None => opt_none(),
            })
        }
        "current_dir" => Ok(opt_none()),
        // Typed POSIX/Windows signal delivery runs in the native C11 runtime
        // (`runtime/slime-rt-io/lifecycle/slime_lifecycle.c`); `slime-cli` enforces
        // `#![forbid(unsafe_code)]`, so VM/JIT runs expose safe lifecycle defaults
        // without installing OS signal handlers (see `slime_io::lifecycle`).
        "install_shutdown_signals" | "install_signals" | "set_shutdown_phase" | "mark_stopped" => {
            Ok(Value::Unit)
        }
        "shutdown_requested" | "shutdown_escalated" => Ok(Value::Bool(false)),
        "poll_signal" | "wait_signal" | "signal_count" | "shutdown_count" | "shutdown_reason"
        | "shutdown_phase" => Ok(Value::U32(0)),
        "stdin_readline" => Ok(opt_none()),
        "child_scope_open" | "child_spawn" | "child_wait" | "child_kill" | "child_scope_close"
        | "child_run_piped" | "child_pipe_free" => Ok(res_err(IoErrorKind::PermissionDenied)),
        "child_pipe_exit_code" => Ok(Value::I32(-1)),
        "child_pipe_stdout" | "child_pipe_stderr" => Ok(bytes_to_val(&[])),
        "exit" => Err(TrapCode::Panic),
        _ => Err(TrapCode::MissingCapability),
    }
}

fn val_to_bool(v: Option<&Value>) -> Result<bool, TrapCode> {
    match v {
        Some(Value::Bool(b)) => Ok(*b),
        _ => Err(TrapCode::Panic),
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

fn val_to_i64(v: Option<&Value>) -> Result<i64, TrapCode> {
    match v {
        Some(Value::I64(n)) => Ok(*n),
        Some(Value::I32(n)) => Ok(i64::from(*n)),
        Some(Value::U64(n)) => Ok(*n as i64),
        Some(Value::U32(n)) => Ok(i64::from(*n)),
        _ => Err(TrapCode::Panic),
    }
}

fn val_to_bytes(v: Option<&Value>) -> Result<Vec<u8>, TrapCode> {
    match v {
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::U32(b) if *b <= 255 => Ok(*b as u8),
                Value::U64(b) if *b <= 255 => Ok(*b as u8),
                Value::I32(b) if (0..=255).contains(b) => Ok(*b as u8),
                _ => Err(TrapCode::Panic),
            })
            .collect(),
        _ => Err(TrapCode::Panic),
    }
}

fn val_to_string(v: Option<&Value>) -> Result<String, TrapCode> {
    String::from_utf8(val_to_bytes(v)?).map_err(|_| TrapCode::Panic)
}

fn bytes_to_val(bytes: &[u8]) -> Value {
    Value::Array(bytes.iter().map(|&b| Value::U32(u32::from(b))).collect())
}

fn parse_addr(v: Option<&Value>) -> Result<SocketAddr, TrapCode> {
    let raw = val_to_string(v)?;
    let parsed: std::net::SocketAddrV4 = raw.parse().map_err(|_| TrapCode::Panic)?;
    Ok(SocketAddr::new(parsed.ip().octets(), parsed.port()))
}

fn to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

fn from_hex(s: &str) -> Result<Vec<u8>, String> {
    if !s.len().is_multiple_of(2) {
        return Err("odd hex length in replay transcript".to_owned());
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| e.to_string()))
        .collect()
}

fn encode_generic_value(v: &Value) -> Option<String> {
    match v {
        Value::Unit => Some("u".to_owned()),
        Value::Bool(b) => Some(format!("b{b}")),
        Value::I32(n) => Some(format!("i{n}")),
        Value::I64(n) => Some(format!("I{n}")),
        Value::U32(n) => Some(format!("w{n}")),
        Value::U64(n) => Some(format!("W{n}")),
        Value::F32(f) => Some(format!("f{}", f.to_bits())),
        Value::F64(f) => Some(format!("F{}", f.to_bits())),
        Value::Tuple(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(to_hex(encode_generic_value(item)?.as_bytes()));
            }
            Some(format!("T{}", parts.join(",")))
        }
        Value::Array(items) => {
            let mut parts = Vec::with_capacity(items.len());
            for item in items {
                parts.push(to_hex(encode_generic_value(item)?.as_bytes()));
            }
            Some(format!("A{}", parts.join(",")))
        }
        Value::Struct { id, fields } => {
            let mut parts = Vec::with_capacity(fields.len());
            for field in fields {
                parts.push(to_hex(encode_generic_value(field)?.as_bytes()));
            }
            Some(format!("R{}:{}", id.0, parts.join(",")))
        }
        Value::Enum {
            id,
            variant,
            payload,
        } => {
            let mut parts = Vec::with_capacity(payload.len());
            for item in payload {
                parts.push(to_hex(encode_generic_value(item)?.as_bytes()));
            }
            Some(format!("N{}:{variant}:{}", id.0, parts.join(",")))
        }
        _ => None,
    }
}

fn decode_generic_value(raw: &str) -> Result<Value, String> {
    if raw == "u" {
        return Ok(Value::Unit);
    }
    if let Some(s) = raw.strip_prefix('b') {
        return Ok(Value::Bool(s.parse().map_err(|e| format!("{e}"))?));
    }
    if let Some(s) = raw.strip_prefix('i') {
        return Ok(Value::I32(s.parse().map_err(|e| format!("{e}"))?));
    }
    if let Some(s) = raw.strip_prefix('I') {
        return Ok(Value::I64(s.parse().map_err(|e| format!("{e}"))?));
    }
    if let Some(s) = raw.strip_prefix('w') {
        return Ok(Value::U32(s.parse().map_err(|e| format!("{e}"))?));
    }
    if let Some(s) = raw.strip_prefix('W') {
        return Ok(Value::U64(s.parse().map_err(|e| format!("{e}"))?));
    }
    if let Some(s) = raw.strip_prefix('f') {
        return Ok(Value::F32(f32::from_bits(s.parse().map_err(|e| format!("{e}"))?)));
    }
    if let Some(s) = raw.strip_prefix('F') {
        return Ok(Value::F64(f64::from_bits(s.parse().map_err(|e| format!("{e}"))?)));
    }
    if let Some(rest) = raw.strip_prefix('T') {
        let mut out = Vec::new();
        if !rest.is_empty() {
            for h in rest.split(',') {
                let s = String::from_utf8(from_hex(h)?).map_err(|e| format!("{e}"))?;
                out.push(decode_generic_value(&s)?);
            }
        }
        return Ok(Value::Tuple(out));
    }
    if let Some(rest) = raw.strip_prefix('A') {
        let mut out = Vec::new();
        if !rest.is_empty() {
            for h in rest.split(',') {
                let s = String::from_utf8(from_hex(h)?).map_err(|e| format!("{e}"))?;
                out.push(decode_generic_value(&s)?);
            }
        }
        return Ok(Value::Array(out));
    }
    if let Some(rest) = raw.strip_prefix('R') {
        let (id_s, fields_s) = rest
            .split_once(':')
            .ok_or_else(|| format!("invalid struct replay value: {raw}"))?;
        let id = slime_mir::StructId(id_s.parse().map_err(|e| format!("{e}"))?);
        let mut fields = Vec::new();
        if !fields_s.is_empty() {
            for h in fields_s.split(',') {
                let s = String::from_utf8(from_hex(h)?).map_err(|e| format!("{e}"))?;
                fields.push(decode_generic_value(&s)?);
            }
        }
        return Ok(Value::Struct { id, fields });
    }
    if let Some(rest) = raw.strip_prefix('N') {
        let mut iter = rest.splitn(3, ':');
        let id_s = iter
            .next()
            .ok_or_else(|| format!("invalid enum replay value: {raw}"))?;
        let var_s = iter
            .next()
            .ok_or_else(|| format!("invalid enum replay value: {raw}"))?;
        let payload_s = iter
            .next()
            .ok_or_else(|| format!("invalid enum replay value: {raw}"))?;
        let id = slime_mir::EnumId(id_s.parse().map_err(|e| format!("{e}"))?);
        let variant: u32 = var_s.parse().map_err(|e| format!("{e}"))?;
        let mut payload = Vec::new();
        if !payload_s.is_empty() {
            for h in payload_s.split(',') {
                let s = String::from_utf8(from_hex(h)?).map_err(|e| format!("{e}"))?;
                payload.push(decode_generic_value(&s)?);
            }
        }
        return Ok(Value::Enum {
            id,
            variant,
            payload,
        });
    }
    Err(format!("unknown generic replay tag: {raw}"))
}

fn encode_io_entry(cap: &str, method: &str, v: &Value) -> Option<String> {
    if cap == "Console" {
        return None;
    }
    let body = match v {
        Value::Unit => "SU".to_owned(),
        Value::U64(n) => format!("S6:{n}"),
        Value::U32(n) => format!("S3:{n}"),
        Value::I32(n) => format!("S3I:{n}"),
        Value::I64(n) => format!("SI:{n}"),
        Value::F32(f) => format!("SF:{}", f.to_bits()),
        Value::F64(f) => format!("SD:{}", f.to_bits()),
        Value::Bool(b) => format!("SB:{b}"),
        Value::Tuple(t) if t.len() == 2 => match (&t[0], &t[1]) {
            (Value::U32(a), Value::U32(b)) => format!("ST2:{a},{b}"),
            _ => format!("SG:{}", encode_generic_value(v)?),
        },
        Value::Array(items) => {
            let bytes: Option<Vec<u8>> = items
                .iter()
                .map(|i| match i {
                    Value::U32(b) => u8::try_from(*b).ok(),
                    _ => None,
                })
                .collect();
            match bytes {
                Some(raw) => format!("SBV:{}", to_hex(&raw)),
                None => format!("SG:{}", encode_generic_value(v)?),
            }
        }
        Value::Tuple(_) | Value::Struct { .. } => format!("SG:{}", encode_generic_value(v)?),
        Value::Enum { variant: 1, payload, .. } => match payload.first() {
            Some(Value::U32(c)) => format!("ER:{c}"),
            _ => format!("SG:{}", encode_generic_value(v)?),
        },
        Value::Enum { variant: 0, payload, .. } => match payload.first() {
            Some(Value::Unit) => "EU".to_owned(),
            Some(Value::Bool(b)) => format!("EBOOL:{b}"),
            Some(Value::U64(n)) => format!("E6:{n}"),
            Some(Value::U32(n)) => format!("E3:{n}"),
            Some(Value::I64(n)) => format!("EI:{n}"),
            Some(Value::F64(f)) => format!("ED:{}", f.to_bits()),
            Some(Value::Array(items)) => {
                let bytes: Option<Vec<u8>> = items
                    .iter()
                    .map(|i| match i {
                        Value::U32(b) => u8::try_from(*b).ok(),
                        _ => None,
                    })
                    .collect();
                match bytes {
                    Some(raw) => format!("EB:{}", to_hex(&raw)),
                    None => format!("SG:{}", encode_generic_value(v)?),
                }
            }
            Some(Value::Tuple(t)) if t.len() == 2 => match (&t[0], &t[1]) {
                (Value::U32(ip), Value::U32(port)) => format!("EA:{ip},{port}"),
                (Value::U64(s), Value::Tuple(a)) if a.len() == 2 => {
                    if let (Value::U32(ip), Value::U32(port)) = (&a[0], &a[1]) {
                        format!("ET:{s},{ip},{port}")
                    } else {
                        format!("SG:{}", encode_generic_value(v)?)
                    }
                }
                _ => format!("SG:{}", encode_generic_value(v)?),
            },
            Some(Value::Tuple(t)) if t.len() == 4 => {
                let mut parts = Vec::with_capacity(4);
                let mut all_u64 = true;
                for x in t {
                    if let Value::U64(n) = x {
                        parts.push(n.to_string());
                    } else {
                        all_u64 = false;
                        break;
                    }
                }
                if all_u64 {
                    format!("EM:{}", parts.join(","))
                } else {
                    format!("SG:{}", encode_generic_value(v)?)
                }
            }
            _ => format!("SG:{}", encode_generic_value(v)?),
        },
        Value::Enum { .. } => format!("SG:{}", encode_generic_value(v)?),
        _ => return None,
    };
    Some(format!("{cap}\t{method}\t{body}"))
}

fn parse_io_transcript(text: &str) -> Result<VecDeque<(String, String, Value)>, String> {
    let mut out = VecDeque::new();
    for (idx, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() != 3 {
            return Err(format!("invalid replay line {}: expected 3 tab-separated fields", idx + 1));
        }
        let raw = parts[2];
        let val = if raw == "SU" {
            Value::Unit
        } else if raw == "EU" {
            res_ok(Value::Unit)
        } else if let Some(s) = raw.strip_prefix("S6:") {
            Value::U64(s.parse().map_err(|e| format!("{e}"))?)
        } else if let Some(s) = raw.strip_prefix("S3I:") {
            Value::I32(s.parse().map_err(|e| format!("{e}"))?)
        } else if let Some(s) = raw.strip_prefix("S3:") {
            Value::U32(s.parse().map_err(|e| format!("{e}"))?)
        } else if let Some(s) = raw.strip_prefix("ST2:") {
            let nums: Vec<u32> = s
                .split(',')
                .map(|n| n.parse().map_err(|e| format!("{e}")))
                .collect::<Result<_, _>>()?;
            if nums.len() != 2 {
                return Err(format!("invalid ST2 on line {}", idx + 1));
            }
            Value::Tuple(vec![Value::U32(nums[0]), Value::U32(nums[1])])
        } else if let Some(s) = raw.strip_prefix("SBV:") {
            bytes_to_val(&from_hex(s)?)
        } else if let Some(s) = raw.strip_prefix("SG:") {
            decode_generic_value(s)?
        } else if let Some(s) = raw.strip_prefix("SI:") {
            Value::I64(s.parse().map_err(|e| format!("{e}"))?)
        } else if let Some(s) = raw.strip_prefix("SF:") {
            Value::F32(f32::from_bits(s.parse().map_err(|e| format!("{e}"))?))
        } else if let Some(s) = raw.strip_prefix("SD:") {
            Value::F64(f64::from_bits(s.parse().map_err(|e| format!("{e}"))?))
        } else if let Some(s) = raw.strip_prefix("SB:") {
            Value::Bool(s.parse().map_err(|e| format!("{e}"))?)
        } else if let Some(s) = raw.strip_prefix("EBOOL:") {
            res_ok(Value::Bool(s.parse().map_err(|e| format!("{e}"))?))
        } else if let Some(s) = raw.strip_prefix("ER:") {
            db_res_err(s.parse().map_err(|e| format!("{e}"))?)
        } else if let Some(s) = raw.strip_prefix("E6:") {
            res_ok(Value::U64(s.parse().map_err(|e| format!("{e}"))?))
        } else if let Some(s) = raw.strip_prefix("E3:") {
            res_ok(Value::U32(s.parse().map_err(|e| format!("{e}"))?))
        } else if let Some(s) = raw.strip_prefix("EI:") {
            res_ok(Value::I64(s.parse().map_err(|e| format!("{e}"))?))
        } else if let Some(s) = raw.strip_prefix("ED:") {
            res_ok(Value::F64(f64::from_bits(s.parse().map_err(|e| format!("{e}"))?)))
        } else if let Some(s) = raw.strip_prefix("EB:") {
            res_ok(bytes_to_val(&from_hex(s)?))
        } else if let Some(s) = raw.strip_prefix("EA:") {
            let nums: Vec<u32> = s.split(',').map(|n| n.parse().map_err(|e| format!("{e}"))).collect::<Result<_, _>>()?;
            if nums.len() != 2 { return Err(format!("invalid EA on line {}", idx + 1)); }
            res_ok(Value::Tuple(vec![Value::U32(nums[0]), Value::U32(nums[1])]))
        } else if let Some(s) = raw.strip_prefix("ET:") {
            let fs: Vec<&str> = s.split(',').collect();
            if fs.len() != 3 { return Err(format!("invalid ET on line {}", idx + 1)); }
            res_ok(Value::Tuple(vec![
                Value::U64(fs[0].parse().map_err(|e| format!("{e}"))?),
                Value::Tuple(vec![
                    Value::U32(fs[1].parse().map_err(|e| format!("{e}"))?),
                    Value::U32(fs[2].parse().map_err(|e| format!("{e}"))?),
                ]),
            ]))
        } else if let Some(s) = raw.strip_prefix("EM:") {
            let nums: Vec<u64> = s.split(',').map(|n| n.parse().map_err(|e| format!("{e}"))).collect::<Result<_, _>>()?;
            if nums.len() != 4 { return Err(format!("invalid EM on line {}", idx + 1)); }
            res_ok(Value::Tuple(nums.into_iter().map(Value::U64).collect()))
        } else {
            return Err(format!("unknown replay tag on line {}: {raw}", idx + 1));
        };
        out.push_back((parts[0].to_owned(), parts[1].to_owned(), val));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sandbox_allows_only_console_and_rejects_os_caps() {
        let mut sb = HostCapabilities::test_sandbox();
        assert_eq!(sb.call("Console", "println", &[bytes_to_val(b"ok")]), Ok(Value::Unit));
        for (cap, method) in [
            ("Fs", "open"),
            ("Net", "tcp_listen"),
            ("Db", "open"),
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
    fn default_os_denies_ambient_fs_net_and_db() {
        let mut os = HostCapabilities::real_os();
        assert_eq!(
            os.call("Fs", "open", &[bytes_to_val(b"a.txt"), Value::U32(1)]),
            Ok(res_err(IoErrorKind::PermissionDenied))
        );
        assert_eq!(
            os.call("Net", "tcp_listen", &[pack_sockaddr_val(SocketAddr::new([127, 0, 0, 1], 0))]),
            Ok(res_err(IoErrorKind::PermissionDenied))
        );
        assert_eq!(
            os.call("Db", "open", &[bytes_to_val(b"shop.db"), Value::U64(u64::MAX)]),
            Ok(db_res_err(18))
        );
    }

    #[test]
    fn os_clock_and_slime_tasks_share_monotonic_epoch() {
        let t0 = slime_io::monotonic_now_ns();
        let mut os_clk = OsClock::new();
        let t1 = os_clk.now_ns();
        let t2 = slime_io::monotonic_now_ns();
        assert!(t0 <= t1 && t1 <= t2, "clock went backward: {t0} <= {t1} <= {t2}");
        assert!(t2 - t0 < 5_000_000_000, "unexpected clock epoch skew: {}", t2 - t0);
    }

    #[test]
    fn memory_and_os_providers_match_on_fs_clock_and_net() {
        let tmp = std::env::temp_dir().join(format!("slime_t11_cap_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("mkdir");
        let payload = b"hello slime capability parity";

        let cfg = RunIoConfig {
            mode: IoMode::Os,
            fs_root: Some((tmp.clone(), false)),
            ..RunIoConfig::default()
        };
        let mut os = HostCapabilities::from_config(&cfg).expect("os caps");
        let mut mem = HostCapabilities::memory(42, 1_700_000_000_000, 16_666_667);

        for provider in [&mut os, &mut mem] {
            let Value::Enum { variant: 0, payload: p, .. } =
                provider.call("Fs", "open", &[bytes_to_val(b"src.txt"), Value::U32(1 | 2 | 4 | 8)]).expect("open")
            else { panic!("expected Ok file handle"); };
            let h = p[0].clone();
            assert_eq!(provider.call("Fs", "file_write", &[h.clone(), bytes_to_val(payload)]), Ok(res_ok(Value::U64(payload.len() as u64))));
            assert_eq!(provider.call("Fs", "file_sync", std::slice::from_ref(&h)), Ok(res_ok(Value::Unit)));
            assert_eq!(provider.call("Fs", "file_close", &[h]), Ok(res_ok(Value::Unit)));
            let Value::Enum { variant: 0, payload: p2, .. } =
                provider.call("Fs", "open", &[bytes_to_val(b"src.txt"), Value::U32(1)]).expect("reopen")
            else { panic!("expected Ok file handle"); };
            let h2 = p2[0].clone();
            assert_eq!(provider.call("Fs", "file_read_into", &[h2.clone(), Value::U64(64)]), Ok(res_ok(bytes_to_val(payload))));
            assert_eq!(provider.call("Fs", "file_close", &[h2]), Ok(res_ok(Value::Unit)));
        }

        assert!(matches!(os.call("Clock", "delta_secs", &[]), Ok(Value::F32(dt)) if dt >= 0.0));
        assert!(matches!(mem.call("Clock", "delta_secs", &[]), Ok(Value::F32(dt)) if dt > 0.0));
        let _ = fs::remove_dir_all(&tmp);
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
        assert!(matches!(vm_os.call_by_name_with_caps("tick", Vec::new(), &mut os, None), Ok(Value::F32(v)) if v >= 0.0));

        let mut mem = HostCapabilities::memory(7, 1_700_000_000_000, 16_000_000);
        let mut vm_mem = Vm::new(&m);
        assert!(matches!(vm_mem.call_by_name_with_caps("tick", Vec::new(), &mut mem, None), Ok(Value::F32(v)) if (v - 0.016).abs() < 1e-6));

        let mut sb = HostCapabilities::test_sandbox();
        let mut vm_sb = Vm::new(&m);
        assert!(matches!(
            vm_sb.call_by_name_with_caps("tick", Vec::new(), &mut sb, None),
            Err(slime_vm::VmError::Trap { code: TrapCode::MissingCapability, .. })
        ));
    }

    #[test]
    fn net_grant_rejects_port_zero_and_memory_mode_rejects_file_db_grant() {
        let zero = RunIoConfig {
            net_grant: vec!["127.0.0.1:0".to_owned()],
            ..RunIoConfig::default()
        };
        assert!(zero.net_grant().is_err());

        let exact = RunIoConfig {
            net_grant: vec!["127.0.0.1:8080".to_owned()],
            ..RunIoConfig::default()
        };
        let g = exact.net_grant().expect("port 8080");
        assert_eq!(g.bind_addrs, vec![SocketAddr::loopback(8080)]);

        assert!(RunIoConfig {
            net_grant: vec!["loopback".to_owned()],
            ..RunIoConfig::default()
        }
        .net_grant()
        .is_ok());

        let multi = RunIoConfig {
            net_grant: vec![
                "listen:[::]:8080".to_owned(),
                "connect:api.example.com:443".to_owned(),
            ],
            ..RunIoConfig::default()
        };
        assert!(multi.net_grant().is_ok());

        let mem_default = RunIoConfig {
            mode: IoMode::Memory,
            ..RunIoConfig::default()
        };
        assert!(HostCapabilities::from_config(&mem_default).is_ok());

        let mem_inline = RunIoConfig {
            mode: IoMode::Memory,
            db_grant: Some(":memory:".to_owned()),
            ..RunIoConfig::default()
        };
        assert!(HostCapabilities::from_config(&mem_inline).is_ok());

        let mem_file = RunIoConfig {
            mode: IoMode::Memory,
            db_grant: Some("/tmp/not-memory.sqlite".to_owned()),
            ..RunIoConfig::default()
        };
        assert!(HostCapabilities::from_config(&mem_file).is_err());
    }

    #[test]
    fn failing_provider_and_input_window_audio_record_replay() {
        let mut fail = HostCapabilities::failing();
        assert_eq!(
            fail.call("Fs", "open", &[]),
            Ok(res_err(IoErrorKind::PermissionDenied))
        );
        assert_eq!(
            fail.call("Net", "tcp_listen", &[]),
            Ok(res_err(IoErrorKind::PermissionDenied))
        );
        assert_eq!(fail.call("Db", "open", &[]), Ok(db_res_err(18)));
        assert_eq!(fail.call("Input", "held", &[Value::U32(1)]), Err(TrapCode::MissingCapability));
        assert_eq!(fail.call("CustomCap", "op", &[]), Err(TrapCode::MissingCapability));

        let mut mem = HostCapabilities::memory(1, 1_700_000_000_000, 1_000_000);
        if let HostCapabilities::Memory(m) = &mut mem {
            m.input.held.insert(7);
            m.io_log = Some(Vec::new());
        }
        assert_eq!(mem.call("Input", "held", &[Value::U32(7)]), Ok(Value::Bool(true)));
        assert_eq!(mem.call("Input", "pressed", &[Value::U32(7)]), Ok(Value::Bool(false)));
        assert_eq!(mem.call("Window", "open", &[Value::U32(1280), Value::U32(720)]), Ok(Value::Unit));
        assert_eq!(mem.call("Window", "size", &[]), Ok(Value::Tuple(vec![Value::U32(1280), Value::U32(720)])));
        assert_eq!(mem.call("Audio", "push_sample", &[Value::F32(0.25)]), Ok(Value::Unit));
        assert_eq!(mem.call("Audio", "next_sample", &[]), Ok(Value::F32(0.25)));

        let transcript = match &mem {
            HostCapabilities::Memory(m) => m.io_log.as_ref().expect("log").join("\n"),
            _ => unreachable!(),
        };
        let mut entries = parse_io_transcript(&transcript).expect("parse transcript");
        // Also prove user-declared capability return values (scalars, bytes, tuples,
        // non-byte arrays, structs, enums, and Ok/Err wrapping them) round-trip cleanly.
        let custom_line = encode_io_entry("UserKv", "get_i32", &Value::I32(-42)).expect("i32");
        let bytes_line = encode_io_entry("UserKv", "get_bytes", &bytes_to_val(b"slime")).expect("bytes");
        let tuple_val = Value::Tuple(vec![Value::I64(-99), Value::Bool(true)]);
        let tuple_line = encode_io_entry("UserKv", "get_pair", &tuple_val).expect("tuple");
        let arr_val = Value::Array(vec![Value::I32(1000), Value::I32(-2)]);
        let arr_line = encode_io_entry("UserKv", "get_nums", &arr_val).expect("arr");
        let struct_val = Value::Struct {
            id: slime_mir::StructId(7),
            fields: vec![Value::U32(42), tuple_val.clone()],
        };
        let struct_line = encode_io_entry("UserKv", "get_rec", &struct_val).expect("struct");
        let enum_val = Value::Enum {
            id: slime_mir::EnumId(3),
            variant: 2,
            payload: vec![struct_val.clone()],
        };
        let enum_line = encode_io_entry("UserKv", "get_enum", &enum_val).expect("enum");
        entries.extend(
            parse_io_transcript(&format!(
                "{custom_line}\n{bytes_line}\n{tuple_line}\n{arr_line}\n{struct_line}\n{enum_line}"
            ))
            .expect("parse custom"),
        );
        let mut rec = HostCapabilities::Recorded(Box::new(RecordedCaps {
            entries,
            console: CaptureConsole::new(),
            trace: Vec::new(),
        }));
        assert_eq!(rec.call("Input", "held", &[Value::U32(7)]), Ok(Value::Bool(true)));
        assert_eq!(rec.call("Input", "pressed", &[Value::U32(7)]), Ok(Value::Bool(false)));
        assert_eq!(rec.call("Window", "open", &[]), Ok(Value::Unit));
        assert_eq!(rec.call("Window", "size", &[]), Ok(Value::Tuple(vec![Value::U32(1280), Value::U32(720)])));
        assert_eq!(rec.call("Audio", "push_sample", &[]), Ok(Value::Unit));
        assert_eq!(rec.call("Audio", "next_sample", &[]), Ok(Value::F32(0.25)));
        assert_eq!(rec.call("UserKv", "get_i32", &[]), Ok(Value::I32(-42)));
        assert_eq!(rec.call("UserKv", "get_bytes", &[]), Ok(bytes_to_val(b"slime")));
        assert_eq!(rec.call("UserKv", "get_pair", &[]), Ok(tuple_val));
        assert_eq!(rec.call("UserKv", "get_nums", &[]), Ok(arr_val));
        assert_eq!(rec.call("UserKv", "get_rec", &[]), Ok(struct_val));
        assert_eq!(rec.call("UserKv", "get_enum", &[]), Ok(enum_val));
    }

    #[test]
    fn headless_desktop_enforces_open_vs_save_direction() {
        let mut d = HeadlessDesktop::new(true);
        let win = match d.call("open", &[bytes_to_val(b"T"), Value::U32(320), Value::U32(200)]).expect("open host call") {
            Value::Enum { variant: 0, payload, .. } => payload[0].clone(),
            other => panic!("expected Ok(win), got {other:?}"),
        };
        let open_fh = match d.call("desktopwindow_open_file_dialog", &[win.clone(), bytes_to_val(b"open.txt"), bytes_to_val(b"")]).expect("desktopwindow_open_file_dialog host call") {
            Value::Enum { variant: 0, payload, .. } => payload[0].clone(),
            other => panic!("expected Ok(open_fh), got {other:?}"),
        };
        let save_fh = match d.call("desktopwindow_save_file_dialog", &[win.clone(), bytes_to_val(b"save.txt"), bytes_to_val(b"")]).expect("desktopwindow_save_file_dialog host call") {
            Value::Enum { variant: 0, payload, .. } => payload[0].clone(),
            other => panic!("expected Ok(save_fh), got {other:?}"),
        };
        let w_err = d.call("pickedfile_write", &[open_fh.clone(), bytes_to_val(b"x")]).expect("pickedfile_write host call");
        assert_eq!(w_err, res_err(IoErrorKind::PermissionDenied));
        let r_err = d.call("pickedfile_read", &[save_fh.clone(), Value::U64(0), Value::U64(8)]).expect("pickedfile_read host call");
        assert_eq!(r_err, res_err(IoErrorKind::PermissionDenied));
        assert!(matches!(d.call("pickedfile_read", &[open_fh.clone(), Value::U64(0), Value::U64(8)]).expect("pickedfile_read host call"), Value::Enum { variant: 0, .. }));
        assert!(matches!(d.call("pickedfile_write", &[save_fh.clone(), bytes_to_val(b"ok")]).expect("pickedfile_write host call"), Value::Enum { variant: 0, .. }));
        assert!(matches!(d.call("pickedfile_close", &[open_fh]).expect("pickedfile_close host call"), Value::Enum { variant: 0, .. }));
        assert!(matches!(d.call("pickedfile_close", &[save_fh]).expect("pickedfile_close host call"), Value::Enum { variant: 0, .. }));
        assert_eq!(d.last_saved, b"ok");
        assert!(matches!(d.call("desktopwindow_close", &[win]).expect("desktopwindow_close host call"), Value::Enum { variant: 0, .. }));
    }

    #[test]
    fn headless_desktop_clipboard_and_atomic_save_match_r12_semantics() {
        let mut d = HeadlessDesktop::new(true);
        let win = match d.call("open", &[bytes_to_val(b"T"), Value::U32(320), Value::U32(200)]).expect("open") {
            Value::Enum { variant: 0, payload, .. } => payload[0].clone(),
            other => panic!("expected Ok(win), got {other:?}"),
        };
        let Value::U64(win_id) = win else { panic!("expected u64 win") };

        // Exact UTF-8 boundary round-trips across 4095/4096/4097 bytes ending in multibyte chars.
        for (size, suffix) in [(4095, "é"), (4096, "東"), (4097, "🚀")] {
            let mut text = "a".repeat(size - suffix.len());
            text.push_str(suffix);
            assert_eq!(text.len(), size);
            let set = d.call("desktopwindow_clipboard_set", &[win.clone(), bytes_to_val(text.as_bytes())]).expect("clip set");
            assert_eq!(set, res_ok(Value::Unit));
            let got = d.call("desktopwindow_clipboard_get", std::slice::from_ref(&win)).expect("clip get");
            assert_eq!(got, res_ok(bytes_to_val(text.as_bytes())));
        }

        // Invalid UTF-8 sequences and max+1 reject cleanly without replacing prior clipboard.
        let keep = b"keep-me";
        assert_eq!(d.call("desktopwindow_clipboard_set", &[win.clone(), bytes_to_val(keep)]).expect("keep"), res_ok(Value::Unit));
        for bad in [
            &[0xC0u8, 0xAF][..],
            &[0xED, 0xA0, 0x80],
            &[0xF4, 0x90, 0x80, 0x80],
            &[0xE2, 0x82],
            &[0x80],
            &[0xFF],
        ] {
            assert_eq!(
                d.call("desktopwindow_clipboard_set", &[win.clone(), bytes_to_val(bad)]).expect("bad utf8"),
                res_err(IoErrorKind::InvalidInput)
            );
            assert_eq!(d.call("desktopwindow_clipboard_get", std::slice::from_ref(&win)).expect("get"), res_ok(bytes_to_val(keep)));
        }
        let max_buf = vec![b'x'; DESKTOP_CLIPBOARD_MAX_BYTES];
        assert_eq!(d.set_clipboard(win_id, &max_buf), res_ok(Value::Unit));
        let over_buf = vec![b'y'; DESKTOP_CLIPBOARD_MAX_BYTES + 1];
        assert_eq!(d.set_clipboard(win_id, &over_buf), res_err(IoErrorKind::LimitExceeded));
        assert_eq!(d.windows.get(&win_id).expect("win").2.len(), DESKTOP_CLIPBOARD_MAX_BYTES);

        // Multi-chunk save stages and commits atomically on close; closing without write leaves prior save intact.
        let open_save = |desk: &mut HeadlessDesktop| match desk.call("desktopwindow_save_file_dialog", &[win.clone(), bytes_to_val(b"save.txt"), bytes_to_val(b"")]).expect("save dialog") {
            Value::Enum { variant: 0, payload, .. } => payload[0].clone(),
            other => panic!("expected Ok(fh), got {other:?}"),
        };
        let fh1 = open_save(&mut d);
        assert_eq!(d.call("pickedfile_write", &[fh1.clone(), bytes_to_val(b"part-")]).expect("w1"), res_ok(Value::U64(5)));
        assert!(d.last_saved.is_empty(), "must not commit before close");
        assert_eq!(d.call("pickedfile_write", &[fh1.clone(), bytes_to_val("東🚀".as_bytes())]).expect("w2"), res_ok(Value::U64(7)));
        assert!(d.last_saved.is_empty(), "must not commit before close");
        assert_eq!(d.call("pickedfile_close", &[fh1]).expect("c1"), res_ok(Value::Unit));
        assert_eq!(d.last_saved, "part-東🚀".as_bytes());

        // Closing a new save handle without writing preserves the previous committed save.
        let fh2 = open_save(&mut d);
        assert_eq!(d.call("pickedfile_close", &[fh2]).expect("c2"), res_ok(Value::Unit));
        assert_eq!(d.last_saved, "part-東🚀".as_bytes());

        // Abandoning a written save handle (closing window without closing handle) preserves the previous committed save.
        let _fh3 = open_save(&mut d);
        assert_eq!(d.call("pickedfile_write", &[_fh3, bytes_to_val(b"uncommitted")]).expect("w3"), res_ok(Value::U64(11)));
        assert_eq!(d.call("desktopwindow_close", &[win]).expect("close"), res_ok(Value::Unit));
        assert_eq!(d.last_saved, "part-東🚀".as_bytes());
    }
}

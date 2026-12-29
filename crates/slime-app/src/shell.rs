//! Unified desktop/web/headless app shell (`Window`, `Input`, `Clipboard`,
//! `FileDialog`, lock-free SPSC `AudioRing`) and canonical `.slimerun`-compatible
//! session event recording/replay (`T21`).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::{fnv1a64, AppError};

pub const SESSION_MAGIC: &[u8; 8] = b"SLMAPP01";
const MAX_SESSION_BYTES: usize = 64 * 1024 * 1024;
const MAX_EVENT_STR_LEN: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CursorStyle {
    Default = 0,
    Pointer = 1,
    Text = 2,
    Crosshair = 3,
    ResizeEw = 4,
    ResizeNs = 5,
    Hidden = 6,
}

impl CursorStyle {
    fn from_u8(v: u8) -> Result<Self, AppError> {
        match v {
            0 => Ok(Self::Default),
            1 => Ok(Self::Pointer),
            2 => Ok(Self::Text),
            3 => Ok(Self::Crosshair),
            4 => Ok(Self::ResizeEw),
            5 => Ok(Self::ResizeNs),
            6 => Ok(Self::Hidden),
            _ => Err(AppError::new("session", format!("invalid cursor {v}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowConfig {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub dpi_scale: f32,
    pub fullscreen: bool,
    pub vsync: bool,
}

impl Default for WindowConfig {
    fn default() -> Self {
        Self {
            title: "Slime App".to_owned(),
            width: 1280,
            height: 720,
            dpi_scale: 1.0,
            fullscreen: false,
            vsync: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WindowState {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub dpi_scale: f32,
    pub fullscreen: bool,
    pub cursor: CursorStyle,
    pub is_open: bool,
}

impl WindowState {
    pub fn from_config(cfg: &WindowConfig) -> Self {
        Self {
            title: cfg.title.clone(),
            width: cfg.width.max(1),
            height: cfg.height.max(1),
            dpi_scale: if cfg.dpi_scale.is_finite() && cfg.dpi_scale > 0.0 {
                cfg.dpi_scale
            } else {
                1.0
            },
            fullscreen: cfg.fullscreen,
            cursor: CursorStyle::Default,
            is_open: true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameClock {
    pub frame: u64,
    pub target_hz: u32,
    pub dt_ns: u64,
    pub elapsed_ns: u64,
}

impl FrameClock {
    pub fn new(target_hz: u32) -> Self {
        let hz = target_hz.max(1);
        Self {
            frame: 0,
            target_hz: hz,
            dt_ns: 1_000_000_000 / u64::from(hz),
            elapsed_ns: 0,
        }
    }

    pub fn tick(&mut self, custom_dt_ns: Option<u64>) -> u64 {
        let dt = custom_dt_ns.unwrap_or(self.dt_ns);
        self.frame += 1;
        self.elapsed_ns = self.elapsed_ns.saturating_add(dt);
        dt
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers(pub u8);

impl Modifiers {
    pub const SHIFT: u8 = 1 << 0;
    pub const CTRL: u8 = 1 << 1;
    pub const ALT: u8 = 1 << 2;
    pub const META: u8 = 1 << 3;
}

// The serialized code and spelling used by Input must agree.
macro_rules! key_codes {
    ($($key:ident = $code:literal,)+) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        #[repr(u16)]
        pub enum KeyCode {
            Unknown = 0,
            $($key = $code,)+
        }

        impl KeyCode {
            fn from_u16(value: u16) -> Self {
                match value {
                    $($code => Self::$key,)+
                    _ => Self::Unknown,
                }
            }

            /// Look up an addressable key, excluding the unknown event sentinel.
            pub fn from_name(name: &str) -> Option<Self> {
                match name {
                    $(stringify!($key) => Some(Self::$key),)+
                    _ => None,
                }
            }
        }
    };
}

key_codes! {
    Escape = 1,
    Enter = 2,
    Tab = 3,
    Backspace = 4,
    Space = 5,
    Left = 6,
    Right = 7,
    Up = 8,
    Down = 9,
    KeyA = 10,
    KeyS = 11,
    KeyW = 12,
    KeyD = 13,
    KeyZ = 14,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MouseButton {
    Left = 0,
    Right = 1,
    Middle = 2,
    Other = 3,
}

impl MouseButton {
    fn from_u8(v: u8) -> Result<Self, AppError> {
        match v {
            0 => Ok(Self::Left),
            1 => Ok(Self::Right),
            2 => Ok(Self::Middle),
            3 => Ok(Self::Other),
            _ => Err(AppError::new("session", format!("invalid mouse button {v}"))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum TouchPhase {
    Began = 0,
    Moved = 1,
    Ended = 2,
    Cancelled = 3,
}

impl TouchPhase {
    fn from_u8(v: u8) -> Result<Self, AppError> {
        match v {
            0 => Ok(Self::Began),
            1 => Ok(Self::Moved),
            2 => Ok(Self::Ended),
            3 => Ok(Self::Cancelled),
            _ => Err(AppError::new("session", format!("invalid touch phase {v}"))),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    KeyDown { key: KeyCode, scancode: u32, mods: Modifiers },
    KeyUp { key: KeyCode, scancode: u32, mods: Modifiers },
    PointerMove { x: f32, y: f32 },
    PointerButton { button: MouseButton, pressed: bool, x: f32, y: f32 },
    Scroll { dx: f32, dy: f32 },
    GamepadButton { pad: u8, button: u8, pressed: bool },
    GamepadAxis { pad: u8, axis: u8, value: f32 },
    Touch { id: u64, phase: TouchPhase, x: f32, y: f32 },
    TextInput { text: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Clipboard {
    text: String,
}

impl Clipboard {
    pub fn get_text(&self) -> &str {
        &self.text
    }

    pub fn set_text(&mut self, text: impl Into<String>) {
        self.text = text.into();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogFilter {
    pub label: String,
    pub extensions: Vec<String>,
}

/// Scripted deterministic file-dialog provider for headless tests and replay.
#[derive(Clone, Debug, Default)]
pub struct FileDialog {
    scripted_opens: VecDeque<Option<String>>,
    scripted_saves: VecDeque<Option<String>>,
}

impl FileDialog {
    pub fn enqueue_open(&mut self, result: Option<String>) {
        self.scripted_opens.push_back(result);
    }

    pub fn enqueue_save(&mut self, result: Option<String>) {
        self.scripted_saves.push_back(result);
    }

    pub fn open_file(&mut self, _filters: &[DialogFilter]) -> Option<String> {
        self.scripted_opens.pop_front().flatten()
    }

    pub fn save_file(&mut self, _default_name: &str, _filters: &[DialogFilter]) -> Option<String> {
        self.scripted_saves.pop_front().flatten()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub frame_quantum: usize,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            channels: 2,
            frame_quantum: 256,
        }
    }
}

/// Safe-Rust lock-free SPSC stereo `f32` audio ring buffer (`@no_alloc` on push/pop).
/// Uses `AtomicU32` bit slots so there is zero `unsafe` while remaining `Send + Sync`.
pub struct AudioRing {
    slots: Vec<AtomicU32>,
    mask: usize,
    channels: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

impl AudioRing {
    pub fn new(frame_capacity: usize, channels: u16) -> Result<Self, AppError> {
        let ch = usize::from(channels);
        if ch == 0 || ch > 8 {
            return Err(AppError::new("audio", format!("unsupported channel count {ch}")));
        }
        let samples = frame_capacity
            .max(16)
            .checked_mul(ch)
            .ok_or_else(|| AppError::new("audio", "ring capacity overflow"))?;
        let pow2 = samples
            .checked_next_power_of_two()
            .ok_or_else(|| AppError::new("audio", "ring capacity exceeds usize"))?;
        let mut slots = Vec::with_capacity(pow2);
        slots.resize_with(pow2, || AtomicU32::new(0));
        Ok(Self {
            slots,
            mask: pow2 - 1,
            channels: ch,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        })
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn sample_capacity(&self) -> usize {
        self.slots.len()
    }

    /// Pushes interleaved samples without allocating; returns number of samples accepted.
    pub fn push_samples(&self, src: &[f32]) -> usize {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        let free = self.slots.len() - head.wrapping_sub(tail);
        let count = src.len().min(free);
        for (i, &sample) in src[..count].iter().enumerate() {
            self.slots[(head.wrapping_add(i)) & self.mask]
                .store(sample.to_bits(), Ordering::Relaxed);
        }
        self.head.store(head.wrapping_add(count), Ordering::Release);
        count
    }

    /// Pops interleaved samples without allocating; returns number of samples written.
    pub fn pop_samples(&self, dst: &mut [f32]) -> usize {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        let avail = head.wrapping_sub(tail);
        let count = dst.len().min(avail);
        for (i, out) in dst[..count].iter_mut().enumerate() {
            let bits = self.slots[(tail.wrapping_add(i)) & self.mask].load(Ordering::Relaxed);
            *out = f32::from_bits(bits);
        }
        self.tail.store(tail.wrapping_add(count), Ordering::Release);
        count
    }
}

/// Canonical event recorded for `.slimerun` UI/audio session determinism.
#[derive(Clone, Debug, PartialEq)]
pub enum AppShellEvent {
    FrameTick { frame: u64, dt_ns: u64 },
    WindowResize { width: u32, height: u32, dpi_scale: f32 },
    CursorChanged { cursor: CursorStyle },
    Input(InputEvent),
    ClipboardSet { text: String },
    ClipboardGet { text_hash: u64, len: u32 },
    FileOpen { path: Option<String> },
    FileSave { path: Option<String> },
    AudioTick { frames: u32, sample_hash: u64 },
    HotReload { from_gen: u64, to_gen: u64, ok: bool, duration_us: u64, state_bytes: u64 },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionLog {
    pub events: Vec<AppShellEvent>,
}

impl SessionLog {
    pub fn push(&mut self, event: AppShellEvent) {
        self.events.push(event);
    }

    pub fn replay_hash(&self) -> u64 {
        fnv1a64(&encode_session_events(&self.events))
    }
}

/// Unified virtual/headless app shell wiring `Window`, `Input`, `Clipboard`,
/// `FileDialog`, `AudioRing`, and `SessionLog`.
pub struct AppShell {
    pub window: WindowState,
    pub clock: FrameClock,
    pub clipboard: Clipboard,
    pub dialog: FileDialog,
    pub audio_config: AudioConfig,
    pub audio_ring: AudioRing,
    pub session: SessionLog,
}

impl AppShell {
    pub fn new(win_cfg: WindowConfig, audio_cfg: AudioConfig, target_hz: u32) -> Result<Self, AppError> {
        let ring = AudioRing::new(audio_cfg.frame_quantum.saturating_mul(8), audio_cfg.channels)?;
        Ok(Self {
            window: WindowState::from_config(&win_cfg),
            clock: FrameClock::new(target_hz),
            clipboard: Clipboard::default(),
            dialog: FileDialog::default(),
            audio_config: audio_cfg,
            audio_ring: ring,
            session: SessionLog::default(),
        })
    }

    pub fn tick_frame(&mut self, custom_dt_ns: Option<u64>) {
        let dt_ns = self.clock.tick(custom_dt_ns);
        self.session.push(AppShellEvent::FrameTick {
            frame: self.clock.frame,
            dt_ns,
        });
    }

    pub fn resize(&mut self, width: u32, height: u32, dpi_scale: f32) {
        self.window.width = width.max(1);
        self.window.height = height.max(1);
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.window.dpi_scale = dpi_scale;
        }
        self.session.push(AppShellEvent::WindowResize {
            width: self.window.width,
            height: self.window.height,
            dpi_scale: self.window.dpi_scale,
        });
    }

    pub fn set_cursor(&mut self, cursor: CursorStyle) {
        self.window.cursor = cursor;
        self.session.push(AppShellEvent::CursorChanged { cursor });
    }

    pub fn push_input(&mut self, event: InputEvent) {
        self.session.push(AppShellEvent::Input(event));
    }

    pub fn set_clipboard(&mut self, text: impl Into<String>) {
        let s = text.into();
        self.clipboard.set_text(s.clone());
        self.session.push(AppShellEvent::ClipboardSet { text: s });
    }

    pub fn get_clipboard(&mut self) -> String {
        let s = self.clipboard.get_text().to_owned();
        self.session.push(AppShellEvent::ClipboardGet {
            text_hash: fnv1a64(s.as_bytes()),
            len: s.len() as u32,
        });
        s
    }

    pub fn open_file(&mut self, filters: &[DialogFilter]) -> Option<String> {
        let res = self.dialog.open_file(filters);
        self.session.push(AppShellEvent::FileOpen { path: res.clone() });
        res
    }

    pub fn save_file(&mut self, default_name: &str, filters: &[DialogFilter]) -> Option<String> {
        let res = self.dialog.save_file(default_name, filters);
        self.session.push(AppShellEvent::FileSave { path: res.clone() });
        res
    }

    pub fn submit_audio(&mut self, interleaved: &[f32]) -> usize {
        let written = self.audio_ring.push_samples(interleaved);
        let frames = (written / self.audio_ring.channels()) as u32;
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &s in &interleaved[..written] {
            let bits = if s == 0.0 { 0u32 } else { s.to_bits() };
            for b in bits.to_le_bytes() {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
            }
        }
        self.session.push(AppShellEvent::AudioTick { frames, sample_hash: h });
        written
    }
}

/// Encodes canonical `AppShellEvent` streams with magic header and FNV-1a checksum.
pub fn encode_session_events(events: &[AppShellEvent]) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(&(events.len() as u32).to_le_bytes());
    for ev in events {
        match ev {
            AppShellEvent::FrameTick { frame, dt_ns } => {
                body.push(0);
                body.extend_from_slice(&frame.to_le_bytes());
                body.extend_from_slice(&dt_ns.to_le_bytes());
            }
            AppShellEvent::WindowResize { width, height, dpi_scale } => {
                body.push(1);
                body.extend_from_slice(&width.to_le_bytes());
                body.extend_from_slice(&height.to_le_bytes());
                body.extend_from_slice(&dpi_scale.to_bits().to_le_bytes());
            }
            AppShellEvent::CursorChanged { cursor } => {
                body.push(2);
                body.push(*cursor as u8);
            }
            AppShellEvent::Input(inp) => {
                body.push(3);
                encode_input(inp, &mut body);
            }
            AppShellEvent::ClipboardSet { text } => {
                body.push(4);
                write_str(text, &mut body);
            }
            AppShellEvent::ClipboardGet { text_hash, len } => {
                body.push(5);
                body.extend_from_slice(&text_hash.to_le_bytes());
                body.extend_from_slice(&len.to_le_bytes());
            }
            AppShellEvent::FileOpen { path } => {
                body.push(6);
                write_opt_str(path.as_deref(), &mut body);
            }
            AppShellEvent::FileSave { path } => {
                body.push(7);
                write_opt_str(path.as_deref(), &mut body);
            }
            AppShellEvent::AudioTick { frames, sample_hash } => {
                body.push(8);
                body.extend_from_slice(&frames.to_le_bytes());
                body.extend_from_slice(&sample_hash.to_le_bytes());
            }
            AppShellEvent::HotReload {
                from_gen,
                to_gen,
                ok,
                duration_us,
                state_bytes,
            } => {
                body.push(9);
                body.extend_from_slice(&from_gen.to_le_bytes());
                body.extend_from_slice(&to_gen.to_le_bytes());
                body.push(u8::from(*ok));
                body.extend_from_slice(&duration_us.to_le_bytes());
                body.extend_from_slice(&state_bytes.to_le_bytes());
            }
        }
    }
    let csum = fnv1a64(&body);
    let mut out = Vec::with_capacity(8 + body.len() + 8);
    out.extend_from_slice(SESSION_MAGIC);
    out.extend_from_slice(&body);
    out.extend_from_slice(&csum.to_le_bytes());
    out
}

fn encode_input(inp: &InputEvent, out: &mut Vec<u8>) {
    match inp {
        InputEvent::KeyDown { key, scancode, mods } => {
            out.push(0);
            out.extend_from_slice(&(*key as u16).to_le_bytes());
            out.extend_from_slice(&scancode.to_le_bytes());
            out.push(mods.0);
        }
        InputEvent::KeyUp { key, scancode, mods } => {
            out.push(1);
            out.extend_from_slice(&(*key as u16).to_le_bytes());
            out.extend_from_slice(&scancode.to_le_bytes());
            out.push(mods.0);
        }
        InputEvent::PointerMove { x, y } => {
            out.push(2);
            out.extend_from_slice(&x.to_bits().to_le_bytes());
            out.extend_from_slice(&y.to_bits().to_le_bytes());
        }
        InputEvent::PointerButton { button, pressed, x, y } => {
            out.push(3);
            out.push(*button as u8);
            out.push(u8::from(*pressed));
            out.extend_from_slice(&x.to_bits().to_le_bytes());
            out.extend_from_slice(&y.to_bits().to_le_bytes());
        }
        InputEvent::Scroll { dx, dy } => {
            out.push(4);
            out.extend_from_slice(&dx.to_bits().to_le_bytes());
            out.extend_from_slice(&dy.to_bits().to_le_bytes());
        }
        InputEvent::GamepadButton { pad, button, pressed } => {
            out.push(5);
            out.push(*pad);
            out.push(*button);
            out.push(u8::from(*pressed));
        }
        InputEvent::GamepadAxis { pad, axis, value } => {
            out.push(6);
            out.push(*pad);
            out.push(*axis);
            out.extend_from_slice(&value.to_bits().to_le_bytes());
        }
        InputEvent::Touch { id, phase, x, y } => {
            out.push(7);
            out.extend_from_slice(&id.to_le_bytes());
            out.push(*phase as u8);
            out.extend_from_slice(&x.to_bits().to_le_bytes());
            out.extend_from_slice(&y.to_bits().to_le_bytes());
        }
        InputEvent::TextInput { text } => {
            out.push(8);
            write_str(text, out);
        }
    }
}

/// Decodes and validates a checksummed `SLMAPP01` session log.
pub fn decode_session_events(bytes: &[u8]) -> Result<Vec<AppShellEvent>, AppError> {
    if bytes.len() < 16 || bytes.len() > MAX_SESSION_BYTES || &bytes[..8] != SESSION_MAGIC {
        return Err(AppError::new("session", "invalid SLMAPP01 header or size"));
    }
    let body = &bytes[8..bytes.len() - 8];
    let want = u64::from_le_bytes(
        bytes[bytes.len() - 8..]
            .try_into()
            .map_err(|_| AppError::new("session", "missing checksum"))?,
    );
    if fnv1a64(body) != want {
        return Err(AppError::new("session", "SLMAPP01 checksum mismatch"));
    }
    let mut c = Cursor { data: body, pos: 0 };
    let count = c.u32()? as usize;
    let mut out = Vec::with_capacity(count.min(4096));
    for _ in 0..count {
        let ev = match c.u8()? {
            0 => AppShellEvent::FrameTick { frame: c.u64()?, dt_ns: c.u64()? },
            1 => AppShellEvent::WindowResize {
                width: c.u32()?,
                height: c.u32()?,
                dpi_scale: c.f32()?,
            },
            2 => AppShellEvent::CursorChanged { cursor: CursorStyle::from_u8(c.u8()?)? },
            3 => AppShellEvent::Input(decode_input(&mut c)?),
            4 => AppShellEvent::ClipboardSet { text: c.str()? },
            5 => AppShellEvent::ClipboardGet { text_hash: c.u64()?, len: c.u32()? },
            6 => AppShellEvent::FileOpen { path: c.opt_str()? },
            7 => AppShellEvent::FileSave { path: c.opt_str()? },
            8 => AppShellEvent::AudioTick { frames: c.u32()?, sample_hash: c.u64()? },
            9 => AppShellEvent::HotReload {
                from_gen: c.u64()?,
                to_gen: c.u64()?,
                ok: c.bool()?,
                duration_us: c.u64()?,
                state_bytes: c.u64()?,
            },
            other => return Err(AppError::new("session", format!("unknown event tag {other}"))),
        };
        out.push(ev);
    }
    if c.pos != c.data.len() {
        return Err(AppError::new("session", "trailing bytes in SLMAPP01 stream"));
    }
    Ok(out)
}

fn decode_input(c: &mut Cursor<'_>) -> Result<InputEvent, AppError> {
    Ok(match c.u8()? {
        0 => InputEvent::KeyDown {
            key: KeyCode::from_u16(c.u16()?),
            scancode: c.u32()?,
            mods: Modifiers(c.u8()?),
        },
        1 => InputEvent::KeyUp {
            key: KeyCode::from_u16(c.u16()?),
            scancode: c.u32()?,
            mods: Modifiers(c.u8()?),
        },
        2 => InputEvent::PointerMove { x: c.f32()?, y: c.f32()? },
        3 => InputEvent::PointerButton {
            button: MouseButton::from_u8(c.u8()?)?,
            pressed: c.bool()?,
            x: c.f32()?,
            y: c.f32()?,
        },
        4 => InputEvent::Scroll { dx: c.f32()?, dy: c.f32()? },
        5 => InputEvent::GamepadButton { pad: c.u8()?, button: c.u8()?, pressed: c.bool()? },
        6 => InputEvent::GamepadAxis { pad: c.u8()?, axis: c.u8()?, value: c.f32()? },
        7 => InputEvent::Touch {
            id: c.u64()?,
            phase: TouchPhase::from_u8(c.u8()?)?,
            x: c.f32()?,
            y: c.f32()?,
        },
        8 => InputEvent::TextInput { text: c.str()? },
        other => return Err(AppError::new("session", format!("unknown input tag {other}"))),
    })
}

fn write_str(s: &str, out: &mut Vec<u8>) {
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
}

fn write_opt_str(s: Option<&str>, out: &mut Vec<u8>) {
    match s {
        Some(v) => {
            out.push(1);
            write_str(v, out);
        }
        None => out.push(0),
    }
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Cursor<'_> {
    fn take(&mut self, n: usize) -> Result<&[u8], AppError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| AppError::new("session", "length overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or_else(|| AppError::new("session", "truncated stream"))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, AppError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, AppError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            b => Err(AppError::new("session", format!("invalid bool byte {b}"))),
        }
    }

    fn u16(&mut self) -> Result<u16, AppError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, AppError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn u64(&mut self) -> Result<u64, AppError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
    }

    fn f32(&mut self) -> Result<f32, AppError> {
        Ok(f32::from_bits(self.u32()?))
    }

    fn str(&mut self) -> Result<String, AppError> {
        let len = self.u32()? as usize;
        if len > MAX_EVENT_STR_LEN {
            return Err(AppError::new("session", format!("string length {len} exceeds limit")));
        }
        String::from_utf8(self.take(len)?.to_vec())
            .map_err(|_| AppError::new("session", "invalid UTF-8 string"))
    }

    fn opt_str(&mut self) -> Result<Option<String>, AppError> {
        if self.bool()? {
            Ok(Some(self.str()?))
        } else {
            Ok(None)
        }
    }
}

//! Compact pin-free parked-task frame layout and explicit wait-set structures.
//!
//! Layout matches `docs/v0.0.10-runtime.md` ("Compact parked-task frame layout"):
//! - Fixed header (`<= 64 B` target for metadata, zero interior pointers).
//! - Movable `bytes: Box<[u8]>` holding ONLY live locals and activation metadata
//!   in dense little-endian slots (3–11 B per scalar/ref slot).
//! - Lazily boxed `cold: Option<Box<CompactCold>>` (0 heap bytes for plain waits).

use slime_mir::{BlockId, EnumId, FuncId, LocalId, Place, StructId, Span};

use crate::value::{HandleValue, RefStep, RefTarget, Value};
use crate::vm::Frame;

/// Target ceiling per parked task (bytes) leaving room for 1M tasks in 1 GB.
pub const PARKED_FRAME_BUDGET_BYTES: usize = 1024;

/// Canonical wait reason discriminant stored in compact parked-task headers.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParkedWaitKind {
    None = 0,
    ChanRecv = 1,
    ChanSend = 2,
    Lock = 3,
    Timer = 4,
    Socket = 5,
    NetWait = 6,
    Slot = 7,
    Join = 8,
    Select = 9,
}

impl ParkedWaitKind {
    pub const COUNT: usize = 10;

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ChanRecv => "chan_recv",
            Self::ChanSend => "chan_send",
            Self::Lock => "lock",
            Self::Timer => "timer",
            Self::Socket => "socket",
            Self::NetWait => "net_wait",
            Self::Slot => "slot",
            Self::Join => "join",
            Self::Select => "select",
        }
    }
}

/// Fixed header matching the task runtime contract (<= 64 B on 64-bit hosts).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompactTaskHeader {
    pub task_id: u64,
    pub scope_id: u64,
    pub wait_target: u64,
    pub deadline_ns: u64,
    pub state_tag: u32,
    pub wait_kind: u8,
    pub flags: u8,
    pub frame_count: u16,
}

impl CompactTaskHeader {
    pub const FLAG_CANCELLED: u8 = 1 << 0;
    pub const FLAG_RESUMABLE: u8 = 1 << 1;
    pub const FLAG_STARTED: u8 = 1 << 2;
    pub const FLAG_TRAP_PENDING: u8 = 1 << 3;
}

const _: () = assert!(std::mem::size_of::<CompactTaskHeader>() <= 64);

/// Lazily allocated cold state for a parked continuation.
///
/// Only allocated when a frame contains a non-inline value (`Table`, `Columns`,
/// `ColumnsView`, large aggregate) or a projected `Place` destination. Plain
/// scalars, floats, handles, `RefTarget::{Local,Heap,Temp}` (with steps),
/// `Slice`, `Struct`, `Enum`, `Tuple`, `Array`, `Span`, and `u64` invocations
/// encode directly into `CompactFrameBuf::bytes`.
#[derive(Default)]
pub(crate) struct CompactCold {
    pub(crate) values: Box<[Value]>,
    pub(crate) places: Box<[Place]>,
}

fn approx_value_heap_bytes(v: &Value) -> usize {
    match v {
        Value::Struct { fields, .. } => {
            fields.capacity() * std::mem::size_of::<Value>()
                + fields.iter().map(approx_value_heap_bytes).sum::<usize>()
        }
        Value::Enum { payload, .. } => {
            payload.capacity() * std::mem::size_of::<Value>()
                + payload.iter().map(approx_value_heap_bytes).sum::<usize>()
        }
        Value::Tuple(elems) | Value::Array(elems) => {
            elems.capacity() * std::mem::size_of::<Value>()
                + elems.iter().map(approx_value_heap_bytes).sum::<usize>()
        }
        Value::Ref(rt) => approx_ref_heap_bytes(rt),
        Value::Slice { target, .. } => approx_ref_heap_bytes(target),
        _ => 0,
    }
}

fn approx_ref_heap_bytes(rt: &RefTarget) -> usize {
    match rt {
        RefTarget::Local { steps, .. }
        | RefTarget::Heap { steps, .. }
        | RefTarget::Shared { steps, .. }
        | RefTarget::Temp { steps, .. } => steps.capacity() * std::mem::size_of::<RefStep>(),
        RefTarget::StaticBytes { steps, .. } => steps.capacity() * std::mem::size_of::<RefStep>(),
        RefTarget::TableRow { owner, row_steps, .. } => {
            std::mem::size_of::<RefTarget>()
                + approx_ref_heap_bytes(owner)
                + row_steps.capacity() * std::mem::size_of::<RefStep>()
        }
        RefTarget::ColumnSlice { owner, steps, .. } => {
            std::mem::size_of::<RefTarget>()
                + approx_ref_heap_bytes(owner)
                + steps.capacity() * std::mem::size_of::<RefStep>()
        }
    }
}

impl CompactCold {
    fn from_vecs(values: Vec<Value>, places: Vec<Place>) -> Option<Box<Self>> {
        if values.is_empty() && places.is_empty() {
            None
        } else {
            Some(Box::new(Self {
                values: values.into_boxed_slice(),
                places: places.into_boxed_slice(),
            }))
        }
    }

    fn approx_heap_bytes(&self) -> usize {
        self.values.len() * std::mem::size_of::<Value>()
            + self.values.iter().map(approx_value_heap_bytes).sum::<usize>()
            + self.places.len() * std::mem::size_of::<Place>()
            + self
                .places
                .iter()
                .map(|p| p.projections.capacity() * std::mem::size_of::<slime_mir::Projection>())
                .sum::<usize>()
    }
}

/// Pin-free compact snapshot of a task's suspended activation frames.
pub(crate) struct CompactFrameBuf {
    pub(crate) frame_count: u16,
    pub(crate) bytes: Box<[u8]>,
    pub(crate) cold: Option<Box<CompactCold>>,
}

const TAG_UNIT: u8 = 0;
const TAG_BOOL_FALSE: u8 = 1;
const TAG_BOOL_TRUE: u8 = 2;
const TAG_I32: u8 = 3;
const TAG_U32: u8 = 4;
const TAG_F32: u8 = 5;
const TAG_FUNC: u8 = 6;
const TAG_I64: u8 = 7;
const TAG_U64: u8 = 8;
const TAG_F64: u8 = 9;
const TAG_HANDLE: u8 = 10;
const TAG_REF_LOCAL: u8 = 11;
const TAG_REF_HEAP: u8 = 12;
const TAG_REF_TEMP: u8 = 13;
const TAG_REF_LOCAL_STEPS: u8 = 14;
const TAG_REF_HEAP_STEPS: u8 = 15;
const TAG_REF_TEMP_STEPS: u8 = 16;
const TAG_SLICE: u8 = 17;
const TAG_STRUCT: u8 = 18;
const TAG_ENUM: u8 = 19;
const TAG_TUPLE: u8 = 20;
const TAG_ARRAY: u8 = 21;
const TAG_VEC2: u8 = 22;
const TAG_VEC3: u8 = 23;
const TAG_VEC4: u8 = 24;
const TAG_MAT4: u8 = 25;
const TAG_SPILL: u8 = 26;

const STEP_FIELD: u8 = 0;
const STEP_INDEX: u8 = 1;
const STEP_DOWNCAST: u8 = 2;

const MAX_INLINE_AGG_LEN: usize = 32;
const MAX_INLINE_STEPS: usize = 16;

const FRAME_FLAG_BOUNDARY: u8 = 1 << 0;
const FRAME_FLAG_DST_LOCAL: u8 = 1 << 1;
const FRAME_FLAG_DST_SPILL: u8 = 1 << 2;
const FRAME_FLAG_INV_U64: u8 = 1 << 3;
const FRAME_FLAG_SPAN_INLINE: u8 = 1 << 4;

fn can_inline_ref(rt: &RefTarget) -> bool {
    match rt {
        RefTarget::Local { frame, local, steps } => {
            *frame <= u16::MAX as usize && *local <= u16::MAX as u32 && steps.len() <= MAX_INLINE_STEPS
        }
        RefTarget::Heap { steps, .. } | RefTarget::Temp { steps, .. } => {
            steps.len() <= MAX_INLINE_STEPS
        }
        _ => false,
    }
}

fn can_inline_value(v: &Value, depth: u8) -> bool {
    if depth > 4 {
        return false;
    }
    match v {
        Value::Unit
        | Value::Bool(_)
        | Value::I32(_)
        | Value::U32(_)
        | Value::F32(_)
        | Value::Func(_)
        | Value::I64(_)
        | Value::U64(_)
        | Value::F64(_)
        | Value::Handle(_)
        | Value::Vec2(_)
        | Value::Vec3(_)
        | Value::Vec4(_)
        | Value::Mat4(_) => true,
        Value::Ref(rt) | Value::Slice { target: rt, .. } => can_inline_ref(rt),
        Value::Struct { fields, .. } => {
            fields.len() <= MAX_INLINE_AGG_LEN
                && fields.iter().all(|f| can_inline_value(f, depth + 1))
        }
        Value::Enum { payload, .. } => {
            payload.len() <= MAX_INLINE_AGG_LEN
                && payload.iter().all(|f| can_inline_value(f, depth + 1))
        }
        Value::Tuple(elems) | Value::Array(elems) => {
            elems.len() <= MAX_INLINE_AGG_LEN
                && elems.iter().all(|f| can_inline_value(f, depth + 1))
        }
        _ => false,
    }
}

fn encode_steps(bytes: &mut Vec<u8>, steps: &[RefStep]) {
    bytes.push(steps.len() as u8);
    for step in steps {
        match *step {
            RefStep::Field(f) => {
                bytes.push(STEP_FIELD);
                bytes.extend_from_slice(&f.to_le_bytes());
            }
            RefStep::Index(i) => {
                bytes.push(STEP_INDEX);
                bytes.extend_from_slice(&(i as u64).to_le_bytes());
            }
            RefStep::Downcast(v) => {
                bytes.push(STEP_DOWNCAST);
                bytes.extend_from_slice(&v.to_le_bytes());
            }
        }
    }
}

fn encode_inline_ref(bytes: &mut Vec<u8>, rt: &RefTarget) {
    match rt {
        RefTarget::Local { frame, local, steps } => {
            if steps.is_empty() {
                bytes.push(TAG_REF_LOCAL);
                bytes.extend_from_slice(&(*frame as u16).to_le_bytes());
                bytes.extend_from_slice(&(*local as u16).to_le_bytes());
            } else {
                bytes.push(TAG_REF_LOCAL_STEPS);
                bytes.extend_from_slice(&(*frame as u16).to_le_bytes());
                bytes.extend_from_slice(&(*local as u16).to_le_bytes());
                encode_steps(bytes, steps);
            }
        }
        RefTarget::Heap { alloc_id, steps } => {
            if steps.is_empty() {
                bytes.push(TAG_REF_HEAP);
                bytes.extend_from_slice(&alloc_id.to_le_bytes());
            } else {
                bytes.push(TAG_REF_HEAP_STEPS);
                bytes.extend_from_slice(&alloc_id.to_le_bytes());
                encode_steps(bytes, steps);
            }
        }
        RefTarget::Temp { id, steps } => {
            if steps.is_empty() {
                bytes.push(TAG_REF_TEMP);
                bytes.extend_from_slice(&id.to_le_bytes());
            } else {
                bytes.push(TAG_REF_TEMP_STEPS);
                bytes.extend_from_slice(&id.to_le_bytes());
                encode_steps(bytes, steps);
            }
        }
        _ => unreachable!("checked by can_inline_ref"),
    }
}

fn encode_value(bytes: &mut Vec<u8>, cold_values: &mut Vec<Value>, val: &Value, depth: u8) {
    if !can_inline_value(val, depth) {
        let idx = u16::try_from(cold_values.len()).expect("compact cold value count exceeds u16::MAX");
        cold_values.push(val.clone());
        bytes.push(TAG_SPILL);
        bytes.extend_from_slice(&idx.to_le_bytes());
        return;
    }
    match val {
        Value::Unit => bytes.push(TAG_UNIT),
        Value::Bool(false) => bytes.push(TAG_BOOL_FALSE),
        Value::Bool(true) => bytes.push(TAG_BOOL_TRUE),
        Value::I32(v) => {
            bytes.push(TAG_I32);
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Value::U32(v) => {
            bytes.push(TAG_U32);
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Value::F32(v) => {
            bytes.push(TAG_F32);
            bytes.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        Value::Func(fid) => {
            bytes.push(TAG_FUNC);
            bytes.extend_from_slice(&fid.0.to_le_bytes());
        }
        Value::I64(v) => {
            bytes.push(TAG_I64);
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Value::U64(v) => {
            bytes.push(TAG_U64);
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        Value::F64(v) => {
            bytes.push(TAG_F64);
            bytes.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        Value::Handle(h) => {
            bytes.push(TAG_HANDLE);
            bytes.extend_from_slice(&h.table_id.to_le_bytes());
            bytes.extend_from_slice(&h.slot.to_le_bytes());
            bytes.extend_from_slice(&h.gen.to_le_bytes());
        }
        Value::Vec2(a) => {
            bytes.push(TAG_VEC2);
            for x in a {
                bytes.extend_from_slice(&x.to_bits().to_le_bytes());
            }
        }
        Value::Vec3(a) => {
            bytes.push(TAG_VEC3);
            for x in a {
                bytes.extend_from_slice(&x.to_bits().to_le_bytes());
            }
        }
        Value::Vec4(a) => {
            bytes.push(TAG_VEC4);
            for x in a {
                bytes.extend_from_slice(&x.to_bits().to_le_bytes());
            }
        }
        Value::Mat4(a) => {
            bytes.push(TAG_MAT4);
            for x in a {
                bytes.extend_from_slice(&x.to_bits().to_le_bytes());
            }
        }
        Value::Ref(rt) => encode_inline_ref(bytes, rt),
        Value::Slice { target, start, len } => {
            bytes.push(TAG_SLICE);
            encode_inline_ref(bytes, target);
            bytes.extend_from_slice(&(*start as u64).to_le_bytes());
            bytes.extend_from_slice(&(*len as u64).to_le_bytes());
        }
        Value::Struct { id, fields } => {
            bytes.push(TAG_STRUCT);
            bytes.extend_from_slice(&id.0.to_le_bytes());
            bytes.push(fields.len() as u8);
            for f in fields {
                encode_value(bytes, cold_values, f, depth + 1);
            }
        }
        Value::Enum { id, variant, payload } => {
            bytes.push(TAG_ENUM);
            bytes.extend_from_slice(&id.0.to_le_bytes());
            bytes.extend_from_slice(&variant.to_le_bytes());
            bytes.push(payload.len() as u8);
            for f in payload {
                encode_value(bytes, cold_values, f, depth + 1);
            }
        }
        Value::Tuple(elems) => {
            bytes.push(TAG_TUPLE);
            bytes.push(elems.len() as u8);
            for f in elems {
                encode_value(bytes, cold_values, f, depth + 1);
            }
        }
        Value::Array(elems) => {
            bytes.push(TAG_ARRAY);
            bytes.push(elems.len() as u8);
            for f in elems {
                encode_value(bytes, cold_values, f, depth + 1);
            }
        }
        _ => unreachable!("checked by can_inline_value"),
    }
}

const MAX_COMPACT_DECODE_DEPTH: u8 = 32;

const KNOWN_FRAME_FLAGS: u8 = FRAME_FLAG_BOUNDARY
    | FRAME_FLAG_DST_LOCAL
    | FRAME_FLAG_DST_SPILL
    | FRAME_FLAG_INV_U64
    | FRAME_FLAG_SPAN_INLINE;

fn try_rd_u8(b: &[u8], p: &mut usize) -> Result<u8, String> {
    let &v = b.get(*p).ok_or_else(|| "truncated compact frame (u8)".to_owned())?;
    *p += 1;
    Ok(v)
}

fn try_rd_u16(b: &[u8], p: &mut usize) -> Result<u16, String> {
    let s = b
        .get(*p..*p + 2)
        .ok_or_else(|| "truncated compact frame (u16)".to_owned())?;
    *p += 2;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

fn try_rd_u32(b: &[u8], p: &mut usize) -> Result<u32, String> {
    let s = b
        .get(*p..*p + 4)
        .ok_or_else(|| "truncated compact frame (u32)".to_owned())?;
    *p += 4;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn try_rd_u64(b: &[u8], p: &mut usize) -> Result<u64, String> {
    let s = b
        .get(*p..*p + 8)
        .ok_or_else(|| "truncated compact frame (u64)".to_owned())?;
    *p += 8;
    Ok(u64::from_le_bytes([
        s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7],
    ]))
}

fn try_decode_steps(b: &[u8], p: &mut usize) -> Result<Vec<RefStep>, String> {
    let n = try_rd_u8(b, p)? as usize;
    let mut steps = Vec::with_capacity(n);
    for _ in 0..n {
        match try_rd_u8(b, p)? {
            STEP_FIELD => steps.push(RefStep::Field(try_rd_u32(b, p)?)),
            STEP_INDEX => {
                let idx = usize::try_from(try_rd_u64(b, p)?)
                    .map_err(|_| "compact RefStep index exceeds usize".to_owned())?;
                steps.push(RefStep::Index(idx));
            }
            STEP_DOWNCAST => steps.push(RefStep::Downcast(try_rd_u32(b, p)?)),
            other => return Err(format!("invalid compact RefStep tag {other}")),
        }
    }
    Ok(steps)
}

fn try_decode_ref_with_tag(tag: u8, b: &[u8], p: &mut usize) -> Result<RefTarget, String> {
    match tag {
        TAG_REF_LOCAL => Ok(RefTarget::Local {
            frame: try_rd_u16(b, p)? as usize,
            local: try_rd_u16(b, p)? as u32,
            steps: Vec::new(),
        }),
        TAG_REF_LOCAL_STEPS => Ok(RefTarget::Local {
            frame: try_rd_u16(b, p)? as usize,
            local: try_rd_u16(b, p)? as u32,
            steps: try_decode_steps(b, p)?,
        }),
        TAG_REF_HEAP => Ok(RefTarget::Heap {
            alloc_id: try_rd_u64(b, p)?,
            steps: Vec::new(),
        }),
        TAG_REF_HEAP_STEPS => Ok(RefTarget::Heap {
            alloc_id: try_rd_u64(b, p)?,
            steps: try_decode_steps(b, p)?,
        }),
        TAG_REF_TEMP => Ok(RefTarget::Temp {
            id: try_rd_u64(b, p)?,
            steps: Vec::new(),
        }),
        TAG_REF_TEMP_STEPS => Ok(RefTarget::Temp {
            id: try_rd_u64(b, p)?,
            steps: try_decode_steps(b, p)?,
        }),
        other => Err(format!("invalid compact RefTarget tag {other}")),
    }
}

fn try_decode_value(
    b: &[u8],
    p: &mut usize,
    cold_values: &[Value],
    depth: u8,
) -> Result<Value, String> {
    if depth > MAX_COMPACT_DECODE_DEPTH {
        return Err("compact frame value nesting depth exceeded".to_owned());
    }
    let tag = try_rd_u8(b, p)?;
    match tag {
        TAG_UNIT => Ok(Value::Unit),
        TAG_BOOL_FALSE => Ok(Value::Bool(false)),
        TAG_BOOL_TRUE => Ok(Value::Bool(true)),
        TAG_I32 => Ok(Value::I32(try_rd_u32(b, p)? as i32)),
        TAG_U32 => Ok(Value::U32(try_rd_u32(b, p)?)),
        TAG_F32 => Ok(Value::F32(f32::from_bits(try_rd_u32(b, p)?))),
        TAG_FUNC => Ok(Value::Func(FuncId(try_rd_u32(b, p)?))),
        TAG_I64 => Ok(Value::I64(try_rd_u64(b, p)? as i64)),
        TAG_U64 => Ok(Value::U64(try_rd_u64(b, p)?)),
        TAG_F64 => Ok(Value::F64(f64::from_bits(try_rd_u64(b, p)?))),
        TAG_HANDLE => Ok(Value::Handle(HandleValue {
            table_id: try_rd_u32(b, p)?,
            slot: try_rd_u32(b, p)?,
            gen: try_rd_u32(b, p)?,
        })),
        TAG_VEC2 => Ok(Value::Vec2([
            f32::from_bits(try_rd_u32(b, p)?),
            f32::from_bits(try_rd_u32(b, p)?),
        ])),
        TAG_VEC3 => Ok(Value::Vec3([
            f32::from_bits(try_rd_u32(b, p)?),
            f32::from_bits(try_rd_u32(b, p)?),
            f32::from_bits(try_rd_u32(b, p)?),
        ])),
        TAG_VEC4 => Ok(Value::Vec4([
            f32::from_bits(try_rd_u32(b, p)?),
            f32::from_bits(try_rd_u32(b, p)?),
            f32::from_bits(try_rd_u32(b, p)?),
            f32::from_bits(try_rd_u32(b, p)?),
        ])),
        TAG_MAT4 => {
            let mut m = [0.0f32; 16];
            for slot in &mut m {
                *slot = f32::from_bits(try_rd_u32(b, p)?);
            }
            Ok(Value::Mat4(m))
        }
        TAG_REF_LOCAL
        | TAG_REF_LOCAL_STEPS
        | TAG_REF_HEAP
        | TAG_REF_HEAP_STEPS
        | TAG_REF_TEMP
        | TAG_REF_TEMP_STEPS => Ok(Value::Ref(try_decode_ref_with_tag(tag, b, p)?)),
        TAG_SLICE => {
            let rtag = try_rd_u8(b, p)?;
            let target = try_decode_ref_with_tag(rtag, b, p)?;
            let start = usize::try_from(try_rd_u64(b, p)?)
                .map_err(|_| "compact slice start exceeds usize".to_owned())?;
            let len = usize::try_from(try_rd_u64(b, p)?)
                .map_err(|_| "compact slice len exceeds usize".to_owned())?;
            Ok(Value::Slice { target, start, len })
        }
        TAG_STRUCT => {
            let id = StructId(try_rd_u32(b, p)?);
            let n = try_rd_u8(b, p)? as usize;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                fields.push(try_decode_value(b, p, cold_values, depth + 1)?);
            }
            Ok(Value::Struct { id, fields })
        }
        TAG_ENUM => {
            let id = EnumId(try_rd_u32(b, p)?);
            let variant = try_rd_u32(b, p)?;
            let n = try_rd_u8(b, p)? as usize;
            let mut payload = Vec::with_capacity(n);
            for _ in 0..n {
                payload.push(try_decode_value(b, p, cold_values, depth + 1)?);
            }
            Ok(Value::Enum { id, variant, payload })
        }
        TAG_TUPLE => {
            let n = try_rd_u8(b, p)? as usize;
            let mut elems = Vec::with_capacity(n);
            for _ in 0..n {
                elems.push(try_decode_value(b, p, cold_values, depth + 1)?);
            }
            Ok(Value::Tuple(elems))
        }
        TAG_ARRAY => {
            let n = try_rd_u8(b, p)? as usize;
            let mut elems = Vec::with_capacity(n);
            for _ in 0..n {
                elems.push(try_decode_value(b, p, cold_values, depth + 1)?);
            }
            Ok(Value::Array(elems))
        }
        TAG_SPILL => {
            let idx = try_rd_u16(b, p)? as usize;
            cold_values
                .get(idx)
                .cloned()
                .ok_or_else(|| format!("compact cold value index {idx} out of bounds"))
        }
        other => Err(format!("invalid compact local tag {other}")),
    }
}

impl CompactFrameBuf {
    pub(crate) fn encode(frames: &[Frame], local_counts: &[usize]) -> Self {
        let mut bytes = Vec::with_capacity(frames.len().saturating_mul(48));
        let mut cold_values: Vec<Value> = Vec::new();
        let mut cold_places: Vec<Place> = Vec::new();
        for (fr, &total_locals) in frames.iter().zip(local_counts.iter()) {
            let mut flags = 0u8;
            if fr.is_boundary {
                flags |= FRAME_FLAG_BOUNDARY;
            }
            if let Some(ref p) = fr.dst {
                if p.is_plain_local() {
                    flags |= FRAME_FLAG_DST_LOCAL;
                } else {
                    flags |= FRAME_FLAG_DST_SPILL;
                }
            }
            if fr.invocation > u32::MAX as u64 {
                flags |= FRAME_FLAG_INV_U64;
            }
            if !fr.call_span.is_synthetic() {
                flags |= FRAME_FLAG_SPAN_INLINE;
            }
            let live_count = fr.locals.iter().filter(|l| l.is_some()).count();
            let total_locals_u16 =
                u16::try_from(total_locals).expect("compact frame total_locals exceeds u16::MAX");
            let live_count_u16 =
                u16::try_from(live_count).expect("compact frame live_count exceeds u16::MAX");
            bytes.extend_from_slice(&fr.func_id.0.to_le_bytes());
            bytes.extend_from_slice(&fr.block.0.to_le_bytes());
            bytes.extend_from_slice(&(fr.stmt_idx as u32).to_le_bytes());
            bytes.extend_from_slice(&fr.ret_block.0.to_le_bytes());
            bytes.extend_from_slice(&total_locals_u16.to_le_bytes());
            bytes.extend_from_slice(&live_count_u16.to_le_bytes());
            bytes.push(flags);
            if flags & FRAME_FLAG_INV_U64 != 0 {
                bytes.extend_from_slice(&fr.invocation.to_le_bytes());
            } else {
                bytes.extend_from_slice(&(fr.invocation as u32).to_le_bytes());
            }
            if flags & FRAME_FLAG_SPAN_INLINE != 0 {
                bytes.extend_from_slice(&fr.call_span.file.to_le_bytes());
                bytes.extend_from_slice(&fr.call_span.start.to_le_bytes());
                bytes.extend_from_slice(&fr.call_span.end.to_le_bytes());
            }
            if flags & FRAME_FLAG_DST_LOCAL != 0 {
                let p = fr.dst.as_ref().expect("dst local");
                bytes.extend_from_slice(&p.local.0.to_le_bytes());
            } else if flags & FRAME_FLAG_DST_SPILL != 0 {
                let p = fr.dst.as_ref().expect("dst spill");
                let idx =
                    u16::try_from(cold_places.len()).expect("compact cold place count exceeds u16::MAX");
                cold_places.push(p.clone());
                bytes.extend_from_slice(&idx.to_le_bytes());
            }
            for (slot, maybe_val) in fr.locals.iter().enumerate() {
                let Some(val) = maybe_val else { continue };
                let slot_u16 = u16::try_from(slot).expect("compact local slot exceeds u16::MAX");
                bytes.extend_from_slice(&slot_u16.to_le_bytes());
                encode_value(&mut bytes, &mut cold_values, val, 0);
            }
        }
        Self {
            frame_count: u16::try_from(frames.len()).expect("compact frame_count exceeds u16::MAX"),
            bytes: bytes.into_boxed_slice(),
            cold: CompactCold::from_vecs(cold_values, cold_places),
        }
    }

    /// Bounds-checked decoder for untrusted or deserialized `CompactFrameBuf` buffers.
    pub(crate) fn try_decode(&self) -> Result<Vec<Frame>, String> {
        let mut pos = 0usize;
        let b = &self.bytes;
        let (cold_values, cold_places): (&[Value], &[Place]) = match self.cold.as_deref() {
            Some(c) => (&c.values, &c.places),
            None => (&[], &[]),
        };
        let mut out = Vec::with_capacity(self.frame_count as usize);
        for _ in 0..self.frame_count {
            let func_id = FuncId(try_rd_u32(b, &mut pos)?);
            let block = BlockId(try_rd_u32(b, &mut pos)?);
            let stmt_idx = usize::try_from(try_rd_u32(b, &mut pos)?)
                .map_err(|_| "compact frame stmt_idx exceeds usize".to_owned())?;
            let ret_block = BlockId(try_rd_u32(b, &mut pos)?);
            let total_locals = try_rd_u16(b, &mut pos)? as usize;
            let live_count = try_rd_u16(b, &mut pos)? as usize;
            if live_count > total_locals {
                return Err(format!(
                    "compact frame live_count {live_count} exceeds total_locals {total_locals}"
                ));
            }
            let flags = try_rd_u8(b, &mut pos)?;
            if flags & !KNOWN_FRAME_FLAGS != 0 {
                return Err(format!("unknown compact frame flags 0x{flags:02x}"));
            }
            if flags & FRAME_FLAG_DST_LOCAL != 0 && flags & FRAME_FLAG_DST_SPILL != 0 {
                return Err("compact frame has mutually exclusive DST_LOCAL and DST_SPILL flags".to_owned());
            }
            let invocation = if flags & FRAME_FLAG_INV_U64 != 0 {
                try_rd_u64(b, &mut pos)?
            } else {
                try_rd_u32(b, &mut pos)? as u64
            };
            let call_span = if flags & FRAME_FLAG_SPAN_INLINE != 0 {
                let mut sp = Span::synthetic();
                sp.file = try_rd_u32(b, &mut pos)?;
                sp.start = try_rd_u32(b, &mut pos)?;
                sp.end = try_rd_u32(b, &mut pos)?;
                sp
            } else {
                Span::synthetic()
            };
            let dst = if flags & FRAME_FLAG_DST_LOCAL != 0 {
                Some(Place::local(LocalId(try_rd_u32(b, &mut pos)?)))
            } else if flags & FRAME_FLAG_DST_SPILL != 0 {
                let idx = try_rd_u16(b, &mut pos)? as usize;
                let place = cold_places
                    .get(idx)
                    .cloned()
                    .ok_or_else(|| format!("compact cold place index {idx} out of bounds"))?;
                Some(place)
            } else {
                None
            };
            let mut locals = vec![None; total_locals];
            for _ in 0..live_count {
                let slot = try_rd_u16(b, &mut pos)? as usize;
                let dst_slot = locals
                    .get_mut(slot)
                    .ok_or_else(|| format!("compact frame local slot {slot} >= total_locals {total_locals}"))?;
                if dst_slot.is_some() {
                    return Err(format!("duplicate compact frame local slot {slot}"));
                }
                *dst_slot = Some(try_decode_value(b, &mut pos, cold_values, 0)?);
            }
            out.push(Frame {
                func_id,
                invocation,
                call_span,
                locals,
                block,
                stmt_idx,
                dst,
                ret_block,
                is_boundary: flags & FRAME_FLAG_BOUNDARY != 0,
            });
        }
        if pos != b.len() {
            return Err(format!(
                "compact frame has {} trailing byte(s)",
                b.len() - pos
            ));
        }
        Ok(out)
    }

    pub(crate) fn decode(self) -> Vec<Frame> {
        self.try_decode().expect("valid CompactFrameBuf")
    }

    pub(crate) fn approx_heap_bytes(&self) -> usize {
        self.bytes.len() + self.cold.as_ref().map_or(0, |c| {
            std::mem::size_of::<CompactCold>() + c.approx_heap_bytes()
        })
    }
}

/// Active `Lock.with` guard stored on a task so callbacks can park freely
/// while guaranteeing exact-once release and writeback on return, trap, or cancel.
#[derive(Clone, Debug)]
pub(crate) struct LockWithGuard {
    pub(crate) lock_id: u64,
    pub(crate) heap_id: u64,
    pub(crate) frame_depth: usize,
    pub(crate) caller_dst_local: Option<LocalId>,
    pub(crate) caller_dst_spill: Option<Box<Place>>,
    pub(crate) caller_next: BlockId,
    pub(crate) span: Span,
}

impl LockWithGuard {
    pub(crate) fn new(
        lock_id: u64,
        heap_id: u64,
        frame_depth: usize,
        dst: Option<Place>,
        caller_next: BlockId,
        span: Span,
    ) -> Self {
        let (caller_dst_local, caller_dst_spill) = match dst {
            Some(p) if p.is_plain_local() => (Some(p.local), None),
            Some(p) => (None, Some(Box::new(p))),
            None => (None, None),
        };
        Self {
            lock_id,
            heap_id,
            frame_depth,
            caller_dst_local,
            caller_dst_spill,
            caller_next,
            span,
        }
    }

    pub(crate) fn caller_dst(&self) -> Option<Place> {
        if let Some(ref p) = self.caller_dst_spill {
            Some((**p).clone())
        } else {
            self.caller_dst_local.map(Place::local)
        }
    }

    pub(crate) fn approx_heap_bytes(&self) -> usize {
        self.caller_dst_spill.as_ref().map_or(0, |p| {
            std::mem::size_of::<Place>()
                + p.projections.capacity() * std::mem::size_of::<slime_mir::Projection>()
        })
    }
}

/// Internal control-flow request returned when a statement or terminator must park.
pub(crate) enum ParkRequest {
    ChanRecvWait {
        chan: u64,
        deadline_ns: u64,
        out_ref: RefTarget,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    ChanSendWait {
        chan: u64,
        value: Value,
        deadline_ns: u64,
        rej_ref: RefTarget,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    ChanSelectWait {
        chans: Vec<u64>,
        deadline_ns: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    LockAcquire {
        lock: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    LockWith {
        lock: u64,
        callback: FuncId,
        extra: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    NetWait {
        listener: u64,
        streams: Vec<u64>,
        chan: u64,
        chan_open: bool,
        deadline_ns: u64,
        out_stream: RefTarget,
        out_ready: RefTarget,
        out_msg: RefTarget,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    Socket {
        cap: String,
        method: String,
        call_method: String,
        call_args: Vec<Value>,
        slice_target: Option<(RefTarget, usize, usize)>,
        deadline_ns: u64,
        dst: Option<Place>,
        span: Span,
    },
    TaskScopeRun {
        tasks: Vec<FuncId>,
        on_cancel: Vec<FuncId>,
        context: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    TaskSpawnSlot {
        scope: u64,
        task_fn: FuncId,
        on_cancel: Option<FuncId>,
        discard: Option<FuncId>,
        context: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    TaskScopeJoin {
        scope: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
}

/// Linearized wake-up outcome stored on a parked task. Once committed it is
/// never overwritten by a later close, timer expiry, or cancellation.
pub(crate) enum WaitOutcome {
    RecvItem(Value),
    RecvClosed,
    RecvTimedOut,
    RecvCancelled,
    SendOk,
    SendClosed(Value),
    SendTimedOut(Value),
    SendCancelled(Value),
    LockGranted,
    ScopeJoined(i32),
    SlotAdmitted(u64),
    SocketDone(Result<Value, slime_mir::TrapCode>),
    NetWaitDone(u32),
    TimerFired,
    ChanSelectReady(i32),
}

/// Compact representation of a `RefTarget` avoiding `Arc`/empty `Vec` overhead
/// when targeting a plain local or heap/temp slot (4–12 B vs ~48 B).
#[derive(Clone, Debug)]
pub(crate) enum CompactRef {
    Local { frame: u16, local: u16 },
    Heap(u64),
    Temp(u64),
    Full(Box<RefTarget>),
}

impl CompactRef {
    pub(crate) fn from_target(rt: RefTarget) -> Self {
        match rt {
            RefTarget::Local { frame, local, ref steps }
                if steps.is_empty() && frame <= u16::MAX as usize && local <= u16::MAX as u32 =>
            {
                Self::Local { frame: frame as u16, local: local as u16 }
            }
            RefTarget::Heap { alloc_id, ref steps } if steps.is_empty() => Self::Heap(alloc_id),
            RefTarget::Temp { id, ref steps } if steps.is_empty() => Self::Temp(id),
            other => Self::Full(Box::new(other)),
        }
    }

    pub(crate) fn into_target(self) -> RefTarget {
        match self {
            Self::Local { frame, local } => RefTarget::Local {
                frame: frame as usize,
                local: local as u32,
                steps: Vec::new(),
            },
            Self::Heap(alloc_id) => RefTarget::Heap { alloc_id, steps: Vec::new() },
            Self::Temp(id) => RefTarget::Temp { id, steps: Vec::new() },
            Self::Full(b) => *b,
        }
    }

    fn approx_heap_bytes(&self) -> usize {
        match self {
            Self::Full(_) => std::mem::size_of::<RefTarget>(),
            _ => 0,
        }
    }
}

/// Boxed payload for `Net.wait` so plain channel/lock waiters never pay its size.
pub(crate) struct NetWaitArgs {
    pub(crate) listener: u64,
    pub(crate) streams: Box<[u64]>,
    pub(crate) chan: u64,
    pub(crate) chan_open: bool,
    pub(crate) out_stream: CompactRef,
    pub(crate) out_ready: CompactRef,
    pub(crate) out_msg: CompactRef,
}

/// Boxed payload for socket waits so plain channel/lock waiters never pay its size.
pub(crate) struct SocketArgs {
    pub(crate) cap: Box<str>,
    pub(crate) method: Box<str>,
    pub(crate) call_method: Box<str>,
    pub(crate) call_args: Box<[Value]>,
    pub(crate) slice_target: Option<(CompactRef, usize, usize)>,
}

/// Continuation resume metadata saved while a task is parked.
pub(crate) struct WaitState {
    pub(crate) kind: ParkedWaitKind,
    pub(crate) target: u64,
    pub(crate) deadline_ns: u64,
    pub(crate) dst: Option<LocalId>,
    pub(crate) dst_spill: Option<Box<Place>>,
    pub(crate) next: BlockId,
    pub(crate) span: Span,
    pub(crate) payload: WaitPayload,
}

impl WaitState {
    pub(crate) fn from_dst(
        kind: ParkedWaitKind,
        target: u64,
        deadline_ns: u64,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
        payload: WaitPayload,
    ) -> Self {
        let (dst_local, dst_spill) = match dst {
            Some(p) if p.is_plain_local() => (Some(p.local), None),
            Some(p) => (None, Some(Box::new(p))),
            None => (None, None),
        };
        Self {
            kind,
            target,
            deadline_ns,
            dst: dst_local,
            dst_spill,
            next,
            span,
            payload,
        }
    }

    pub(crate) fn take_dst(&mut self) -> Option<Place> {
        if let Some(p) = self.dst_spill.take() {
            Some(*p)
        } else {
            self.dst.take().map(Place::local)
        }
    }

    pub(crate) fn approx_heap_bytes(&self) -> usize {
        let place_extra = self.dst_spill.as_ref().map_or(0, |p| {
            std::mem::size_of::<Place>()
                + p.projections.capacity() * std::mem::size_of::<slime_mir::Projection>()
        });
        let payload_extra = match &self.payload {
            WaitPayload::ChanRecv { out_ref } => out_ref.approx_heap_bytes(),
            WaitPayload::ChanSend { rej_ref } => rej_ref.approx_heap_bytes(),
            WaitPayload::Socket(args) => {
                std::mem::size_of::<SocketArgs>()
                    + args.cap.len()
                    + args.method.len()
                    + args.call_method.len()
                    + args.call_args.len() * std::mem::size_of::<Value>()
                    + args.call_args.iter().map(approx_value_heap_bytes).sum::<usize>()
                    + args
                        .slice_target
                        .as_ref()
                        .map_or(0, |(r, _, _)| r.approx_heap_bytes())
            }
            WaitPayload::NetWait(args) => {
                std::mem::size_of::<NetWaitArgs>()
                    + args.streams.len() * std::mem::size_of::<u64>()
                    + args.out_stream.approx_heap_bytes()
                    + args.out_ready.approx_heap_bytes()
                    + args.out_msg.approx_heap_bytes()
            }
            WaitPayload::Slot(s) => std::mem::size_of_val(s.as_ref()),
            WaitPayload::Select(chans) => chans.capacity() * std::mem::size_of::<u64>(),
            _ => 0,
        };
        place_extra + payload_extra
    }

    pub(crate) fn describe(&self) -> String {
        if self.deadline_ns != u64::MAX {
            format!("{}({}) [deadline={}]", self.kind.label(), self.target, self.deadline_ns)
        } else {
            format!("{}({})", self.kind.label(), self.target)
        }
    }
}

pub(crate) struct SlotArgs {
    pub(crate) task_fn: FuncId,
    pub(crate) on_cancel: Option<FuncId>,
    pub(crate) discard: Option<FuncId>,
    pub(crate) context: u64,
}

pub(crate) enum WaitPayload {
    ChanRecv { out_ref: CompactRef },
    ChanSend { rej_ref: CompactRef },
    LockAcquire,
    LockWith { callback: FuncId, extra: u64 },
    Socket(Box<SocketArgs>),
    NetWait(Box<NetWaitArgs>),
    Slot(Box<SlotArgs>),
    Join,
    Select(Vec<u64>),
}

/// Measurement snapshot reported by `Vm::parked_wait_bytes_by_kind`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VmParkedBytesReport {
    pub header_bytes: usize,
    pub max_bytes_by_kind: [usize; ParkedWaitKind::COUNT],
}

impl VmParkedBytesReport {
    /// Maximum measured bytes across every observed wait kind.
    pub fn max_observed_bytes(&self) -> usize {
        self.max_bytes_by_kind.into_iter().max().unwrap_or(0)
    }

    /// Bytes for a specific wait kind.
    pub fn bytes_for(&self, kind: ParkedWaitKind) -> usize {
        self.max_bytes_by_kind[kind as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_mir::Projection;

    #[test]
    fn compact_frame_round_trips_scalars_floats_aggregates_refs_and_spills() {
        let mut sp = Span::synthetic();
        sp.file = 3;
        sp.start = 12;
        sp.end = 48;

        let neg_zero_f32 = -0.0f32;
        let neg_zero_f64 = -0.0f64;
        let nan_f32 = f32::from_bits(0x7fc0_1234);
        let nan_f64 = f64::from_bits(0x7ff8_0000_0000_5678);

        let proj_dst = Place {
            local: LocalId(7),
            projections: vec![Projection::Field(2)],
        };
        let big_array = Value::Array(vec![Value::U32(9); MAX_INLINE_AGG_LEN + 1]);
        let locals = vec![
            Some(Value::Unit),
            Some(Value::Bool(false)),
            Some(Value::Bool(true)),
            Some(Value::I32(-7)),
            Some(Value::U32(42)),
            Some(Value::F32(neg_zero_f32)),
            Some(Value::F32(nan_f32)),
            Some(Value::I64(-99)),
            Some(Value::U64(u64::MAX)),
            Some(Value::F64(neg_zero_f64)),
            Some(Value::F64(nan_f64)),
            Some(Value::Handle(HandleValue { table_id: 2, slot: 5, gen: 9 })),
            Some(Value::Vec2([1.0, -2.0])),
            Some(Value::Vec3([1.0, 2.0, 3.0])),
            Some(Value::Vec4([1.0, 2.0, 3.0, 4.0])),
            Some(Value::Ref(RefTarget::Local {
                frame: 1,
                local: 3,
                steps: vec![RefStep::Field(1), RefStep::Index(4), RefStep::Downcast(2)],
            })),
            Some(Value::Ref(RefTarget::Heap {
                alloc_id: 55,
                steps: vec![RefStep::Field(0)],
            })),
            Some(Value::Slice {
                target: RefTarget::Temp { id: 9, steps: vec![] },
                start: 2,
                len: 8,
            }),
            Some(Value::Struct {
                id: StructId(4),
                fields: vec![Value::U64(11), Value::Bool(true)],
            }),
            Some(Value::Enum {
                id: EnumId(2),
                variant: 1,
                payload: vec![Value::I32(123)],
            }),
            Some(Value::Tuple(vec![Value::U32(1), Value::F32(2.5)])),
            None,
            Some(big_array),
        ];

        let frame = Frame {
            func_id: FuncId(5),
            invocation: (u32::MAX as u64) + 17,
            call_span: sp,
            locals: locals.clone(),
            block: BlockId(9),
            stmt_idx: 3,
            dst: Some(proj_dst.clone()),
            ret_block: BlockId(10),
            is_boundary: true,
        };
        let encoded = CompactFrameBuf::encode(&[frame], &[locals.len()]);
        assert_eq!(encoded.frame_count, 1);
        assert!(encoded.approx_heap_bytes() > encoded.bytes.len(), "cold spill expected for >32 array + projected dst");
        let decoded = encoded.decode();
        assert_eq!(decoded.len(), 1);
        let d = &decoded[0];
        assert_eq!(d.func_id, FuncId(5));
        assert_eq!(d.invocation, (u32::MAX as u64) + 17);
        assert_eq!(d.call_span.file, 3);
        assert_eq!(d.call_span.start, 12);
        assert_eq!(d.call_span.end, 48);
        assert_eq!(d.block, BlockId(9));
        assert_eq!(d.stmt_idx, 3);
        assert_eq!(d.ret_block, BlockId(10));
        assert!(d.is_boundary);
        assert_eq!(d.dst.as_ref().map(|p| (p.local, p.projections.len())), Some((LocalId(7), 1)));
        assert_eq!(d.locals.len(), locals.len());
        for (i, (orig, got)) in locals.iter().zip(d.locals.iter()).enumerate() {
            match (orig, got) {
                (None, None) => {}
                (Some(Value::Ref(a)), Some(Value::Ref(b))) => assert_eq!(a, b, "slot {i} ref mismatch"),
                (Some(a), Some(b)) => assert!(a.bit_eq(b), "slot {i} mismatch: {a:?} vs {b:?}"),
                _ => panic!("slot {i} presence mismatch: {orig:?} vs {got:?}"),
            }
        }
    }

    #[test]
    fn compact_frame_with_plain_closure_locals_avoids_cold_allocation() {
        let frame = Frame {
            func_id: FuncId(1),
            invocation: 4,
            call_span: Span::synthetic(),
            locals: vec![
                Some(Value::U64(10)),
                Some(Value::Ref(RefTarget::Heap { alloc_id: 2, steps: vec![RefStep::Field(0)] })),
                Some(Value::Struct { id: StructId(0), fields: vec![Value::U64(1), Value::U64(2)] }),
                Some(Value::Enum { id: EnumId(1), variant: 0, payload: vec![Value::U64(42)] }),
            ],
            block: BlockId(2),
            stmt_idx: 0,
            dst: Some(Place::local(LocalId(0))),
            ret_block: BlockId(3),
            is_boundary: false,
        };
        let encoded = CompactFrameBuf::encode(&[frame], &[4]);
        assert!(encoded.cold.is_none(), "expected zero cold allocation for plain closure locals");
        assert!(encoded.bytes.len() < 128, "unexpectedly large frame: {} B", encoded.bytes.len());
    }
}

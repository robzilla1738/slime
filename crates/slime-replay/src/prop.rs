//! Deterministic property-based input generation, MIR branch-edge coverage
//! scheduling, fast structured shrinking, self-contained replay tokens
//! (`slime-replay-v1:<base64url>`), and standalone `.slime` regression test
//! rendering.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use slime_mir::{BlockId, FuncId, Module};
use slime_vm::Value;

use crate::error::ReplayError;
use crate::tape::MAX_STRING_LEN;

/// Prefix identifying self-contained Slime property-test replay tokens.
pub const REPLAY_TOKEN_PREFIX: &str = "slime-replay-v1:";
/// Current binary version of [`ReplayToken`] payloads.
pub const REPLAY_TOKEN_VERSION: u16 = 1;
/// Maximum raw decoded replay token payload size in bytes.
pub const MAX_REPLAY_TOKEN_BYTES: usize = 1024 * 1024;
/// Maximum collection length accepted when decoding a replay token.
pub const MAX_PROP_SEQ_LEN: usize = 65_536;
/// Maximum aggregate nesting depth for generation, shrinking, and decoding.
pub const MAX_PROP_DEPTH: usize = 32;

const REPLAY_MAGIC: &[u8; 6] = b"SLMRP1";
const B64URL_ALPHABET: &[u8; 64] =
    b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Deterministic `SplitMix64` PRNG for reproducible property test generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SeededRng {
    state: u64,
}

impl SeededRng {
    /// Creates a new `SplitMix64` generator seeded with `seed`.
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Generates the next pseudo-random `u64`.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Generates the next pseudo-random `u32`.
    pub fn next_u32(&mut self) -> u32 {
        (self.next_u64() >> 32) as u32
    }

    /// Generates a uniform pseudo-random `bool`.
    pub fn next_bool(&mut self) -> bool {
        (self.next_u64() & 1) != 0
    }

    /// Generates a pseudo-random integer in `0..upper` (returns `0` if `upper == 0`).
    pub fn gen_range_u64(&mut self, upper: u64) -> u64 {
        if upper <= 1 {
            return 0;
        }
        // Rejection-free Lemire fast range reduces modulo bias over 64-bit draws.
        ((u128::from(self.next_u64()) * u128::from(upper)) >> 64) as u64
    }

    /// Generates a pseudo-random `usize` in `0..upper` (returns `0` if `upper == 0`).
    pub fn gen_range_usize(&mut self, upper: usize) -> usize {
        self.gen_range_u64(upper as u64) as usize
    }

    /// Derives an independent deterministic child generator from `salt`.
    pub fn fork(&mut self, salt: u64) -> Self {
        let mixed = self.next_u64() ^ salt.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        Self::new(mixed)
    }
}

/// Variant descriptor for [`PropType::Enum`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PropVariantDef {
    /// Variant name as declared in Slime source.
    pub name: String,
    /// Ordered payload field types.
    pub payload: Vec<PropType>,
}

/// Structural type schema guiding property generation, mutation, and VM conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PropType {
    /// Unit `()`.
    Unit,
    /// Boolean `bool`.
    Bool,
    /// Signed 8-bit integer `i8`.
    I8,
    /// Signed 16-bit integer `i16`.
    I16,
    /// Signed 32-bit integer `i32`.
    I32,
    /// Signed 64-bit integer `i64`.
    I64,
    /// Pointer-width signed integer `isize`.
    Isize,
    /// Unsigned 8-bit integer `u8`.
    U8,
    /// Unsigned 16-bit integer `u16`.
    U16,
    /// Unsigned 32-bit integer `u32`.
    U32,
    /// Unsigned 64-bit integer `u64`.
    U64,
    /// Pointer-width unsigned integer `usize`.
    Usize,
    /// IEEE-754 binary32 float `f32`.
    F32,
    /// IEEE-754 binary64 float `f64`.
    F64,
    /// Valid UTF-8 `String`.
    String,
    /// Growable `Vec<T>`.
    Vec(Box<PropType>),
    /// Fixed-length array `[T; N]`.
    Array(Box<PropType>, usize),
    /// Named struct (including `@copy` structs).
    Struct {
        /// Type name as declared in Slime source.
        name: String,
        /// Whether the struct carries `@copy`.
        is_copy: bool,
        /// Ordered `(field_name, field_type)` pairs.
        fields: Vec<(String, PropType)>,
    },
    /// Named enum with ordered variants.
    Enum {
        /// Type name as declared in Slime source.
        name: String,
        /// Ordered variant definitions.
        variants: Vec<PropVariantDef>,
    },
}

/// Self-contained structured value used for generation, shrinking, replay
/// tokens, and standalone `.slime` regression rendering.
#[derive(Clone, Debug)]
pub enum PropValue {
    /// Unit `()`.
    Unit,
    /// Boolean `bool`.
    Bool(bool),
    /// Signed 8-bit integer.
    I8(i8),
    /// Signed 16-bit integer.
    I16(i16),
    /// Signed 32-bit integer.
    I32(i32),
    /// Signed 64-bit integer.
    I64(i64),
    /// Pointer-width signed integer stored portably as `i64`.
    Isize(i64),
    /// Unsigned 8-bit integer.
    U8(u8),
    /// Unsigned 16-bit integer.
    U16(u16),
    /// Unsigned 32-bit integer.
    U32(u32),
    /// Unsigned 64-bit integer.
    U64(u64),
    /// Pointer-width unsigned integer stored portably as `u64`.
    Usize(u64),
    /// IEEE-754 binary32 float (bit-preserved across replay tokens).
    F32(f32),
    /// IEEE-754 binary64 float (bit-preserved across replay tokens).
    F64(f64),
    /// Valid UTF-8 string.
    String(String),
    /// Growable vector `Vec<T>`.
    Vec(Vec<PropValue>),
    /// Fixed-length array `[T; N]`.
    Array(Vec<PropValue>),
    /// Named struct value with ordered fields.
    Struct {
        /// Struct name.
        name: String,
        /// Ordered `(field_name, field_value)` pairs.
        fields: Vec<(String, PropValue)>,
    },
    /// Named enum value with variant index and ordered payload.
    Enum {
        /// Enum name.
        name: String,
        /// Variant name.
        variant: String,
        /// Zero-based variant discriminant index.
        variant_index: u32,
        /// Ordered variant payload values.
        payload: Vec<PropValue>,
    },
}

impl PropValue {
    /// Exact structural equality comparing floats by IEEE-754 bit pattern so
    /// `-0.0` vs `0.0` and distinct `NaN` payloads are preserved.
    pub fn bit_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Unit, Self::Unit) => true,
            (Self::Bool(a), Self::Bool(b)) => a == b,
            (Self::I8(a), Self::I8(b)) => a == b,
            (Self::I16(a), Self::I16(b)) => a == b,
            (Self::I32(a), Self::I32(b)) => a == b,
            (Self::I64(a), Self::I64(b)) => a == b,
            (Self::Isize(a), Self::Isize(b)) => a == b,
            (Self::U8(a), Self::U8(b)) => a == b,
            (Self::U16(a), Self::U16(b)) => a == b,
            (Self::U32(a), Self::U32(b)) => a == b,
            (Self::U64(a), Self::U64(b)) => a == b,
            (Self::Usize(a), Self::Usize(b)) => a == b,
            (Self::F32(a), Self::F32(b)) => a.to_bits() == b.to_bits(),
            (Self::F64(a), Self::F64(b)) => a.to_bits() == b.to_bits(),
            (Self::String(a), Self::String(b)) => a == b,
            (Self::Vec(a), Self::Vec(b)) | (Self::Array(a), Self::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.bit_eq(y))
            }
            (
                Self::Struct {
                    name: na,
                    fields: fa,
                },
                Self::Struct {
                    name: nb,
                    fields: fb,
                },
            ) => {
                na == nb
                    && fa.len() == fb.len()
                    && fa
                        .iter()
                        .zip(fb)
                        .all(|((ka, va), (kb, vb))| ka == kb && va.bit_eq(vb))
            }
            (
                Self::Enum {
                    name: na,
                    variant: va,
                    variant_index: ia,
                    payload: pa,
                },
                Self::Enum {
                    name: nb,
                    variant: vb,
                    variant_index: ib,
                    payload: pb,
                },
            ) => {
                na == nb
                    && va == vb
                    && ia == ib
                    && pa.len() == pb.len()
                    && pa.iter().zip(pb).all(|(x, y)| x.bit_eq(y))
            }
            _ => false,
        }
    }

    /// Converts this value into a `slime-vm` [`Value`], resolving struct and
    /// enum IDs against `module` and mapping `isize`/`usize` to the chosen
    /// target pointer width.
    pub fn to_vm_value(&self, module: &Module, ptr_is_64: bool) -> Result<Value, ReplayError> {
        match self {
            Self::Unit => Ok(Value::Unit),
            Self::Bool(b) => Ok(Value::Bool(*b)),
            Self::I8(v) => Ok(Value::I32(i32::from(*v))),
            Self::I16(v) => Ok(Value::I32(i32::from(*v))),
            Self::I32(v) => Ok(Value::I32(*v)),
            Self::I64(v) => Ok(Value::I64(*v)),
            Self::Isize(v) => {
                if ptr_is_64 {
                    Ok(Value::I64(*v))
                } else {
                    let narrowed = i32::try_from(*v).map_err(|_| ReplayError::InvalidTape {
                        reason: format!("isize value {} out of 32-bit range", v),
                    })?;
                    Ok(Value::I32(narrowed))
                }
            }
            Self::U8(v) => Ok(Value::U32(u32::from(*v))),
            Self::U16(v) => Ok(Value::U32(u32::from(*v))),
            Self::U32(v) => Ok(Value::U32(*v)),
            Self::U64(v) => Ok(Value::U64(*v)),
            Self::Usize(v) => {
                if ptr_is_64 {
                    Ok(Value::U64(*v))
                } else {
                    let narrowed = u32::try_from(*v).map_err(|_| ReplayError::InvalidTape {
                        reason: format!("usize value {} out of 32-bit range", v),
                    })?;
                    Ok(Value::U32(narrowed))
                }
            }
            Self::F32(v) => Ok(Value::F32(*v)),
            Self::F64(v) => Ok(Value::F64(*v)),
            Self::String(s) => Ok(Value::Array(
                s.bytes().map(|b| Value::U32(u32::from(b))).collect(),
            )),
            Self::Vec(items) | Self::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(item.to_vm_value(module, ptr_is_64)?);
                }
                Ok(Value::Array(out))
            }
            Self::Struct { name, fields } => {
                let def = module
                    .structs
                    .iter()
                    .find(|s| s.name == *name)
                    .ok_or_else(|| ReplayError::InvalidTape {
                        reason: format!("unknown struct `{name}` in replay value"),
                    })?;
                if def.fields.len() != fields.len() {
                    return Err(ReplayError::InvalidTape {
                        reason: format!(
                            "struct `{name}` field count mismatch: expected {}, got {}",
                            def.fields.len(),
                            fields.len()
                        ),
                    });
                }
                let mut out_fields = Vec::with_capacity(fields.len());
                for (df, (fname, fval)) in def.fields.iter().zip(fields) {
                    if df.name != *fname {
                        return Err(ReplayError::InvalidTape {
                            reason: format!(
                                "struct `{name}` field mismatch: expected `{}`, got `{fname}`",
                                df.name
                            ),
                        });
                    }
                    out_fields.push(fval.to_vm_value(module, ptr_is_64)?);
                }
                Ok(Value::Struct {
                    id: def.id,
                    fields: out_fields,
                })
            }
            Self::Enum {
                name,
                variant,
                variant_index,
                payload,
            } => {
                let def = module
                    .enums
                    .iter()
                    .find(|e| e.name == *name)
                    .ok_or_else(|| ReplayError::InvalidTape {
                        reason: format!("unknown enum `{name}` in replay value"),
                    })?;
                let vdef = def
                    .variants
                    .get(*variant_index as usize)
                    .ok_or_else(|| ReplayError::InvalidTape {
                        reason: format!("enum `{name}` variant index {variant_index} out of bounds"),
                    })?;
                if vdef.name != *variant {
                    return Err(ReplayError::InvalidTape {
                        reason: format!(
                            "enum `{name}` variant mismatch at {variant_index}: expected `{}`, got `{variant}`",
                            vdef.name
                        ),
                    });
                }
                let mut out_payload = Vec::with_capacity(payload.len());
                for p in payload {
                    out_payload.push(p.to_vm_value(module, ptr_is_64)?);
                }
                Ok(Value::Enum {
                    id: def.id,
                    variant: *variant_index,
                    payload: out_payload,
                })
            }
        }
    }

    /// Converts a `slime-vm` [`Value`] back into a typed [`PropValue`].
    pub fn from_vm_value(
        val: &Value,
        ty: &PropType,
        module: &Module,
    ) -> Result<Self, ReplayError> {
        match (ty, val) {
            (PropType::Unit, Value::Unit) => Ok(Self::Unit),
            (PropType::Bool, Value::Bool(b)) => Ok(Self::Bool(*b)),
            (PropType::I8, Value::I32(v)) => Ok(Self::I8(*v as i8)),
            (PropType::I16, Value::I32(v)) => Ok(Self::I16(*v as i16)),
            (PropType::I32, Value::I32(v)) => Ok(Self::I32(*v)),
            (PropType::I64, Value::I64(v)) => Ok(Self::I64(*v)),
            (PropType::Isize, Value::I64(v)) => Ok(Self::Isize(*v)),
            (PropType::Isize, Value::I32(v)) => Ok(Self::Isize(i64::from(*v))),
            (PropType::U8, Value::U32(v)) => Ok(Self::U8(*v as u8)),
            (PropType::U16, Value::U32(v)) => Ok(Self::U16(*v as u16)),
            (PropType::U32, Value::U32(v)) => Ok(Self::U32(*v)),
            (PropType::U64, Value::U64(v)) => Ok(Self::U64(*v)),
            (PropType::Usize, Value::U64(v)) => Ok(Self::Usize(*v)),
            (PropType::Usize, Value::U32(v)) => Ok(Self::Usize(u64::from(*v))),
            (PropType::F32, Value::F32(v)) => Ok(Self::F32(*v)),
            (PropType::F64, Value::F64(v)) => Ok(Self::F64(*v)),
            (PropType::String, Value::Array(bytes)) => {
                let mut raw = Vec::with_capacity(bytes.len());
                for b in bytes {
                    match b {
                        Value::U32(x) => raw.push(*x as u8),
                        _ => {
                            return Err(ReplayError::InvalidTape {
                                reason: "expected byte elements in VM string array".into(),
                            });
                        }
                    }
                }
                let s = String::from_utf8(raw).map_err(|_| ReplayError::InvalidTape {
                    reason: "VM string bytes are not valid UTF-8".into(),
                })?;
                Ok(Self::String(s))
            }
            (PropType::Vec(elem), Value::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::from_vm_value(item, elem, module)?);
                }
                Ok(Self::Vec(out))
            }
            (PropType::Array(elem, len), Value::Array(items)) => {
                if items.len() != *len {
                    return Err(ReplayError::InvalidTape {
                        reason: format!("array length mismatch: expected {len}, got {}", items.len()),
                    });
                }
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(Self::from_vm_value(item, elem, module)?);
                }
                Ok(Self::Array(out))
            }
            (PropType::Struct { name, fields, .. }, Value::Struct { id, fields: vfields }) => {
                let def = module
                    .structs
                    .get(id.index())
                    .ok_or_else(|| ReplayError::InvalidTape {
                        reason: format!("invalid VM StructId {id:?}"),
                    })?;
                if def.name != *name || fields.len() != vfields.len() {
                    return Err(ReplayError::InvalidTape {
                        reason: format!("VM struct `{}` does not match schema `{name}`", def.name),
                    });
                }
                let mut out = Vec::with_capacity(fields.len());
                for ((fname, fty), fval) in fields.iter().zip(vfields) {
                    out.push((fname.clone(), Self::from_vm_value(fval, fty, module)?));
                }
                Ok(Self::Struct {
                    name: name.clone(),
                    fields: out,
                })
            }
            (
                PropType::Enum { name, variants },
                Value::Enum {
                    id,
                    variant,
                    payload,
                },
            ) => {
                let def = module
                    .enums
                    .get(id.index())
                    .ok_or_else(|| ReplayError::InvalidTape {
                        reason: format!("invalid VM EnumId {id:?}"),
                    })?;
                let vdef = variants
                    .get(*variant as usize)
                    .ok_or_else(|| ReplayError::InvalidTape {
                        reason: format!("enum `{name}` variant index {variant} out of range"),
                    })?;
                if def.name != *name || vdef.payload.len() != payload.len() {
                    return Err(ReplayError::InvalidTape {
                        reason: format!("VM enum `{}` does not match schema `{name}`", def.name),
                    });
                }
                let mut out = Vec::with_capacity(payload.len());
                for (pty, pval) in vdef.payload.iter().zip(payload) {
                    out.push(Self::from_vm_value(pval, pty, module)?);
                }
                Ok(Self::Enum {
                    name: name.clone(),
                    variant: vdef.name.clone(),
                    variant_index: *variant,
                    payload: out,
                })
            }
            _ => Err(ReplayError::InvalidTape {
                reason: format!("VM value {:?} does not match prop type {:?}", val, ty),
            }),
        }
    }
}

impl PartialEq for PropValue {
    fn eq(&self, other: &Self) -> bool {
        self.bit_eq(other)
    }
}

impl Eq for PropValue {}

fn gen_signed(rng: &mut SeededRng, min: i64, max: i64) -> i64 {
    match rng.gen_range_u64(10) {
        0 => 0,
        1 => 1,
        2 => -1,
        3 => min,
        4 => max,
        5 | 6 => {
            let span = 65u64;
            let raw = rng.gen_range_u64(span) as i64 - 32;
            raw.clamp(min, max)
        }
        _ => {
            let range = (i128::from(max) - i128::from(min)) as u128;
            if range == u128::from(u64::MAX) {
                let raw = rng.next_u64();
                (i128::from(min) + i128::from(raw)) as i64
            } else if range > u128::from(u64::MAX) {
                rng.next_u64() as i64
            } else {
                (i128::from(min) + i128::from(rng.gen_range_u64(range as u64 + 1))) as i64
            }
        }
    }
}

fn gen_unsigned(rng: &mut SeededRng, max: u64) -> u64 {
    match rng.gen_range_u64(10) {
        0 => 0,
        1 => 1,
        2 => max,
        3..=5 => rng.gen_range_u64(64).min(max),
        _ => {
            if max == u64::MAX {
                rng.next_u64()
            } else {
                rng.gen_range_u64(max + 1)
            }
        }
    }
}

fn gen_f32(rng: &mut SeededRng) -> f32 {
    const EDGES: &[f32] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        f32::from_bits(1),
        f32::from_bits(0x8000_0001),
        f32::MIN_POSITIVE,
        -f32::MIN_POSITIVE,
        f32::MAX,
        f32::MIN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        f32::NAN,
    ];
    match rng.gen_range_u64(10) {
        0..=2 => EDGES[rng.gen_range_usize(EDGES.len())],
        3..=5 => (rng.gen_range_u64(2001) as i32 - 1000) as f32 / 10.0,
        6 | 7 => (rng.gen_range_u64(65) as i32 - 32) as f32,
        _ => {
            let bits = rng.next_u32();
            f32::from_bits(bits)
        }
    }
}

fn gen_f64(rng: &mut SeededRng) -> f64 {
    const EDGES: &[f64] = &[
        0.0,
        -0.0,
        1.0,
        -1.0,
        f64::from_bits(1),
        f64::from_bits(0x8000_0000_0000_0001),
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    match rng.gen_range_u64(10) {
        0..=2 => EDGES[rng.gen_range_usize(EDGES.len())],
        3..=5 => (rng.gen_range_u64(2001) as i64 - 1000) as f64 / 10.0,
        6 | 7 => (rng.gen_range_u64(65) as i64 - 32) as f64,
        _ => f64::from_bits(rng.next_u64()),
    }
}

fn gen_char(rng: &mut SeededRng) -> char {
    const SPECIAL: &[char] = &[' ', '\n', '\r', '\t', '\0', '"', '\\', ',', '{', '}', 'é', '€', '😀', '中'];
    match rng.gen_range_u64(10) {
        0 | 1 => SPECIAL[rng.gen_range_usize(SPECIAL.len())],
        2..=7 => {
            let code = 0x20 + rng.gen_range_u64(95) as u32;
            char::from_u32(code).unwrap_or('a')
        }
        _ => loop {
            let raw = rng.gen_range_u64(0x11_0000) as u32;
            if let Some(ch) = char::from_u32(raw) {
                return ch;
            }
        },
    }
}

fn gen_string(rng: &mut SeededRng, max_len: usize) -> String {
    let cap = max_len.min(MAX_PROP_SEQ_LEN);
    let len = if cap == 0 || rng.gen_range_u64(5) == 0 {
        0
    } else {
        rng.gen_range_usize(cap + 1)
    };
    let mut s = String::with_capacity(len);
    for _ in 0..len {
        s.push(gen_char(rng));
    }
    s
}

fn generate_inner(ty: &PropType, rng: &mut SeededRng, max_len: usize, depth: usize) -> PropValue {
    match ty {
        PropType::Unit => PropValue::Unit,
        PropType::Bool => PropValue::Bool(rng.next_bool()),
        PropType::I8 => PropValue::I8(gen_signed(rng, i64::from(i8::MIN), i64::from(i8::MAX)) as i8),
        PropType::I16 => {
            PropValue::I16(gen_signed(rng, i64::from(i16::MIN), i64::from(i16::MAX)) as i16)
        }
        PropType::I32 => {
            PropValue::I32(gen_signed(rng, i64::from(i32::MIN), i64::from(i32::MAX)) as i32)
        }
        PropType::I64 => PropValue::I64(gen_signed(rng, i64::MIN, i64::MAX)),
        PropType::Isize => PropValue::Isize(gen_signed(rng, i64::MIN, i64::MAX)),
        PropType::U8 => PropValue::U8(gen_unsigned(rng, u64::from(u8::MAX)) as u8),
        PropType::U16 => PropValue::U16(gen_unsigned(rng, u64::from(u16::MAX)) as u16),
        PropType::U32 => PropValue::U32(gen_unsigned(rng, u64::from(u32::MAX)) as u32),
        PropType::U64 => PropValue::U64(gen_unsigned(rng, u64::MAX)),
        PropType::Usize => PropValue::Usize(gen_unsigned(rng, u64::MAX)),
        PropType::F32 => PropValue::F32(gen_f32(rng)),
        PropType::F64 => PropValue::F64(gen_f64(rng)),
        PropType::String => PropValue::String(gen_string(rng, max_len)),
        PropType::Vec(elem) => {
            if depth >= MAX_PROP_DEPTH || max_len == 0 || rng.gen_range_u64(5) == 0 {
                return PropValue::Vec(Vec::new());
            }
            let len = rng.gen_range_usize(max_len.min(MAX_PROP_SEQ_LEN) + 1);
            let mut items = Vec::with_capacity(len);
            for _ in 0..len {
                items.push(generate_inner(elem, rng, max_len, depth + 1));
            }
            PropValue::Vec(items)
        }
        PropType::Array(elem, len) => {
            let mut items = Vec::with_capacity(*len);
            for _ in 0..*len {
                items.push(generate_inner(elem, rng, max_len, depth + 1));
            }
            PropValue::Array(items)
        }
        PropType::Struct { name, fields, .. } => {
            let mut out = Vec::with_capacity(fields.len());
            for (fname, fty) in fields {
                out.push((fname.clone(), generate_inner(fty, rng, max_len, depth + 1)));
            }
            PropValue::Struct {
                name: name.clone(),
                fields: out,
            }
        }
        PropType::Enum { name, variants } => {
            if variants.is_empty() {
                return PropValue::Unit;
            }
            let idx = if depth >= MAX_PROP_DEPTH {
                variants
                    .iter()
                    .position(|v| v.payload.is_empty())
                    .unwrap_or(0)
            } else {
                rng.gen_range_usize(variants.len())
            };
            let v = &variants[idx];
            let mut payload = Vec::with_capacity(v.payload.len());
            for pty in &v.payload {
                payload.push(generate_inner(pty, rng, max_len, depth + 1));
            }
            PropValue::Enum {
                name: name.clone(),
                variant: v.name.clone(),
                variant_index: idx as u32,
                payload,
            }
        }
    }
}

/// Deterministically generates one value matching `ty` from `rng`.
pub fn generate_value(ty: &PropType, rng: &mut SeededRng, max_len: usize) -> PropValue {
    generate_inner(ty, rng, max_len, 0)
}

/// Deterministically generates one argument tuple for `(seed, case_index)`.
pub fn generate_args(
    types: &[PropType],
    seed: u64,
    case_index: u64,
    max_len: usize,
) -> Vec<PropValue> {
    let derived = seed
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(case_index.wrapping_mul(0xbf58_476d_1ce4_e5b9));
    let mut rng = SeededRng::new(derived);
    types
        .iter()
        .map(|ty| generate_value(ty, &mut rng, max_len))
        .collect()
}

/// Applies one deterministic structure-preserving mutation to `val` for
/// coverage-guided exploration.
pub fn mutate_value(
    val: &PropValue,
    ty: &PropType,
    rng: &mut SeededRng,
    max_len: usize,
) -> PropValue {
    if rng.gen_range_u64(8) == 0 {
        return generate_value(ty, rng, max_len);
    }
    match (val, ty) {
        (PropValue::Bool(b), PropType::Bool) => PropValue::Bool(!b),
        (PropValue::I8(v), PropType::I8) => PropValue::I8(v.wrapping_add(gen_signed(rng, -8, 8) as i8)),
        (PropValue::I16(v), PropType::I16) => {
            PropValue::I16(v.wrapping_add(gen_signed(rng, -32, 32) as i16))
        }
        (PropValue::I32(v), PropType::I32) => PropValue::I32(v ^ (1i32 << rng.gen_range_usize(32))),
        (PropValue::I64(v), PropType::I64) => PropValue::I64(v ^ (1i64 << rng.gen_range_usize(64))),
        (PropValue::Isize(v), PropType::Isize) => {
            PropValue::Isize(v ^ (1i64 << rng.gen_range_usize(64)))
        }
        (PropValue::U8(v), PropType::U8) => PropValue::U8(v ^ (1u8 << rng.gen_range_usize(8))),
        (PropValue::U16(v), PropType::U16) => PropValue::U16(v ^ (1u16 << rng.gen_range_usize(16))),
        (PropValue::U32(v), PropType::U32) => PropValue::U32(v ^ (1u32 << rng.gen_range_usize(32))),
        (PropValue::U64(v), PropType::U64) => PropValue::U64(v ^ (1u64 << rng.gen_range_usize(64))),
        (PropValue::Usize(v), PropType::Usize) => {
            PropValue::Usize(v ^ (1u64 << rng.gen_range_usize(64)))
        }
        (PropValue::F32(v), PropType::F32) => {
            PropValue::F32(f32::from_bits(v.to_bits() ^ (1u32 << rng.gen_range_usize(32))))
        }
        (PropValue::F64(v), PropType::F64) => {
            PropValue::F64(f64::from_bits(v.to_bits() ^ (1u64 << rng.gen_range_usize(64))))
        }
        (PropValue::String(s), PropType::String) => {
            let mut chars: Vec<char> = s.chars().collect();
            match rng.gen_range_u64(3) {
                0 if chars.len() < max_len => {
                    let pos = rng.gen_range_usize(chars.len() + 1);
                    chars.insert(pos, gen_char(rng));
                }
                1 if !chars.is_empty() => {
                    chars.remove(rng.gen_range_usize(chars.len()));
                }
                _ if !chars.is_empty() => {
                    let pos = rng.gen_range_usize(chars.len());
                    chars[pos] = gen_char(rng);
                }
                _ => chars.push(gen_char(rng)),
            }
            PropValue::String(chars.into_iter().collect())
        }
        (PropValue::Vec(items), PropType::Vec(elem)) => {
            let mut next = items.clone();
            match rng.gen_range_u64(4) {
                0 if next.len() < max_len => {
                    let pos = rng.gen_range_usize(next.len() + 1);
                    next.insert(pos, generate_value(elem, rng, max_len));
                }
                1 if !next.is_empty() => {
                    next.remove(rng.gen_range_usize(next.len()));
                }
                2 if next.len() >= 2 => {
                    let a = rng.gen_range_usize(next.len());
                    let b = rng.gen_range_usize(next.len());
                    next.swap(a, b);
                }
                _ if !next.is_empty() => {
                    let pos = rng.gen_range_usize(next.len());
                    next[pos] = mutate_value(&next[pos], elem, rng, max_len);
                }
                _ => next.push(generate_value(elem, rng, max_len)),
            }
            PropValue::Vec(next)
        }
        (PropValue::Array(items), PropType::Array(elem, _)) => {
            let mut next = items.clone();
            if !next.is_empty() {
                let pos = rng.gen_range_usize(next.len());
                next[pos] = mutate_value(&next[pos], elem, rng, max_len);
            }
            PropValue::Array(next)
        }
        (PropValue::Struct { name, fields }, PropType::Struct { fields: defs, .. }) => {
            let mut next = fields.clone();
            if !next.is_empty() && next.len() == defs.len() {
                let pos = rng.gen_range_usize(next.len());
                next[pos].1 = mutate_value(&next[pos].1, &defs[pos].1, rng, max_len);
            }
            PropValue::Struct {
                name: name.clone(),
                fields: next,
            }
        }
        (
            PropValue::Enum {
                name,
                variant,
                variant_index,
                payload,
            },
            PropType::Enum { variants, .. },
        ) => {
            if let Some(vdef) = variants.get(*variant_index as usize) {
                if !payload.is_empty() && payload.len() == vdef.payload.len() {
                    let mut next = payload.clone();
                    let pos = rng.gen_range_usize(next.len());
                    next[pos] = mutate_value(&next[pos], &vdef.payload[pos], rng, max_len);
                    return PropValue::Enum {
                        name: name.clone(),
                        variant: variant.clone(),
                        variant_index: *variant_index,
                        payload: next,
                    };
                }
            }
            generate_value(ty, rng, max_len)
        }
        _ => generate_value(ty, rng, max_len),
    }
}

/// Directed MIR basic-block transition observed during property execution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BranchEdge {
    /// Function identifier containing the edge.
    pub func_id: u32,
    /// Source basic-block index.
    pub from_bb: u32,
    /// Destination basic-block index.
    pub to_bb: u32,
}

impl BranchEdge {
    /// Constructs a branch edge directly from typed `slime-mir` identifiers.
    pub fn from_mir(func: FuncId, from: BlockId, to: BlockId) -> Self {
        Self {
            func_id: func.0,
            from_bb: from.0,
            to_bb: to.0,
        }
    }
}

/// Cumulative set of discovered MIR branch edges across property test runs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EdgeCoverage {
    edges: BTreeSet<BranchEdge>,
}

impl EdgeCoverage {
    /// Creates an empty coverage set.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts `edge`, returning `true` if it was newly discovered.
    pub fn record_edge(&mut self, edge: BranchEdge) -> bool {
        self.edges.insert(edge)
    }

    /// Returns `true` if `edge` has already been observed.
    pub fn contains(&self, edge: BranchEdge) -> bool {
        self.edges.contains(&edge)
    }

    /// Returns `true` if any edge in `trace` has not been seen before.
    pub fn has_novel_edges(&self, trace: &[BranchEdge]) -> bool {
        trace.iter().any(|e| !self.edges.contains(e))
    }

    /// Merges `trace` into this set and returns how many novel edges were added.
    pub fn merge(&mut self, trace: &[BranchEdge]) -> usize {
        let mut added = 0usize;
        for &edge in trace {
            if self.edges.insert(edge) {
                added += 1;
            }
        }
        added
    }

    /// Returns total unique discovered branch edges.
    pub fn edge_count(&self) -> usize {
        self.edges.len()
    }
}

/// Retained corpus entry whose execution discovered novel MIR branch edges.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CorpusEntry {
    /// Seed that produced or derived this input.
    pub seed: u64,
    /// Structured argument vector.
    pub inputs: Vec<PropValue>,
    /// Number of brand-new edges discovered when this entry was recorded.
    pub edges_discovered: usize,
    /// Total unique edges traversed by this entry.
    pub total_edges: usize,
    /// Number of times this entry has been selected for mutation.
    pub executions: u32,
}

/// Coverage-guided corpus scheduler prioritizing inputs that hit novel or rare
/// `(func_id, from_bb, to_bb)` MIR branch edges.
#[derive(Clone, Debug)]
pub struct CoverageScheduler {
    rng: SeededRng,
    coverage: EdgeCoverage,
    edge_hits: HashMap<BranchEdge, u64>,
    corpus: Vec<CorpusEntry>,
    next_seed_case: u64,
    base_seed: u64,
}

impl CoverageScheduler {
    /// Creates a deterministic scheduler rooted at `base_seed`.
    pub fn new(base_seed: u64) -> Self {
        Self {
            rng: SeededRng::new(base_seed ^ 0xa5a5_a5a5_5a5a_5a5a),
            coverage: EdgeCoverage::new(),
            edge_hits: HashMap::new(),
            corpus: Vec::new(),
            next_seed_case: 0,
            base_seed,
        }
    }

    /// Returns cumulative global branch-edge coverage.
    pub fn coverage(&self) -> &EdgeCoverage {
        &self.coverage
    }

    /// Returns the number of retained interesting corpus entries.
    pub fn corpus_len(&self) -> usize {
        self.corpus.len()
    }

    /// Returns retained corpus entries ordered from highest to lowest scheduling priority.
    pub fn prioritized_indices(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..self.corpus.len()).collect();
        indices.sort_by(|&a, &b| {
            let ea = &self.corpus[a];
            let eb = &self.corpus[b];
            eb.edges_discovered
                .cmp(&ea.edges_discovered)
                .then_with(|| ea.executions.cmp(&eb.executions))
                .then_with(|| eb.total_edges.cmp(&ea.total_edges))
                .then_with(|| a.cmp(&b))
        });
        indices
    }

    /// Records the observed edge trace for `(seed, inputs)`. If at least one
    /// novel edge is discovered, promotes the input into the corpus and returns `true`.
    pub fn record_execution(&mut self, seed: u64, inputs: Vec<PropValue>, trace: &[BranchEdge]) -> bool {
        let unique: BTreeSet<BranchEdge> = trace.iter().copied().collect();
        for &edge in &unique {
            *self.edge_hits.entry(edge).or_insert(0) += 1;
        }
        let added = self.coverage.merge(trace);
        if added > 0 {
            self.corpus.push(CorpusEntry {
                seed,
                inputs,
                edges_discovered: added,
                total_edges: unique.len(),
                executions: 0,
            });
            true
        } else {
            false
        }
    }

    /// Produces the next `(seed, inputs)` candidate, favoring mutations of the
    /// highest-priority corpus entry once interesting seeds exist.
    pub fn next_input(&mut self, types: &[PropType], max_len: usize) -> (u64, Vec<PropValue>) {
        let use_corpus = !self.corpus.is_empty() && self.rng.gen_range_u64(4) != 0;
        if !use_corpus {
            let idx = self.next_seed_case;
            self.next_seed_case = self.next_seed_case.wrapping_add(1);
            let args = generate_args(types, self.base_seed, idx, max_len);
            let seed = self
                .base_seed
                .wrapping_mul(0x9e37_79b9_7f4a_7c15)
                .wrapping_add(idx);
            return (seed, args);
        }

        let chosen = self.prioritized_indices()[0];
        let entry = &mut self.corpus[chosen];
        entry.executions = entry.executions.saturating_add(1);
        let mut mutated = entry.inputs.clone();
        if !mutated.is_empty() && mutated.len() == types.len() {
            let pos = self.rng.gen_range_usize(mutated.len());
            mutated[pos] = mutate_value(&mutated[pos], &types[pos], &mut self.rng, max_len);
        }
        let seed = self.rng.next_u64();
        (seed, mutated)
    }

    /// Returns how many recorded executions traversed `edge`.
    pub fn edge_hit_count(&self, edge: BranchEdge) -> u64 {
        self.edge_hits.get(&edge).copied().unwrap_or(0)
    }
}

/// Resource limits controlling structured counterexample shrinking.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShrinkConfig {
    /// Maximum predicate evaluations performed during shrinking.
    pub max_steps: usize,
    /// Soft wall-clock budget in milliseconds.
    pub max_duration_ms: u64,
}

impl ShrinkConfig {
    /// Step-bounded shrinking with no wall-clock deadline (`Instant::now()` is never called),
    /// ensuring reproducible results across loaded or fresh hosts and `wasm32`.
    pub const fn deterministic(max_steps: usize) -> Self {
        Self {
            max_steps,
            max_duration_ms: 0,
        }
    }
}

impl Default for ShrinkConfig {
    fn default() -> Self {
        Self {
            max_steps: 4096,
            max_duration_ms: 400,
        }
    }
}

/// Output of [`shrink_value`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShrinkResult {
    /// Whether `initial` itself failed the predicate.
    pub initial_failed: bool,
    /// Unmodified initial counterexample.
    pub original: PropValue,
    /// Minimal failing value found within `ShrinkConfig` limits.
    pub minimized: PropValue,
    /// Number of candidate predicate evaluations performed (excluding `initial`).
    pub steps: usize,
    /// Whether shrinking stopped early due to `max_steps` or `max_duration_ms`.
    pub timed_out: bool,
}

/// Output of [`shrink_args`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShrinkArgsResult {
    /// Whether `initial` itself failed the predicate.
    pub initial_failed: bool,
    /// Unmodified initial argument vector.
    pub original: Vec<PropValue>,
    /// Minimal failing argument vector found within `ShrinkConfig` limits.
    pub minimized: Vec<PropValue>,
    /// Number of candidate predicate evaluations performed (excluding `initial`).
    pub steps: usize,
    /// Whether shrinking stopped early due to `max_steps` or `max_duration_ms`.
    pub timed_out: bool,
}

struct ShrinkBudget {
    max_steps: usize,
    deadline: Option<Instant>,
    steps: usize,
    timed_out: bool,
}

impl ShrinkBudget {
    fn new(config: ShrinkConfig) -> Self {
        Self {
            max_steps: config.max_steps,
            deadline: (config.max_duration_ms > 0)
                .then(|| Instant::now() + Duration::from_millis(config.max_duration_ms)),
            steps: 0,
            timed_out: false,
        }
    }

    fn exhausted(&mut self) -> bool {
        if self.timed_out {
            return true;
        }
        let clock_expired = self
            .deadline
            .is_some_and(|dl| self.steps >= 128 && Instant::now() >= dl);
        if self.steps >= self.max_steps || clock_expired {
            self.timed_out = true;
            return true;
        }
        false
    }

    fn test(&mut self, cand: &PropValue, fails: &mut dyn FnMut(&PropValue) -> bool) -> bool {
        if self.exhausted() {
            return false;
        }
        self.steps += 1;
        fails(cand)
    }
}

fn shrink_signed_value(
    cur: i128,
    min: i128,
    max: i128,
    wrap: impl Fn(i128) -> PropValue,
    budget: &mut ShrinkBudget,
    fails: &mut dyn FnMut(&PropValue) -> bool,
) -> (i128, bool) {
    if cur == 0 {
        return (0, false);
    }
    let mut best = cur;
    let mut changed = false;

    let zero = wrap(0);
    if budget.test(&zero, fails) {
        return (0, true);
    }

    if best < 0 && -best <= max {
        let pos = wrap(-best);
        if budget.test(&pos, fails) {
            best = -best;
            changed = true;
        }
    }

    // Binary search toward 0: `lo` is known non-failing (starting at 0), `hi` fails.
    let mut lo: i128 = 0;
    let mut hi: i128 = best;
    while !budget.exhausted() {
        let diff = hi - lo;
        if diff.abs() <= 1 {
            break;
        }
        let mid = lo + diff / 2;
        if mid < min || mid > max || mid == best {
            break;
        }
        let cand = wrap(mid);
        if budget.test(&cand, fails) {
            best = mid;
            hi = mid;
            changed = true;
        } else {
            lo = mid;
        }
    }
    // Non-monotonic / modular signed predicates can trap binary search in a far
    // bucket; scan small values matching `best`'s sign directly.
    let sign = if best < 0 { -1i128 } else { 1i128 };
    let small_cap = best.unsigned_abs().min(17) as i128;
    for mag in 1..small_cap {
        let small = sign * mag;
        if budget.exhausted() {
            return (best, changed);
        }
        if small < min || small > max || small == lo || small == best {
            continue;
        }
        let cand = wrap(small);
        if budget.test(&cand, fails) {
            return (small, true);
        }
    }
    (best, changed)
}

fn shrink_unsigned_value(
    cur: u64,
    wrap: impl Fn(u64) -> PropValue,
    budget: &mut ShrinkBudget,
    fails: &mut dyn FnMut(&PropValue) -> bool,
) -> (u64, bool) {
    if cur == 0 {
        return (0, false);
    }
    let zero = wrap(0);
    if budget.test(&zero, fails) {
        return (0, true);
    }
    let mut best = cur;
    let mut changed = false;
    let mut lo = 0u64;
    let mut hi = cur;
    while !budget.exhausted() && hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if mid == best {
            break;
        }
        let cand = wrap(mid);
        if budget.test(&cand, fails) {
            best = mid;
            hi = mid;
            changed = true;
        } else {
            lo = mid;
        }
    }
    // Non-monotonic / modular predicates (e.g. `x % 9 >= 3`) can trap binary search
    // in a high bucket when `mid` lands in a passing residue; scan small values directly.
    let small_cap = best.min(17);
    for small in 1..small_cap {
        if budget.exhausted() {
            break;
        }
        if small == lo {
            continue;
        }
        let cand = wrap(small);
        if budget.test(&cand, fails) {
            return (small, true);
        }
    }
    (best, changed)
}

fn shrink_f64_value(
    cur: f64,
    wrap: impl Fn(f64) -> PropValue,
    budget: &mut ShrinkBudget,
    fails: &mut dyn FnMut(&PropValue) -> bool,
) -> (f64, bool) {
    if cur.to_bits() == 0.0f64.to_bits() {
        return (cur, false);
    }
    let mut best = cur;
    let mut changed = false;

    for candidate in [0.0f64, 1.0, -1.0] {
        if candidate.to_bits() != best.to_bits() {
            let v = wrap(candidate);
            if budget.test(&v, fails) {
                best = candidate;
                changed = true;
                if best.to_bits() == 0.0f64.to_bits() {
                    return (best, true);
                }
            }
        }
    }

    if !best.is_finite() {
        return (best, changed);
    }

    if best.is_sign_negative() {
        let pos = -best;
        let v = wrap(pos);
        if budget.test(&v, fails) {
            best = pos;
            changed = true;
        }
    }

    let trunc = best.trunc();
    if trunc.to_bits() != best.to_bits() {
        let v = wrap(trunc);
        if budget.test(&v, fails) {
            best = trunc;
            changed = true;
        }
    }

    // Binary search magnitude toward 0 with bounded precision iterations.
    let mut lo = 0.0f64;
    let mut hi = best;
    for _ in 0..24 {
        if budget.exhausted() {
            break;
        }
        let mid = lo + (hi - lo) * 0.5;
        if !mid.is_finite() || mid.to_bits() == lo.to_bits() || mid.to_bits() == hi.to_bits() {
            break;
        }
        let rounded = if best.fract() == 0.0 { mid.trunc() } else { mid };
        if rounded.to_bits() == best.to_bits() || rounded.to_bits() == lo.to_bits() {
            break;
        }
        let v = wrap(rounded);
        if budget.test(&v, fails) {
            best = rounded;
            hi = rounded;
            changed = true;
        } else {
            lo = rounded;
        }
    }

    (best, changed)
}

fn shrink_char_candidates(ch: char) -> &'static [char] {
    match ch {
        'a' => &[],
        '0' | ' ' => &['a'],
        _ => &['a', '0', ' '],
    }
}

fn shrink_seq<T: Clone>(
    items: &[T],
    wrap: &impl Fn(Vec<T>) -> PropValue,
    budget: &mut ShrinkBudget,
    fails: &mut dyn FnMut(&PropValue) -> bool,
) -> (Vec<T>, bool) {
    if items.is_empty() {
        return (Vec::new(), false);
    }
    let empty = wrap(Vec::new());
    if budget.test(&empty, fails) {
        return (Vec::new(), true);
    }
    let mut best = items.to_vec();
    let mut changed = false;

    // Delta-debugging chunk deletion: remove largest contiguous slices first.
    let mut chunk = best.len().div_ceil(2);
    while chunk >= 1 && !best.is_empty() && !budget.exhausted() {
        let mut idx = 0usize;
        let mut removed_any = false;
        while idx < best.len() && !budget.exhausted() {
            let end = (idx + chunk).min(best.len());
            if end - idx == best.len() {
                break;
            }
            let mut cand = Vec::with_capacity(best.len() - (end - idx));
            cand.extend_from_slice(&best[..idx]);
            cand.extend_from_slice(&best[end..]);
            let wrapped = wrap(cand.clone());
            if budget.test(&wrapped, fails) {
                best = cand;
                changed = true;
                removed_any = true;
            } else {
                idx += chunk;
            }
        }
        if !removed_any {
            if chunk == 1 {
                break;
            }
            chunk /= 2;
        } else {
            chunk = chunk.min(best.len().div_ceil(2)).max(1);
        }
    }
    (best, changed)
}

fn shrink_inner(
    cur: &mut PropValue,
    budget: &mut ShrinkBudget,
    fails: &mut dyn FnMut(&PropValue) -> bool,
    depth: usize,
) -> bool {
    if depth >= MAX_PROP_DEPTH || budget.exhausted() {
        return false;
    }
    match cur.clone() {
        PropValue::Unit => false,
        PropValue::Bool(true) => {
            let cand = PropValue::Bool(false);
            if budget.test(&cand, fails) {
                *cur = cand;
                true
            } else {
                false
            }
        }
        PropValue::Bool(false) => false,
        PropValue::I8(v) => {
            let (next, changed) = shrink_signed_value(
                i128::from(v),
                i128::from(i8::MIN),
                i128::from(i8::MAX),
                |x| PropValue::I8(x as i8),
                budget,
                fails,
            );
            *cur = PropValue::I8(next as i8);
            changed
        }
        PropValue::I16(v) => {
            let (next, changed) = shrink_signed_value(
                i128::from(v),
                i128::from(i16::MIN),
                i128::from(i16::MAX),
                |x| PropValue::I16(x as i16),
                budget,
                fails,
            );
            *cur = PropValue::I16(next as i16);
            changed
        }
        PropValue::I32(v) => {
            let (next, changed) = shrink_signed_value(
                i128::from(v),
                i128::from(i32::MIN),
                i128::from(i32::MAX),
                |x| PropValue::I32(x as i32),
                budget,
                fails,
            );
            *cur = PropValue::I32(next as i32);
            changed
        }
        PropValue::I64(v) => {
            let (next, changed) = shrink_signed_value(
                i128::from(v),
                i128::from(i64::MIN),
                i128::from(i64::MAX),
                |x| PropValue::I64(x as i64),
                budget,
                fails,
            );
            *cur = PropValue::I64(next as i64);
            changed
        }
        PropValue::Isize(v) => {
            let (next, changed) = shrink_signed_value(
                i128::from(v),
                i128::from(i64::MIN),
                i128::from(i64::MAX),
                |x| PropValue::Isize(x as i64),
                budget,
                fails,
            );
            *cur = PropValue::Isize(next as i64);
            changed
        }
        PropValue::U8(v) => {
            let (next, changed) =
                shrink_unsigned_value(u64::from(v), |x| PropValue::U8(x as u8), budget, fails);
            *cur = PropValue::U8(next as u8);
            changed
        }
        PropValue::U16(v) => {
            let (next, changed) =
                shrink_unsigned_value(u64::from(v), |x| PropValue::U16(x as u16), budget, fails);
            *cur = PropValue::U16(next as u16);
            changed
        }
        PropValue::U32(v) => {
            let (next, changed) =
                shrink_unsigned_value(u64::from(v), |x| PropValue::U32(x as u32), budget, fails);
            *cur = PropValue::U32(next as u32);
            changed
        }
        PropValue::U64(v) => {
            let (next, changed) = shrink_unsigned_value(v, PropValue::U64, budget, fails);
            *cur = PropValue::U64(next);
            changed
        }
        PropValue::Usize(v) => {
            let (next, changed) = shrink_unsigned_value(v, PropValue::Usize, budget, fails);
            *cur = PropValue::Usize(next);
            changed
        }
        PropValue::F32(v) => {
            let (next, changed) = shrink_f64_value(
                f64::from(v),
                |x| PropValue::F32(x as f32),
                budget,
                fails,
            );
            *cur = PropValue::F32(next as f32);
            changed
        }
        PropValue::F64(v) => {
            let (next, changed) = shrink_f64_value(v, PropValue::F64, budget, fails);
            *cur = PropValue::F64(next);
            changed
        }
        PropValue::String(s) => {
            let orig_chars: Vec<char> = s.chars().collect();
            let wrap = |cs: Vec<char>| PropValue::String(cs.into_iter().collect());
            let (mut chars, mut changed) = shrink_seq(&orig_chars, &wrap, budget, fails);
            for i in 0..chars.len() {
                if budget.exhausted() {
                    break;
                }
                let prev = chars[i];
                for &replacement in shrink_char_candidates(prev) {
                    if replacement == prev {
                        continue;
                    }
                    chars[i] = replacement;
                    let cand = wrap(chars.clone());
                    if budget.test(&cand, fails) {
                        changed = true;
                        break;
                    }
                    chars[i] = prev;
                }
            }
            *cur = wrap(chars);
            changed
        }
        PropValue::Vec(items) => {
            let wrap = PropValue::Vec;
            let (mut best, mut changed) = shrink_seq(&items, &wrap, budget, fails);
            for i in 0..best.len() {
                if budget.exhausted() {
                    break;
                }
                let mut elem = best[i].clone();
                let best_snapshot = best.clone();
                let mut elem_fails = |cand_elem: &PropValue| {
                    let mut whole = best_snapshot.clone();
                    whole[i] = cand_elem.clone();
                    fails(&PropValue::Vec(whole))
                };
                if shrink_inner(&mut elem, budget, &mut elem_fails, depth + 1) {
                    best[i] = elem;
                    changed = true;
                }
            }
            *cur = PropValue::Vec(best);
            changed
        }
        PropValue::Array(mut items) => {
            let mut changed = false;
            for i in 0..items.len() {
                if budget.exhausted() {
                    break;
                }
                let mut elem = items[i].clone();
                let snapshot = items.clone();
                let mut elem_fails = |cand_elem: &PropValue| {
                    let mut whole = snapshot.clone();
                    whole[i] = cand_elem.clone();
                    fails(&PropValue::Array(whole))
                };
                if shrink_inner(&mut elem, budget, &mut elem_fails, depth + 1) {
                    items[i] = elem;
                    changed = true;
                }
            }
            *cur = PropValue::Array(items);
            changed
        }
        PropValue::Struct { name, mut fields } => {
            let mut changed = false;
            for i in 0..fields.len() {
                if budget.exhausted() {
                    break;
                }
                let mut fval = fields[i].1.clone();
                let snapshot = fields.clone();
                let sname = name.clone();
                let mut field_fails = |cand_field: &PropValue| {
                    let mut whole = snapshot.clone();
                    whole[i].1 = cand_field.clone();
                    fails(&PropValue::Struct {
                        name: sname.clone(),
                        fields: whole,
                    })
                };
                if shrink_inner(&mut fval, budget, &mut field_fails, depth + 1) {
                    fields[i].1 = fval;
                    changed = true;
                }
            }
            *cur = PropValue::Struct { name, fields };
            changed
        }
        PropValue::Enum {
            name,
            variant,
            variant_index,
            mut payload,
        } => {
            let mut changed = false;
            for i in 0..payload.len() {
                if budget.exhausted() {
                    break;
                }
                let mut pval = payload[i].clone();
                let snapshot = payload.clone();
                let ename = name.clone();
                let vname = variant.clone();
                let mut payload_fails = |cand_p: &PropValue| {
                    let mut whole = snapshot.clone();
                    whole[i] = cand_p.clone();
                    fails(&PropValue::Enum {
                        name: ename.clone(),
                        variant: vname.clone(),
                        variant_index,
                        payload: whole,
                    })
                };
                if shrink_inner(&mut pval, budget, &mut payload_fails, depth + 1) {
                    payload[i] = pval;
                    changed = true;
                }
            }
            *cur = PropValue::Enum {
                name,
                variant,
                variant_index,
                payload,
            };
            changed
        }
    }
}

/// Shrinks a failing [`PropValue`] toward a minimal counterexample using
/// binary search for scalars, delta-debugging chunk deletion for `Vec`/`String`,
/// and recursive shrinking for arrays, structs, and enums.
pub fn shrink_value(
    initial: &PropValue,
    config: ShrinkConfig,
    mut fails: impl FnMut(&PropValue) -> bool,
) -> ShrinkResult {
    if !fails(initial) {
        return ShrinkResult {
            initial_failed: false,
            original: initial.clone(),
            minimized: initial.clone(),
            steps: 0,
            timed_out: false,
        };
    }
    let mut budget = ShrinkBudget::new(config);
    let mut cur = initial.clone();
    let is_atomic_scalar = matches!(
        cur,
        PropValue::Unit
            | PropValue::Bool(_)
            | PropValue::I8(_)
            | PropValue::I16(_)
            | PropValue::I32(_)
            | PropValue::I64(_)
            | PropValue::Isize(_)
            | PropValue::U8(_)
            | PropValue::U16(_)
            | PropValue::U32(_)
            | PropValue::U64(_)
            | PropValue::Usize(_)
    );
    while !budget.exhausted() && shrink_inner(&mut cur, &mut budget, &mut fails, 0) {
        if is_atomic_scalar {
            break;
        }
    }
    ShrinkResult {
        initial_failed: true,
        original: initial.clone(),
        minimized: cur,
        steps: budget.steps,
        timed_out: budget.timed_out,
    }
}

/// Shrinks a failing argument slice by minimizing each argument iteratively.
pub fn shrink_args(
    initial: &[PropValue],
    config: ShrinkConfig,
    mut fails: impl FnMut(&[PropValue]) -> bool,
) -> ShrinkArgsResult {
    if !fails(initial) {
        return ShrinkArgsResult {
            initial_failed: false,
            original: initial.to_vec(),
            minimized: initial.to_vec(),
            steps: 0,
            timed_out: false,
        };
    }
    let mut budget = ShrinkBudget::new(config);
    let mut cur = initial.to_vec();
    while !budget.exhausted() {
        let mut improved = false;
        for i in 0..cur.len() {
            if budget.exhausted() {
                break;
            }
            let mut arg = cur[i].clone();
            let snapshot = cur.clone();
            let mut arg_fails = |cand: &PropValue| {
                let mut whole = snapshot.clone();
                whole[i] = cand.clone();
                fails(&whole)
            };
            if shrink_inner(&mut arg, &mut budget, &mut arg_fails, 0) {
                cur[i] = arg;
                improved = true;
            }
        }
        if !improved {
            break;
        }
    }
    ShrinkArgsResult {
        initial_failed: true,
        original: initial.to_vec(),
        minimized: cur,
        steps: budget.steps,
        timed_out: budget.timed_out,
    }
}

/// Self-contained deterministic replay token emitted on property-test failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayToken {
    /// Format version (`REPLAY_TOKEN_VERSION`).
    pub version: u16,
    /// Root PRNG seed used for the failing run.
    pub seed: u64,
    /// Case index within the seeded stream.
    pub case_index: u64,
    /// Relative module path defining the failing test.
    pub module_path: String,
    /// Name of the failing `test "..."` item.
    pub test_name: String,
    /// Exact (typically shrunk) failing argument values.
    pub args: Vec<PropValue>,
}

fn base64url_encode(input: &[u8]) -> String {
    let mut out = String::with_capacity((input.len() * 4).div_ceil(3));
    let mut i = 0usize;
    while i + 3 <= input.len() {
        let n = (u32::from(input[i]) << 16) | (u32::from(input[i + 1]) << 8) | u32::from(input[i + 2]);
        out.push(B64URL_ALPHABET[((n >> 18) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 12) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[((n >> 6) & 63) as usize] as char);
        out.push(B64URL_ALPHABET[(n & 63) as usize] as char);
        i += 3;
    }
    match &input[i..] {
        [a] => {
            let n = u32::from(*a) << 16;
            out.push(B64URL_ALPHABET[((n >> 18) & 63) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 63) as usize] as char);
        }
        [a, b] => {
            let n = (u32::from(*a) << 16) | (u32::from(*b) << 8);
            out.push(B64URL_ALPHABET[((n >> 18) & 63) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 12) & 63) as usize] as char);
            out.push(B64URL_ALPHABET[((n >> 6) & 63) as usize] as char);
        }
        _ => {}
    }
    out
}

fn b64url_val(b: u8) -> Result<u32, ReplayError> {
    match b {
        b'A'..=b'Z' => Ok(u32::from(b - b'A')),
        b'a'..=b'z' => Ok(u32::from(b - b'a' + 26)),
        b'0'..=b'9' => Ok(u32::from(b - b'0' + 52)),
        b'-' => Ok(62),
        b'_' => Ok(63),
        _ => Err(ReplayError::InvalidTape {
            reason: format!("invalid base64url byte 0x{b:02x} in replay token"),
        }),
    }
}

fn base64url_decode(input: &str) -> Result<Vec<u8>, ReplayError> {
    let bytes = input.as_bytes();
    if bytes.len() % 4 == 1 {
        return Err(ReplayError::InvalidTape {
            reason: "invalid base64url length in replay token".into(),
        });
    }
    let mut out = Vec::with_capacity((bytes.len() * 3) / 4);
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        let n = (b64url_val(bytes[i])? << 18)
            | (b64url_val(bytes[i + 1])? << 12)
            | (b64url_val(bytes[i + 2])? << 6)
            | b64url_val(bytes[i + 3])?;
        out.push((n >> 16) as u8);
        out.push((n >> 8) as u8);
        out.push(n as u8);
        i += 4;
    }
    match &bytes[i..] {
        [a, b] => {
            let va = b64url_val(*a)?;
            let vb = b64url_val(*b)?;
            if (vb & 0x0f) != 0 {
                return Err(ReplayError::InvalidTape {
                    reason: "non-zero trailing base64url padding bits".into(),
                });
            }
            out.push(((va << 2) | (vb >> 4)) as u8);
        }
        [a, b, c] => {
            let va = b64url_val(*a)?;
            let vb = b64url_val(*b)?;
            let vc = b64url_val(*c)?;
            if (vc & 0x03) != 0 {
                return Err(ReplayError::InvalidTape {
                    reason: "non-zero trailing base64url padding bits".into(),
                });
            }
            let n = (va << 12) | (vb << 6) | vc;
            out.push((n >> 10) as u8);
            out.push((n >> 2) as u8);
        }
        _ => {}
    }
    Ok(out)
}

fn write_str(s: &str, out: &mut Vec<u8>) -> Result<(), ReplayError> {
    if s.len() > MAX_STRING_LEN {
        return Err(ReplayError::InvalidTape {
            reason: format!("replay string length {} exceeds limit", s.len()),
        });
    }
    out.extend_from_slice(&(s.len() as u32).to_le_bytes());
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn encode_prop_value(val: &PropValue, out: &mut Vec<u8>, depth: usize) -> Result<(), ReplayError> {
    if depth >= MAX_PROP_DEPTH {
        return Err(ReplayError::InvalidTape {
            reason: "replay value exceeds maximum nesting depth".into(),
        });
    }
    match val {
        PropValue::Unit => out.push(0),
        PropValue::Bool(b) => {
            out.push(1);
            out.push(u8::from(*b));
        }
        PropValue::I8(v) => {
            out.push(2);
            out.push(*v as u8);
        }
        PropValue::I16(v) => {
            out.push(3);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::I32(v) => {
            out.push(4);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::I64(v) => {
            out.push(5);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::Isize(v) => {
            out.push(6);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::U8(v) => {
            out.push(7);
            out.push(*v);
        }
        PropValue::U16(v) => {
            out.push(8);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::U32(v) => {
            out.push(9);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::U64(v) => {
            out.push(10);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::Usize(v) => {
            out.push(11);
            out.extend_from_slice(&v.to_le_bytes());
        }
        PropValue::F32(v) => {
            out.push(12);
            out.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        PropValue::F64(v) => {
            out.push(13);
            out.extend_from_slice(&v.to_bits().to_le_bytes());
        }
        PropValue::String(s) => {
            out.push(14);
            write_str(s, out)?;
        }
        PropValue::Vec(items) => {
            if items.len() > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Vec exceeds MAX_PROP_SEQ_LEN".into(),
                });
            }
            out.push(15);
            out.extend_from_slice(&(items.len() as u32).to_le_bytes());
            for item in items {
                encode_prop_value(item, out, depth + 1)?;
            }
        }
        PropValue::Array(items) => {
            if items.len() > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Array exceeds MAX_PROP_SEQ_LEN".into(),
                });
            }
            out.push(16);
            out.extend_from_slice(&(items.len() as u32).to_le_bytes());
            for item in items {
                encode_prop_value(item, out, depth + 1)?;
            }
        }
        PropValue::Struct { name, fields } => {
            if fields.len() > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Struct field count exceeds limit".into(),
                });
            }
            out.push(17);
            write_str(name, out)?;
            out.extend_from_slice(&(fields.len() as u32).to_le_bytes());
            for (fname, fval) in fields {
                write_str(fname, out)?;
                encode_prop_value(fval, out, depth + 1)?;
            }
        }
        PropValue::Enum {
            name,
            variant,
            variant_index,
            payload,
        } => {
            if payload.len() > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Enum payload exceeds limit".into(),
                });
            }
            out.push(18);
            write_str(name, out)?;
            write_str(variant, out)?;
            out.extend_from_slice(&variant_index.to_le_bytes());
            out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            for p in payload {
                encode_prop_value(p, out, depth + 1)?;
            }
        }
    }
    Ok(())
}

struct Cursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ReplayError> {
        let end = self.pos.checked_add(n).ok_or_else(|| ReplayError::InvalidTape {
            reason: "replay token cursor overflow".into(),
        })?;
        let slice = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| ReplayError::InvalidTape {
                reason: "truncated replay token".into(),
            })?;
        self.pos = end;
        Ok(slice)
    }

    fn read_u8(&mut self) -> Result<u8, ReplayError> {
        Ok(self.take(1)?[0])
    }

    fn read_u16(&mut self) -> Result<u16, ReplayError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, ReplayError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, ReplayError> {
        let b = self.take(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_str(&mut self) -> Result<String, ReplayError> {
        let len = self.read_u32()? as usize;
        if len > MAX_STRING_LEN {
            return Err(ReplayError::InvalidTape {
                reason: format!("replay string length {len} exceeds limit"),
            });
        }
        let raw = self.take(len)?;
        std::str::from_utf8(raw)
            .map(str::to_owned)
            .map_err(|_| ReplayError::InvalidTape {
                reason: "invalid UTF-8 in replay token".into(),
            })
    }
}

fn decode_prop_value(cur: &mut Cursor<'_>, depth: usize) -> Result<PropValue, ReplayError> {
    if depth >= MAX_PROP_DEPTH {
        return Err(ReplayError::InvalidTape {
            reason: "replay value exceeds maximum nesting depth".into(),
        });
    }
    match cur.read_u8()? {
        0 => Ok(PropValue::Unit),
        1 => match cur.read_u8()? {
            0 => Ok(PropValue::Bool(false)),
            1 => Ok(PropValue::Bool(true)),
            other => Err(ReplayError::InvalidTape {
                reason: format!("invalid bool tag byte {other}"),
            }),
        },
        2 => Ok(PropValue::I8(cur.read_u8()? as i8)),
        3 => Ok(PropValue::I16(cur.read_u16()? as i16)),
        4 => Ok(PropValue::I32(cur.read_u32()? as i32)),
        5 => Ok(PropValue::I64(cur.read_u64()? as i64)),
        6 => Ok(PropValue::Isize(cur.read_u64()? as i64)),
        7 => Ok(PropValue::U8(cur.read_u8()?)),
        8 => Ok(PropValue::U16(cur.read_u16()?)),
        9 => Ok(PropValue::U32(cur.read_u32()?)),
        10 => Ok(PropValue::U64(cur.read_u64()?)),
        11 => Ok(PropValue::Usize(cur.read_u64()?)),
        12 => Ok(PropValue::F32(f32::from_bits(cur.read_u32()?))),
        13 => Ok(PropValue::F64(f64::from_bits(cur.read_u64()?))),
        14 => Ok(PropValue::String(cur.read_str()?)),
        15 => {
            let len = cur.read_u32()? as usize;
            if len > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Vec exceeds MAX_PROP_SEQ_LEN".into(),
                });
            }
            let mut items = Vec::with_capacity(len.min(256));
            for _ in 0..len {
                items.push(decode_prop_value(cur, depth + 1)?);
            }
            Ok(PropValue::Vec(items))
        }
        16 => {
            let len = cur.read_u32()? as usize;
            if len > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Array exceeds MAX_PROP_SEQ_LEN".into(),
                });
            }
            let mut items = Vec::with_capacity(len.min(256));
            for _ in 0..len {
                items.push(decode_prop_value(cur, depth + 1)?);
            }
            Ok(PropValue::Array(items))
        }
        17 => {
            let name = cur.read_str()?;
            let len = cur.read_u32()? as usize;
            if len > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Struct field count exceeds limit".into(),
                });
            }
            let mut fields = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                let fname = cur.read_str()?;
                let fval = decode_prop_value(cur, depth + 1)?;
                fields.push((fname, fval));
            }
            Ok(PropValue::Struct { name, fields })
        }
        18 => {
            let name = cur.read_str()?;
            let variant = cur.read_str()?;
            let variant_index = cur.read_u32()?;
            let len = cur.read_u32()? as usize;
            if len > MAX_PROP_SEQ_LEN {
                return Err(ReplayError::InvalidTape {
                    reason: "replay Enum payload exceeds limit".into(),
                });
            }
            let mut payload = Vec::with_capacity(len.min(64));
            for _ in 0..len {
                payload.push(decode_prop_value(cur, depth + 1)?);
            }
            Ok(PropValue::Enum {
                name,
                variant,
                variant_index,
                payload,
            })
        }
        tag => Err(ReplayError::InvalidTape {
            reason: format!("unknown replay value tag {tag}"),
        }),
    }
}

/// Encodes `token` into a deterministic, checksummed `slime-replay-v1:<base64url>` string.
pub fn encode_replay_token(token: &ReplayToken) -> Result<String, ReplayError> {
    if token.version != REPLAY_TOKEN_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "unsupported replay token version {} (expected {})",
                token.version, REPLAY_TOKEN_VERSION
            ),
        });
    }
    let mut body = Vec::new();
    body.extend_from_slice(&token.version.to_le_bytes());
    body.extend_from_slice(&token.seed.to_le_bytes());
    body.extend_from_slice(&token.case_index.to_le_bytes());
    write_str(&token.module_path, &mut body)?;
    write_str(&token.test_name, &mut body)?;
    if token.args.len() > MAX_PROP_SEQ_LEN {
        return Err(ReplayError::InvalidTape {
            reason: "replay token arg count exceeds limit".into(),
        });
    }
    body.extend_from_slice(&(token.args.len() as u32).to_le_bytes());
    for arg in &token.args {
        encode_prop_value(arg, &mut body, 0)?;
    }

    let total = REPLAY_MAGIC.len() + body.len() + 8;
    if total > MAX_REPLAY_TOKEN_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: format!("replay token size {total} exceeds MAX_REPLAY_TOKEN_BYTES"),
        });
    }
    let checksum = fnv1a64(&body);
    let mut payload = Vec::with_capacity(total);
    payload.extend_from_slice(REPLAY_MAGIC);
    payload.extend_from_slice(&body);
    payload.extend_from_slice(&checksum.to_le_bytes());
    Ok(format!("{REPLAY_TOKEN_PREFIX}{}", base64url_encode(&payload)))
}

/// Strictly decodes and checksum-verifies a `slime-replay-v1:<base64url>` token.
pub fn decode_replay_token(encoded: &str) -> Result<ReplayToken, ReplayError> {
    let encoded = encoded.trim();
    let Some(b64) = encoded.strip_prefix(REPLAY_TOKEN_PREFIX) else {
        return Err(ReplayError::InvalidTape {
            reason: format!("replay token must start with `{REPLAY_TOKEN_PREFIX}`"),
        });
    };
    let raw = base64url_decode(b64)?;
    if raw.len() > MAX_REPLAY_TOKEN_BYTES {
        return Err(ReplayError::InvalidTape {
            reason: "replay token payload exceeds MAX_REPLAY_TOKEN_BYTES".into(),
        });
    }
    if raw.len() < REPLAY_MAGIC.len() + 8 {
        return Err(ReplayError::InvalidTape {
            reason: "replay token payload too short".into(),
        });
    }
    if &raw[..REPLAY_MAGIC.len()] != REPLAY_MAGIC {
        return Err(ReplayError::InvalidTape {
            reason: "invalid replay token magic".into(),
        });
    }
    let body = &raw[REPLAY_MAGIC.len()..raw.len() - 8];
    let chk = &raw[raw.len() - 8..];
    let expected = u64::from_le_bytes([
        chk[0], chk[1], chk[2], chk[3], chk[4], chk[5], chk[6], chk[7],
    ]);
    let actual = fnv1a64(body);
    if expected != actual {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "replay token checksum mismatch: expected 0x{expected:016x}, got 0x{actual:016x}"
            ),
        });
    }

    let mut cur = Cursor { bytes: body, pos: 0 };
    let version = cur.read_u16()?;
    if version != REPLAY_TOKEN_VERSION {
        return Err(ReplayError::InvalidTape {
            reason: format!(
                "unsupported replay token version {version} (expected {REPLAY_TOKEN_VERSION})"
            ),
        });
    }
    let seed = cur.read_u64()?;
    let case_index = cur.read_u64()?;
    let module_path = cur.read_str()?;
    let test_name = cur.read_str()?;
    let arg_count = cur.read_u32()? as usize;
    if arg_count > MAX_PROP_SEQ_LEN {
        return Err(ReplayError::InvalidTape {
            reason: "replay token arg count exceeds limit".into(),
        });
    }
    let mut args = Vec::with_capacity(arg_count.min(64));
    for _ in 0..arg_count {
        args.push(decode_prop_value(&mut cur, 0)?);
    }
    if cur.pos != cur.bytes.len() {
        return Err(ReplayError::InvalidTape {
            reason: "unexpected trailing bytes in replay token".into(),
        });
    }

    Ok(ReplayToken {
        version,
        seed,
        case_index,
        module_path,
        test_name,
        args,
    })
}

pub(crate) fn write_escaped_slime_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("{{"),
            '}' => out.push_str("}}"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn format_f64_literal(v: f64) -> String {
    if v.is_nan() {
        "0.0f64 / 0.0f64".into()
    } else if v.is_infinite() {
        if v.is_sign_negative() {
            "-1.0f64 / 0.0f64".into()
        } else {
            "1.0f64 / 0.0f64".into()
        }
    } else if v.to_bits() == (-0.0f64).to_bits() {
        "-0.0f64".into()
    } else {
        let s = format!("{v:?}");
        if s.contains('.') || s.contains('e') || s.contains('E') {
            format!("{s}f64")
        } else {
            format!("{s}.0f64")
        }
    }
}

fn format_f32_literal(v: f32) -> String {
    if v.is_nan() {
        "0.0f32 / 0.0f32".into()
    } else if v.is_infinite() {
        if v.is_sign_negative() {
            "-1.0f32 / 0.0f32".into()
        } else {
            "1.0f32 / 0.0f32".into()
        }
    } else if v.to_bits() == (-0.0f32).to_bits() {
        "-0.0f32".into()
    } else {
        let s = format!("{v:?}");
        if s.contains('.') || s.contains('e') || s.contains('E') {
            format!("{s}f32")
        } else {
            format!("{s}.0f32")
        }
    }
}

fn render_slime_expr(val: &PropValue, out: &mut String) {
    match val {
        PropValue::Unit => out.push_str("()"),
        PropValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        PropValue::I8(v) => {
            let _ = write!(out, "{v}");
        }
        PropValue::I16(v) => {
            let _ = write!(out, "{v}");
        }
        PropValue::I32(i32::MIN) => out.push_str("(-2147483647i32 - 1i32)"),
        PropValue::I32(v) => {
            let _ = write!(out, "{v}");
        }
        PropValue::I64(i64::MIN) => out.push_str("(-9223372036854775807i64 - 1i64)"),
        PropValue::I64(v) => {
            let _ = write!(out, "{v}i64");
        }
        PropValue::Isize(i64::MIN) => out.push_str("(-9223372036854775807isize - 1isize)"),
        PropValue::Isize(v) => {
            let _ = write!(out, "{v}isize");
        }
        PropValue::U8(v) => {
            let _ = write!(out, "{v}u32");
        }
        PropValue::U16(v) => {
            let _ = write!(out, "{v}u32");
        }
        PropValue::U32(v) => {
            let _ = write!(out, "{v}u32");
        }
        PropValue::U64(v) => {
            let _ = write!(out, "{v}u64");
        }
        PropValue::Usize(v) => {
            let _ = write!(out, "{v}usize");
        }
        PropValue::F32(v) => out.push_str(&format_f32_literal(*v)),
        PropValue::F64(v) => out.push_str(&format_f64_literal(*v)),
        PropValue::String(s) => {
            out.push_str("String.from(");
            write_escaped_slime_string(out, s);
            out.push(')');
        }
        PropValue::Vec(items) => {
            if items.is_empty() {
                out.push_str("Vec.new()");
            } else {
                out.push_str("{ let mut _v = Vec.new(); ");
                for item in items {
                    out.push_str("_v.push(");
                    render_slime_expr(item, out);
                    out.push_str("); ");
                }
                out.push_str("_v }");
            }
        }
        PropValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                render_slime_expr(item, out);
            }
            out.push(']');
        }
        PropValue::Struct { name, fields } => {
            let _ = write!(out, "{name} {{ ");
            for (i, (fname, fval)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{fname}: ");
                render_slime_expr(fval, out);
            }
            out.push_str(" }");
        }
        PropValue::Enum {
            name,
            variant,
            payload,
            ..
        } => {
            let _ = write!(out, "{name}.{variant}");
            if !payload.is_empty() {
                out.push('(');
                for (i, p) in payload.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    render_slime_expr(p, out);
                }
                out.push(')');
            }
        }
    }
}

fn infer_slime_type(val: &PropValue) -> String {
    match val {
        PropValue::Unit => "()".into(),
        PropValue::Bool(_) => "bool".into(),
        PropValue::I8(_) | PropValue::I16(_) | PropValue::I32(_) => "i32".into(),
        PropValue::I64(_) => "i64".into(),
        PropValue::Isize(_) => "isize".into(),
        PropValue::U8(_) | PropValue::U16(_) | PropValue::U32(_) => "u32".into(),
        PropValue::U64(_) => "u64".into(),
        PropValue::Usize(_) => "usize".into(),
        PropValue::F32(_) => "f32".into(),
        PropValue::F64(_) => "f64".into(),
        PropValue::String(_) => "String".into(),
        PropValue::Vec(items) => match items.first() {
            Some(first) => format!("Vec<{}>", infer_slime_type(first)),
            None => "Vec<i32>".into(),
        },
        PropValue::Array(items) => match items.first() {
            Some(first) => format!("[{}; {}]", infer_slime_type(first), items.len()),
            None => "[i32; 0]".into(),
        },
        PropValue::Struct { name, .. } | PropValue::Enum { name, .. } => name.clone(),
    }
}

/// Renders a standalone, zero-dependency `.slime` `test "..."` regression block
/// reproducing `token.args` cleanly for `slime keep --replay <token>`.
pub fn render_regression_test(token: &ReplayToken, param_names: &[&str], body: &str) -> String {
    render_regression_test_typed(token, param_names, &[], None, body)
}

/// Renders a standalone `.slime` regression test with explicit parameter type
/// annotations (preserving empty `Vec<T>` element types and exact widths) and
/// an optional test label override.
pub fn render_regression_test_typed(
    token: &ReplayToken,
    param_names: &[&str],
    param_types: &[&str],
    test_label_override: Option<&str>,
    body: &str,
) -> String {
    render_test_with_clock(token, param_names, param_types, test_label_override, body, None)
}

pub fn render_test_with_clock(
    token: &ReplayToken,
    param_names: &[&str],
    param_types: &[&str],
    test_label_override: Option<&str>,
    body: &str,
    clock: Option<&crate::clock::ClockTape>,
) -> String {
    render_test_with_guards(token, param_names, param_types, test_label_override, body, clock, None)
}

pub fn render_test_with_guards(
    token: &ReplayToken,
    param_names: &[&str],
    param_types: &[&str],
    test_label_override: Option<&str>,
    body: &str,
    clock: Option<&crate::clock::ClockTape>,
    releases: Option<&crate::releases::ReleaseGuard>,
) -> String {
    let mut out = String::new();
    let label = match test_label_override {
        Some(custom) => custom.to_owned(),
        None => format!(
            "regression {} (seed {}, case {})",
            token.test_name, token.seed, token.case_index
        ),
    };
    out.push_str("test ");
    write_escaped_slime_string(&mut out, &label);
    if let Some(tape) = clock {
        out.push_str(" uses { Clock } replay ");
        write_escaped_slime_string(&mut out, &tape.encode());
    }
    if let Some(guard) = releases {
        out.push_str(" releases ");
        write_escaped_slime_string(&mut out, &guard.encode());
    }
    out.push_str(" {\n");

    for (i, arg) in token.args.iter().enumerate() {
        let name = param_names.get(i).copied();
        let ty = param_types
            .get(i)
            .filter(|s| !s.is_empty())
            .map(|s| (*s).to_owned())
            .unwrap_or_else(|| infer_slime_type(arg));
        match arg {
            PropValue::Vec(items) => {
                if let Some(n) = name {
                    let _ = writeln!(out, "    let mut {n}: {ty} = Vec.new()");
                    for item in items {
                        out.push_str("    ");
                        out.push_str(n);
                        out.push_str(".push(");
                        render_slime_expr(item, &mut out);
                        out.push_str(")\n");
                    }
                } else {
                    let _ = writeln!(out, "    let mut arg{i}: {ty} = Vec.new()");
                    for item in items {
                        let _ = write!(out, "    arg{i}.push(");
                        render_slime_expr(item, &mut out);
                        out.push_str(")\n");
                    }
                }
            }
            _ => {
                let mut expr = String::new();
                render_slime_expr(arg, &mut expr);
                match name {
                    Some(n) => {
                        let _ = writeln!(out, "    let {n}: {ty} = {expr}");
                    }
                    None => {
                        let _ = writeln!(out, "    let arg{i}: {ty} = {expr}");
                    }
                }
            }
        }
    }

    let trimmed = body.trim();
    if trimmed.is_empty() {
        out.push_str("    assert true\n");
    } else {
        for line in trimmed.lines() {
            out.push_str("    ");
            out.push_str(line);
            out.push('\n');
        }
    }
    out.push_str("}\n");
    out
}

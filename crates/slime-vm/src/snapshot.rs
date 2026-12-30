use std::collections::VecDeque;

use slime_mir::{EnumId, StructId, TrapCode, Type};

use crate::value::{ColumnData, HandleValue, SlotEntry, TableInstance, Value};

const SNAPSHOT_MAGIC: &[u8; 8] = b"SLMWLD01";

/// Canonical, pointer-free `@world` snapshot containing exact bit patterns
/// and full SoA table state (dense columns, slot map, generations, exhausted flags,
/// reverse index, FIFO free list, capacity).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorldSnapshot {
    pub bytes: Vec<u8>,
}

impl WorldSnapshot {
    /// Deterministic 64-bit FNV-1a hash of the canonical snapshot bytes.
    pub fn hash(&self) -> u64 {
        let mut h: u64 = 0xcbf29ce484222325;
        for &b in &self.bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
        h
    }
}

pub fn snapshot_world(value: &Value) -> Result<WorldSnapshot, TrapCode> {
    let mut buf = Vec::new();
    buf.extend_from_slice(SNAPSHOT_MAGIC);
    encode_value(value, &mut buf)?;
    Ok(WorldSnapshot { bytes: buf })
}

pub fn restore_world(snapshot: &WorldSnapshot) -> Result<Value, String> {
    let mut cur = Cursor {
        bytes: &snapshot.bytes,
        pos: 0,
    };
    let magic = cur.read_bytes(8)?;
    if magic != SNAPSHOT_MAGIC {
        return Err("invalid world snapshot magic".into());
    }
    let val = decode_value(&mut cur)?;
    if cur.pos != cur.bytes.len() {
        return Err("trailing bytes in world snapshot".into());
    }
    Ok(val)
}

fn encode_u8(b: u8, out: &mut Vec<u8>) {
    out.push(b);
}
fn encode_u32(v: u32, out: &mut Vec<u8>) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn encode_u64(v: u64, out: &mut Vec<u8>) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn encode_str(s: &str, out: &mut Vec<u8>) {
    encode_u32(s.len() as u32, out);
    out.extend_from_slice(s.as_bytes());
}

fn encode_value(val: &Value, out: &mut Vec<u8>) -> Result<(), TrapCode> {
    match val {
        Value::Unit => encode_u8(0, out),
        Value::Bool(b) => {
            encode_u8(1, out);
            encode_u8(*b as u8, out);
        }
        Value::I32(v) => {
            encode_u8(2, out);
            encode_u32(*v as u32, out);
        }
        Value::I64(v) => {
            encode_u8(3, out);
            encode_u64(*v as u64, out);
        }
        Value::U32(v) => {
            encode_u8(4, out);
            encode_u32(*v, out);
        }
        Value::U64(v) => {
            encode_u8(5, out);
            encode_u64(*v, out);
        }
        Value::F32(v) => {
            encode_u8(6, out);
            encode_u32(v.to_bits(), out);
        }
        Value::F64(v) => {
            encode_u8(7, out);
            encode_u64(v.to_bits(), out);
        }
        Value::Vec2(v) => {
            encode_u8(8, out);
            for x in v {
                encode_u32(x.to_bits(), out);
            }
        }
        Value::Vec3(v) => {
            encode_u8(9, out);
            for x in v {
                encode_u32(x.to_bits(), out);
            }
        }
        Value::Vec4(v) => {
            encode_u8(10, out);
            for x in v {
                encode_u32(x.to_bits(), out);
            }
        }
        Value::Mat4(v) => {
            encode_u8(11, out);
            for x in v {
                encode_u32(x.to_bits(), out);
            }
        }
        Value::Struct { id, fields } => {
            encode_u8(12, out);
            encode_u32(id.0, out);
            encode_u32(fields.len() as u32, out);
            for f in fields {
                encode_value(f, out)?;
            }
        }
        Value::Enum {
            id,
            variant,
            payload,
        } => {
            encode_u8(13, out);
            encode_u32(id.0, out);
            encode_u32(*variant, out);
            encode_u32(payload.len() as u32, out);
            for p in payload {
                encode_value(p, out)?;
            }
        }
        Value::Tuple(elems) => {
            encode_u8(14, out);
            encode_u32(elems.len() as u32, out);
            for e in elems {
                encode_value(e, out)?;
            }
        }
        Value::Array(elems) => {
            encode_u8(15, out);
            encode_u32(elems.len() as u32, out);
            for e in elems {
                encode_value(e, out)?;
            }
        }
        Value::Handle(h) => {
            encode_u8(16, out);
            encode_u32(h.table_id, out);
            encode_u32(h.slot, out);
            encode_u32(h.gen, out);
        }
        Value::Table(t) => {
            encode_u8(17, out);
            encode_u32(t.table_id, out);
            match t.struct_id {
                Some(sid) => {
                    encode_u8(1, out);
                    encode_u32(sid.0, out);
                }
                None => encode_u8(0, out),
            }
            encode_u32(t.capacity, out);
            encode_u32(t.col_names.len() as u32, out);
            for (name, col) in t.col_names.iter().zip(&t.columns) {
                encode_str(name, out);
                encode_column(col, out)?;
            }
            encode_u32(t.slots.len() as u32, out);
            for s in &t.slots {
                encode_u32(s.gen, out);
                encode_u32(s.dense_idx, out);
                encode_u8((s.alive as u8) | ((s.exhausted as u8) << 1), out);
            }
            encode_u32(t.dense_to_slot.len() as u32, out);
            for &s in &t.dense_to_slot {
                encode_u32(s, out);
            }
            encode_u32(t.free_list.len() as u32, out);
            for &s in &t.free_list {
                encode_u32(s, out);
            }
        }
        Value::Columns(c) => {
            encode_u8(18, out);
            match c.struct_id {
                Some(sid) => {
                    encode_u8(1, out);
                    encode_u32(sid.0, out);
                }
                None => encode_u8(0, out),
            }
            encode_u32(c.len, out);
            encode_u32(c.capacity, out);
            encode_u32(c.col_names.len() as u32, out);
            for (name, col) in c.col_names.iter().zip(&c.columns) {
                encode_str(name, out);
                encode_column(col, out)?;
            }
        }
        // Refs and Func pointers cannot appear inside a canonical @world snapshot.
        Value::Ref(_) | Value::Slice { .. } | Value::ColumnsView { .. } | Value::Func(_) => {
            return Err(TrapCode::WorldConstraint)
        }
    }
    Ok(())
}

fn encode_column(col: &ColumnData, out: &mut Vec<u8>) -> Result<(), TrapCode> {
    match col {
        ColumnData::Unit(v) => {
            encode_u8(0, out);
            encode_u32(v.len() as u32, out);
        }
        ColumnData::Bool(v) => {
            encode_u8(1, out);
            encode_u32(v.len() as u32, out);
            for &x in v {
                encode_u8(x as u8, out);
            }
        }
        ColumnData::I32(v) => {
            encode_u8(2, out);
            encode_u32(v.len() as u32, out);
            for &x in v {
                encode_u32(x as u32, out);
            }
        }
        ColumnData::I64(v) => {
            encode_u8(3, out);
            encode_u32(v.len() as u32, out);
            for &x in v {
                encode_u64(x as u64, out);
            }
        }
        ColumnData::U32(v) => {
            encode_u8(4, out);
            encode_u32(v.len() as u32, out);
            for &x in v {
                encode_u32(x, out);
            }
        }
        ColumnData::U64(v) => {
            encode_u8(5, out);
            encode_u32(v.len() as u32, out);
            for &x in v {
                encode_u64(x, out);
            }
        }
        ColumnData::F32(v) => {
            encode_u8(6, out);
            encode_u32(v.len() as u32, out);
            for &x in v {
                encode_u32(x.to_bits(), out);
            }
        }
        ColumnData::F64(v) => {
            encode_u8(7, out);
            encode_u32(v.len() as u32, out);
            for &x in v {
                encode_u64(x.to_bits(), out);
            }
        }
        ColumnData::Vec2(v) => {
            encode_u8(8, out);
            encode_u32(v.len() as u32, out);
            for a in v {
                for x in a {
                    encode_u32(x.to_bits(), out);
                }
            }
        }
        ColumnData::Vec3(v) => {
            encode_u8(9, out);
            encode_u32(v.len() as u32, out);
            for a in v {
                for x in a {
                    encode_u32(x.to_bits(), out);
                }
            }
        }
        ColumnData::Vec4(v) => {
            encode_u8(10, out);
            encode_u32(v.len() as u32, out);
            for a in v {
                for x in a {
                    encode_u32(x.to_bits(), out);
                }
            }
        }
        ColumnData::Mat4(v) => {
            encode_u8(11, out);
            encode_u32(v.len() as u32, out);
            for a in v {
                for x in a {
                    encode_u32(x.to_bits(), out);
                }
            }
        }
        ColumnData::Generic(v) => {
            encode_u8(12, out);
            encode_u32(v.len() as u32, out);
            for x in v {
                encode_value(x, out)?;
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
    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or_else(|| "snapshot cursor overflow".to_string())?;
        if end > self.bytes.len() {
            return Err("unexpected EOF in snapshot".into());
        }
        let s = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(s)
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_bytes(1)?[0])
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let b = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, String> {
        let b = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([
            b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
        ]))
    }

    fn read_str(&mut self) -> Result<String, String> {
        let len = self.read_u32()? as usize;
        let b = self.read_bytes(len)?;
        String::from_utf8(b.to_vec()).map_err(|e| format!("invalid utf8 in snapshot: {}", e))
    }
}

fn decode_value(cur: &mut Cursor<'_>) -> Result<Value, String> {
    let tag = cur.read_u8()?;
    Ok(match tag {
        0 => Value::Unit,
        1 => Value::Bool(cur.read_u8()? != 0),
        2 => Value::I32(cur.read_u32()? as i32),
        3 => Value::I64(cur.read_u64()? as i64),
        4 => Value::U32(cur.read_u32()?),
        5 => Value::U64(cur.read_u64()?),
        6 => Value::F32(f32::from_bits(cur.read_u32()?)),
        7 => Value::F64(f64::from_bits(cur.read_u64()?)),
        8 => Value::Vec2([
            f32::from_bits(cur.read_u32()?),
            f32::from_bits(cur.read_u32()?),
        ]),
        9 => Value::Vec3([
            f32::from_bits(cur.read_u32()?),
            f32::from_bits(cur.read_u32()?),
            f32::from_bits(cur.read_u32()?),
        ]),
        10 => Value::Vec4([
            f32::from_bits(cur.read_u32()?),
            f32::from_bits(cur.read_u32()?),
            f32::from_bits(cur.read_u32()?),
            f32::from_bits(cur.read_u32()?),
        ]),
        11 => {
            let mut m = [0.0f32; 16];
            for item in &mut m {
                *item = f32::from_bits(cur.read_u32()?);
            }
            Value::Mat4(m)
        }
        12 => {
            let id = StructId(cur.read_u32()?);
            let n = cur.read_u32()? as usize;
            let mut fields = Vec::with_capacity(n);
            for _ in 0..n {
                fields.push(decode_value(cur)?);
            }
            Value::Struct { id, fields }
        }
        13 => {
            let id = EnumId(cur.read_u32()?);
            let variant = cur.read_u32()?;
            let n = cur.read_u32()? as usize;
            let mut payload = Vec::with_capacity(n);
            for _ in 0..n {
                payload.push(decode_value(cur)?);
            }
            Value::Enum {
                id,
                variant,
                payload,
            }
        }
        14 => {
            let n = cur.read_u32()? as usize;
            let mut elems = Vec::with_capacity(n);
            for _ in 0..n {
                elems.push(decode_value(cur)?);
            }
            Value::Tuple(elems)
        }
        15 => {
            let n = cur.read_u32()? as usize;
            let mut elems = Vec::with_capacity(n);
            for _ in 0..n {
                elems.push(decode_value(cur)?);
            }
            Value::Array(elems)
        }
        16 => Value::Handle(HandleValue {
            table_id: cur.read_u32()?,
            slot: cur.read_u32()?,
            gen: cur.read_u32()?,
        }),
        17 => {
            let table_id = cur.read_u32()?;
            let has_sid = cur.read_u8()? != 0;
            let struct_id = if has_sid {
                Some(StructId(cur.read_u32()?))
            } else {
                None
            };
            let capacity = cur.read_u32()?;
            let col_count = cur.read_u32()? as usize;
            let mut col_names = Vec::with_capacity(col_count);
            let mut columns = Vec::with_capacity(col_count);
            for _ in 0..col_count {
                col_names.push(cur.read_str()?);
                columns.push(decode_column(cur)?);
            }
            let slot_count = cur.read_u32()? as usize;
            let mut slots = Vec::with_capacity(slot_count);
            for _ in 0..slot_count {
                let gen = cur.read_u32()?;
                let dense_idx = cur.read_u32()?;
                let flags = cur.read_u8()?;
                slots.push(SlotEntry {
                    gen,
                    dense_idx,
                    alive: (flags & 1) != 0,
                    exhausted: (flags & 2) != 0,
                });
            }
            let dlen = cur.read_u32()? as usize;
            let mut dense_to_slot = Vec::with_capacity(dlen);
            for _ in 0..dlen {
                dense_to_slot.push(cur.read_u32()?);
            }
            let flen = cur.read_u32()? as usize;
            let mut free_list = VecDeque::with_capacity(flen);
            for _ in 0..flen {
                free_list.push_back(cur.read_u32()?);
            }
            let _ = Type::Unit;
            Value::Table(TableInstance {
                table_id,
                arena_id: table_id,
                struct_id,
                col_names: col_names.into(),
                collection_id: None,
                columns,
                slots,
                dense_to_slot,
                free_list,
                capacity,
                alloc_events: 0,
                frozen: None,
            })
        }
        18 => {
            let struct_id = if cur.read_u8()? != 0 {
                Some(StructId(cur.read_u32()?))
            } else {
                None
            };
            let len = cur.read_u32()?;
            let capacity = cur.read_u32()?;
            let col_count = cur.read_u32()? as usize;
            let mut col_names = Vec::with_capacity(col_count);
            let mut columns = Vec::with_capacity(col_count);
            for _ in 0..col_count {
                col_names.push(cur.read_str()?);
                columns.push(decode_column(cur)?);
            }
            Value::Columns(crate::value::ColumnsInstance {
                struct_id,
                col_names: col_names.into(),
                collection_id: None,
                columns,
                len,
                capacity,
            })
        }
        other => return Err(format!("unknown snapshot value tag {}", other)),
    })
}

fn decode_column(cur: &mut Cursor<'_>) -> Result<ColumnData, String> {
    let tag = cur.read_u8()?;
    let n = cur.read_u32()? as usize;
    Ok(match tag {
        0 => ColumnData::Unit(vec![(); n]),
        1 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(cur.read_u8()? != 0);
            }
            ColumnData::Bool(v)
        }
        2 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(cur.read_u32()? as i32);
            }
            ColumnData::I32(v)
        }
        3 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(cur.read_u64()? as i64);
            }
            ColumnData::I64(v)
        }
        4 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(cur.read_u32()?);
            }
            ColumnData::U32(v)
        }
        5 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(cur.read_u64()?);
            }
            ColumnData::U64(v)
        }
        6 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(f32::from_bits(cur.read_u32()?));
            }
            ColumnData::F32(v)
        }
        7 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(f64::from_bits(cur.read_u64()?));
            }
            ColumnData::F64(v)
        }
        8 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push([
                    f32::from_bits(cur.read_u32()?),
                    f32::from_bits(cur.read_u32()?),
                ]);
            }
            ColumnData::Vec2(v)
        }
        9 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push([
                    f32::from_bits(cur.read_u32()?),
                    f32::from_bits(cur.read_u32()?),
                    f32::from_bits(cur.read_u32()?),
                ]);
            }
            ColumnData::Vec3(v)
        }
        10 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push([
                    f32::from_bits(cur.read_u32()?),
                    f32::from_bits(cur.read_u32()?),
                    f32::from_bits(cur.read_u32()?),
                    f32::from_bits(cur.read_u32()?),
                ]);
            }
            ColumnData::Vec4(v)
        }
        11 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                let mut m = [0.0f32; 16];
                for item in &mut m {
                    *item = f32::from_bits(cur.read_u32()?);
                }
                v.push(m);
            }
            ColumnData::Mat4(v)
        }
        12 => {
            let mut v = Vec::with_capacity(n);
            for _ in 0..n {
                v.push(decode_value(cur)?);
            }
            ColumnData::Generic(v)
        }
        other => return Err(format!("unknown snapshot column tag {}", other)),
    })
}

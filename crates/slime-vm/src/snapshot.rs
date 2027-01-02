use std::collections::VecDeque;

use slime_mir::{EnumId, StructId, TrapCode, Type};

use crate::value::{ColumnData, HandleValue, SlotEntry, TableInstance, Value};

const SNAPSHOT_MAGIC: &[u8; 8] = b"SLMWLD01";

/// Canonical, pointer-free `@world` snapshot containing exact bit patterns
/// and full SoA table state (dense columns, slot map, generations, exhausted flags,
/// reverse index, FIFO free list, capacity and growth counter).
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
            // Tag 17 remains byte-for-byte compatible for tables without
            // any growth. Tag 19 includes observable growth history.
            encode_u8(if t.growth_count == 0 { 17 } else { 19 }, out);
            encode_u32(t.table_id, out);
            match t.struct_id {
                Some(sid) => {
                    encode_u8(1, out);
                    encode_u32(sid.0, out);
                }
                None => encode_u8(0, out),
            }
            encode_u32(t.capacity, out);
            if t.growth_count != 0 {
                encode_u32(t.growth_count, out);
            }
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
        17 | 19 => {
            let table_id = cur.read_u32()?;
            let has_sid = cur.read_u8()? != 0;
            let struct_id = if has_sid {
                Some(StructId(cur.read_u32()?))
            } else {
                None
            };
            let capacity = cur.read_u32()?;
            let growth_count = if tag == 19 { cur.read_u32()? } else { 0 };
            if growth_count > capacity {
                return Err("table growth count exceeds capacity".into());
            }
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
                alloc_events: u64::from(capacity > 0) + u64::from(growth_count),
                growth_count,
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

/// Validates that an S04 `CompactFrameBuf` snapshot is well-formed without panicking.
pub fn validate_compact_frame_snapshot(cf: &VmCompactFrameSnapshot) -> Result<(), String> {
    use crate::conc::parked::{CompactCold, CompactFrameBuf};
    let buf = CompactFrameBuf {
        frame_count: cf.frame_count,
        bytes: cf.bytes.clone().into_boxed_slice(),
        cold: cf.cold.as_ref().map(|c| {
            Box::new(CompactCold {
                values: c.values.clone().into_boxed_slice(),
                places: c.places.clone().into_boxed_slice(),
            })
        }),
    };
    buf.try_decode().map(|_| ())
}

fn validate_frame_against_module(
    module: &slime_mir::Module,
    func_id: slime_mir::FuncId,
    cfg_pos: (slime_mir::BlockId, usize, slime_mir::BlockId),
    caller_func_id: Option<slime_mir::FuncId>,
    locals_len: usize,
    label: &str,
) -> Result<(), String> {
    let (block, stmt_idx, ret_block) = cfg_pos;
    let func = module
        .functions
        .get(func_id.index())
        .ok_or_else(|| format!("{label} func_id {func_id:?} out of range"))?;
    if block.index() >= func.blocks.len() {
        return Err(format!("{label} block {block:?} out of range for {func_id:?}"));
    }
    // `ret_block` indexes into the caller's CFG, not the callee's.
    if let Some(caller_id) = caller_func_id {
        let caller = module
            .functions
            .get(caller_id.index())
            .ok_or_else(|| format!("{label} caller func_id {caller_id:?} out of range"))?;
        if ret_block.index() >= caller.blocks.len() {
            return Err(format!(
                "{label} ret_block {ret_block:?} out of range for caller {caller_id:?}"
            ));
        }
    }
    if stmt_idx > func.blocks[block.index()].stmts.len() {
        return Err(format!(
            "{label} stmt_idx {stmt_idx} out of range in {block:?}"
        ));
    }
    if locals_len != func.locals.len() {
        return Err(format!(
            "{label} locals len {locals_len} != expected {} for {func_id:?}",
            func.locals.len()
        ));
    }
    Ok(())
}

/// Rewrites inline `RefTarget::{Heap, Temp}` IDs inside an S04 `CompactFrameBuf` snapshot
/// using fallible `CompactFrameBuf::try_decode` + `encode` so zero wire tags are duplicated.
/// Note: `table_map` rewrites `TableInstance::table_id` only; `arena_id` and `HandleValue::table_id`
/// stay untouched in the arena namespace so existing handles remain attached to their table.
pub fn rebase_compact_frame_snapshot(
    cf: &VmCompactFrameSnapshot,
    heap_map: &std::collections::BTreeMap<u64, u64>,
    temp_map: &std::collections::BTreeMap<u64, u64>,
    shared_map: &std::collections::BTreeMap<u64, u64>,
    table_map: &std::collections::BTreeMap<u32, u32>,
) -> Result<VmCompactFrameSnapshot, String> {
    use crate::conc::parked::{CompactCold, CompactFrameBuf};
    use crate::value::RefTarget;
    fn rw_rt(
        rt: &mut RefTarget,
        hm: &std::collections::BTreeMap<u64, u64>,
        tm: &std::collections::BTreeMap<u64, u64>,
        sm: &std::collections::BTreeMap<u64, u64>,
    ) {
        match rt {
            RefTarget::Heap { alloc_id, .. } => *alloc_id = *hm.get(alloc_id).unwrap_or(alloc_id),
            RefTarget::Temp { id, .. } => *id = *tm.get(id).unwrap_or(id),
            RefTarget::Shared { handle, .. } => *handle = *sm.get(handle).unwrap_or(handle),
            RefTarget::TableRow { owner, .. } | RefTarget::ColumnSlice { owner, .. } => {
                rw_rt(owner, hm, tm, sm);
            }
            RefTarget::StaticBytes { .. } | RefTarget::Local { .. } => {}
        }
    }
    fn rw_val(
        v: &mut Value,
        hm: &std::collections::BTreeMap<u64, u64>,
        tm: &std::collections::BTreeMap<u64, u64>,
        sm: &std::collections::BTreeMap<u64, u64>,
        tbl: &std::collections::BTreeMap<u32, u32>,
    ) {
        match v {
            Value::Struct { fields, .. }
            | Value::Enum { payload: fields, .. }
            | Value::Tuple(fields)
            | Value::Array(fields) => {
                for f in fields {
                    rw_val(f, hm, tm, sm, tbl);
                }
            }
            Value::Table(t) => {
                if let Some(&nt) = tbl.get(&t.table_id) {
                    t.table_id = nt;
                }
                for c in &mut t.columns {
                    if let ColumnData::Generic(vs) = c {
                        for x in vs {
                            rw_val(x, hm, tm, sm, tbl);
                        }
                    }
                }
            }
            Value::Columns(c) => {
                for col in &mut c.columns {
                    if let ColumnData::Generic(vs) = col {
                        for x in vs {
                            rw_val(x, hm, tm, sm, tbl);
                        }
                    }
                }
            }
            Value::ColumnsView { owner, .. } => rw_rt(owner, hm, tm, sm),
            Value::Handle(_) => {}
            Value::Ref(rt) | Value::Slice { target: rt, .. } => rw_rt(rt, hm, tm, sm),
            _ => {}
        }
    }
    let buf = CompactFrameBuf {
        frame_count: cf.frame_count,
        bytes: cf.bytes.clone().into_boxed_slice(),
        cold: cf.cold.as_ref().map(|c| {
            Box::new(CompactCold {
                values: c.values.clone().into_boxed_slice(),
                places: c.places.clone().into_boxed_slice(),
            })
        }),
    };
    let mut frames = buf.try_decode()?;
    for fr in &mut frames {
        for val in fr.locals.iter_mut().flatten() {
            rw_val(val, heap_map, temp_map, shared_map, table_map);
        }
    }
    let local_counts: Vec<usize> = frames.iter().map(|f| f.locals.len()).collect();
    let re = CompactFrameBuf::encode(&frames, &local_counts);
    Ok(VmCompactFrameSnapshot {
        frame_count: re.frame_count,
        bytes: re.bytes.to_vec(),
        cold: re.cold.map(|c| VmCompactColdSnapshot {
            values: c.values.to_vec(),
            places: c.places.to_vec(),
        }),
    })
}

/// Outcome of a step-bounded VM execution that can pause cleanly for snapshotting.
#[derive(Clone, Debug)]
pub enum VmCallStatus {
    Completed(Value),
    Paused {
        resume_active: bool,
        quantum_end: u64,
    },
}

/// Portable activation frame snapshot (zero host pointers).
#[derive(Clone, Debug)]
pub struct VmFrameSnapshot {
    pub func_id: slime_mir::FuncId,
    pub invocation: u64,
    pub call_span: slime_mir::Span,
    pub locals: Vec<Option<Value>>,
    pub block: slime_mir::BlockId,
    pub stmt_idx: usize,
    pub dst: Option<slime_mir::Place>,
    pub ret_block: slime_mir::BlockId,
    pub is_boundary: bool,
}

#[derive(Clone, Debug)]
pub struct VmCompactColdSnapshot {
    pub values: Vec<Value>,
    pub places: Vec<slime_mir::Place>,
}

/// Portable compact parked-task frame buffer matching S04's `CompactFrameBuf`.
#[derive(Clone, Debug)]
pub struct VmCompactFrameSnapshot {
    pub frame_count: u16,
    pub bytes: Vec<u8>,
    pub cold: Option<VmCompactColdSnapshot>,
}

#[derive(Clone, Debug)]
pub enum VmCompactRefSnapshot {
    Local { frame: u16, local: u16 },
    Heap(u64),
    Temp(u64),
    Full(crate::value::RefTarget),
}

#[derive(Clone, Debug)]
pub struct VmLockGuardSnapshot {
    pub lock_id: u64,
    pub heap_id: u64,
    pub frame_depth: usize,
    pub caller_dst_local: Option<slime_mir::LocalId>,
    pub caller_dst_spill: Option<slime_mir::Place>,
    pub caller_next: slime_mir::BlockId,
    pub span: slime_mir::Span,
}

#[derive(Clone, Debug)]
pub struct VmNetWaitArgsSnapshot {
    pub listener: u64,
    pub streams: Vec<u64>,
    pub chan: u64,
    pub chan_open: bool,
    pub out_stream: VmCompactRefSnapshot,
    pub out_ready: VmCompactRefSnapshot,
    pub out_msg: VmCompactRefSnapshot,
}

#[derive(Clone, Debug)]
pub struct VmSocketArgsSnapshot {
    pub cap: String,
    pub method: String,
    pub call_method: String,
    pub call_args: Vec<Value>,
    pub slice_target: Option<(VmCompactRefSnapshot, usize, usize)>,
}

#[derive(Clone, Debug)]
pub struct VmSlotArgsSnapshot {
    pub task_fn: slime_mir::FuncId,
    pub on_cancel: Option<slime_mir::FuncId>,
    pub discard: Option<slime_mir::FuncId>,
    pub context: u64,
}

#[derive(Clone, Debug)]
pub enum VmWaitPayloadSnapshot {
    ChanRecv { out_ref: VmCompactRefSnapshot },
    ChanSend { rej_ref: VmCompactRefSnapshot },
    LockAcquire,
    LockWith { callback: slime_mir::FuncId, extra: u64 },
    Socket(VmSocketArgsSnapshot),
    NetWait(VmNetWaitArgsSnapshot),
    Slot(VmSlotArgsSnapshot),
    Join,
    Select(Vec<u64>),
}

#[derive(Clone, Debug)]
pub struct VmWaitStateSnapshot {
    pub kind: crate::conc::parked::ParkedWaitKind,
    pub target: u64,
    pub deadline_ns: u64,
    pub dst: Option<slime_mir::LocalId>,
    pub dst_spill: Option<slime_mir::Place>,
    pub next: slime_mir::BlockId,
    pub span: slime_mir::Span,
    pub payload: VmWaitPayloadSnapshot,
}

#[derive(Clone, Debug)]
pub enum VmWaitOutcomeSnapshot {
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
    SocketDone(Result<Value, TrapCode>),
    NetWaitDone(u32),
    TimerFired,
    ChanSelectReady(i32),
}

#[derive(Clone, Debug)]
pub struct VmPendingStartSnapshot {
    pub func_id: slime_mir::FuncId,
    pub context: u64,
    pub on_cancel: Option<slime_mir::FuncId>,
    pub discard: Option<slime_mir::FuncId>,
}

#[derive(Clone, Debug)]
pub struct VmTaskSnapshot {
    pub parent: Option<u32>,
    pub scope_id: Option<u64>,
    pub base_depth: usize,
    pub top_depth: usize,
    pub started: bool,
    pub terminal: bool,
    pub cancelled: bool,
    pub is_slot_priority: bool,
    pub wait_kind: crate::conc::parked::ParkedWaitKind,
    pub saved_frames: Option<VmCompactFrameSnapshot>,
    pub wait: Option<VmWaitStateSnapshot>,
    pub committed: Option<VmWaitOutcomeSnapshot>,
    pub pending_start: Option<VmPendingStartSnapshot>,
    pub lock_guards: Option<Vec<VmLockGuardSnapshot>>,
    pub pending_trap: Option<i32>,
    pub polled_at_gen: u64,
}

#[derive(Clone, Debug)]
pub struct VmSchedScopeSnapshot {
    pub owner_task: u32,
    pub limit: Option<usize>,
    pub running_limit: Option<usize>,
    pub deadline_ns: Option<u64>,
    pub timed_out: bool,
    pub live: usize,
    pub admitted: u64,
    pub completed: usize,
    pub cancelled_count: usize,
    pub cancelled: bool,
    pub traps: std::collections::BTreeMap<u32, i32>,
    pub child_tasks: Vec<u32>,
    pub pending_admission: Vec<u32>,
    pub join_waiters: Vec<u32>,
    pub cleanups: Vec<(u32, slime_mir::FuncId, u64)>,
    pub cleanups_run: bool,
}

#[derive(Clone, Debug)]
pub struct VmSchedulerSnapshot {
    pub root_task: u32,
    pub active_task: u32,
    pub tasks: std::collections::BTreeMap<u32, VmTaskSnapshot>,
    pub scopes: std::collections::BTreeMap<u64, VmSchedScopeSnapshot>,
    pub ready: Vec<u32>,
    pub priority_ready: Vec<u32>,
    pub timers: Vec<(u64, u32, crate::conc::parked::ParkedWaitKind)>,
    pub net_waiters: Vec<u32>,
    pub chan_net_waiters: std::collections::BTreeMap<u64, Vec<u32>>,
    pub net_progress_gen: u64,
    pub quantum_yielded: Vec<u32>,
    pub virtual_now_ns: u64,
    pub yield_quantum: u64,
    pub next_inline_scope: u64,
}

#[derive(Clone, Debug)]
pub struct VmChanSnapshot {
    pub cap: usize,
    pub closed: bool,
    pub buf: Vec<Value>,
    pub recv_waiters: Vec<u32>,
    pub send_waiters: Vec<(u32, Value)>,
}

#[derive(Clone, Debug)]
pub struct VmLockSnapshot {
    pub locked: bool,
    pub owner: Option<u32>,
    pub value: Value,
    pub waiters: Vec<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct VmTaskScopeSnapshot {
    pub limit: Option<usize>,
    pub running_limit: Option<usize>,
    pub deadline_ns: Option<u64>,
    pub failed: i32,
}

/// Complete pointer-free snapshot of a live `Vm` paused between statements.
#[derive(Clone, Debug)]
pub struct VmExecSnapshot {
    pub globals: Vec<Value>,
    pub tick: u64,
    pub steps: u64,
    pub alloc_count: u64,
    pub alloc_bytes: u64,
    /// Nonempty owned buffer copies performed in this execution context.
    pub buffer_copies: u64,
    pub free_count: u64,
    pub drop_count: u64,
    pub max_memory_bytes: u64,
    pub reserved_bytes: u64,
    pub frames: Vec<VmFrameSnapshot>,
    pub temp_cells: std::collections::BTreeMap<u64, Value>,
    pub next_temp_id: u64,
    pub heap_cells: std::collections::BTreeMap<u64, Value>,
    pub next_heap_id: u64,
    pub next_arena_id: u32,
    pub shared_cells: std::collections::BTreeMap<u64, (u64, u64, Option<Value>)>,
    pub next_shared_id: u64,
    pub borrowed_fat_refs: std::collections::BTreeMap<u64, crate::value::RefTarget>,
    pub next_fat_ref_id: u64,
    pub fat_cell_vtables: std::collections::BTreeMap<u64, slime_mir::VtableId>,
    pub atomic_u64s: std::collections::BTreeMap<u64, u64>,
    pub atomic_bools: std::collections::BTreeMap<u64, bool>,
    pub chans: std::collections::BTreeMap<u64, VmChanSnapshot>,
    pub handles: slime_mir::handles::Handles<Value>,
    pub locks: std::collections::BTreeMap<u64, VmLockSnapshot>,
    pub task_id: u32,
    pub last_task_id: u32,
    pub task_scopes: std::collections::BTreeMap<u64, VmTaskScopeSnapshot>,
    pub scheduler: Option<VmSchedulerSnapshot>,
    pub virtual_now_ns: u64,
    pub next_sync_id: u64,
    pub stdout: String,
    pub resume_active: bool,
    pub quantum_end: u64,
}

fn snap_compact_ref(r: &crate::conc::parked::CompactRef) -> VmCompactRefSnapshot {
    match r {
        crate::conc::parked::CompactRef::Local { frame, local } => {
            VmCompactRefSnapshot::Local { frame: *frame, local: *local }
        }
        crate::conc::parked::CompactRef::Heap(id) => VmCompactRefSnapshot::Heap(*id),
        crate::conc::parked::CompactRef::Temp(id) => VmCompactRefSnapshot::Temp(*id),
        crate::conc::parked::CompactRef::Full(rt) => VmCompactRefSnapshot::Full((**rt).clone()),
    }
}

fn restore_compact_ref(r: VmCompactRefSnapshot) -> crate::conc::parked::CompactRef {
    match r {
        VmCompactRefSnapshot::Local { frame, local } => {
            crate::conc::parked::CompactRef::Local { frame, local }
        }
        VmCompactRefSnapshot::Heap(id) => crate::conc::parked::CompactRef::Heap(id),
        VmCompactRefSnapshot::Temp(id) => crate::conc::parked::CompactRef::Temp(id),
        VmCompactRefSnapshot::Full(rt) => crate::conc::parked::CompactRef::Full(Box::new(rt)),
    }
}

fn snap_wait_state(w: &crate::conc::parked::WaitState) -> VmWaitStateSnapshot {
    use crate::conc::parked::WaitPayload;
    let payload = match &w.payload {
        WaitPayload::ChanRecv { out_ref } => VmWaitPayloadSnapshot::ChanRecv {
            out_ref: snap_compact_ref(out_ref),
        },
        WaitPayload::ChanSend { rej_ref } => VmWaitPayloadSnapshot::ChanSend {
            rej_ref: snap_compact_ref(rej_ref),
        },
        WaitPayload::LockAcquire => VmWaitPayloadSnapshot::LockAcquire,
        WaitPayload::LockWith { callback, extra } => VmWaitPayloadSnapshot::LockWith {
            callback: *callback,
            extra: *extra,
        },
        WaitPayload::Socket(s) => VmWaitPayloadSnapshot::Socket(VmSocketArgsSnapshot {
            cap: s.cap.to_string(),
            method: s.method.to_string(),
            call_method: s.call_method.to_string(),
            call_args: s.call_args.to_vec(),
            slice_target: s
                .slice_target
                .as_ref()
                .map(|(r, st, ln)| (snap_compact_ref(r), *st, *ln)),
        }),
        WaitPayload::NetWait(n) => VmWaitPayloadSnapshot::NetWait(VmNetWaitArgsSnapshot {
            listener: n.listener,
            streams: n.streams.to_vec(),
            chan: n.chan,
            chan_open: n.chan_open,
            out_stream: snap_compact_ref(&n.out_stream),
            out_ready: snap_compact_ref(&n.out_ready),
            out_msg: snap_compact_ref(&n.out_msg),
        }),
        WaitPayload::Slot(s) => VmWaitPayloadSnapshot::Slot(VmSlotArgsSnapshot {
            task_fn: s.task_fn,
            on_cancel: s.on_cancel,
            discard: s.discard,
            context: s.context,
        }),
        WaitPayload::Join => VmWaitPayloadSnapshot::Join,
        WaitPayload::Select(chans) => VmWaitPayloadSnapshot::Select(chans.clone()),
    };
    VmWaitStateSnapshot {
        kind: w.kind,
        target: w.target,
        deadline_ns: w.deadline_ns,
        dst: w.dst,
        dst_spill: w.dst_spill.as_deref().cloned(),
        next: w.next,
        span: w.span,
        payload,
    }
}

fn restore_wait_state(w: VmWaitStateSnapshot) -> crate::conc::parked::WaitState {
    use crate::conc::parked::{NetWaitArgs, SlotArgs, SocketArgs, WaitPayload, WaitState};
    let payload = match w.payload {
        VmWaitPayloadSnapshot::ChanRecv { out_ref } => WaitPayload::ChanRecv {
            out_ref: restore_compact_ref(out_ref),
        },
        VmWaitPayloadSnapshot::ChanSend { rej_ref } => WaitPayload::ChanSend {
            rej_ref: restore_compact_ref(rej_ref),
        },
        VmWaitPayloadSnapshot::LockAcquire => WaitPayload::LockAcquire,
        VmWaitPayloadSnapshot::LockWith { callback, extra } => {
            WaitPayload::LockWith { callback, extra }
        }
        VmWaitPayloadSnapshot::Socket(s) => WaitPayload::Socket(Box::new(SocketArgs {
            cap: s.cap.into_boxed_str(),
            method: s.method.into_boxed_str(),
            call_method: s.call_method.into_boxed_str(),
            call_args: s.call_args.into_boxed_slice(),
            slice_target: s
                .slice_target
                .map(|(r, st, ln)| (restore_compact_ref(r), st, ln)),
        })),
        VmWaitPayloadSnapshot::NetWait(n) => WaitPayload::NetWait(Box::new(NetWaitArgs {
            listener: n.listener,
            streams: n.streams.into_boxed_slice(),
            chan: n.chan,
            chan_open: n.chan_open,
            out_stream: restore_compact_ref(n.out_stream),
            out_ready: restore_compact_ref(n.out_ready),
            out_msg: restore_compact_ref(n.out_msg),
        })),
        VmWaitPayloadSnapshot::Slot(s) => WaitPayload::Slot(Box::new(SlotArgs {
            task_fn: s.task_fn,
            on_cancel: s.on_cancel,
            discard: s.discard,
            context: s.context,
        })),
        VmWaitPayloadSnapshot::Join => WaitPayload::Join,
        VmWaitPayloadSnapshot::Select(chans) => WaitPayload::Select(chans),
    };
    WaitState {
        kind: w.kind,
        target: w.target,
        deadline_ns: w.deadline_ns,
        dst: w.dst,
        dst_spill: w.dst_spill.map(Box::new),
        next: w.next,
        span: w.span,
        payload,
    }
}

fn snap_wait_outcome(o: &crate::conc::parked::WaitOutcome) -> VmWaitOutcomeSnapshot {
    use crate::conc::parked::WaitOutcome;
    match o {
        WaitOutcome::RecvItem(v) => VmWaitOutcomeSnapshot::RecvItem(v.clone()),
        WaitOutcome::RecvClosed => VmWaitOutcomeSnapshot::RecvClosed,
        WaitOutcome::RecvTimedOut => VmWaitOutcomeSnapshot::RecvTimedOut,
        WaitOutcome::RecvCancelled => VmWaitOutcomeSnapshot::RecvCancelled,
        WaitOutcome::SendOk => VmWaitOutcomeSnapshot::SendOk,
        WaitOutcome::SendClosed(v) => VmWaitOutcomeSnapshot::SendClosed(v.clone()),
        WaitOutcome::SendTimedOut(v) => VmWaitOutcomeSnapshot::SendTimedOut(v.clone()),
        WaitOutcome::SendCancelled(v) => VmWaitOutcomeSnapshot::SendCancelled(v.clone()),
        WaitOutcome::LockGranted => VmWaitOutcomeSnapshot::LockGranted,
        WaitOutcome::ScopeJoined(rc) => VmWaitOutcomeSnapshot::ScopeJoined(*rc),
        WaitOutcome::SlotAdmitted(h) => VmWaitOutcomeSnapshot::SlotAdmitted(*h),
        WaitOutcome::SocketDone(res) => VmWaitOutcomeSnapshot::SocketDone(res.clone()),
        WaitOutcome::NetWaitDone(c) => VmWaitOutcomeSnapshot::NetWaitDone(*c),
        WaitOutcome::TimerFired => VmWaitOutcomeSnapshot::TimerFired,
        WaitOutcome::ChanSelectReady(idx) => VmWaitOutcomeSnapshot::ChanSelectReady(*idx),
    }
}

fn restore_wait_outcome(o: VmWaitOutcomeSnapshot) -> crate::conc::parked::WaitOutcome {
    use crate::conc::parked::WaitOutcome;
    match o {
        VmWaitOutcomeSnapshot::RecvItem(v) => WaitOutcome::RecvItem(v),
        VmWaitOutcomeSnapshot::RecvClosed => WaitOutcome::RecvClosed,
        VmWaitOutcomeSnapshot::RecvTimedOut => WaitOutcome::RecvTimedOut,
        VmWaitOutcomeSnapshot::RecvCancelled => WaitOutcome::RecvCancelled,
        VmWaitOutcomeSnapshot::SendOk => WaitOutcome::SendOk,
        VmWaitOutcomeSnapshot::SendClosed(v) => WaitOutcome::SendClosed(v),
        VmWaitOutcomeSnapshot::SendTimedOut(v) => WaitOutcome::SendTimedOut(v),
        VmWaitOutcomeSnapshot::SendCancelled(v) => WaitOutcome::SendCancelled(v),
        VmWaitOutcomeSnapshot::LockGranted => WaitOutcome::LockGranted,
        VmWaitOutcomeSnapshot::ScopeJoined(rc) => WaitOutcome::ScopeJoined(rc),
        VmWaitOutcomeSnapshot::SlotAdmitted(h) => WaitOutcome::SlotAdmitted(h),
        VmWaitOutcomeSnapshot::SocketDone(res) => WaitOutcome::SocketDone(res),
        VmWaitOutcomeSnapshot::NetWaitDone(c) => WaitOutcome::NetWaitDone(c),
        VmWaitOutcomeSnapshot::TimerFired => WaitOutcome::TimerFired,
        VmWaitOutcomeSnapshot::ChanSelectReady(idx) => WaitOutcome::ChanSelectReady(idx),
    }
}

impl<'m> crate::vm::Vm<'m> {
    /// Captures a complete pointer-free snapshot of this VM paused between statements.
    pub fn capture_exec_snapshot(
        &self,
        resume_active: bool,
        quantum_end: u64,
    ) -> Result<VmExecSnapshot, String> {
        use std::sync::atomic::Ordering;
        if self.is_boundary_tainted() {
            return Err("cannot capture portable snapshot of boundary-tainted VM".to_owned());
        }
        let frames = self
            .frames
            .iter()
            .map(|f| VmFrameSnapshot {
                func_id: f.func_id,
                invocation: f.invocation,
                call_span: f.call_span,
                locals: f.locals.clone(),
                block: f.block,
                stmt_idx: f.stmt_idx,
                dst: f.dst.clone(),
                ret_block: f.ret_block,
                is_boundary: f.is_boundary,
            })
            .collect();
        let scheduler = self.scheduler.as_deref().map(|s| VmSchedulerSnapshot {
            root_task: s.root_task,
            active_task: s.active_task,
            tasks: s
                .tasks
                .iter()
                .map(|(&tid, t)| {
                    (
                        tid,
                        VmTaskSnapshot {
                            parent: t.parent,
                            scope_id: t.scope_id,
                            base_depth: t.base_depth,
                            top_depth: t.top_depth,
                            started: t.started,
                            terminal: t.terminal,
                            cancelled: t.cancelled,
                            is_slot_priority: t.is_slot_priority,
                            wait_kind: t.wait_kind,
                            saved_frames: t.saved_frames.as_ref().map(|cf| VmCompactFrameSnapshot {
                                frame_count: cf.frame_count,
                                bytes: cf.bytes.to_vec(),
                                cold: cf.cold.as_deref().map(|c| VmCompactColdSnapshot {
                                    values: c.values.to_vec(),
                                    places: c.places.to_vec(),
                                }),
                            }),
                            wait: t.wait.as_deref().map(snap_wait_state),
                            committed: t.committed.as_deref().map(snap_wait_outcome),
                            pending_start: t.pending_start.as_deref().map(|p| {
                                VmPendingStartSnapshot {
                                    func_id: p.func_id,
                                    context: p.context,
                                    on_cancel: p.on_cancel,
                                    discard: p.discard,
                                }
                            }),
                            lock_guards: t.lock_guards.as_deref().map(|gs| {
                                gs.iter()
                                    .map(|g| VmLockGuardSnapshot {
                                        lock_id: g.lock_id,
                                        heap_id: g.heap_id,
                                        frame_depth: g.frame_depth,
                                        caller_dst_local: g.caller_dst_local,
                                        caller_dst_spill: g.caller_dst_spill.as_deref().cloned(),
                                        caller_next: g.caller_next,
                                        span: g.span,
                                    })
                                    .collect()
                            }),
                            pending_trap: t.pending_trap,
                            polled_at_gen: t.polled_at_gen,
                        },
                    )
                })
                .collect(),
            scopes: s
                .scopes
                .iter()
                .map(|(&sid, sc)| {
                    (
                        sid,
                        VmSchedScopeSnapshot {
                            owner_task: sc.owner_task,
                            limit: sc.limit,
                            running_limit: sc.running_limit,
                            deadline_ns: sc.deadline_ns,
                            timed_out: sc.timed_out,
                            live: sc.live,
                            admitted: sc.admitted,
                            completed: sc.completed,
                            cancelled_count: sc.cancelled_count,
                            cancelled: sc.cancelled,
                            traps: sc.traps.clone(),
                            child_tasks: sc.child_tasks.clone(),
                            pending_admission: sc.pending_admission.iter().copied().collect(),
                            join_waiters: sc.join_waiters.clone(),
                            cleanups: sc.cleanups.clone(),
                            cleanups_run: sc.cleanups_run,
                        },
                    )
                })
                .collect(),
            ready: s.ready.iter().copied().collect(),
            priority_ready: s.priority_ready.iter().copied().collect(),
            timers: s.timers.iter().map(|(&(dl, tid), &k)| (dl, tid, k)).collect(),
            net_waiters: s.net_waiters.clone(),
            chan_net_waiters: s.chan_net_waiters.clone(),
            net_progress_gen: s.net_progress_gen,
            quantum_yielded: s.quantum_yielded.clone(),
            virtual_now_ns: s.virtual_now_ns,
            yield_quantum: s.yield_quantum,
            next_inline_scope: s.next_inline_scope,
        });
        Ok(VmExecSnapshot {
            globals: self.globals.clone(),
            tick: self.tick,
            steps: self.steps,
            alloc_count: self.alloc_count,
            alloc_bytes: self.alloc_bytes,
            buffer_copies: self.buffer_copies,
            free_count: self.free_count,
            drop_count: self.drop_count,
            max_memory_bytes: self.max_memory_bytes,
            reserved_bytes: self.reserved_bytes,
            frames,
            temp_cells: self.temp_cells.iter().map(|(&k, v)| (k, v.clone())).collect(),
            next_temp_id: self.next_temp_id,
            heap_cells: self.heap_cells.iter().map(|(&k, v)| (k, v.clone())).collect(),
            next_heap_id: self.next_heap_id,
            next_arena_id: self.next_arena_id,
            shared_cells: self
                .shared_cells
                .iter()
                .map(|(&k, (a, b, v))| (k, (a.load(Ordering::Relaxed), b.load(Ordering::Relaxed), v.clone())))
                .collect(),
            next_shared_id: self.next_shared_id,
            borrowed_fat_refs: self
                .borrowed_fat_refs
                .iter()
                .map(|(&k, v)| (k, v.clone()))
                .collect(),
            next_fat_ref_id: self.next_fat_ref_id,
            fat_cell_vtables: self.fat_cell_vtables.iter().map(|(&k, &v)| (k, v)).collect(),
            atomic_u64s: self
                .atomic_u64s
                .iter()
                .map(|(&k, v)| (k, v.load(Ordering::Relaxed)))
                .collect(),
            atomic_bools: self
                .atomic_bools
                .iter()
                .map(|(&k, v)| (k, v.load(Ordering::Relaxed)))
                .collect(),
            chans: self
                .chans
                .iter()
                .map(|(&k, c)| {
                    (
                        k,
                        VmChanSnapshot {
                            cap: c.cap,
                            closed: c.closed,
                            buf: c.buf.iter().cloned().collect(),
                            recv_waiters: c.recv_waiters.iter().copied().collect(),
                            send_waiters: c.send_waiters.iter().cloned().collect(),
                        },
                    )
                })
                .collect(),
            handles: self.handles.clone(),
            locks: self
                .locks
                .iter()
                .map(|(&k, l)| {
                    (
                        k,
                        VmLockSnapshot {
                            locked: l.locked,
                            owner: l.owner,
                            value: l.value.clone(),
                            waiters: l.waiters.iter().copied().collect(),
                        },
                    )
                })
                .collect(),
            task_id: self.task_id,
            last_task_id: self.last_task_id,
            task_scopes: self
                .task_scopes
                .iter()
                .map(|(&k, sc)| {
                    (
                        k,
                        VmTaskScopeSnapshot {
                            limit: sc.limit,
                            running_limit: sc.running_limit,
                            deadline_ns: sc.deadline_ns,
                            failed: sc.failed,
                        },
                    )
                })
                .collect(),
            scheduler,
            virtual_now_ns: self.virtual_now_ns,
            next_sync_id: self.next_sync_id,
            stdout: self.stdout.clone(),
            resume_active,
            quantum_end,
        })
    }

    /// Reconstructs a live `Vm` from a validated [`VmExecSnapshot`] bound to `module`.
    pub fn restore_exec_snapshot(
        module: &'m slime_mir::Module,
        snap: VmExecSnapshot,
    ) -> Result<Self, String> {
        use crate::conc::parked::{CompactCold, CompactFrameBuf, LockWithGuard, ParkedWaitKind};
        use crate::conc::scheduler::{PendingStart, VmSchedScope, VmScheduler, VmTask};
        use crate::vm::{Frame, Vm, VmChan, VmLock, VmTaskScope};
        use std::sync::atomic::{AtomicBool, AtomicU64};
        use std::sync::Arc;

        if snap.globals.len() != module.globals.len() {
            return Err(format!(
                "global count mismatch: snapshot has {}, module has {}",
                snap.globals.len(),
                module.globals.len()
            ));
        }
        for (fi, fr) in snap.frames.iter().enumerate() {
            let caller_func = (!fr.is_boundary)
                .then(|| fi.checked_sub(1).and_then(|pi| snap.frames.get(pi).map(|p| p.func_id)))
                .flatten();
            validate_frame_against_module(
                module,
                fr.func_id,
                (fr.block, fr.stmt_idx, fr.ret_block),
                caller_func,
                fr.locals.len(),
                "frame",
            )?;
        }
        let mut validated_saved: std::collections::BTreeMap<u32, CompactFrameBuf> =
            std::collections::BTreeMap::new();
        if let Some(ref s) = snap.scheduler {
            if !s.tasks.contains_key(&s.root_task) || !s.tasks.contains_key(&s.active_task) {
                return Err("scheduler missing root_task or active_task".to_owned());
            }
            for (&tid, t) in &s.tasks {
                if t.base_depth > t.top_depth {
                    return Err(format!(
                        "task {tid} base_depth {} > top_depth {}",
                        t.base_depth, t.top_depth
                    ));
                }
                if let Some(ref p) = t.pending_start {
                    if p.func_id.index() >= module.functions.len() {
                        return Err(format!(
                            "task {tid} pending_start.func_id {:?} out of range",
                            p.func_id
                        ));
                    }
                    if let Some(oc) = p.on_cancel {
                        if oc.index() >= module.functions.len() {
                            return Err(format!(
                                "task {tid} pending_start.on_cancel {oc:?} out of range"
                            ));
                        }
                    }
                    if let Some(dc) = p.discard {
                        if dc.index() >= module.functions.len() {
                            return Err(format!(
                                "task {tid} pending_start.discard {dc:?} out of range"
                            ));
                        }
                    }
                }
                if let Some(ref cf) = t.saved_frames {
                    let buf = CompactFrameBuf {
                        frame_count: cf.frame_count,
                        bytes: cf.bytes.clone().into_boxed_slice(),
                        cold: cf.cold.as_ref().map(|c| {
                            Box::new(CompactCold {
                                values: c.values.clone().into_boxed_slice(),
                                places: c.places.clone().into_boxed_slice(),
                            })
                        }),
                    };
                    let decoded = buf
                        .try_decode()
                        .map_err(|e| format!("task {tid} invalid saved_frames: {e}"))?;
                    for (fi, fr) in decoded.iter().enumerate() {
                        let caller_func = (!fr.is_boundary)
                            .then(|| fi.checked_sub(1).and_then(|pi| decoded.get(pi).map(|p| p.func_id)))
                            .flatten();
                        validate_frame_against_module(
                            module,
                            fr.func_id,
                            (fr.block, fr.stmt_idx, fr.ret_block),
                            caller_func,
                            fr.locals.len(),
                            &format!("task {tid} saved_frame[{fi}]"),
                        )?;
                    }
                    validated_saved.insert(tid, buf);
                }
            }
            for (&sid, sc) in &s.scopes {
                for &(_, fid, _) in &sc.cleanups {
                    if fid.index() >= module.functions.len() {
                        return Err(format!(
                            "scope {sid} cleanup func_id {fid:?} out of range"
                        ));
                    }
                }
            }
        }

        let mut vm = Vm::new(module);
        vm.globals = snap.globals;
        vm.tick = snap.tick;
        vm.steps = snap.steps;
        vm.alloc_count = snap.alloc_count;
        vm.alloc_bytes = snap.alloc_bytes;
        vm.buffer_copies = snap.buffer_copies;
        vm.free_count = snap.free_count;
        vm.drop_count = snap.drop_count;
        vm.max_memory_bytes = snap.max_memory_bytes;
        vm.reserved_bytes = snap.reserved_bytes;
        vm.memory_budget.restore(snap.max_memory_bytes, snap.reserved_bytes);
        vm.frames = snap
            .frames
            .into_iter()
            .map(|f| Frame {
                func_id: f.func_id,
                invocation: f.invocation,
                call_span: f.call_span,
                locals: f.locals,
                block: f.block,
                stmt_idx: f.stmt_idx,
                dst: f.dst,
                ret_block: f.ret_block,
                is_boundary: f.is_boundary,
            })
            .collect();
        vm.temp_cells = snap.temp_cells.into_iter().collect();
        vm.next_temp_id = snap.next_temp_id;
        vm.heap_cells = snap.heap_cells.into_iter().collect();
        vm.next_heap_id = snap.next_heap_id;
        vm.next_arena_id = snap.next_arena_id;
        vm.shared_cells = snap
            .shared_cells
            .into_iter()
            .map(|(k, (a, b, v))| (k, (Arc::new(AtomicU64::new(a)), Arc::new(AtomicU64::new(b)), v)))
            .collect();
        vm.next_shared_id = snap.next_shared_id;
        vm.borrowed_fat_refs = snap.borrowed_fat_refs.into_iter().collect();
        vm.next_fat_ref_id = snap.next_fat_ref_id;
        vm.fat_cell_vtables = snap.fat_cell_vtables.into_iter().collect();
        vm.atomic_u64s = snap
            .atomic_u64s
            .into_iter()
            .map(|(k, v)| (k, Arc::new(AtomicU64::new(v))))
            .collect();
        vm.atomic_bools = snap
            .atomic_bools
            .into_iter()
            .map(|(k, v)| (k, Arc::new(AtomicBool::new(v))))
            .collect();
        vm.chans = snap
            .chans
            .into_iter()
            .map(|(k, c)| {
                (
                    k,
                    VmChan {
                        cap: c.cap,
                        closed: c.closed,
                        buf: c.buf.into(),
                        recv_waiters: c.recv_waiters.into(),
                        send_waiters: c.send_waiters.into(),
                    },
                )
            })
            .collect();
        vm.locks = snap
            .locks
            .into_iter()
            .map(|(k, l)| {
                (
                    k,
                    VmLock {
                        locked: l.locked,
                        owner: l.owner,
                        value: l.value,
                        waiters: l.waiters.into(),
                    },
                )
            })
            .collect();
        vm.task_id = snap.task_id;
        vm.last_task_id = snap.last_task_id;
        vm.task_scopes = snap
            .task_scopes
            .into_iter()
            .map(|(k, sc)| {
                (
                    k,
                    VmTaskScope {
                        limit: sc.limit,
                        running_limit: sc.running_limit,
                        deadline_ns: sc.deadline_ns,
                        failed: sc.failed,
                    },
                )
            })
            .collect();
        vm.scheduler = snap.scheduler.map(|s| {
            let mut sched = VmScheduler::new(s.root_task, 0, s.virtual_now_ns);
            sched.active_task = s.active_task;
            sched.tasks = s
                .tasks
                .into_iter()
                .map(|(tid, t)| {
                    (
                        tid,
                        VmTask {
                            parent: t.parent,
                            scope_id: t.scope_id,
                            base_depth: t.base_depth,
                            top_depth: t.top_depth,
                            started: t.started,
                            terminal: t.terminal,
                            cancelled: t.cancelled,
                            is_slot_priority: t.is_slot_priority,
                            wait_kind: t.wait_kind,
                            saved_frames: validated_saved.remove(&tid),
                            wait: t.wait.map(|w| Box::new(restore_wait_state(w))),
                            committed: t.committed.map(|o| Box::new(restore_wait_outcome(o))),
                            pending_start: t.pending_start.map(|p| {
                                Box::new(PendingStart {
                                    func_id: p.func_id,
                                    context: p.context,
                                    on_cancel: p.on_cancel,
                                    discard: p.discard,
                                })
                            }),
                            lock_guards: t.lock_guards.map(|gs| {
                                gs.into_iter()
                                    .map(|g| LockWithGuard {
                                        lock_id: g.lock_id,
                                        heap_id: g.heap_id,
                                        frame_depth: g.frame_depth,
                                        caller_dst_local: g.caller_dst_local,
                                        caller_dst_spill: g.caller_dst_spill.map(Box::new),
                                        caller_next: g.caller_next,
                                        span: g.span,
                                    })
                                    .collect::<Vec<_>>()
                                    .into_boxed_slice()
                            }),
                            pending_trap: t.pending_trap,
                            polled_at_gen: t.polled_at_gen,
                        },
                    )
                })
                .collect();
            sched.scopes = s
                .scopes
                .into_iter()
                .map(|(sid, sc)| {
                    (
                        sid,
                        VmSchedScope {
                            owner_task: sc.owner_task,
                            limit: sc.limit,
                            running_limit: sc.running_limit,
                            deadline_ns: sc.deadline_ns,
                            timed_out: sc.timed_out,
                            live: sc.live,
                            admitted: sc.admitted,
                            completed: sc.completed,
                            cancelled_count: sc.cancelled_count,
                            cancelled: sc.cancelled,
                            traps: sc.traps,
                            child_tasks: sc.child_tasks,
                            pending_admission: sc.pending_admission.into(),
                            join_waiters: sc.join_waiters,
                            cleanups: sc.cleanups,
                            cleanups_run: sc.cleanups_run,
                        },
                    )
                })
                .collect();
            sched.ready = s.ready.into();
            sched.priority_ready = s.priority_ready.into();
            sched.timers = s.timers.into_iter().map(|(dl, tid, k)| ((dl, tid), k)).collect();
            sched.net_waiters = s.net_waiters;
            sched.chan_net_waiters = s.chan_net_waiters;
            sched.net_progress_gen = s.net_progress_gen;
            sched.quantum_yielded = s.quantum_yielded;
            sched.yield_quantum = s.yield_quantum;
            sched.next_inline_scope = s.next_inline_scope;
            let _ = ParkedWaitKind::COUNT;
            Box::new(sched)
        });
        vm.virtual_now_ns = snap.virtual_now_ns;
        if !snap.handles.slots.is_empty() {
            let mut payload_types = std::collections::HashMap::new();
            for function in &module.functions {
                if let Some(slime_mir::MirIntrinsic::HandleSlot { tag, .. }) = function.intrinsic {
                    if let Some(slime_mir::Type::Ref { inner, .. }) = function.locals.get(1).map(|l| &l.ty) {
                        payload_types.insert(tag, inner.as_ref());
                    }
                }
            }
            for (&key, entry) in &snap.handles.slots {
                let Some(slime_mir::Type::Enum(expected)) = payload_types.get(&entry.tag) else {
                    return Err(format!("snapshot typed handle {key} has unknown tag"));
                };
                if key == 0 || key > snap.handles.last_key || entry.value.as_ref().is_some_and(|v|
                    !matches!(v, Value::Enum { id, variant: 1, payload } if id == expected && payload.len() == 1))
                {
                    return Err(format!("snapshot typed handle {key} has invalid payload"));
                }
            }
        }
        vm.handles = snap.handles;
        vm.next_sync_id = snap.next_sync_id;
        vm.stdout = snap.stdout;
        Ok(vm)
    }

    /// Invokes `func_name` and runs until completion or `self.steps >= step_limit`.
    pub fn call_by_name_until_step(
        &mut self,
        func_name: &str,
        args: Vec<Value>,
        step_limit: u64,
        caps: &mut dyn crate::caps::CapabilityProvider,
    ) -> Result<VmCallStatus, crate::vm::VmError> {
        let fid = self
            .module
            .functions
            .iter()
            .find(|f| f.name == func_name)
            .map(|f| f.id)
            .ok_or_else(|| crate::vm::VmError::Runtime(format!("function `{func_name}` not found")))?;
        self.push_frame(fid, args, None, slime_mir::BlockId(0), true, slime_mir::Span::synthetic())?;
        self.resume_until_step(false, 0, step_limit, caps)
    }

    /// Continues execution of a paused VM until completion or `self.steps >= step_limit`.
    pub fn resume_until_step(
        &mut self,
        resume_active: bool,
        mut quantum_end: u64,
        step_limit: u64,
        caps: &mut dyn crate::caps::CapabilityProvider,
    ) -> Result<VmCallStatus, crate::vm::VmError> {
        use crate::conc::parked::ParkedWaitKind;
        use crate::conc::scheduler::{SchedStepResult, StepOutcome, VmScheduler};
        let mut tracer: Option<&mut dyn crate::trace::WriteTraceHook> = None;
        if self.scheduler.is_some() {
            let res = self.drive_scheduler_body(
                0,
                None,
                step_limit,
                resume_active,
                &mut quantum_end,
                caps,
                &mut tracer,
            )?;
            return match res {
                SchedStepResult::Returned(val) => {
                    if let Some(sched) = self.scheduler.take() {
                        self.virtual_now_ns = sched.virtual_now_ns;
                        for i in 0..ParkedWaitKind::COUNT {
                            if sched.parked_bytes_report.max_bytes_by_kind[i]
                                > self.last_parked_bytes.max_bytes_by_kind[i]
                            {
                                self.last_parked_bytes.max_bytes_by_kind[i] =
                                    sched.parked_bytes_report.max_bytes_by_kind[i];
                            }
                        }
                        self.last_parked_bytes.header_bytes = sched.parked_bytes_report.header_bytes;
                    }
                    self.frames.clear();
                    Ok(VmCallStatus::Completed(val))
                }
                SchedStepResult::Paused {
                    resume_active,
                    quantum_end,
                } => Ok(VmCallStatus::Paused {
                    resume_active,
                    quantum_end,
                }),
            };
        }
        match self.run_until_depth_step(0, step_limit, caps, &mut tracer)? {
            StepOutcome::Returned(val) => Ok(VmCallStatus::Completed(val)),
            StepOutcome::Continue => Ok(VmCallStatus::Paused {
                resume_active: false,
                quantum_end: 0,
            }),
            StepOutcome::Parked(req) => {
                let (now, _) = self.current_now_ns(caps);
                self.scheduler = Some(Box::new(VmScheduler::new(self.task_id, 0, now)));
                let res = self.drive_scheduler_body(
                    0,
                    Some(*req),
                    step_limit,
                    false,
                    &mut quantum_end,
                    caps,
                    &mut tracer,
                )?;
                match res {
                    SchedStepResult::Returned(val) => {
                        if let Some(sched) = self.scheduler.take() {
                            self.virtual_now_ns = sched.virtual_now_ns;
                        }
                        self.frames.clear();
                        Ok(VmCallStatus::Completed(val))
                    }
                    SchedStepResult::Paused {
                        resume_active,
                        quantum_end,
                    } => Ok(VmCallStatus::Paused {
                        resume_active,
                        quantum_end,
                    }),
                }
            }
        }
    }
}

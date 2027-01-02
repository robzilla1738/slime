use std::collections::VecDeque;
use std::sync::Arc;

/// VM-local creation ordinal. Moves and storage conversions preserve it.
/// Replay never compares host addresses or exposes the collection payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionId {
    Table(u32),
    Columns(u32),
}

use slime_mir::{EnumId, FuncId, StructId, TrapCode, Type};

/// Generational table handle carrying logical table ID, slot index, and generation.
/// Generation 0 is reserved as invalid; live generations start at 1 and never wrap.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct HandleValue {
    pub table_id: u32,
    pub slot: u32,
    pub gen: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SlotEntry {
    pub gen: u32,
    pub dense_idx: u32,
    pub alive: bool,
    pub exhausted: bool,
}

/// Typed dense SoA column buffer.
#[derive(Clone, Debug)]
pub enum ColumnData {
    Unit(Vec<()>),
    Bool(Vec<bool>),
    I32(Vec<i32>),
    I64(Vec<i64>),
    U32(Vec<u32>),
    U64(Vec<u64>),
    F32(Vec<f32>),
    F64(Vec<f64>),
    Vec2(Vec<[f32; 2]>),
    Vec3(Vec<[f32; 3]>),
    Vec4(Vec<[f32; 4]>),
    Mat4(Vec<[f32; 16]>),
    Generic(Vec<Value>),
}

impl ColumnData {
    pub fn new_for_type(ty: &Type) -> Self {
        match ty {
            Type::Unit => Self::Unit(Vec::new()),
            Type::Bool => Self::Bool(Vec::new()),
            Type::I32 => Self::I32(Vec::new()),
            Type::I64 => Self::I64(Vec::new()),
            Type::U32 => Self::U32(Vec::new()),
            Type::U64 => Self::U64(Vec::new()),
            Type::F32 => Self::F32(Vec::new()),
            Type::F64 => Self::F64(Vec::new()),
            Type::Vec2 => Self::Vec2(Vec::new()),
            Type::Vec3 => Self::Vec3(Vec::new()),
            Type::Vec4 => Self::Vec4(Vec::new()),
            Type::Mat4 => Self::Mat4(Vec::new()),
            _ => Self::Generic(Vec::new()),
        }
    }

    pub fn is_zst(&self) -> bool {
        matches!(self, Self::Unit(_))
    }

    pub fn try_reserve(&mut self, additional: usize) -> Result<(), TrapCode> {
        let res = match self {
            Self::Unit(_) => return Ok(()),
            Self::Bool(v) => v.try_reserve(additional),
            Self::I32(v) => v.try_reserve(additional),
            Self::I64(v) => v.try_reserve(additional),
            Self::U32(v) => v.try_reserve(additional),
            Self::U64(v) => v.try_reserve(additional),
            Self::F32(v) => v.try_reserve(additional),
            Self::F64(v) => v.try_reserve(additional),
            Self::Vec2(v) => v.try_reserve(additional),
            Self::Vec3(v) => v.try_reserve(additional),
            Self::Vec4(v) => v.try_reserve(additional),
            Self::Mat4(v) => v.try_reserve(additional),
            Self::Generic(v) => v.try_reserve(additional),
        };
        res.map_err(|_| TrapCode::OutOfMemory)
    }

    pub fn reserve(&mut self, additional: usize) {
        match self {
            Self::Unit(v) => v.reserve(additional),
            Self::Bool(v) => v.reserve(additional),
            Self::I32(v) => v.reserve(additional),
            Self::I64(v) => v.reserve(additional),
            Self::U32(v) => v.reserve(additional),
            Self::U64(v) => v.reserve(additional),
            Self::F32(v) => v.reserve(additional),
            Self::F64(v) => v.reserve(additional),
            Self::Vec2(v) => v.reserve(additional),
            Self::Vec3(v) => v.reserve(additional),
            Self::Vec4(v) => v.reserve(additional),
            Self::Mat4(v) => v.reserve(additional),
            Self::Generic(v) => v.reserve(additional),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Unit(v) => v.len(),
            Self::Bool(v) => v.len(),
            Self::I32(v) => v.len(),
            Self::I64(v) => v.len(),
            Self::U32(v) => v.len(),
            Self::U64(v) => v.len(),
            Self::F32(v) => v.len(),
            Self::F64(v) => v.len(),
            Self::Vec2(v) => v.len(),
            Self::Vec3(v) => v.len(),
            Self::Vec4(v) => v.len(),
            Self::Mat4(v) => v.len(),
            Self::Generic(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn push(&mut self, val: Value) -> Result<(), TrapCode> {
        match (self, val) {
            (Self::Unit(v), Value::Unit) => v.push(()),
            (Self::Bool(v), Value::Bool(x)) => v.push(x),
            (Self::I32(v), Value::I32(x)) => v.push(x),
            (Self::I64(v), Value::I64(x)) => v.push(x),
            (Self::U32(v), Value::U32(x)) => v.push(x),
            (Self::U64(v), Value::U64(x)) => v.push(x),
            (Self::F32(v), Value::F32(x)) => v.push(x),
            (Self::F64(v), Value::F64(x)) => v.push(x),
            (Self::Vec2(v), Value::Vec2(x)) => v.push(x),
            (Self::Vec3(v), Value::Vec3(x)) => v.push(x),
            (Self::Vec4(v), Value::Vec4(x)) => v.push(x),
            (Self::Mat4(v), Value::Mat4(x)) => v.push(x),
            (Self::Generic(v), x) => v.push(x),
            _ => return Err(TrapCode::Panic),
        }
        Ok(())
    }

    pub fn get(&self, idx: usize) -> Value {
        match self {
            Self::Unit(_) => Value::Unit,
            Self::Bool(v) => Value::Bool(v[idx]),
            Self::I32(v) => Value::I32(v[idx]),
            Self::I64(v) => Value::I64(v[idx]),
            Self::U32(v) => Value::U32(v[idx]),
            Self::U64(v) => Value::U64(v[idx]),
            Self::F32(v) => Value::F32(v[idx]),
            Self::F64(v) => Value::F64(v[idx]),
            Self::Vec2(v) => Value::Vec2(v[idx]),
            Self::Vec3(v) => Value::Vec3(v[idx]),
            Self::Vec4(v) => Value::Vec4(v[idx]),
            Self::Mat4(v) => Value::Mat4(v[idx]),
            Self::Generic(v) => v[idx].clone(),
        }
    }

    pub fn set(&mut self, idx: usize, val: Value) -> Result<(), TrapCode> {
        match (self, val) {
            (Self::Unit(_), Value::Unit) => {}
            (Self::Bool(v), Value::Bool(x)) => v[idx] = x,
            (Self::I32(v), Value::I32(x)) => v[idx] = x,
            (Self::I64(v), Value::I64(x)) => v[idx] = x,
            (Self::U32(v), Value::U32(x)) => v[idx] = x,
            (Self::U64(v), Value::U64(x)) => v[idx] = x,
            (Self::F32(v), Value::F32(x)) => v[idx] = x,
            (Self::F64(v), Value::F64(x)) => v[idx] = x,
            (Self::Vec2(v), Value::Vec2(x)) => v[idx] = x,
            (Self::Vec3(v), Value::Vec3(x)) => v[idx] = x,
            (Self::Vec4(v), Value::Vec4(x)) => v[idx] = x,
            (Self::Mat4(v), Value::Mat4(x)) => v[idx] = x,
            (Self::Generic(v), x) => v[idx] = x,
            _ => return Err(TrapCode::Panic),
        }
        Ok(())
    }

    pub fn remove_stable(&mut self, idx: usize) {
        match self {
            Self::Unit(v) => {
                v.remove(idx);
            }
            Self::Bool(v) => {
                v.remove(idx);
            }
            Self::I32(v) => {
                v.remove(idx);
            }
            Self::I64(v) => {
                v.remove(idx);
            }
            Self::U32(v) => {
                v.remove(idx);
            }
            Self::U64(v) => {
                v.remove(idx);
            }
            Self::F32(v) => {
                v.remove(idx);
            }
            Self::F64(v) => {
                v.remove(idx);
            }
            Self::Vec2(v) => {
                v.remove(idx);
            }
            Self::Vec3(v) => {
                v.remove(idx);
            }
            Self::Vec4(v) => {
                v.remove(idx);
            }
            Self::Mat4(v) => {
                v.remove(idx);
            }
            Self::Generic(v) => {
                v.remove(idx);
            }
        }
    }

    pub fn swap_remove(&mut self, idx: usize) {
        match self {
            Self::Unit(v) => {
                v.swap_remove(idx);
            }
            Self::Bool(v) => {
                v.swap_remove(idx);
            }
            Self::I32(v) => {
                v.swap_remove(idx);
            }
            Self::I64(v) => {
                v.swap_remove(idx);
            }
            Self::U32(v) => {
                v.swap_remove(idx);
            }
            Self::U64(v) => {
                v.swap_remove(idx);
            }
            Self::F32(v) => {
                v.swap_remove(idx);
            }
            Self::F64(v) => {
                v.swap_remove(idx);
            }
            Self::Vec2(v) => {
                v.swap_remove(idx);
            }
            Self::Vec3(v) => {
                v.swap_remove(idx);
            }
            Self::Vec4(v) => {
                v.swap_remove(idx);
            }
            Self::Mat4(v) => {
                v.swap_remove(idx);
            }
            Self::Generic(v) => {
                v.swap_remove(idx);
            }
        }
    }

    pub fn remove_stable_take(&mut self, idx: usize) -> Value {
        match self {
            Self::Unit(v) => { v.remove(idx); Value::Unit }
            Self::Bool(v) => Value::Bool(v.remove(idx)),
            Self::I32(v) => Value::I32(v.remove(idx)),
            Self::I64(v) => Value::I64(v.remove(idx)),
            Self::U32(v) => Value::U32(v.remove(idx)),
            Self::U64(v) => Value::U64(v.remove(idx)),
            Self::F32(v) => Value::F32(v.remove(idx)),
            Self::F64(v) => Value::F64(v.remove(idx)),
            Self::Vec2(v) => Value::Vec2(v.remove(idx)),
            Self::Vec3(v) => Value::Vec3(v.remove(idx)),
            Self::Vec4(v) => Value::Vec4(v.remove(idx)),
            Self::Mat4(v) => Value::Mat4(v.remove(idx)),
            Self::Generic(v) => v.remove(idx),
        }
    }

    pub fn swap_remove_take(&mut self, idx: usize) -> Value {
        match self {
            Self::Unit(v) => { v.swap_remove(idx); Value::Unit }
            Self::Bool(v) => Value::Bool(v.swap_remove(idx)),
            Self::I32(v) => Value::I32(v.swap_remove(idx)),
            Self::I64(v) => Value::I64(v.swap_remove(idx)),
            Self::U32(v) => Value::U32(v.swap_remove(idx)),
            Self::U64(v) => Value::U64(v.swap_remove(idx)),
            Self::F32(v) => Value::F32(v.swap_remove(idx)),
            Self::F64(v) => Value::F64(v.swap_remove(idx)),
            Self::Vec2(v) => Value::Vec2(v.swap_remove(idx)),
            Self::Vec3(v) => Value::Vec3(v.swap_remove(idx)),
            Self::Vec4(v) => Value::Vec4(v.swap_remove(idx)),
            Self::Mat4(v) => Value::Mat4(v.swap_remove(idx)),
            Self::Generic(v) => v.swap_remove(idx),
        }
    }

    pub fn pop(&mut self) -> Option<Value> {
        Some(match self {
            Self::Unit(v) => { v.pop()?; Value::Unit }
            Self::Bool(v) => Value::Bool(v.pop()?),
            Self::I32(v) => Value::I32(v.pop()?),
            Self::I64(v) => Value::I64(v.pop()?),
            Self::U32(v) => Value::U32(v.pop()?),
            Self::U64(v) => Value::U64(v.pop()?),
            Self::F32(v) => Value::F32(v.pop()?),
            Self::F64(v) => Value::F64(v.pop()?),
            Self::Vec2(v) => Value::Vec2(v.pop()?),
            Self::Vec3(v) => Value::Vec3(v.pop()?),
            Self::Vec4(v) => Value::Vec4(v.pop()?),
            Self::Mat4(v) => Value::Mat4(v.pop()?),
            Self::Generic(v) => v.pop()?,
        })
    }

    pub fn truncate(&mut self, len: usize) {
        match self {
            Self::Unit(v) => v.truncate(len),
            Self::Bool(v) => v.truncate(len),
            Self::I32(v) => v.truncate(len),
            Self::I64(v) => v.truncate(len),
            Self::U32(v) => v.truncate(len),
            Self::U64(v) => v.truncate(len),
            Self::F32(v) => v.truncate(len),
            Self::F64(v) => v.truncate(len),
            Self::Vec2(v) => v.truncate(len),
            Self::Vec3(v) => v.truncate(len),
            Self::Vec4(v) => v.truncate(len),
            Self::Mat4(v) => v.truncate(len),
            Self::Generic(v) => v.truncate(len),
        }
    }

    pub fn clear(&mut self) {
        self.truncate(0);
    }
}

/// Complete SoA `table<T>` runtime instance with dense columns, slot map,
/// reverse index, generation counters (never reusing wrapped generations),
/// and deterministic FIFO free list.
#[derive(Debug)]
pub struct TableInstance {
    pub table_id: u32,
    pub arena_id: u32,
    pub struct_id: Option<StructId>,
    pub col_names: Arc<[String]>,
    pub(crate) collection_id: Option<CollectionId>,
    pub columns: Vec<ColumnData>,
    pub slots: Vec<SlotEntry>,
    pub dense_to_slot: Vec<u32>,
    pub free_list: VecDeque<u32>,
    pub capacity: u32,
    pub alloc_events: u64,
    /// Strict increases of row capacity since construction.
    pub(crate) growth_count: u32,
    /// Cached immutable byte snapshot created by `Rvalue::FreezeBuffer` for `Owned<V>`.
    /// Cloning preserves `Arc::as_ptr` provenance across moves in the VM.
    pub frozen: Option<std::sync::Arc<[u8]>>,
}

impl Clone for TableInstance {
    fn clone(&self) -> Self {
        // Preserve pre-reserved slot and index capacities so `try_reserve` does
        // not report a spurious reallocation on the next insert after cloning.
        let mut slots = Vec::with_capacity(self.slots.capacity());
        slots.extend(self.slots.iter().cloned());
        let mut dense_to_slot = Vec::with_capacity(self.dense_to_slot.capacity());
        dense_to_slot.extend_from_slice(&self.dense_to_slot);
        Self {
            table_id: self.table_id,
            arena_id: self.arena_id,
            struct_id: self.struct_id,
            col_names: self.col_names.clone(),
            collection_id: self.collection_id,
            columns: self.columns.clone(),
            slots,
            dense_to_slot,
            free_list: self.free_list.clone(),
            capacity: self.capacity,
            alloc_events: self.alloc_events,
            growth_count: self.growth_count,
            frozen: self.frozen.clone(),
        }
    }
}

impl TableInstance {
    pub fn metric(&self, metric: slime_mir::TableMetric) -> u32 {
        use slime_mir::TableMetric;
        match metric {
            TableMetric::Capacity => self.capacity,
            TableMetric::Holes => self.free_list.len() as u32,
            TableMetric::Retired => (self.slots.len() - self.free_list.len()) as u32 - self.len(),
            TableMetric::Growth => self.growth_count,
        }
    }

    pub fn try_new(
        table_id: u32,
        struct_id: Option<StructId>,
        col_specs: Vec<(String, Type)>,
        capacity: u32,
    ) -> Result<Self, TrapCode> {
        let mut col_names = Vec::new();
        col_names.try_reserve_exact(col_specs.len()).map_err(|_| TrapCode::OutOfMemory)?;
        let mut columns = Vec::new();
        columns.try_reserve_exact(col_specs.len()).map_err(|_| TrapCode::OutOfMemory)?;
        for (name, ty) in col_specs {
            col_names.push(name);
            let mut col = ColumnData::new_for_type(&ty);
            if capacity > 0 {
                col.try_reserve(capacity as usize)?;
            }
            columns.push(col);
        }
        let mut dense_to_slot = Vec::new();
        let mut slots = Vec::new();
        if capacity > 0 {
            dense_to_slot
                .try_reserve_exact(capacity as usize)
                .map_err(|_| TrapCode::OutOfMemory)?;
            slots
                .try_reserve_exact(capacity as usize)
                .map_err(|_| TrapCode::OutOfMemory)?;
        }
        Ok(Self {
            table_id,
            arena_id: table_id,
            struct_id,
            col_names: col_names.into(),
            collection_id: None,
            columns,
            slots,
            dense_to_slot,
            free_list: VecDeque::new(),
            capacity,
            alloc_events: if capacity > 0 { 1 } else { 0 },
            growth_count: 0,
            frozen: None,
        })
    }

    pub fn new(
        table_id: u32,
        struct_id: Option<StructId>,
        col_specs: Vec<(String, Type)>,
        capacity: u32,
    ) -> Self {
        Self::try_new(table_id, struct_id, col_specs, capacity).expect("table allocation failed")
    }

    pub fn len(&self) -> u32 {
        self.dense_to_slot.len() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.dense_to_slot.is_empty()
    }

    pub fn try_reserve(&mut self, additional: u32) -> Result<bool, TrapCode> {
        let needed = self
            .len()
            .checked_add(additional)
            .ok_or(TrapCode::IntegerOverflow)?;
        let fresh = (additional as usize).saturating_sub(self.free_list.len());
        let required = self.slots.len().checked_add(fresh)
            .filter(|n| *n <= u32::MAX as usize).ok_or(TrapCode::IntegerOverflow)?;
        let grew_slots = required > self.slots.capacity();
        if grew_slots {
            self.slots.try_reserve_exact(fresh).map_err(|_| TrapCode::OutOfMemory)?;
        }
        if needed > self.capacity {
            let grow = (needed - self.len()) as usize;
            let has_heap = !self.columns.iter().all(ColumnData::is_zst);
            for col in &mut self.columns {
                col.try_reserve(grow)?;
            }
            self.dense_to_slot
                .try_reserve(grow)
                .map_err(|_| TrapCode::OutOfMemory)?;
            self.capacity = needed;
            self.growth_count += 1;
            if has_heap || !self.dense_to_slot.is_empty() || needed > 0 {
                self.alloc_events += 1;
            }
            Ok(true)
        } else {
            Ok(grew_slots)
        }
    }

    pub fn reserve(&mut self, additional: u32) -> Result<bool, TrapCode> {
        self.try_reserve(additional)
    }

    fn split_row(&self, val: Value) -> Result<Vec<Value>, TrapCode> {
        if self.struct_id.is_some() {
            match val {
                Value::Struct { fields, .. } if fields.len() == self.columns.len() => Ok(fields),
                _ => Err(TrapCode::Panic),
            }
        } else {
            Ok(vec![val])
        }
    }

    pub fn read_row(&self, dense_idx: usize) -> Value {
        if let Some(sid) = self.struct_id {
            let fields = self.columns.iter().map(|c| c.get(dense_idx)).collect();
            Value::Struct { id: sid, fields }
        } else {
            self.columns[0].get(dense_idx)
        }
    }

    pub fn write_row(&mut self, dense_idx: usize, val: Value) -> Result<(), TrapCode> {
        self.replace_row(dense_idx, val, drop)
    }

    /// Move previous owner fields out for destruction. Callback writebacks
    /// use write_row because they preserve the same logical storage.
    pub(crate) fn replace_row(
        &mut self,
        dense_idx: usize,
        val: Value,
        mut discard: impl FnMut(Value),
    ) -> Result<(), TrapCode> {
        if dense_idx >= self.len() as usize {
            return Err(TrapCode::OutOfBounds);
        }
        let parts = self.split_row(val)?;
        for (col, v) in self.columns.iter_mut().zip(parts) {
            if let ColumnData::Generic(values) = col {
                discard(std::mem::replace(&mut values[dense_idx], v));
            } else {
                col.set(dense_idx, v)?;
            }
        }
        Ok(())
    }

    /// Inserts a row, returning `(HandleValue, did_allocate)`.
    pub fn insert(&mut self, val: Value) -> Result<(HandleValue, bool), TrapCode> {
        let parts = self.split_row(val)?;
        let len = self.len();
        let additional = if len >= self.capacity {
            if len == 0 { 4 } else { len }
        } else {
            1
        };
        let did_alloc = self.try_reserve(additional)?;

        let dense_idx = len;
        for (col, v) in self.columns.iter_mut().zip(parts) {
            col.push(v)?;
        }

        let (slot_idx, gen) = if let Some(free_slot) = self.free_list.pop_front() {
            let entry = &mut self.slots[free_slot as usize];
            debug_assert!(!entry.alive && !entry.exhausted);
            entry.dense_idx = dense_idx;
            entry.alive = true;
            (free_slot, entry.gen)
        } else {
            let slot_idx = self.slots.len() as u32;
            self.slots.push(SlotEntry {
                gen: 1,
                dense_idx,
                alive: true,
                exhausted: false,
            });
            (slot_idx, 1)
        };
        self.dense_to_slot.push(slot_idx);
        Ok((
            HandleValue {
                table_id: self.arena_id,
                slot: slot_idx,
                gen,
            },
            did_alloc,
        ))
    }

    pub(crate) fn has_spare_row(&self) -> bool {
        self.len() < self.capacity
            && (!self.free_list.is_empty()
                || self.slots.len() < self.slots.capacity().max(self.capacity as usize))
    }

    /// Fixed-capacity, zero-allocation insert. Returns `Ok(Some(handle))` on success,
    /// or `Ok(None)` if dense columns or preallocated slots are full (never grows/allocates).
    pub fn try_insert(&mut self, val: Value) -> Result<Option<HandleValue>, TrapCode> {
        if !self.has_spare_row() {
            return Ok(None);
        }
        let parts = self.split_row(val)?;
        let dense_idx = self.len();
        for (col, v) in self.columns.iter_mut().zip(parts) {
            col.push(v)?;
        }
        let (slot_idx, gen) = if let Some(free_slot) = self.free_list.pop_front() {
            let entry = &mut self.slots[free_slot as usize];
            debug_assert!(!entry.alive && !entry.exhausted);
            entry.dense_idx = dense_idx;
            entry.alive = true;
            (free_slot, entry.gen)
        } else {
            self.slots.try_reserve(1).map_err(|_| TrapCode::OutOfMemory)?;
            let slot_idx = self.slots.len() as u32;
            self.slots.push(SlotEntry {
                gen: 1,
                dense_idx,
                alive: true,
                exhausted: false,
            });
            (slot_idx, 1)
        };
        self.dense_to_slot.push(slot_idx);
        Ok(Some(HandleValue {
            table_id: self.arena_id,
            slot: slot_idx,
            gen,
        }))
    }

    pub fn resolve_handle(&self, h: HandleValue) -> Result<usize, TrapCode> {
        if h.table_id != self.arena_id {
            return Err(TrapCode::WrongTable);
        }
        if h.gen == 0 {
            return Err(TrapCode::StaleHandle);
        }
        let Some(entry) = self.slots.get(h.slot as usize) else {
            return Err(TrapCode::StaleHandle);
        };
        if !entry.alive || entry.gen != h.gen {
            return Err(TrapCode::StaleHandle);
        }
        Ok(entry.dense_idx as usize)
    }

    pub fn contains(&self, h: HandleValue) -> bool {
        if h.table_id != self.arena_id || h.gen == 0 {
            return false;
        }
        self.slots
            .get(h.slot as usize)
            .is_some_and(|e| e.alive && e.gen == h.gen)
    }

    pub fn get(&self, h: HandleValue) -> Result<Value, TrapCode> {
        let idx = self.resolve_handle(h)?;
        Ok(self.read_row(idx))
    }

    pub fn set(&mut self, h: HandleValue, val: Value) -> Result<(), TrapCode> {
        let idx = self.resolve_handle(h)?;
        self.write_row(idx, val)
    }

    pub fn get_at(&self, dense_idx: u32) -> Result<Value, TrapCode> {
        if dense_idx >= self.len() {
            return Err(TrapCode::OutOfBounds);
        }
        Ok(self.read_row(dense_idx as usize))
    }

    pub fn set_at(&mut self, dense_idx: u32, val: Value) -> Result<(), TrapCode> {
        if dense_idx >= self.len() {
            return Err(TrapCode::OutOfBounds);
        }
        self.write_row(dense_idx as usize, val)
    }

    pub fn handle_at(&self, dense_idx: u32) -> Result<HandleValue, TrapCode> {
        let Some(&slot) = self.dense_to_slot.get(dense_idx as usize) else {
            return Err(TrapCode::OutOfBounds);
        };
        let entry = &self.slots[slot as usize];
        Ok(HandleValue {
            table_id: self.arena_id,
            slot,
            gen: entry.gen,
        })
    }

    fn retire_slot(&mut self, slot: u32) {
        let entry = &mut self.slots[slot as usize];
        entry.alive = false;
        if entry.gen == u32::MAX {
            // Never reuse a slot once its generation would wrap!
            entry.exhausted = true;
        } else {
            entry.gen += 1;
            self.free_list.push_back(slot);
        }
    }

    /// Move the live row at `h` out of the table without cloning or running element drops.
    pub fn take_row(&mut self, h: HandleValue, swap: bool) -> Result<Value, TrapCode> {
        let dense_idx = self.resolve_handle(h)?;
        let parts: Vec<Value> = self
            .columns
            .iter_mut()
            .map(|c| {
                if swap {
                    c.swap_remove_take(dense_idx)
                } else {
                    c.remove_stable_take(dense_idx)
                }
            })
            .collect();
        let slot = if swap {
            self.dense_to_slot.swap_remove(dense_idx)
        } else {
            self.dense_to_slot.remove(dense_idx)
        };
        self.retire_slot(slot);
        if swap {
            if dense_idx < self.dense_to_slot.len() {
                let moved_slot = self.dense_to_slot[dense_idx];
                self.slots[moved_slot as usize].dense_idx = dense_idx as u32;
            }
        } else {
            for (new_idx, &s) in self.dense_to_slot.iter().enumerate().skip(dense_idx) {
                self.slots[s as usize].dense_idx = new_idx as u32;
            }
        }
        Ok(if let Some(sid) = self.struct_id {
            Value::Struct { id: sid, fields: parts }
        } else {
            parts.into_iter().next().unwrap_or(Value::Unit)
        })
    }

    /// Stable ordered removal (default Slime semantics). Returns `Ok(false)` if
    /// stale handle from the same table; traps `WrongTable` if table ID differs.
    pub fn remove_stable(&mut self, h: HandleValue) -> Result<bool, TrapCode> {
        if h.table_id != self.arena_id {
            return Err(TrapCode::WrongTable);
        }
        if h.gen == 0 {
            return Ok(false);
        }
        let Some(entry) = self.slots.get(h.slot as usize) else {
            return Ok(false);
        };
        if !entry.alive || entry.gen != h.gen {
            return Ok(false);
        }
        let dense_idx = entry.dense_idx as usize;
        for col in &mut self.columns {
            col.remove_stable(dense_idx);
        }
        let slot = self.dense_to_slot.remove(dense_idx);
        self.retire_slot(slot);
        for (new_idx, &s) in self.dense_to_slot.iter().enumerate().skip(dense_idx) {
            self.slots[s as usize].dense_idx = new_idx as u32;
        }
        Ok(true)
    }

    /// O(1) unordered swap removal.
    pub fn swap_remove(&mut self, h: HandleValue) -> Result<bool, TrapCode> {
        if h.table_id != self.arena_id {
            return Err(TrapCode::WrongTable);
        }
        if h.gen == 0 {
            return Ok(false);
        }
        let Some(entry) = self.slots.get(h.slot as usize) else {
            return Ok(false);
        };
        if !entry.alive || entry.gen != h.gen {
            return Ok(false);
        }
        let dense_idx = entry.dense_idx as usize;
        for col in &mut self.columns {
            col.swap_remove(dense_idx);
        }
        let slot = self.dense_to_slot.swap_remove(dense_idx);
        self.retire_slot(slot);
        if dense_idx < self.dense_to_slot.len() {
            let moved_slot = self.dense_to_slot[dense_idx];
            self.slots[moved_slot as usize].dense_idx = dense_idx as u32;
        }
        Ok(true)
    }

    /// Stable in-place compaction driven by an external predicate closure.
    /// Zero allocations when capacity is already reserved.
    pub fn compact_by_mask(&mut self, keep: &[bool]) {
        let mut write = 0usize;
        let orig_len = self.dense_to_slot.len();
        debug_assert_eq!(keep.len(), orig_len);
        for (read, &alive) in keep.iter().enumerate().take(orig_len) {
            if alive {
                if write != read {
                    for col in &mut self.columns {
                        let v = col.get(read);
                        let _ = col.set(write, v);
                    }
                    let slot = self.dense_to_slot[read];
                    self.dense_to_slot[write] = slot;
                    self.slots[slot as usize].dense_idx = write as u32;
                }
                write += 1;
            } else {
                let slot = self.dense_to_slot[read];
                self.retire_slot(slot);
            }
        }
        self.dense_to_slot.truncate(write);
        for col in &mut self.columns {
            match col {
                ColumnData::Unit(v) => v.truncate(write),
                ColumnData::Bool(v) => v.truncate(write),
                ColumnData::I32(v) => v.truncate(write),
                ColumnData::I64(v) => v.truncate(write),
                ColumnData::U32(v) => v.truncate(write),
                ColumnData::U64(v) => v.truncate(write),
                ColumnData::F32(v) => v.truncate(write),
                ColumnData::F64(v) => v.truncate(write),
                ColumnData::Vec2(v) => v.truncate(write),
                ColumnData::Vec3(v) => v.truncate(write),
                ColumnData::Vec4(v) => v.truncate(write),
                ColumnData::Mat4(v) => v.truncate(write),
                ColumnData::Generic(v) => v.truncate(write),
            }
        }
    }

    /// Validates two handles for `pair_mut`, rejecting wrong table, stale handles,
    /// and aliasing (`slot_a == slot_b`). Returns `(dense_a, dense_b)`.
    pub fn resolve_pair_mut(
        &self,
        ha: HandleValue,
        hb: HandleValue,
    ) -> Result<(usize, usize), TrapCode> {
        let da = self.resolve_handle(ha)?;
        let db = self.resolve_handle(hb)?;
        if ha.slot == hb.slot {
            return Err(TrapCode::AliasedPairMut);
        }
        Ok((da, db))
    }

    /// Test helper for verifying generation exhaustion never wraps/reuses a slot.
    pub fn set_slot_generation_for_test(&mut self, slot: u32, gen: u32) {
        if let Some(entry) = self.slots.get_mut(slot as usize) {
            entry.gen = gen;
        }
    }

    /// Consumes this generational table, transferring dense columns directly into
    /// a handle-free [`ColumnsInstance`] without copying row payloads.
    pub fn into_columns(self) -> ColumnsInstance {
        let len = self.dense_to_slot.len() as u32;
        ColumnsInstance {
            struct_id: self.struct_id,
            col_names: self.col_names,
            collection_id: self.collection_id,
            columns: self.columns,
            len,
            capacity: self.capacity,
        }
    }
}

/// Handle-free dense SoA `columns<T>` runtime instance: parallel column arrays,
/// `len`, and `capacity` only (zero slot map, zero generation array, zero reverse index).
#[derive(Clone, Debug)]
pub struct ColumnsInstance {
    pub struct_id: Option<StructId>,
    pub col_names: Arc<[String]>,
    pub(crate) collection_id: Option<CollectionId>,
    pub columns: Vec<ColumnData>,
    pub len: u32,
    pub capacity: u32,
}

impl ColumnsInstance {
    pub fn try_new(
        struct_id: Option<StructId>,
        col_specs: Vec<(String, Type)>,
        capacity: u32,
    ) -> Result<Self, TrapCode> {
        let mut col_names = Vec::new();
        col_names.try_reserve_exact(col_specs.len()).map_err(|_| TrapCode::OutOfMemory)?;
        let mut columns = Vec::new();
        columns.try_reserve_exact(col_specs.len()).map_err(|_| TrapCode::OutOfMemory)?;
        for (name, ty) in col_specs {
            col_names.push(name);
            let mut col = ColumnData::new_for_type(&ty);
            if capacity > 0 {
                col.try_reserve(capacity as usize)?;
            }
            columns.push(col);
        }
        Ok(Self {
            struct_id,
            col_names: col_names.into(),
            collection_id: None,
            columns,
            len: 0,
            capacity,
        })
    }

    pub fn new(
        struct_id: Option<StructId>,
        col_specs: Vec<(String, Type)>,
        capacity: u32,
    ) -> Self {
        Self::try_new(struct_id, col_specs, capacity).expect("columns allocation failed")
    }

    pub fn len(&self) -> u32 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn try_reserve(&mut self, additional: u32) -> Result<bool, TrapCode> {
        let needed = self.len.checked_add(additional).ok_or(TrapCode::IntegerOverflow)?;
        if needed > self.capacity {
            let grow = match self.capacity.checked_mul(2) {
                Some(twice) => twice.max(needed),
                None => needed,
            };
            let extra = (grow - self.len) as usize;
            let all_zst = self.columns.iter().all(ColumnData::is_zst);
            if !all_zst {
                for col in &mut self.columns {
                    col.try_reserve(extra)?;
                }
            }
            self.capacity = grow;
            Ok(!all_zst)
        } else {
            Ok(false)
        }
    }

    pub fn reserve(&mut self, additional: u32) -> Result<bool, TrapCode> {
        self.try_reserve(additional)
    }

    pub fn clear(&mut self) {
        for col in &mut self.columns {
            col.clear();
        }
        self.len = 0;
    }

    fn split_row(&self, val: Value) -> Result<Vec<Value>, TrapCode> {
        if self.struct_id.is_some() {
            match val {
                Value::Struct { fields, .. } if fields.len() == self.columns.len() => Ok(fields),
                _ => Err(TrapCode::Panic),
            }
        } else {
            Ok(vec![val])
        }
    }

    fn join_row(&self, fields: Vec<Value>) -> Value {
        if let Some(sid) = self.struct_id {
            Value::Struct { id: sid, fields }
        } else {
            fields.into_iter().next().unwrap_or(Value::Unit)
        }
    }

    pub fn read_row(&self, idx: usize) -> Value {
        let fields = self.columns.iter().map(|c| c.get(idx)).collect();
        self.join_row(fields)
    }

    pub fn get_at(&self, idx: u32) -> Result<Value, TrapCode> {
        if idx >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        Ok(self.read_row(idx as usize))
    }

    pub fn write_row(&mut self, idx: usize, val: Value) -> Result<(), TrapCode> {
        let parts = self.split_row(val)?;
        for (col, v) in self.columns.iter_mut().zip(parts) {
            col.set(idx, v)?;
        }
        Ok(())
    }

    pub fn set_at(&mut self, idx: u32, val: Value) -> Result<(), TrapCode> {
        if idx >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        self.write_row(idx as usize, val)
    }

    pub fn push(&mut self, val: Value) -> Result<bool, TrapCode> {
        let parts = self.split_row(val)?;
        let all_zst = self.columns.iter().all(ColumnData::is_zst);
        let did_alloc = if self.len >= self.capacity {
            let new_cap = if self.capacity == 0 {
                4
            } else {
                self.capacity.checked_mul(2).ok_or(TrapCode::OutOfMemory)?
            };
            if !all_zst {
                let extra = (new_cap - self.len) as usize;
                for col in &mut self.columns {
                    col.try_reserve(extra)?;
                }
            }
            self.capacity = new_cap;
            !all_zst
        } else {
            false
        };
        for (col, v) in self.columns.iter_mut().zip(parts) {
            col.push(v)?;
        }
        self.len += 1;
        Ok(did_alloc)
    }

    pub fn try_push(&mut self, val: Value) -> Result<bool, TrapCode> {
        if self.len >= self.capacity {
            return Ok(false);
        }
        let parts = self.split_row(val)?;
        for (col, v) in self.columns.iter_mut().zip(parts) {
            col.push(v)?;
        }
        self.len += 1;
        Ok(true)
    }

    pub fn pop(&mut self) -> Result<Value, TrapCode> {
        if self.len == 0 {
            return Err(TrapCode::OutOfBounds);
        }
        self.len -= 1;
        let fields = self
            .columns
            .iter_mut()
            .map(|c| c.pop().ok_or(TrapCode::OutOfBounds))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(self.join_row(fields))
    }

    pub fn remove_stable(&mut self, idx: u32) -> Result<Value, TrapCode> {
        if idx >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        let row = self.read_row(idx as usize);
        for col in &mut self.columns {
            col.remove_stable(idx as usize);
        }
        self.len -= 1;
        Ok(row)
    }

    pub fn swap_remove(&mut self, idx: u32) -> Result<Value, TrapCode> {
        if idx >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        let row = self.read_row(idx as usize);
        for col in &mut self.columns {
            col.swap_remove(idx as usize);
        }
        self.len -= 1;
        Ok(row)
    }

    pub fn compact_by_mask(&mut self, keep: &[bool]) {
        let orig_len = self.len as usize;
        let mut write = 0usize;
        for (read, &alive) in keep.iter().enumerate().take(orig_len) {
            if alive {
                if write != read {
                    for col in &mut self.columns {
                        let v = col.get(read);
                        let _ = col.set(write, v);
                    }
                }
                write += 1;
            }
        }
        for col in &mut self.columns {
            col.truncate(write);
        }
        self.len = write as u32;
    }

    /// Consumes these dense columns and allocates fresh identity handle metadata
    /// without copying row payloads.
    pub fn into_table(self, table_id: u32) -> TableInstance {
        let len = self.len;
        let cap = self.capacity.max(len);
        let mut slots = Vec::with_capacity(cap as usize);
        let mut dense_to_slot = Vec::with_capacity(cap as usize);
        for i in 0..len {
            slots.push(SlotEntry {
                gen: 1,
                dense_idx: i,
                alive: true,
                exhausted: false,
            });
            dense_to_slot.push(i);
        }
        TableInstance {
            table_id,
            arena_id: table_id,
            struct_id: self.struct_id,
            col_names: self.col_names,
            collection_id: self.collection_id,
            columns: self.columns,
            slots,
            dense_to_slot,
            free_list: VecDeque::new(),
            capacity: cap,
            alloc_events: if cap > 0 { 1 } else { 0 },
            growth_count: 0,
            frozen: None,
        }
    }
}

/// Scoped target of a VM `Ref` value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefTarget {
    StaticBytes {
        bytes: std::sync::Arc<[u8]>,
        steps: Vec<RefStep>,
    },
    Local {
        frame: usize,
        local: u32,
        steps: Vec<RefStep>,
    },
    TableRow {
        owner: Box<RefTarget>,
        slot: u32,
        row_steps: Vec<RefStep>,
    },
    Temp {
        id: u64,
        steps: Vec<RefStep>,
    },
    Heap {
        alloc_id: u64,
        steps: Vec<RefStep>,
    },
    Shared {
        handle: u64,
        steps: Vec<RefStep>,
    },
    ColumnSlice {
        owner: Box<RefTarget>,
        col_idx: u32,
        steps: Vec<RefStep>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefStep {
    Field(u32),
    Index(usize),
    Downcast(u32),
}

#[derive(Clone, Debug)]
pub enum Value {
    Unit,
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32(f32),
    F64(f64),
    Vec2([f32; 2]),
    Vec3([f32; 3]),
    Vec4([f32; 4]),
    Mat4([f32; 16]),
    Struct {
        id: StructId,
        fields: Vec<Value>,
    },
    Enum {
        id: EnumId,
        variant: u32,
        payload: Vec<Value>,
    },
    Tuple(Vec<Value>),
    Array(Vec<Value>),
    Table(TableInstance),
    Columns(ColumnsInstance),
    ColumnsView {
        owner: Box<RefTarget>,
        fields: Vec<u32>,
        len: u32,
    },
    Handle(HandleValue),
    Func(FuncId),
    Ref(RefTarget),
    /// A bounded window into existing VM storage. Nested windows are flattened.
    Slice { target: RefTarget, start: usize, len: usize },
}

impl Value {
    pub fn bit_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Value::Slice { target: a, start: ai, len: an },
                Value::Slice { target: b, start: bi, len: bn },
            ) => an == bn && ai == bi && a == b,
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::I32(a), Value::I32(b)) => a == b,
            (Value::I64(a), Value::I64(b)) => a == b,
            (Value::U32(a), Value::U32(b)) => a == b,
            (Value::U64(a), Value::U64(b)) => a == b,
            (Value::F32(a), Value::F32(b)) => a.to_bits() == b.to_bits(),
            (Value::F64(a), Value::F64(b)) => a.to_bits() == b.to_bits(),
            (Value::Vec2(a), Value::Vec2(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (Value::Vec3(a), Value::Vec3(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (Value::Vec4(a), Value::Vec4(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (Value::Mat4(a), Value::Mat4(b)) => {
                a.iter().zip(b.iter()).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            (
                Value::Struct {
                    id: id1,
                    fields: f1,
                },
                Value::Struct {
                    id: id2,
                    fields: f2,
                },
            ) => id1 == id2 && f1.len() == f2.len() && f1.iter().zip(f2).all(|(a, b)| a.bit_eq(b)),
            (
                Value::Enum {
                    id: id1,
                    variant: v1,
                    payload: p1,
                },
                Value::Enum {
                    id: id2,
                    variant: v2,
                    payload: p2,
                },
            ) => {
                id1 == id2
                    && v1 == v2
                    && p1.len() == p2.len()
                    && p1.iter().zip(p2).all(|(a, b)| a.bit_eq(b))
            }
            (Value::Tuple(a), Value::Tuple(b)) | (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.bit_eq(y))
            }
            (Value::Handle(a), Value::Handle(b)) => a == b,
            (Value::Func(a), Value::Func(b)) => a == b,
            _ => false,
        }
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::F32(a), Value::F32(b)) => a == b,
            (Value::F64(a), Value::F64(b)) => a == b,
            (Value::Vec2(a), Value::Vec2(b)) => a == b,
            (Value::Vec3(a), Value::Vec3(b)) => a == b,
            (Value::Vec4(a), Value::Vec4(b)) => a == b,
            (Value::Mat4(a), Value::Mat4(b)) => a == b,
            (Value::Unit, Value::Unit) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::I32(a), Value::I32(b)) => a == b,
            (Value::I64(a), Value::I64(b)) => a == b,
            (Value::U32(a), Value::U32(b)) => a == b,
            (Value::U64(a), Value::U64(b)) => a == b,
            (Value::Handle(a), Value::Handle(b)) => a == b,
            (Value::Func(a), Value::Func(b)) => a == b,
            _ => self.bit_eq(other),
        }
    }
}

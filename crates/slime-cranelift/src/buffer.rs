//! Contiguous ABI storage shared by JIT array indexing and borrowed slices.
//! The backing allocation stays at a stable address until a verified exclusive
//! operation grows the owner. VM values are marshalled only at host boundaries.
use super::*;
use slime_vm::HandleValue;

pub(super) struct Buffer {
    table_id: u32,
    elem: Type,
    data: AlignedBuf,
    stride: usize,
    capacity: u32,
    pub(super) len: u32,
}

impl Buffer {
    pub(super) fn new(
        module: &Module,
        table_id: u32,
        elem: Type,
        capacity: u32,
    ) -> Result<Self, TrapCode> {
        let stride = array_elem_stride(module, &elem)
            .ok_or(TrapCode::Panic)?
            .max(1) as usize;
        let mut buffer = Self {
            table_id,
            elem,
            data: AlignedBuf::new_zeroed(0),
            stride,
            capacity: 0,
            len: 0,
        };
        buffer.reserve(capacity)?;
        Ok(buffer)
    }

    pub(super) fn reserve(&mut self, additional: u32) -> Result<bool, TrapCode> {
        let needed = self
            .len
            .checked_add(additional)
            .ok_or(TrapCode::IntegerOverflow)?;
        if needed <= self.capacity {
            return Ok(false);
        }
        let capacity = self.capacity.saturating_mul(2).max(needed);
        let size = self
            .stride
            .checked_mul(capacity as usize)
            .ok_or(TrapCode::OutOfMemory)?;
        let mut grown = AlignedBuf::try_new_zeroed(size).ok_or(TrapCode::OutOfMemory)?;
        let used = self.len as usize * self.stride;
        grown.as_bytes_mut()[..used].copy_from_slice(&self.data.as_bytes()[..used]);
        self.capacity = capacity;
        self.data = grown;
        Ok(true)
    }

    fn range(&self, i: u32, len: u32) -> Result<std::ops::Range<usize>, TrapCode> {
        if i >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        if len as usize > self.stride {
            return Err(TrapCode::Panic);
        }
        let start = i as usize * self.stride;
        Ok(start..start + len as usize)
    }

    pub(super) fn read(&self, i: u32, out: *mut u8, len: u32) -> Result<(), TrapCode> {
        let row = &self.data.as_bytes()[self.range(i, len)?];
        with_bytes_mut(out, len as usize, |dst| dst.copy_from_slice(row)).ok_or(TrapCode::Panic)
    }

    pub(super) fn write(&mut self, i: u32, src: *const u8, len: u32) -> Result<(), TrapCode> {
        let range = self.range(i, len)?;
        with_bytes(src, len as usize, |row| {
            self.data.as_bytes_mut()[range].copy_from_slice(row)
        })
        .ok_or(TrapCode::Panic)
    }

    pub(super) fn handle(&self, i: u32, out: *mut u8) -> Result<(), TrapCode> {
        if i >= self.len {
            return Err(TrapCode::OutOfBounds);
        }
        let h = HandleValue {
            table_id: self.table_id,
            slot: i,
            gen: 1,
        };
        write_raw_handle(out, h)
            .then_some(())
            .ok_or(TrapCode::Panic)
    }

    pub(super) fn push(
        &mut self,
        src: *const u8,
        len: u32,
        out: *mut u8,
    ) -> Result<bool, TrapCode> {
        let grew = self.reserve(1)?;
        let i = self.len;
        self.len += 1;
        if let Err(code) = self.write(i, src, len).and_then(|()| self.handle(i, out)) {
            self.len = i;
            return Err(code);
        }
        Ok(grew)
    }

    pub(super) fn pop(&mut self, h: HandleValue, out: *mut u8) -> Result<(), TrapCode> {
        if h.table_id != self.table_id || h.gen != 1 || self.len.checked_sub(1) != Some(h.slot) {
            return Err(TrapCode::StaleHandle);
        }
        self.len -= 1;
        if !out.is_null() && !write_raw_u8(out, 1) {
            return Err(TrapCode::Panic);
        }
        Ok(())
    }

    pub(super) fn from_host(
        module: &Module,
        t: &TableInstance,
        elem: Type,
    ) -> Result<Self, TrapCode> {
        let mut buffer = Self::new(module, t.table_id, elem, t.len())?;
        buffer.len = t.len();
        for i in 0..t.len() {
            let range = buffer.range(i, buffer.stride as u32)?;
            marshal_value(
                module,
                &buffer.elem,
                &t.get_at(i)?,
                &mut buffer.data.as_bytes_mut()[range],
                &mut |_| Err(TrapCode::Panic),
            )?;
        }
        Ok(buffer)
    }

    pub(super) fn to_host(&self, module: &Module) -> Result<TableInstance, TrapCode> {
        let mut t = TableInstance::new(
            self.table_id,
            None,
            vec![("value".into(), self.elem.clone())],
            self.len,
        );
        for i in 0..self.len {
            let range = self.range(i, self.stride as u32)?;
            let v = unmarshal_value(module, &self.elem, &self.data.as_bytes()[range], &|_| None)?;
            t.insert(v)?;
        }
        Ok(t)
    }
}

pub(super) fn is_buffer(module: &Module, table_id: u32) -> bool {
    module
        .tables
        .get(table_id as usize)
        .and_then(|t| module.table_types.get(t.elem_type.index()))
        .is_some_and(|tt| tt.buffer.is_some())
}

pub(super) extern "C" fn rt_buffer_view(ctx: *mut JitContext, handle: u64, out: *mut u8) -> u32 {
    with_host_mut(ctx, |host| {
        let Some(buffer) = host.buffers.get_mut(&handle) else {
            return err_code(TrapCode::StaleHandle);
        };
        with_bytes_mut(out, 16, |header| {
            header[..8].copy_from_slice(&(buffer.data.as_mut_ptr() as u64).to_ne_bytes());
            header[8..].copy_from_slice(&u64::from(buffer.len).to_ne_bytes());
            ok()
        })
        .unwrap_or_else(|| err_code(TrapCode::Panic))
    })
    .unwrap_or_else(|| err_code(TrapCode::Panic))
}

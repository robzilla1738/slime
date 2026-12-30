use crate::patterns::{step_mut, step_ref};

use slime_mir::*;

use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn with_table_diag<R>(
        &mut self,
        frame_idx: usize,
        table: &Place,
        handle: Option<HandleValue>,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        let res = self.inspect_target(&rt, span, |root, steps| {
            let Value::Table(ref tbl) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            match f(tbl) {
                Ok(v) => Ok(Ok(v)),
                Err(code) => {
                    let expected_gen = handle
                        .and_then(|h| tbl.slots.get(h.slot as usize))
                        .map_or(0, |e| e.gen);
                    Ok(Err((code, tbl.arena_id, tbl.len(), expected_gen)))
                }
            }
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((code, table_id, len, expected_gen)) => Err(self.record_table_code(
                table_id, len, expected_gen, handle, idx, code, span,
            )),
        }
    }
    pub(crate) fn with_table_mut_diag<R>(
        &mut self,
        frame_idx: usize,
        table: &Place,
        handle: Option<HandleValue>,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&mut TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        let res = self.mutate_target(&rt, span, |root, steps| {
            let Value::Table(ref mut tbl) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            match f(tbl) {
                Ok(v) => Ok(Ok(v)),
                Err(code) => {
                    let expected_gen = handle
                        .and_then(|h| tbl.slots.get(h.slot as usize))
                        .map_or(0, |e| e.gen);
                    Ok(Err((code, tbl.arena_id, tbl.len(), expected_gen)))
                }
            }
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((code, table_id, len, expected_gen)) => Err(self.record_table_code(
                table_id, len, expected_gen, handle, idx, code, span,
            )),
        }
    }
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn record_table_code(
        &mut self,
        table_id: u32,
        len: u32,
        expected_gen: u32,
        handle: Option<HandleValue>,
        idx: Option<u64>,
        code: TrapCode,
        span: Span,
    ) -> VmError {
        match (code, handle) {
            (TrapCode::WrongTable, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::WrongTable,
                table_id as u64,
                h.table_id as u64,
                "",
                span,
            ),
            (TrapCode::StaleHandle, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::Generation,
                pack_pair_u32(table_id, h.slot),
                pack_pair_u32(expected_gen, h.gen),
                "",
                span,
            ),
            (TrapCode::GenerationExhausted, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::GenerationExhausted,
                pack_pair_u32(table_id, h.slot),
                h.gen as u64,
                "",
                span,
            ),
            (TrapCode::AliasedPairMut, Some(h)) => self.record_trap(
                code,
                TrapOperandKind::AliasedPairMut,
                table_id as u64,
                h.slot as u64,
                "",
                span,
            ),
            (TrapCode::OutOfBounds, _) => self.record_trap(
                code,
                TrapOperandKind::Bounds,
                idx.unwrap_or(0),
                len as u64,
                "",
                span,
            ),
            _ => self.record_trap(code, TrapOperandKind::None, 0, 0, "", span),
        }
    }
    pub(crate) fn with_columns_diag<R>(
        &mut self,
        frame_idx: usize,
        columns: &Place,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        let res = self.inspect_target(&rt, span, |root, steps| {
            let Value::Columns(ref cols) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            Ok(f(cols).map_err(|code| (code, cols.len())))
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((TrapCode::OutOfBounds, len)) => Err(self.record_trap_err(
                TrapCode::OutOfBounds,
                TrapOperandKind::Bounds,
                idx.unwrap_or(0),
                len as u64,
                span,
            )),
            Err((code, _)) => Err(self.record_trap_err(code, TrapOperandKind::None, 0, 0, span)),
        }
    }
    pub(crate) fn with_columns_mut_diag<R>(
        &mut self,
        frame_idx: usize,
        columns: &Place,
        idx: Option<u64>,
        span: Span,
        f: impl FnOnce(&mut ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        let res = self.mutate_target(&rt, span, |root, steps| {
            let Value::Columns(ref mut cols) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            Ok(f(cols).map_err(|code| (code, cols.len())))
        })?;
        match res {
            Ok(v) => Ok(v),
            Err((TrapCode::OutOfBounds, len)) => Err(self.record_trap_err(
                TrapCode::OutOfBounds,
                TrapOperandKind::Bounds,
                idx.unwrap_or(0),
                len as u64,
                span,
            )),
            Err((code, _)) => Err(self.record_trap_err(code, TrapOperandKind::None, 0, 0, span)),
        }
    }
    pub(crate) fn with_table<R>(
        &self,
        frame_idx: usize,
        table: &Place,
        span: Span,
        f: impl FnOnce(&TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        self.inspect_target(&rt, span, |root, steps| {
            let Value::Table(ref tbl) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            f(tbl).map_err(|code| trap(code, code.as_str(), span))
        })
    }
    pub(crate) fn with_table_mut<R>(
        &mut self,
        frame_idx: usize,
        table: &Place,
        span: Span,
        f: impl FnOnce(&mut TableInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, table, span)?;
        self.mutate_target(&rt, span, |root, steps| {
            let Value::Table(ref mut tbl) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Table value".into()));
            };
            f(tbl).map_err(|code| trap(code, code.as_str(), span))
        })
    }
    pub(crate) fn with_columns<R>(
        &self,
        frame_idx: usize,
        columns: &Place,
        span: Span,
        f: impl FnOnce(&ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        self.inspect_target(&rt, span, |root, steps| {
            let Value::Columns(ref cols) = step_ref(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            f(cols).map_err(|code| trap(code, code.as_str(), span))
        })
    }
    pub(crate) fn with_columns_mut<R>(
        &mut self,
        frame_idx: usize,
        columns: &Place,
        span: Span,
        f: impl FnOnce(&mut ColumnsInstance) -> Result<R, TrapCode>,
    ) -> Result<R, VmError> {
        let rt = self.make_ref_target(frame_idx, columns, span)?;
        self.mutate_target(&rt, span, |root, steps| {
            let Value::Columns(ref mut cols) = step_mut(root, steps, span)? else {
                return Err(VmError::Runtime("expected Columns value".into()));
            };
            f(cols).map_err(|code| trap(code, code.as_str(), span))
        })
    }
    pub(crate) fn record_trap_err(
        &mut self,
        code: TrapCode,
        kind: TrapOperandKind,
        val0: u64,
        val1: u64,
        span: Span,
    ) -> VmError {
        self.record_trap(code, kind, val0, val1, "", span)
    }
}

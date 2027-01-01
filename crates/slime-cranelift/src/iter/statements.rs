//! Safe Cranelift IR lowering from verified `slime_mir::Function` to native code.
//!
//! Zero `unsafe` code lives in this module. All generated functions obey the single
//! uniform C ABI defined in [`crate::trampoline::JitFn`]:
//! `extern "C" fn(ctx: *mut JitContext, args: *const u64, ret: *mut u8) -> u32`.


use cranelift_codegen::ir::{
    types, InstBuilder,
};
use slime_mir::{Statement, Type};

use crate::layout::type_size_abi;


use crate::lower::imports::Helper;
use crate::lower::*;

impl<'a, 'f> FnLowerer<'a, 'f> {
    pub(crate) fn lower_collection_stmt(
        &mut self,
        _block: &slime_mir::BasicBlock, _stmt_idx: usize, stmt: &Statement,
    ) -> Result<bool, String> {
        match stmt {
            Statement::TableReserve { table, additional, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (add_val, _) = self.eval_operand_scalar(additional, *span)?;
                let call = self.runtime_call(
                    Helper::TableReserve,
                    &[self.ctx_ptr, tbl_handle, add_val],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::TableSet { table, handle, value, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, *span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, *span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableSet,
                    &[self.ctx_ptr, tbl_handle, h_addr, v_addr, v_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::TableSetAt { table, dense_index, value, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (idx_val, _) = self.eval_operand_scalar(dense_index, *span)?;
                let (v_addr, v_ty) = self.eval_operand_temp(value, *span)?;
                let v_len = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &v_ty)? as i64);
                let call = self.runtime_call(
                    Helper::TableSetAt,
                    &[self.ctx_ptr, tbl_handle, idx_val, v_addr, v_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::TableRemove { table, handle, dst, span } => {
                self.lower_table_remove(false, table, handle, dst.as_ref(), *span)?;
                Ok(false)
            }

            Statement::TableSwapRemove { table, handle, dst, span } => {
                self.lower_table_remove(true, table, handle, dst.as_ref(), *span)?;
                Ok(false)
            }

            Statement::TableTake { table, handle, swap, dst, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (h_addr, _) = self.eval_operand_temp(handle, *span)?;
                let (dst_addr, dst_ty) = self.compute_place_addr(dst, *span)?;
                let dlen = self.builder.ins().iconst(types::I32, type_size_abi(self.module, &dst_ty)? as i64);
                let swap_flag = self.builder.ins().iconst(types::I32, i64::from(*swap));
                let take = self.runtime_call(
                    Helper::TableTake,
                    &[self.ctx_ptr, tbl_handle, h_addr, dst_addr, dlen, swap_flag],
                )?;
                let status = self.builder.inst_results(take)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::TableRetainMut { table, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::TableRetainMut,
                    &[self.ctx_ptr, tbl_handle, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::TablePairMut { table, handle_a, handle_b, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (ha_addr, _) = self.eval_operand_temp(handle_a, *span)?;
                let (hb_addr, _) = self.eval_operand_temp(handle_b, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::TablePairMut,
                    &[self.ctx_ptr, tbl_handle, ha_addr, hb_addr, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::TableForEachPairMut { table, callback, extra_args, span } => {
                let tbl_handle = self.load_table_handle(table, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::TableForEachPairMut,
                    &[self.ctx_ptr, tbl_handle, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsReserve { columns, additional, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (add_v, _) = self.eval_operand_scalar(additional, *span)?;
                let call = self.runtime_call(Helper::ColumnsReserve, &[self.ctx_ptr, ch, add_v])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsClear { columns, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let call = self.runtime_call(Helper::ColumnsClear, &[self.ctx_ptr, ch])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsPush { columns, value, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (vaddr, vty) = self.eval_operand_temp(value, *span)?;
                let vsz = type_size_abi(self.module, &vty)?;
                let vlen = self.builder.ins().iconst(types::I32, vsz as i64);
                let call = self.runtime_call(Helper::ColumnsPush, &[self.ctx_ptr, ch, vaddr, vlen])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsSetAt { columns, index, value, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (idx_v, _) = self.eval_operand_scalar(index, *span)?;
                let (vaddr, vty) = self.eval_operand_temp(value, *span)?;
                let vsz = type_size_abi(self.module, &vty)?;
                let vlen = self.builder.ins().iconst(types::I32, vsz as i64);
                let call = self.runtime_call(Helper::ColumnsSetAt, &[self.ctx_ptr, ch, idx_v, vaddr, vlen])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsPop { columns, dst, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (out_ptr, out_len) = self.columns_removed_dst(dst.as_ref(), *span)?;
                let call = self.runtime_call(Helper::ColumnsPop, &[self.ctx_ptr, ch, out_ptr, out_len])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsRemove { columns, index, dst, span }
            | Statement::ColumnsSwapRemove { columns, index, dst, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (idx_v, _) = self.eval_operand_scalar(index, *span)?;
                let (out_ptr, out_len) = self.columns_removed_dst(dst.as_ref(), *span)?;
                let helper = if matches!(stmt, Statement::ColumnsSwapRemove { .. }) {
                    Helper::ColumnsSwapRemove
                } else {
                    Helper::ColumnsRemove
                };
                let call = self.runtime_call(helper, &[self.ctx_ptr, ch, idx_v, out_ptr, out_len])?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsRetainMut { columns, callback, extra_args, span } => {
                let ch = self.load_columns_handle(columns, *span)?;
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let call = self.runtime_call(
                    Helper::ColumnsRetainMut,
                    &[self.ctx_ptr, ch, cb_id, extra_ptr, extra_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            Statement::ColumnsWithAt {
                columns,
                index,
                mutable,
                callback,
                extra_args,
                dst,
                span,
            } => {
                let (ch, idx_v, id_ptr) = if matches!(place_ty(self.module, self.func, columns)?, Type::Table(_)) {
                    let ch = self.load_table_handle(columns, *span)?;
                    let (id_ptr, _) = self.eval_operand_temp(index, *span)?;
                    (ch, self.builder.ins().iconst(types::I32, 0), id_ptr)
                } else {
                    let ch = self.load_columns_handle(columns, *span)?;
                    let (i, _) = self.eval_operand_scalar(index, *span)?;
                    (ch, i, self.builder.ins().iconst(types::I64, 0))
                };
                let mut_v = self.builder.ins().iconst(types::I32, i64::from(*mutable));
                let cb_id = self.builder.ins().iconst(types::I32, callback.0 as i64);
                let (extra_ptr, extra_len) = self.pack_args_buf(extra_args, *span)?;
                let (out_ptr, out_len) = self.columns_removed_dst(dst.as_ref(), *span)?;
                let call = self.runtime_call(
                    Helper::ColumnsWithAt,
                    &[self.ctx_ptr, ch, idx_v, id_ptr, mut_v, cb_id, extra_ptr, extra_len, out_ptr, out_len],
                )?;
                let status = self.builder.inst_results(call)[0];
                self.emit_check_status(status, *span)?;
                Ok(false)
            }

            _ => unreachable!("statement routed to wrong operation group"),
        }
    }
}

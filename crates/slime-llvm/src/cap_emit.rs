//! Selective native LLVM IR emission for v0.0.7 capability calls (`Clock`, `Fs`, `Net`, `Db`).
//!
//! Emits declarations ONLY for `@slime_cap_*` runtime symbols actually referenced by
//! `Statement::CapabilityCall` in `Target::Native` modules (`0 B` for pure/Wasm programs).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_mir::{Module, Operand, Place, Statement, TrapCode, Type};

use crate::emit::{llvm_type, CodegenError, FnEmitter, Target};

/// Returns the native C ABI symbol name for a supported `(cap, method)` call.
pub(crate) fn native_cap_symbol(cap: &str, method: &str) -> Option<&'static str> {
    Some(match (cap, method) {
        ("Clock", "now_ns") => "slime_cap_clock_now_ns",
        ("Clock", "unix_ms") => "slime_cap_clock_unix_ms",
        ("Clock", "delta_secs") => "slime_cap_clock_delta_secs",
        ("Clock", "sleep_until_ns") => "slime_cap_clock_sleep_until_ns",
        ("Clock", "poll_ready_timers") => "slime_cap_clock_poll_ready_timers",

        ("Fs", "open") => "slime_cap_fs_open",
        ("Fs", "file_read") => "slime_cap_fs_file_read",
        ("Fs", "file_write") => "slime_cap_fs_file_write",
        ("Fs", "file_sync") => "slime_cap_fs_file_sync",
        ("Fs", "file_close") => "slime_cap_fs_file_close",
        ("Fs", "stat") => "slime_cap_fs_stat",
        ("Fs", "rename") => "slime_cap_fs_rename",
        ("Fs", "sync_dir") => "slime_cap_fs_sync_dir",
        ("Fs", "remove") => "slime_cap_fs_remove",
        ("Fs", "mkdir_all") => "slime_cap_fs_mkdir_all",

        ("Net", "tcp_listen") => "slime_cap_net_tcp_listen",
        ("Net", "tcp_connect") => "slime_cap_net_tcp_connect",
        ("Net", "tcplistener_local_addr") => "slime_cap_net_tcplistener_local_addr",
        ("Net", "tcplistener_accept") => "slime_cap_net_tcplistener_accept",
        ("Net", "tcplistener_close") => "slime_cap_net_tcplistener_close",
        ("Net", "tcpstream_read") => "slime_cap_net_tcpstream_read",
        ("Net", "tcpstream_write") => "slime_cap_net_tcpstream_write",
        ("Net", "tcpstream_poll_ready") => "slime_cap_net_tcpstream_poll_ready",
        ("Net", "tcpstream_shutdown_write") => "slime_cap_net_tcpstream_shutdown_write",
        ("Net", "tcpstream_close") => "slime_cap_net_tcpstream_close",

        ("Db", "open") => "slime_cap_db_open",
        ("Db", "dbconn_prepare") => "slime_cap_db_dbconn_prepare",
        ("Db", "dbconn_begin_tx") => "slime_cap_db_dbconn_begin_tx",
        ("Db", "dbconn_set_busy_deadline") => "slime_cap_db_dbconn_set_busy_deadline",
        ("Db", "dbconn_schema_version") => "slime_cap_db_dbconn_schema_version",
        ("Db", "dbconn_close") => "slime_cap_db_dbconn_close",
        ("Db", "dbstmt_bind_i64") => "slime_cap_db_dbstmt_bind_i64",
        ("Db", "dbstmt_bind_f64") => "slime_cap_db_dbstmt_bind_f64",
        ("Db", "dbstmt_bind_text") => "slime_cap_db_dbstmt_bind_text",
        ("Db", "dbstmt_bind_blob") => "slime_cap_db_dbstmt_bind_blob",
        ("Db", "dbstmt_bind_null") => "slime_cap_db_dbstmt_bind_null",
        ("Db", "dbstmt_query") => "slime_cap_db_dbstmt_query",
        ("Db", "dbstmt_exec") => "slime_cap_db_dbstmt_exec",
        ("Db", "dbstmt_finalize") => "slime_cap_db_dbstmt_finalize",
        ("Db", "dbtx_commit") => "slime_cap_db_dbtx_commit",
        ("Db", "dbtx_rollback") => "slime_cap_db_dbtx_rollback",
        ("Db", "dbrows_col_count") => "slime_cap_db_dbrows_col_count",
        ("Db", "dbrows_row_count") => "slime_cap_db_dbrows_row_count",
        ("Db", "dbrows_col_name") => "slime_cap_db_dbrows_col_name_ptr",
        ("Db", "dbrows_cell_type") => "slime_cap_db_dbrows_cell_type",
        ("Db", "dbrows_cell_i64") => "slime_cap_db_dbrows_cell_i64",
        ("Db", "dbrows_cell_f64") => "slime_cap_db_dbrows_cell_f64",
        ("Db", "dbrows_cell_bytes") => "slime_cap_db_dbrows_cell_bytes_ptr",
        ("Db", "dbrows_free") => "slime_cap_db_dbrows_free",
        _ => return None,
    })
}

/// Emits `declare` lines only for `@slime_cap_*` symbols referenced by `m` on `Target::Native`.
pub(crate) fn emit_declarations(out: &mut String, m: &Module, target: Target) {
    if target != Target::Native {
        return;
    }
    let mut syms = BTreeSet::new();
    for f in &m.functions {
        for b in &f.blocks {
            for s in &b.stmts {
                if let Statement::CapabilityCall { cap, method, .. } = s {
                    if let Some(sym) = native_cap_symbol(cap, method) {
                        syms.insert(sym);
                    }
                }
            }
        }
    }
    if syms.is_empty() {
        return;
    }
    for sym in syms {
        let sig = match sym {
            "slime_cap_clock_now_ns" | "slime_cap_clock_unix_ms" | "slime_cap_clock_poll_ready_timers" => {
                "declare i64 @".to_owned() + sym + "() nounwind"
            }
            "slime_cap_clock_delta_secs" => format!("declare float @{sym}() nounwind"),
            "slime_cap_clock_sleep_until_ns" => format!("declare i64 @{sym}(i64) nounwind"),

            "slime_cap_fs_open" => format!("declare i32 @{sym}(ptr, i64, i32, ptr) nounwind"),
            "slime_cap_fs_file_read" | "slime_cap_fs_file_write" => {
                format!("declare i32 @{sym}(i64, ptr, i64, ptr) nounwind")
            }
            "slime_cap_fs_file_sync" | "slime_cap_fs_file_close" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_fs_stat" => format!("declare i32 @{sym}(ptr, i64, ptr) nounwind"),
            "slime_cap_fs_rename" => format!("declare i32 @{sym}(ptr, i64, ptr, i64) nounwind"),
            "slime_cap_fs_sync_dir" | "slime_cap_fs_remove" | "slime_cap_fs_mkdir_all" => {
                format!("declare i32 @{sym}(ptr, i64) nounwind")
            }

            "slime_cap_net_tcp_listen" => format!("declare i32 @{sym}(i32, i32, ptr) nounwind"),
            "slime_cap_net_tcp_connect" => format!("declare i32 @{sym}(i32, i32, i64, ptr) nounwind"),
            "slime_cap_net_tcplistener_local_addr" => format!("declare i32 @{sym}(i64, ptr) nounwind"),
            "slime_cap_net_tcplistener_accept" => format!("declare i32 @{sym}(i64, i64, ptr, ptr) nounwind"),
            "slime_cap_net_tcplistener_close" | "slime_cap_net_tcpstream_shutdown_write" | "slime_cap_net_tcpstream_close" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_net_tcpstream_read" | "slime_cap_net_tcpstream_write" => {
                format!("declare i32 @{sym}(i64, ptr, i64, i64, ptr) nounwind")
            }
            "slime_cap_net_tcpstream_poll_ready" => format!("declare i32 @{sym}(i64, i32, i64, ptr) nounwind"),

            "slime_cap_db_open" => format!("declare i32 @{sym}(ptr, i64, i64, ptr) nounwind"),
            "slime_cap_db_dbconn_prepare" => format!("declare i32 @{sym}(i64, ptr, i64, ptr) nounwind"),
            "slime_cap_db_dbconn_begin_tx" => format!("declare i32 @{sym}(i64, i64, ptr) nounwind"),
            "slime_cap_db_dbconn_set_busy_deadline" => format!("declare i32 @{sym}(i64, i64) nounwind"),
            "slime_cap_db_dbconn_schema_version" => format!("declare i32 @{sym}(i64, ptr) nounwind"),
            "slime_cap_db_dbconn_close" | "slime_cap_db_dbstmt_finalize" | "slime_cap_db_dbtx_commit" | "slime_cap_db_dbtx_rollback" | "slime_cap_db_dbrows_free" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_db_dbstmt_bind_i64" => format!("declare i32 @{sym}(i64, i32, i64) nounwind"),
            "slime_cap_db_dbstmt_bind_f64" => format!("declare i32 @{sym}(i64, i32, double) nounwind"),
            "slime_cap_db_dbstmt_bind_text" | "slime_cap_db_dbstmt_bind_blob" => {
                format!("declare i32 @{sym}(i64, i32, ptr, i64) nounwind")
            }
            "slime_cap_db_dbstmt_bind_null" => format!("declare i32 @{sym}(i64, i32) nounwind"),
            "slime_cap_db_dbstmt_query" | "slime_cap_db_dbstmt_exec" => {
                format!("declare i32 @{sym}(i64, i64, ptr) nounwind")
            }
            "slime_cap_db_dbrows_col_count" | "slime_cap_db_dbrows_row_count" => {
                format!("declare i32 @{sym}(i64) nounwind")
            }
            "slime_cap_db_dbrows_col_name_ptr" => format!("declare i32 @{sym}(i64, i32, ptr, ptr) nounwind"),
            "slime_cap_db_dbrows_cell_type" | "slime_cap_db_dbrows_cell_i64" | "slime_cap_db_dbrows_cell_f64" => {
                format!("declare i32 @{sym}(i64, i32, i32, ptr) nounwind")
            }
            "slime_cap_db_dbrows_cell_bytes_ptr" => {
                format!("declare i32 @{sym}(i64, i32, i32, ptr, ptr) nounwind")
            }
            _ => continue,
        };
        let _ = writeln!(out, "{sig}");
    }
    let _ = writeln!(out);
}

impl<'a> FnEmitter<'a> {
    fn cap_slice_parts(&mut self, op: &Operand) -> Result<(String, String), CodegenError> {
        let (val, ty) = self.eval_operand(op)?;
        let header = match ty {
            Type::Ref { .. } => {
                let loaded = self.next_tmp();
                let _ = writeln!(self.out, "  {loaded} = load %slime.Slice, ptr {val}");
                loaded
            }
            Type::Slice { .. } => val,
            other => {
                return Err(CodegenError::new(format!(
                    "expected slice operand for capability call, got {other:?}"
                )));
            }
        };
        let p = self.next_tmp();
        let l = self.next_tmp();
        let _ = writeln!(self.out, "  {p} = extractvalue %slime.Slice {header}, 0");
        let _ = writeln!(self.out, "  {l} = extractvalue %slime.Slice {header}, 1");
        Ok((p, l))
    }

    fn cap_sockaddr_parts(&mut self, op: &Operand) -> Result<(String, String), CodegenError> {
        let (val, _) = self.eval_operand(op)?;
        let ip = self.next_tmp();
        let port = self.next_tmp();
        let _ = writeln!(self.out, "  {ip} = extractvalue {{ i32, i32 }} {val}, 0");
        let _ = writeln!(self.out, "  {port} = extractvalue {{ i32, i32 }} {val}, 1");
        Ok((ip, port))
    }

    fn cap_store_result_unit(&mut self, dst: &Place, rc: &str) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, super::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Result enum destination"));
        };
        let ety = format!("%enum.E{}", eid.0);
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_err = self.next_tmp();
        let l_err = self.next_lbl("cap_err");
        let l_done = self.next_lbl("cap_done");
        let _ = writeln!(self.out, "  {is_err} = icmp ne i32 {rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_err}, label %{l_err}, label %{l_done}");
        let _ = writeln!(self.out, "{l_err}:");
        let tag_p = self.next_tmp();
        let pay_p = self.next_tmp();
        let rc64 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {rc64} = zext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_p}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    fn cap_store_result_scalar(
        &mut self,
        dst: &Place,
        rc: &str,
        out_slot: &str,
        ok_llvm_ty: &str,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, super::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Result enum destination"));
        };
        let ety = format!("%enum.E{}", eid.0);
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_err = self.next_tmp();
        let l_ok = self.next_lbl("cap_ok");
        let l_err = self.next_lbl("cap_err");
        let l_done = self.next_lbl("cap_done");
        let _ = writeln!(self.out, "  {is_err} = icmp ne i32 {rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_err}, label %{l_err}, label %{l_ok}");
        let _ = writeln!(self.out, "{l_ok}:");
        let val = self.next_tmp();
        let _ = writeln!(self.out, "  {val} = load {ok_llvm_ty}, ptr {out_slot}");
        let pay_ok = self.next_tmp();
        let _ = writeln!(self.out, "  {pay_ok} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let word = match ok_llvm_ty {
            "i64" => val,
            "i32" => {
                let z = self.next_tmp();
                let _ = writeln!(self.out, "  {z} = zext i32 {val} to i64");
                z
            }
            "double" => {
                let b = self.next_tmp();
                let _ = writeln!(self.out, "  {b} = bitcast double {val} to i64");
                b
            }
            _ => val,
        };
        let _ = writeln!(self.out, "  store i64 {word}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_err}:");
        let tag_p = self.next_tmp();
        let pay_e = self.next_tmp();
        let rc64 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_e} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {rc64} = zext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_e}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    fn cap_store_result_ok_writer(
        &mut self,
        dst: &Place,
        rc: &str,
        write_ok: impl FnOnce(&mut Self, &str) -> Result<(), CodegenError>,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, super::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Result enum destination"));
        };
        let ety = format!("%enum.E{}", eid.0);
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_err = self.next_tmp();
        let l_ok = self.next_lbl("cap_ok");
        let l_err = self.next_lbl("cap_err");
        let l_done = self.next_lbl("cap_done");
        let _ = writeln!(self.out, "  {is_err} = icmp ne i32 {rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_err}, label %{l_err}, label %{l_ok}");
        let _ = writeln!(self.out, "{l_ok}:");
        let pay_ok = self.next_tmp();
        let _ = writeln!(self.out, "  {pay_ok} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        write_ok(self, &pay_ok)?;
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_err}:");
        let tag_p = self.next_tmp();
        let pay_e = self.next_tmp();
        let rc64 = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_e} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        let _ = writeln!(self.out, "  {rc64} = zext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_e}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    fn cap_alloc_slot(&mut self, lty: &str) -> String {
        let s = self.next_tmp();
        let _ = writeln!(self.scratch, "  {s} = alloca {lty}");
        s
    }

    fn cap_fill_byte_table(
        &mut self,
        pay_ok: &str,
        dst_enum_ty: &Type,
        ptr_slot: &str,
        len_slot: &str,
    ) -> Result<(), CodegenError> {
        let Type::Enum(eid) = dst_enum_ty else {
            return Err(CodegenError::new("expected Result<Table, E> enum"));
        };
        let Some(ok_ty) = self.m.enums[eid.0 as usize]
            .variants
            .first()
            .and_then(|v| v.payload.first())
        else {
            return Err(CodegenError::new("missing Ok payload on Result enum"));
        };
        let Type::Table(tid) = *ok_ty else {
            return Err(CodegenError::new(format!("expected Table Ok payload, got {ok_ty:?}")));
        };
        let row_lty = llvm_type(self.m, &self.m.table_types[tid.0 as usize].elem_ty);
        let data = self.next_tmp();
        let len = self.next_tmp();
        let cap32 = self.next_tmp();
        let tbl = self.next_tmp();
        let i_slot = self.cap_alloc_slot("i64");
        let _ = writeln!(self.out, "  {data} = load ptr, ptr {ptr_slot}");
        let _ = writeln!(self.out, "  {len} = load i64, ptr {len_slot}");
        let _ = writeln!(self.out, "  {cap32} = trunc i64 {len} to i32");
        let _ = writeln!(
            self.out,
            "  {tbl} = call %slime.Table @__slime_tbl{}_new(i32 {}, i32 {cap32})",
            tid.0, tid.0
        );
        let _ = writeln!(self.out, "  store %slime.Table {tbl}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  store i64 0, ptr {i_slot}");
        let l_hd = self.next_lbl("cb_hd");
        let l_bd = self.next_lbl("cb_bd");
        let l_dn = self.next_lbl("cb_dn");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_hd}:");
        let iv = self.next_tmp();
        let cond = self.next_tmp();
        let _ = writeln!(self.out, "  {iv} = load i64, ptr {i_slot}");
        let _ = writeln!(self.out, "  {cond} = icmp ult i64 {iv}, {len}");
        let _ = writeln!(self.out, "  br i1 {cond}, label %{l_bd}, label %{l_dn}");
        let _ = writeln!(self.out, "{l_bd}:");
        let bp = self.next_tmp();
        let b8 = self.next_tmp();
        let bval = if row_lty == "i8" {
            let _ = writeln!(self.out, "  {bp} = getelementptr i8, ptr {data}, i64 {iv}");
            let _ = writeln!(self.out, "  {b8} = load i8, ptr {bp}");
            b8
        } else {
            let ext = self.next_tmp();
            let _ = writeln!(self.out, "  {bp} = getelementptr i8, ptr {data}, i64 {iv}");
            let _ = writeln!(self.out, "  {b8} = load i8, ptr {bp}");
            let _ = writeln!(self.out, "  {ext} = zext i8 {b8} to {row_lty}");
            ext
        };
        let _ = writeln!(
            self.out,
            "  call %slime.Handle @__slime_tbl{}_insert(ptr {pay_ok}, {row_lty} {bval})",
            tid.0
        );
        let ni = self.next_tmp();
        let _ = writeln!(self.out, "  {ni} = add i64 {iv}, 1");
        let _ = writeln!(self.out, "  store i64 {ni}, ptr {i_slot}");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_dn}:");
        Ok(())
    }

    pub(crate) fn emit_native_cap_call(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Operand],
        dst: Option<&Place>,
    ) -> Result<bool, CodegenError> {
        let Some(sym) = native_cap_symbol(cap, method) else {
            return Ok(false);
        };
        match (cap, method) {
            ("Clock", "now_ns" | "unix_ms" | "poll_ready_timers") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, super::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "delta_secs") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call float @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, super::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "sleep_until_ns") => {
                let (dl, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}(i64 {dl})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, super::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }

            ("Fs", "open") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let (mode, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, i32 {mode}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Fs", "file_read" | "file_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let out_n = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, ptr {out_n})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_n, "i64")?;
                }
            }
            ("Fs", "file_sync" | "file_close") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Fs", "stat") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let meta = self.cap_alloc_slot("[4 x i64]");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {meta})");
                if let Some(d) = dst {
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        let _ = writeln!(
                            this.out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr {pay_ok}, ptr {meta}, i64 32, i1 false)"
                        );
                        Ok(())
                    })?;
                }
            }
            ("Fs", "rename") => {
                let (ap, al) = self.cap_slice_parts(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ap}, i64 {al}, ptr {bp}, i64 {bl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Fs", "sync_dir" | "remove" | "mkdir_all") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }

            ("Net", "tcp_listen") => {
                let (ip, port) = self.cap_sockaddr_parts(&args[0])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i32 {ip}, i32 {port}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "tcp_connect") => {
                let (ip, port) = self.cap_sockaddr_parts(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i32 {ip}, i32 {port}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "tcplistener_local_addr") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_a = self.cap_alloc_slot("[2 x i32]");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_a})");
                if let Some(d) = dst {
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        let _ = writeln!(
                            this.out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr {pay_ok}, ptr {out_a}, i64 8, i1 false)"
                        );
                        Ok(())
                    })?;
                }
            }
            ("Net", "tcplistener_accept") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_s = self.cap_alloc_slot("i64");
                let out_a = self.cap_alloc_slot("[2 x i32]");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {dl}, ptr {out_s}, ptr {out_a})");
                if let Some(d) = dst {
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        let s = this.next_tmp();
                        let ap = this.next_tmp();
                        let _ = writeln!(this.out, "  {s} = load i64, ptr {out_s}");
                        let _ = writeln!(this.out, "  store i64 {s}, ptr {pay_ok}");
                        let _ = writeln!(this.out, "  {ap} = getelementptr i8, ptr {pay_ok}, i64 8");
                        let _ = writeln!(
                            this.out,
                            "  call void @llvm.memcpy.p0.p0.i64(ptr {ap}, ptr {out_a}, i64 8, i1 false)"
                        );
                        Ok(())
                    })?;
                }
            }
            ("Net", "tcplistener_close" | "tcpstream_shutdown_write" | "tcpstream_close") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Net", "tcpstream_read" | "tcpstream_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let (dl, _) = self.eval_operand(&args[2])?;
                let out_n = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, i64 {dl}, ptr {out_n})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_n, "i64")?;
                }
            }
            ("Net", "tcpstream_poll_ready") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (interest, _) = self.eval_operand(&args[1])?;
                let (dl, _) = self.eval_operand(&args[2])?;
                let out_ev = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {interest}, i64 {dl}, ptr {out_ev})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_ev, "i32")?;
                }
            }

            ("Db", "open") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Db", "dbconn_prepare") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (sp, sl) = self.cap_slice_parts(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {sp}, i64 {sl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Db", "dbconn_begin_tx" | "dbstmt_query" | "dbstmt_exec") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Db", "dbconn_set_busy_deadline") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (dl, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {dl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbconn_schema_version") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_v = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "i64")?;
                }
            }
            ("Db", "dbconn_close" | "dbstmt_finalize" | "dbtx_commit" | "dbtx_rollback" | "dbrows_free") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_i64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let (val, _) = self.eval_operand(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx}, i64 {val})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_f64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let (val, _) = self.eval_operand(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx}, double {val})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_text" | "dbstmt_bind_blob") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let (bp, bl) = self.cap_slice_parts(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx}, ptr {bp}, i64 {bl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbstmt_bind_null") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (idx, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {idx})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Db", "dbrows_col_count" | "dbrows_row_count") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, super::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Db", "dbrows_col_name") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (col, _) = self.eval_operand(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {col}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        this.cap_fill_byte_table(pay_ok, &dty, &out_p, &out_l)
                    })?;
                }
            }
            ("Db", "dbrows_cell_type") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_t = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_t})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_t, "i32")?;
                }
            }
            ("Db", "dbrows_cell_i64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_v = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "i64")?;
                }
            }
            ("Db", "dbrows_cell_f64") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_v = self.cap_alloc_slot("double");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "double")?;
                }
            }
            ("Db", "dbrows_cell_bytes") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (row, _) = self.eval_operand(&args[1])?;
                let (col, _) = self.eval_operand(&args[2])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        this.cap_fill_byte_table(pay_ok, &dty, &out_p, &out_l)
                    })?;
                }
            }
            _ => {
                let _ = TrapCode::MissingCapability;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn place_ty_for_cap(&self, dst: &Place) -> Result<Type, CodegenError> {
        slime_mir::place_type(self.m, self.f, dst)
            .map(|(t, _)| t)
            .map_err(|e| CodegenError::new(format!("capability dst type error: {e}")))
    }
}

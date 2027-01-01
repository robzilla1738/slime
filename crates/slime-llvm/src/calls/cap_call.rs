use super::super::*;
use super::cap_symbols::native_cap_symbol;

impl<'a> FnEmitter<'a> {
    pub(crate) fn emit_native_cap_call(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Operand],
        dst: Option<&Place>,
    ) -> Result<bool, CodegenError> {
        if cap == "Console" && method == "eprintln" {
            let (pp, pl) = self.cap_slice_parts(&args[0])?;
            let _ = writeln!(self.out, "  call void @__slime_eprintln_raw(ptr {pp}, i64 {pl})");
            return Ok(true);
        }
        if cap == "Db" && method == "barrier" {
            if self.fault_inject {
                let (bp, bl) = self.cap_slice_parts(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @slime_cap_db_barrier(ptr {bp}, i64 {bl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
                return Ok(true);
            }
            // Default release builds omit fault-injection barrier symbols completely.
            if let Some(d) = dst {
                let (dst_ptr, dst_ty) = self.place_address(d, crate::emit::view::Access::Write)?;
                if let Type::Enum(eid) = dst_ty {
                    let _ = writeln!(self.out, "  store %enum.E{} zeroinitializer, ptr {dst_ptr}", eid.0);
                }
            }
            return Ok(true);
        }
        let Some(sym) = native_cap_symbol(cap, method) else {
            return Ok(false);
        };
        if sym.starts_with("slime_cap_net_h3_") {
            self.emit_h3_call(sym, args, dst)?;
            return Ok(true);
        }
        match (cap, method) {
            ("Clock", "now_ns" | "unix_ms" | "poll_ready_timers") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "delta_secs") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call float @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "sleep_until_ns" | "deadline_after_ns") => {
                let (dl, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}(i64 {dl})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Clock", "is_expired") => {
                let (dl, _) = self.eval_operand(&args[0])?;
                let r8 = self.next_tmp();
                let r1 = self.next_tmp();
                let _ = writeln!(self.out, "  {r8} = call i8 @{sym}(i64 {dl})");
                let _ = writeln!(self.out, "  {r1} = icmp ne i8 {r8}, 0");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r1);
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
            ("Fs", "exists") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let out = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {out})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out, "i32")?;
                }
            }
            ("Fs", "read_bytes") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_fs_free_buf")?;
                } else {
                    let buf = self.next_tmp();
                    let _ = writeln!(self.out, "  {buf} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_fs_free_buf(ptr {buf})");
                }
            }
            ("Fs", "rename" | "write_atomic") => {
                let (ap, al) = self.cap_slice_parts(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ap}, i64 {al}, ptr {bp}, i64 {bl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Fs", "sync_dir" | "remove" | "mkdir_all" | "mkdir_p") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Fs", "read_dir") => {
                let (pp, pl) = self.cap_slice_parts(&args[0])?;
                let out_names = self.cap_alloc_slot("ptr");
                let out_count = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {pp}, i64 {pl}, ptr {out_names}, ptr {out_count})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        this.cap_fill_string_vec_table(pay_ok, &dty, &out_names, &out_count)
                    })?;
                } else {
                    let l_ok = self.next_lbl("rd_drop_ok");
                    let l_dn = self.next_lbl("rd_drop_dn");
                    let ok = self.next_tmp();
                    let _ = writeln!(self.out, "  {ok} = icmp eq i32 {rc}, 0");
                    let _ = writeln!(self.out, "  br i1 {ok}, label %{l_ok}, label %{l_dn}");
                    let _ = writeln!(self.out, "{l_ok}:");
                    let np = self.next_tmp();
                    let nc = self.next_tmp();
                    let _ = writeln!(self.out, "  {np} = load ptr, ptr {out_names}");
                    let _ = writeln!(self.out, "  {nc} = load i64, ptr {out_count}");
                    let _ = writeln!(self.out, "  call void @slime_cap_fs_free_names(ptr {np}, i64 {nc})");
                    let _ = writeln!(self.out, "  br label %{l_dn}");
                    let _ = writeln!(self.out, "{l_dn}:");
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
            ("Net", "tcp_listen_addr") => {
                let (ap, al) = self.cap_slice_parts(&args[0])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ap}, i64 {al}, ptr {out_h})");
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
            ("Net", "tcp_connect_host") => {
                let (hp, hl) = self.cap_slice_parts(&args[0])?;
                let (port, _) = self.eval_operand(&args[1])?;
                let (dl, _) = self.eval_operand(&args[2])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {hp}, i64 {hl}, i32 {port}, i64 {dl}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "tcp_connect_host_phased") => {
                let (hp, hl) = self.cap_slice_parts(&args[0])?;
                let (port, _) = self.eval_operand(&args[1])?;
                let (dns_dl, _) = self.eval_operand(&args[2])?;
                let (conn_to, _) = self.eval_operand(&args[3])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {hp}, i64 {hl}, i32 {port}, i64 {dns_dl}, i64 {conn_to}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Net", "resolve_host") => {
                let (hp, hl) = self.cap_slice_parts(&args[0])?;
                let out_a = self.cap_alloc_slot("[2 x i32]");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {hp}, i64 {hl}, ptr {out_a})");
                if let Some(d) = dst {
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        let _ = writeln!(this.out, "  call void @llvm.memcpy.p0.p0.i64(ptr {pay_ok}, ptr {out_a}, i64 8, i1 false)");
                        Ok(())
                    })?;
                }
            }
            ("Net", "tcplistener_local_addr" | "tcpstream_peer_addr") => {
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
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Db", "dbrows_col_name") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (col, _) = self.eval_operand(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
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
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {row}, i32 {col}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    self.cap_store_result_ok_writer(d, &rc, |this, pay_ok| {
                        this.cap_fill_byte_table(pay_ok, &dty, &out_p, &out_l)
                    })?;
                }
            }
            ("Db", "canon_json") => {
                let (ip, il) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ip}, i64 {il}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_db_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_db_free_buf(ptr {bp})");
                }
            }
            ("Db", "dbconn_last_error_detail") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let buf = self.cap_alloc_slot("[512 x i8]");
                let out_l = self.cap_alloc_slot("i64");
                let out_p = self.cap_alloc_slot("ptr");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let _ = writeln!(self.out, "  store ptr {buf}, ptr {out_p}");
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, ptr {buf}, i64 512, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
            }

            ("Process", "arg_count") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Process", "arg") => {
                let (idx, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let _ = writeln!(self.out, "  call i32 @{sym}(i32 {idx}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
            }
            ("Process", "env") => {
                let (np, nl) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {np}, i64 {nl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_option_bytes(d, &rc, &out_p, &out_l)?;
                }
            }
            ("Process", "install_shutdown_signals") => {
                let _ = writeln!(self.out, "  call void @{sym}()");
            }
            ("Process", "install_signals") => {
                let (opts, _) = self.eval_operand(&args[0])?;
                let _ = writeln!(self.out, "  call void @{sym}(i32 {opts})");
            }
            ("Process", "shutdown_requested" | "shutdown_escalated") => {
                let r8 = self.next_tmp();
                let r1 = self.next_tmp();
                let _ = writeln!(self.out, "  {r8} = call i8 @{sym}()");
                let _ = writeln!(self.out, "  {r1} = icmp ne i8 {r8}, 0");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r1);
                }
            }
            ("Process", "poll_signal" | "shutdown_count" | "shutdown_reason" | "shutdown_phase") => {
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}()");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Process", "wait_signal") => {
                let (ms, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {ms})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Process", "signal_count") => {
                let (sig, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i32 {sig})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Process", "set_shutdown_phase") => {
                let (ph, _) = self.eval_operand(&args[0])?;
                let _ = writeln!(self.out, "  call void @{sym}(i32 {ph})");
            }
            ("Process", "mark_stopped") => {
                let (reason, _) = self.eval_operand(&args[0])?;
                let (code, _) = self.eval_operand(&args[1])?;
                let (to_b, _) = self.eval_operand(&args[2])?;
                let to8 = self.next_tmp();
                let _ = writeln!(self.out, "  {to8} = zext i1 {to_b} to i8");
                let (done, _) = self.eval_operand(&args[3])?;
                let (canc, _) = self.eval_operand(&args[4])?;
                let _ = writeln!(
                    self.out,
                    "  call void @{sym}(i32 {reason}, i32 {code}, i8 {to8}, i64 {done}, i64 {canc})"
                );
            }
            ("Process", "child_scope_open") => {
                let out_h = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_h}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Process", "child_spawn") => {
                let (sh, _) = self.eval_operand(&args[0])?;
                let (cp, cl) = self.cap_slice_parts(&args[1])?;
                let (ap, al) = self.cap_slice_parts(&args[2])?;
                let out_h = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_h}");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i64 {sh}, ptr {cp}, i64 {cl}, ptr {ap}, i64 {al}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Process", "child_wait") => {
                let (sh, _) = self.eval_operand(&args[0])?;
                let (ch, _) = self.eval_operand(&args[1])?;
                let (ms, _) = self.eval_operand(&args[2])?;
                let out_c = self.cap_alloc_slot("i32");
                let _ = writeln!(self.out, "  store i32 0, ptr {out_c}");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i64 {sh}, i64 {ch}, i64 {ms}, ptr {out_c})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_c, "i32")?;
                }
            }
            ("Process", "child_kill" | "child_scope_close") => {
                let rc = self.next_tmp();
                if method == "child_kill" {
                    let (sh, _) = self.eval_operand(&args[0])?;
                    let (ch, _) = self.eval_operand(&args[1])?;
                    let (ms, _) = self.eval_operand(&args[2])?;
                    let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {sh}, i64 {ch}, i64 {ms})");
                } else {
                    let (sh, _) = self.eval_operand(&args[0])?;
                    let (ms, _) = self.eval_operand(&args[1])?;
                    let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {sh}, i64 {ms})");
                }
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Process", "child_run_piped") => {
                let (sh, _) = self.eval_operand(&args[0])?;
                let (cp, cl) = self.cap_slice_parts(&args[1])?;
                let (ap, al) = self.cap_slice_parts(&args[2])?;
                let (ip, il) = self.cap_slice_parts(&args[3])?;
                let (tmo, _) = self.eval_operand(&args[4])?;
                let (maxb, _) = self.eval_operand(&args[5])?;
                let out_h = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_h}");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i64 {sh}, ptr {cp}, i64 {cl}, ptr {ap}, i64 {al}, ptr {ip}, i64 {il}, i64 {tmo}, i64 {maxb}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Process", "child_pipe_exit_code") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Process", "child_pipe_stdout" | "child_pipe_stderr") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
                let bp = self.next_tmp();
                let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                let _ = writeln!(self.out, "  call void @slime_cap_process_free_buf(ptr {bp})");
            }
            ("Process", "child_pipe_free") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Stdio", "read_bytes") => {
                let (limit, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {limit}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_process_free_buf")?;
                } else {
                    let buf = self.next_tmp();
                    let _ = writeln!(self.out, "  {buf} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_process_free_buf(ptr {buf})");
                }
            }
            ("Stdio", "write_bytes" | "flush") => {
                let rc = self.next_tmp();
                if method == "write_bytes" {
                    let (ptr, len) = self.cap_slice_parts(&args[0])?;
                    let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {ptr}, i64 {len})");
                } else {
                    let _ = writeln!(self.out, "  {rc} = call i32 @{sym}()");
                }
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Process", "stdin_readline" | "current_dir") => {
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_option_bytes(d, &rc, &out_p, &out_l)?;
                }
                let bp = self.next_tmp();
                let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                let _ = writeln!(self.out, "  call void @slime_cap_process_free_buf(ptr {bp})");
            }
            ("Process", "exit") => {
                let (code, _) = self.eval_operand(&args[0])?;
                let _ = writeln!(self.out, "  call void @{sym}(i32 {code})");
            }

            ("Http", "parse_request" | "parse_response" | "parse_response_eof") => {
                let (rp, rl) = self.cap_slice_parts(&args[0])?;
                let (mh, _) = self.eval_operand(&args[1])?;
                let (mhb, _) = self.eval_operand(&args[2])?;
                let (mbb, _) = self.eval_operand(&args[3])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {rp}, i64 {rl}, i32 {mh}, i32 {mhb}, i32 {mbb}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Http", "encode_response") => {
                let (status, _) = self.eval_operand(&args[0])?;
                let (rsn_p, rsn_l) = self.cap_slice_parts(&args[1])?;
                let (ct_p, ct_l) = self.cap_slice_parts(&args[2])?;
                let (eh_p, eh_l) = self.cap_slice_parts(&args[3])?;
                let (bd_p, bd_l) = self.cap_slice_parts(&args[4])?;
                let (ka, _) = self.eval_operand(&args[5])?;
                let ka8 = self.next_tmp();
                let _ = writeln!(self.out, "  {ka8} = zext i1 {ka} to i8");
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i32 {status}, ptr {rsn_p}, i64 {rsn_l}, ptr {ct_p}, i64 {ct_l}, ptr {eh_p}, i64 {eh_l}, ptr {bd_p}, i64 {bd_l}, i8 {ka8}, ptr {out_p}, ptr {out_l})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_http_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_http_free_buf(ptr {bp})");
                }
            }
            ("Http", "httpreq_method" | "httpreq_path" | "httpreq_body")
            | ("Ws", "wsframe_payload")
            | ("Tls", "tlsstream_alpn") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
            }
            ("Http", "httpreq_header") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (np, nl) = self.cap_slice_parts(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {np}, i64 {nl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_option_bytes(d, &rc, &out_p, &out_l)?;
                }
            }
            ("Http", "httpreq_content_length" | "httpreq_consumed" | "httpreq_body_offset")
            | ("Ws", "wsframe_consumed")
            | ("Tls", "tlsserverctx_epoch") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i64 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Http", "httpreq_keep_alive" | "httpreq_chunked") | ("Ws", "wsframe_fin") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r8 = self.next_tmp();
                let r1 = self.next_tmp();
                let _ = writeln!(self.out, "  {r8} = call i8 @{sym}(i64 {h})");
                let _ = writeln!(self.out, "  {r1} = icmp ne i8 {r8}, 0");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r1);
                }
            }
            ("Http", "httpreq_status")
            | ("Ws", "wsframe_opcode" | "wsframe_close_code")
            | ("Tls", "tlsstream_version") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Http", "httpreq_free")
            | ("Ws", "wssession_close" | "wsframe_free")
            | ("Tls", "tlsserverctx_free" | "tlsclientctx_free" | "tlsstream_shutdown" | "tlsstream_close") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }

            ("Ws", "accept_key") => {
                let (kp, kl) = self.cap_slice_parts(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {kp}, i64 {kl}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }
            ("Ws", "server_upgrade") => {
                let (rp, rl) = self.cap_slice_parts(&args[0])?;
                let (mh, _) = self.eval_operand(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {rp}, i64 {rl}, i32 {mh}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }
            ("Ws", "verify_client_upgrade") => {
                let (rp, rl) = self.cap_slice_parts(&args[0])?;
                let (kp, kl) = self.cap_slice_parts(&args[1])?;
                let (mh, _) = self.eval_operand(&args[2])?;
                let out_c = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {rp}, i64 {rl}, ptr {kp}, i64 {kl}, i32 {mh}, ptr {out_c})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_c, "i64")?;
                }
            }
            ("Ws", "encode_frame") => {
                let (fin, _) = self.eval_operand(&args[0])?;
                let (op, _) = self.eval_operand(&args[1])?;
                let (pp, pl) = self.cap_slice_parts(&args[2])?;
                let (masked, _) = self.eval_operand(&args[3])?;
                let (mkey, _) = self.eval_operand(&args[4])?;
                let fin8 = self.next_tmp();
                let msk8 = self.next_tmp();
                let _ = writeln!(self.out, "  {fin8} = zext i1 {fin} to i8");
                let _ = writeln!(self.out, "  {msk8} = zext i1 {masked} to i8");
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i8 {fin8}, i32 {op}, ptr {pp}, i64 {pl}, i8 {msk8}, i32 {mkey}, ptr {out_p}, ptr {out_l})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }
            ("Ws", "decode_frame") => {
                let (bp, bl) = self.cap_slice_parts(&args[0])?;
                let (is_srv, _) = self.eval_operand(&args[1])?;
                let (max_m, _) = self.eval_operand(&args[2])?;
                let srv8 = self.next_tmp();
                let _ = writeln!(self.out, "  {srv8} = zext i1 {is_srv} to i8");
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {bp}, i64 {bl}, i8 {srv8}, i32 {max_m}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Ws", "session_open") => {
                let (mm, _) = self.eval_operand(&args[0])?;
                let (mq, _) = self.eval_operand(&args[1])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i32 {mm}, i32 {mq}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Ws", "wssession_close_frame") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (code, _) = self.eval_operand(&args[1])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {code}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_ws_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_ws_free_buf(ptr {bp})");
                }
            }

            ("Tls", "server_ctx") => {
                let (cp, cl) = self.cap_slice_parts(&args[0])?;
                let (kp, kl) = self.cap_slice_parts(&args[1])?;
                let (mv, _) = self.eval_operand(&args[2])?;
                let (ap, al) = self.cap_slice_parts(&args[3])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(ptr {cp}, i64 {cl}, ptr {kp}, i64 {kl}, i32 {mv}, ptr {ap}, i64 {al}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "client_ctx") => {
                let (cp, cl) = self.cap_slice_parts(&args[0])?;
                let (sys, _) = self.eval_operand(&args[1])?;
                let (mv, _) = self.eval_operand(&args[2])?;
                let (ap, al) = self.cap_slice_parts(&args[3])?;
                let sys8 = self.next_tmp();
                let _ = writeln!(self.out, "  {sys8} = zext i1 {sys} to i8");
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(ptr {cp}, i64 {cl}, i8 {sys8}, i32 {mv}, ptr {ap}, i64 {al}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "tlsserverctx_rotate") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (cp, cl) = self.cap_slice_parts(&args[1])?;
                let (kp, kl) = self.cap_slice_parts(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {cp}, i64 {cl}, ptr {kp}, i64 {kl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Tls", "tlsserverctx_accept") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (ns, _) = self.eval_operand(&args[1])?;
                let (tm, _) = self.eval_operand(&args[2])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {ns}, i32 {tm}, ptr {out_h})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "tlsclientctx_connect") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (ns, _) = self.eval_operand(&args[1])?;
                let (sp, sl) = self.cap_slice_parts(&args[2])?;
                let (tm, _) = self.eval_operand(&args[3])?;
                let out_h = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(
                    self.out,
                    "  {rc} = call i32 @{sym}(i64 {h}, i64 {ns}, ptr {sp}, i64 {sl}, i32 {tm}, ptr {out_h})"
                );
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_h, "i64")?;
                }
            }
            ("Tls", "tlsstream_read" | "tlsstream_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let out_n = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, ptr {out_n})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_n, "i64")?;
                }
            }
            ("Tls", "tlsstream_set_timeout") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (rm, _) = self.eval_operand(&args[1])?;
                let (wm, _) = self.eval_operand(&args[2])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {rm}, i32 {wm})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Tls", "tlsstream_poll_ready") => {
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

            ("Desktop", "open") => {
                let (tp, tl) = self.cap_slice_parts(&args[0])?;
                let (w, _) = self.eval_operand(&args[1])?;
                let (h, _) = self.eval_operand(&args[2])?;
                let out_w = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(ptr {tp}, i64 {tl}, i32 {w}, i32 {h}, ptr {out_w})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_w, "i64")?;
                }
            }
            ("Desktop", "desktopwindow_close" | "desktopwindow_end_frame" | "pickedfile_close" | "desktopwindow_pop_clip" | "desktopwindow_text_input_stop" | "desktopwindow_menu_commit") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_next_event") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tm, _) = self.eval_operand(&args[1])?;
                let out_k = self.cap_alloc_slot("i32");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {tm}, ptr {out_k})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_k, "i32")?;
                }
            }
            ("Desktop", "desktopwindow_event_u32") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (fld, _) = self.eval_operand(&args[1])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call i32 @{sym}(i64 {h}, i32 {fld})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Desktop", "desktopwindow_event_f32") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (fld, _) = self.eval_operand(&args[1])?;
                let r = self.next_tmp();
                let _ = writeln!(self.out, "  {r} = call float @{sym}(i64 {h}, i32 {fld})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &r);
                }
            }
            ("Desktop", "desktopwindow_event_text") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    let dty = self.place_ty_for_cap(d)?;
                    let (dp, _) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.cap_fill_byte_table_direct(&dp, &dty, &out_p, &out_l)?;
                }
                let bp = self.next_tmp();
                let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                let _ = writeln!(self.out, "  call void @slime_cap_desktop_free_buf(ptr {bp})");
            }
            ("Desktop", "desktopwindow_get_size" | "desktopwindow_begin_frame") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_v = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_v})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_v, "i64")?;
                }
            }
            ("Desktop", "desktopwindow_clipboard_get") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_desktop_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_desktop_free_buf(ptr {bp})");
                }
            }
            ("Desktop", "desktopwindow_clipboard_set") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tp, tl) = self.cap_slice_parts(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {tp}, i64 {tl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_open_file_dialog" | "desktopwindow_save_file_dialog") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (np, nl) = self.cap_slice_parts(&args[1])?;
                let (fp, fl) = self.cap_slice_parts(&args[2])?;
                let out_f = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {np}, i64 {nl}, ptr {fp}, i64 {fl}, ptr {out_f})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_f, "i64")?;
                }
            }
            ("Desktop", "pickedfile_display_name") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_desktop_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_desktop_free_buf(ptr {bp})");
                }
            }
            ("Desktop", "pickedfile_read") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (off, _) = self.eval_operand(&args[1])?;
                let (lim, _) = self.eval_operand(&args[2])?;
                let out_p = self.cap_alloc_slot("ptr");
                let out_l = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  store ptr null, ptr {out_p}");
                let _ = writeln!(self.out, "  store i64 0, ptr {out_l}");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {off}, i64 {lim}, ptr {out_p}, ptr {out_l})");
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &out_p, &out_l, "slime_cap_desktop_free_buf")?;
                } else {
                    let bp = self.next_tmp();
                    let _ = writeln!(self.out, "  {bp} = load ptr, ptr {out_p}");
                    let _ = writeln!(self.out, "  call void @slime_cap_desktop_free_buf(ptr {bp})");
                }
            }
            ("Desktop", "pickedfile_write") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (bp, bl) = self.cap_slice_parts(&args[1])?;
                let out_w = self.cap_alloc_slot("i64");
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {bp}, i64 {bl}, ptr {out_w})");
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &out_w, "i64")?;
                }
            }
            ("Desktop", "desktopwindow_clear_color") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (c, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_fill_rect") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x, _) = self.eval_operand(&args[1])?;
                let (y, _) = self.eval_operand(&args[2])?;
                let (w, _) = self.eval_operand(&args[3])?;
                let (ht, _) = self.eval_operand(&args[4])?;
                let (rad, _) = self.eval_operand(&args[5])?;
                let (c, _) = self.eval_operand(&args[6])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x}, float {y}, float {w}, float {ht}, float {rad}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_stroke_rect") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x, _) = self.eval_operand(&args[1])?;
                let (y, _) = self.eval_operand(&args[2])?;
                let (w, _) = self.eval_operand(&args[3])?;
                let (ht, _) = self.eval_operand(&args[4])?;
                let (th, _) = self.eval_operand(&args[5])?;
                let (rad, _) = self.eval_operand(&args[6])?;
                let (c, _) = self.eval_operand(&args[7])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x}, float {y}, float {w}, float {ht}, float {th}, float {rad}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_draw_line") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x0, _) = self.eval_operand(&args[1])?;
                let (y0, _) = self.eval_operand(&args[2])?;
                let (x1, _) = self.eval_operand(&args[3])?;
                let (y1, _) = self.eval_operand(&args[4])?;
                let (th, _) = self.eval_operand(&args[5])?;
                let (c, _) = self.eval_operand(&args[6])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x0}, float {y0}, float {x1}, float {y1}, float {th}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_fill_circle") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (cx, _) = self.eval_operand(&args[1])?;
                let (cy, _) = self.eval_operand(&args[2])?;
                let (rad, _) = self.eval_operand(&args[3])?;
                let (c, _) = self.eval_operand(&args[4])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {cx}, float {cy}, float {rad}, i32 {c})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_push_clip" | "desktopwindow_text_input_start") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (x, _) = self.eval_operand(&args[1])?;
                let (y, _) = self.eval_operand(&args[2])?;
                let (w, _) = self.eval_operand(&args[3])?;
                let (ht, _) = self.eval_operand(&args[4])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, float {x}, float {y}, float {w}, float {ht})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_text_width") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tp, tl) = self.cap_slice_parts(&args[1])?;
                let (px, _) = self.eval_operand(&args[2])?;
                let (fl, _) = self.eval_operand(&args[3])?;
                let width = self.next_tmp();
                let _ = writeln!(self.out, "  {width} = call float @{sym}(i64 {h}, ptr {tp}, i64 {tl}, float {px}, i32 {fl})");
                if let Some(d) = dst {
                    let (dp, dty) = self.place_address(d, crate::emit::view::Access::Write)?;
                    self.store_place(d, &dp, &dty, &width);
                }
            }
            ("Desktop", "desktopwindow_draw_text") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (tp, tl) = self.cap_slice_parts(&args[1])?;
                let (x, _) = self.eval_operand(&args[2])?;
                let (y, _) = self.eval_operand(&args[3])?;
                let (px, _) = self.eval_operand(&args[4])?;
                let (c, _) = self.eval_operand(&args[5])?;
                let (fl, _) = self.eval_operand(&args[6])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, ptr {tp}, i64 {tl}, float {x}, float {y}, float {px}, i32 {c}, i32 {fl})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_a11y_begin" | "desktopwindow_menu_begin") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h})");
            }
            ("Desktop", "desktopwindow_a11y_push") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (id, _) = self.eval_operand(&args[1])?;
                let (pid, _) = self.eval_operand(&args[2])?;
                let (role, _) = self.eval_operand(&args[3])?;
                let (fl, _) = self.eval_operand(&args[4])?;
                let (np, nl) = self.cap_slice_parts(&args[5])?;
                let (vp, vl) = self.cap_slice_parts(&args[6])?;
                let (x, _) = self.eval_operand(&args[7])?;
                let (y, _) = self.eval_operand(&args[8])?;
                let (w, _) = self.eval_operand(&args[9])?;
                let (ht, _) = self.eval_operand(&args[10])?;
                let (ss, _) = self.eval_operand(&args[11])?;
                let (se, _) = self.eval_operand(&args[12])?;
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, i64 {id}, i64 {pid}, i32 {role}, i32 {fl}, ptr {np}, i64 {nl}, ptr {vp}, i64 {vl}, float {x}, float {y}, float {w}, float {ht}, i32 {ss}, i32 {se})");
            }
            ("Desktop", "desktopwindow_a11y_commit") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (fid, _) = self.eval_operand(&args[1])?;
                let rc = self.next_tmp();
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}(i64 {h}, i64 {fid})");
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            ("Desktop", "desktopwindow_menu_push") => {
                let (h, _) = self.eval_operand(&args[0])?;
                let (id, _) = self.eval_operand(&args[1])?;
                let (pid, _) = self.eval_operand(&args[2])?;
                let (lp, ll) = self.cap_slice_parts(&args[3])?;
                let (sp, sl) = self.cap_slice_parts(&args[4])?;
                let (fl, _) = self.eval_operand(&args[5])?;
                let _ = writeln!(self.out, "  call void @{sym}(i64 {h}, i64 {id}, i64 {pid}, ptr {lp}, i64 {ll}, ptr {sp}, i64 {sl}, i32 {fl})");
            }
            _ => {
                let _ = TrapCode::MissingCapability;
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn emit_h3_call(&mut self, sym: &str, args: &[Operand], dst: Option<&Place>) -> Result<(), CodegenError> {
        use super::cap_symbols::{h3_signature, H3Arg, H3Output};
        let (inputs, result) = h3_signature(sym).ok_or_else(|| CodegenError::new("unknown HTTP/3 operation"))?;
        if inputs.len() != args.len() {
            return Err(CodegenError::new("wrong HTTP/3 argument count"));
        }
        let mut parts = Vec::new();
        for (arg, ty) in args.iter().zip(inputs) {
            match ty {
                H3Arg::Slice => {
                    let (ptr, len) = self.cap_slice_parts(arg)?;
                    parts.push(format!("ptr {ptr}, i64 {len}"));
                }
                H3Arg::Id | H3Arg::Status => {
                    let (value, _) = self.eval_operand(arg)?;
                    parts.push(format!("{} {value}", ty.llvm()));
                }
            }
        }
        let rc = self.next_tmp();
        match result {
            H3Output::Unit => {
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}({})", parts.join(", "));
                if let Some(d) = dst {
                    self.cap_store_result_unit(d, &rc)?;
                }
            }
            H3Output::Handle => {
                let handle = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}({}, ptr {handle})", parts.join(", "));
                if let Some(d) = dst {
                    self.cap_store_result_scalar(d, &rc, &handle, "i64")?;
                }
            }
            H3Output::Bytes => {
                let ptr = self.cap_alloc_slot("ptr");
                let len = self.cap_alloc_slot("i64");
                let _ = writeln!(self.out, "  {rc} = call i32 @{sym}({}, ptr {ptr}, ptr {len})", parts.join(", "));
                if let Some(d) = dst {
                    self.cap_store_result_bytes_free(d, &rc, &ptr, &len, "slime_cap_net_h3_free")?;
                } else {
                    let buf = self.next_tmp();
                    let _ = writeln!(self.out, "  {buf} = load ptr, ptr {ptr}");
                    let _ = writeln!(self.out, "  call void @slime_cap_net_h3_free(ptr {buf})");
                }
            }
        }
        Ok(())
    }

    pub(crate) fn place_ty_for_cap(&self, dst: &Place) -> Result<Type, CodegenError> {
        slime_mir::place_type(self.m, self.f, dst)
            .map(|(t, _)| t)
            .map_err(|e| CodegenError::new(format!("capability dst type error: {e}")))
    }
}

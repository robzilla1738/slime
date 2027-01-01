use super::super::*;

impl<'a> FnEmitter<'a> {
    pub(crate) fn cap_slice_parts(&mut self, op: &Operand) -> Result<(String, String), CodegenError> {
        let (val, ty) = self.eval_operand(op)?;
        match ty {
            Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Slice { .. }) => {
                let loaded = self.next_tmp();
                let p = self.next_tmp();
                let l = self.next_tmp();
                let _ = writeln!(self.out, "  {loaded} = load %slime.Slice, ptr {val}");
                let _ = writeln!(self.out, "  {p} = extractvalue %slime.Slice {loaded}, 0");
                let _ = writeln!(self.out, "  {l} = extractvalue %slime.Slice {loaded}, 1");
                Ok((p, l))
            }
            Type::Slice { .. } => {
                let p = self.next_tmp();
                let l = self.next_tmp();
                let _ = writeln!(self.out, "  {p} = extractvalue %slime.Slice {val}, 0");
                let _ = writeln!(self.out, "  {l} = extractvalue %slime.Slice {val}, 1");
                Ok((p, l))
            }
            Type::Ref { inner, .. } if matches!(inner.as_ref(), Type::Table(_)) => {
                let p = self.next_tmp();
                let descriptor = llvm_type(self.m, &inner);
                let lp = self.next_tmp();
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {p} = load ptr, ptr {val}");
                let _ = writeln!(self.out, "  {lp} = getelementptr {descriptor}, ptr {val}, i32 0, i32 1");
                let _ = writeln!(self.out, "  {l32} = load i32, ptr {lp}");
                let _ = writeln!(self.out, "  {l64} = zext i32 {l32} to i64");
                Ok((p, l64))
            }
            Type::Table(_) => {
                let descriptor = llvm_type(self.m, &ty);
                let p = self.next_tmp();
                let l32 = self.next_tmp();
                let l64 = self.next_tmp();
                let _ = writeln!(self.out, "  {p} = extractvalue {descriptor} {val}, 0");
                let _ = writeln!(self.out, "  {l32} = extractvalue {descriptor} {val}, 1");
                let _ = writeln!(self.out, "  {l64} = zext i32 {l32} to i64");
                Ok((p, l64))
            }
            other => Err(CodegenError::new(format!(
                "expected slice or byte table operand for capability call, got {other:?}"
            ))),
        }
    }

    pub(crate) fn cap_sockaddr_parts(&mut self, op: &Operand) -> Result<(String, String), CodegenError> {
        let (val, _) = self.eval_operand(op)?;
        let ip = self.next_tmp();
        let port = self.next_tmp();
        let _ = writeln!(self.out, "  {ip} = extractvalue {{ i32, i32 }} {val}, 0");
        let _ = writeln!(self.out, "  {port} = extractvalue {{ i32, i32 }} {val}, 1");
        Ok((ip, port))
    }

    pub(crate) fn cap_store_result_unit(&mut self, dst: &Place, rc: &str) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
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
        let _ = writeln!(self.out, "  {rc64} = sext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_p}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    pub(crate) fn cap_store_result_scalar(
        &mut self,
        dst: &Place,
        rc: &str,
        out_slot: &str,
        ok_llvm_ty: &str,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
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
        let _ = writeln!(self.out, "  {rc64} = sext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_e}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    pub(crate) fn cap_store_result_ok_writer(
        &mut self,
        dst: &Place,
        rc: &str,
        write_ok: impl FnOnce(&mut Self, &str) -> Result<(), CodegenError>,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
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
        let _ = writeln!(self.out, "  {rc64} = sext i32 {rc} to i64");
        let _ = writeln!(self.out, "  store i64 {rc64}, ptr {pay_e}");
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    pub(crate) fn cap_alloc_slot(&mut self, lty: &str) -> String {
        let s = self.next_tmp();
        let _ = writeln!(self.scratch, "  {s} = alloca {lty}");
        s
    }

    pub(crate) fn cap_fill_byte_table(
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
        let descriptor = llvm_type(self.m, &Type::Table(tid));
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
            "  {tbl} = call {descriptor} @__slime_tbl{}_new(i32 {}, i32 {cap32})",
            tid.0, tid.0
        );
        let _ = writeln!(self.out, "  store {descriptor} {tbl}, ptr {pay_ok}");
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

    pub(crate) fn cap_fill_byte_table_direct(
        &mut self,
        pay_ok: &str,
        dst_tbl_ty: &Type,
        ptr_slot: &str,
        len_slot: &str,
    ) -> Result<(), CodegenError> {
        let Type::Table(tid) = *dst_tbl_ty else {
            return Err(CodegenError::new(format!("expected Table dst, got {dst_tbl_ty:?}")));
        };
        let descriptor = llvm_type(self.m, &Type::Table(tid));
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
            "  {tbl} = call {descriptor} @__slime_tbl{}_new(i32 {}, i32 {cap32})",
            tid.0, tid.0
        );
        let _ = writeln!(self.out, "  store {descriptor} {tbl}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  store i64 0, ptr {i_slot}");
        let l_hd = self.next_lbl("cbd_hd");
        let l_bd = self.next_lbl("cbd_bd");
        let l_dn = self.next_lbl("cbd_dn");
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
        let _ = writeln!(self.out, "  {bp} = getelementptr i8, ptr {data}, i64 {iv}");
        let _ = writeln!(self.out, "  {b8} = load i8, ptr {bp}");
        let bval = if row_lty == "i8" {
            b8
        } else {
            let ext = self.next_tmp();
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

    pub(crate) fn cap_store_option_bytes(
        &mut self,
        dst: &Place,
        missing_rc: &str,
        ptr_slot: &str,
        len_slot: &str,
    ) -> Result<(), CodegenError> {
        let (dst_ptr, dst_ty) = self.place_address(dst, crate::emit::view::Access::Write)?;
        let Type::Enum(eid) = dst_ty else {
            return Err(CodegenError::new("expected Option<String> destination"));
        };
        let Some(some_ty) = self.m.enums[eid.0 as usize]
            .variants
            .get(1)
            .and_then(|v| v.payload.first())
            .cloned()
        else {
            return Err(CodegenError::new("missing Some payload on Option enum"));
        };
        let ety = format!("%enum.E{}", eid.0);
        // Slime Option tags: None = 0, Some = 1.
        let _ = writeln!(self.out, "  store {ety} zeroinitializer, ptr {dst_ptr}");
        let is_some = self.next_tmp();
        let l_some = self.next_lbl("opt_some");
        let l_done = self.next_lbl("opt_done");
        let _ = writeln!(self.out, "  {is_some} = icmp eq i32 {missing_rc}, 0");
        let _ = writeln!(self.out, "  br i1 {is_some}, label %{l_some}, label %{l_done}");
        let _ = writeln!(self.out, "{l_some}:");
        let tag_p = self.next_tmp();
        let pay_p = self.next_tmp();
        let _ = writeln!(self.out, "  {tag_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 0");
        let _ = writeln!(self.out, "  store i32 1, ptr {tag_p}");
        let _ = writeln!(self.out, "  {pay_p} = getelementptr {ety}, ptr {dst_ptr}, i32 0, i32 1");
        self.cap_fill_byte_table_direct(&pay_p, &some_ty, ptr_slot, len_slot)?;
        let _ = writeln!(self.out, "  br label %{l_done}");
        let _ = writeln!(self.out, "{l_done}:");
        Ok(())
    }

    pub(crate) fn cap_store_result_bytes_free(
        &mut self,
        dst: &Place,
        rc: &str,
        ptr_slot: &str,
        len_slot: &str,
        free_sym: &str,
    ) -> Result<(), CodegenError> {
        let dty = self.place_ty_for_cap(dst)?;
        self.cap_store_result_ok_writer(dst, rc, |this, pay_ok| {
            this.cap_fill_byte_table(pay_ok, &dty, ptr_slot, len_slot)?;
            let buf = this.next_tmp();
            let _ = writeln!(this.out, "  {buf} = load ptr, ptr {ptr_slot}");
            let _ = writeln!(this.out, "  call void @{free_sym}(ptr {buf})");
            Ok(())
        })
    }

    pub(crate) fn cap_fill_string_vec_table(
        &mut self,
        pay_ok: &str,
        dst_enum_ty: &Type,
        names_slot: &str,
        count_slot: &str,
    ) -> Result<(), CodegenError> {
        let Type::Enum(eid) = dst_enum_ty else {
            return Err(CodegenError::new("expected Result<Vec<String>, E>"));
        };
        let Some(Type::Table(outer_tid)) = self.m.enums[eid.0 as usize]
            .variants
            .first()
            .and_then(|v| v.payload.first())
        else {
            return Err(CodegenError::new("expected Table Ok payload for Vec<String>"));
        };
        let inner_ty = self.m.table_types[outer_tid.0 as usize].elem_ty.clone();
        let names = self.next_tmp();
        let count = self.next_tmp();
        let cap32 = self.next_tmp();
        let outer = self.next_tmp();
        let i_slot = self.cap_alloc_slot("i64");
        let name_p_slot = self.cap_alloc_slot("ptr");
        let name_l_slot = self.cap_alloc_slot("i64");
        let descriptor = llvm_type(self.m, &Type::Table(*outer_tid));
        let element = llvm_type(self.m, &inner_ty);
        let inner_slot = self.cap_alloc_slot(&element);
        let _ = writeln!(self.out, "  {names} = load ptr, ptr {names_slot}");
        let _ = writeln!(self.out, "  {count} = load i64, ptr {count_slot}");
        let _ = writeln!(self.out, "  {cap32} = trunc i64 {count} to i32");
        let _ = writeln!(
            self.out,
            "  {outer} = call {descriptor} @__slime_tbl{}_new(i32 {}, i32 {cap32})",
            outer_tid.0, outer_tid.0
        );
        let _ = writeln!(self.out, "  store {descriptor} {outer}, ptr {pay_ok}");
        let _ = writeln!(self.out, "  store i64 0, ptr {i_slot}");
        let l_hd = self.next_lbl("rd_hd");
        let l_bd = self.next_lbl("rd_bd");
        let l_dn = self.next_lbl("rd_dn");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_hd}:");
        let iv = self.next_tmp();
        let cond = self.next_tmp();
        let _ = writeln!(self.out, "  {iv} = load i64, ptr {i_slot}");
        let _ = writeln!(self.out, "  {cond} = icmp ult i64 {iv}, {count}");
        let _ = writeln!(self.out, "  br i1 {cond}, label %{l_bd}, label %{l_dn}");
        let _ = writeln!(self.out, "{l_bd}:");
        let ep = self.next_tmp();
        let np = self.next_tmp();
        let nl = self.next_tmp();
        let _ = writeln!(self.out, "  {ep} = getelementptr ptr, ptr {names}, i64 {iv}");
        let _ = writeln!(self.out, "  {np} = load ptr, ptr {ep}");
        let _ = writeln!(self.out, "  {nl} = call i64 @strlen(ptr {np})");
        let _ = writeln!(self.out, "  store ptr {np}, ptr {name_p_slot}");
        let _ = writeln!(self.out, "  store i64 {nl}, ptr {name_l_slot}");
        self.cap_fill_byte_table_direct(&inner_slot, &inner_ty, &name_p_slot, &name_l_slot)?;
        let iv_tbl = self.next_tmp();
        let _ = writeln!(self.out, "  {iv_tbl} = load {element}, ptr {inner_slot}");
        let _ = writeln!(
            self.out,
            "  call %slime.Handle @__slime_tbl{}_insert(ptr {pay_ok}, {element} {iv_tbl})",
            outer_tid.0
        );
        let ni = self.next_tmp();
        let _ = writeln!(self.out, "  {ni} = add i64 {iv}, 1");
        let _ = writeln!(self.out, "  store i64 {ni}, ptr {i_slot}");
        let _ = writeln!(self.out, "  br label %{l_hd}");
        let _ = writeln!(self.out, "{l_dn}:");
        let _ = writeln!(self.out, "  call void @slime_cap_fs_free_names(ptr {names}, i64 {count})");
        Ok(())
    }
}

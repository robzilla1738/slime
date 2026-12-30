use crate::patterns::step_mut;

use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn exec_capability_call_stmt(
        &mut self,
        frame_idx: usize, stmt: &Statement, caps: &mut dyn CapabilityProvider, tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Option<crate::conc::parked::ParkRequest>, VmError> {
        match stmt {
            Statement::CapabilityCall {
                cap,
                method,
                args,
                dst,
                span,
            } => {
                let mut eval_args = Vec::with_capacity(args.len());
                for a in args {
                    eval_args.push(self.eval_operand(frame_idx, a, *span)?);
                }
                let slice_target = if (cap == "Fs" && method == "file_read")
                    || (cap == "Net" && method == "tcpstream_read")
                    || (cap == "Tls" && method == "tlsstream_read")
                {
                    match eval_args.get(1) {
                        Some(Value::Slice { target, start, len }) => {
                            Some((target.clone(), *start, *len))
                        }
                        _ => None,
                    }
                } else {
                    None
                };
                let (call_method, call_args) = if let Some((_, _, cap_len)) = &slice_target {
                    let mut cargs = vec![eval_args[0].clone(), Value::U64(*cap_len as u64)];
                    if cap == "Net" {
                        if let Some(dl) = eval_args.get(2) {
                            cargs.push(dl.clone());
                        }
                    }
                    let mname = match cap.as_str() {
                        "Fs" => "file_read_into",
                        "Net" => "tcpstream_read_into",
                        _ => "tlsstream_read_into",
                    };
                    (mname, cargs)
                } else {
                    let mut norm_args = Vec::with_capacity(eval_args.len());
                    for v in &eval_args {
                        match v {
                            Value::Slice { .. } => {
                                let bytes = self.read_str_bytes(v, *span)?;
                                norm_args.push(Value::Array(
                                    bytes.into_iter().map(|b| Value::U32(u32::from(b))).collect(),
                                ));
                            }
                            _ => norm_args.push(v.clone()),
                        }
                    }
                    (method.as_str(), norm_args)
                };
                let is_parkable_net = self.scheduler.is_some()
                    && cap == "Net"
                    && matches!(
                        call_method,
                        "tcplistener_accept"
                            | "tcpstream_read_into"
                            | "tcpstream_write"
                            | "tcpstream_poll_ready"
                            | "tcp_connect"
                    );
                let deadline_ns = if is_parkable_net {
                    let dl_idx = match call_method {
                        "tcp_connect" | "tcplistener_accept" => 1,
                        _ => 2,
                    };
                    match call_args.get(dl_idx) {
                        Some(Value::U64(dl)) if *dl != 0 => Some(*dl),
                        _ => None,
                    }
                } else {
                    None
                };
                let res = if let Some(dl) = deadline_ns {
                    match caps.try_call_net_in_task(self.task_id, call_method, &call_args) {
                        Some(Ok(None)) => {
                            return Ok(Some(crate::conc::parked::ParkRequest::Socket {
                                cap: cap.clone(),
                                method: method.clone(),
                                call_method: call_method.to_owned(),
                                call_args,
                                slice_target,
                                deadline_ns: dl,
                                dst: dst.clone(),
                                span: *span,
                            }));
                        }
                        Some(Ok(Some(v))) => Ok(v),
                        Some(Err(code)) => Err(code),
                        None => caps.call_in_task(self.task_id, cap, call_method, &call_args),
                    }
                } else {
                    caps.call_in_task(self.task_id, cap, call_method, &call_args)
                };
                if cap == "Net" && res.is_ok() {
                    self.notify_net_activity();
                }
                if let Some(hook) = tracer.as_deref_mut() {
                    hook.on_capability_in_task(self.task_id, cap, method, &call_args, res.as_ref().map_err(|code| *code));
                }
                let mut res = res.map_err(|code| {
                    let msg = format!("capability call `{}.{}` failed", cap, method);
                    self.record_trap(code, TrapOperandKind::None, 0, 0, &msg, *span)
                })?;
                if let Some((target, start, cap_len)) = slice_target {
                    if let Value::Enum { id, variant: 0, ref payload } = res {
                        let bytes: Vec<u8> = match payload.first() {
                            Some(Value::Array(items)) => items
                                .iter()
                                .filter_map(|v| match v {
                                    Value::U32(b) => Some(*b as u8),
                                    _ => None,
                                })
                                .collect(),
                            _ => Vec::new(),
                        };
                        let n = bytes.len().min(cap_len);
                        self.mutate_target(&target, *span, |root, steps| {
                            let base = step_mut(root, steps, *span)?;
                            match base {
                                Value::Table(tbl) => {
                                    for (i, &b) in bytes[..n].iter().enumerate() {
                                        if let Err(code) = tbl.write_row(start + i, Value::U32(u32::from(b))) {
                                            return Err(VmError::Trap {
                                                code,
                                                message: "read buffer write failed".into(),
                                                span: *span,
                                            });
                                        }
                                    }
                                    Ok(())
                                }
                                Value::Array(items) => {
                                    for (i, &b) in bytes[..n].iter().enumerate() {
                                        if let Some(slot) = items.get_mut(start + i) {
                                            *slot = Value::U32(u32::from(b));
                                        }
                                    }
                                    Ok(())
                                }
                                _ => Err(VmError::Runtime("read buffer must be byte array/table".into())),
                            }
                        })?;
                        res = Value::Enum { id, variant: 0, payload: vec![Value::U64(n as u64)] };
                    }
                }
                if let Some(d) = dst {
                    let func = &self.module.functions[self.frames[frame_idx].func_id.index()];
                    if let Ok((dst_ty, _)) = slime_mir::place_type(self.module, func, d) {
                        crate::caps::normalize_cap_value(self.module, &dst_ty, &mut res);
                    }
                    self.write_place(frame_idx, d, res, *span, tracer)?;
                }
            }

            _ => unreachable!("statement routed to wrong operation group"),
        }
        Ok(None)
    }
}


use slime_mir::*;

use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    pub(crate) fn exec_print_stmt(
        &mut self,
        frame_idx: usize, stmt: &Statement, tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<(), VmError> {
        match stmt {
            Statement::Print {
                format,
                value,
                newline,
                span,
            } => {
                use slime_mir::PrintFormat;
                let start = self.stdout.len();
                match format {
                    PrintFormat::Empty => {}
                    PrintFormat::Str => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        let val = self.eval_operand(frame_idx, op, *span)?;
                        let bytes = self.read_str_bytes(&val, *span)?;
                        self.stdout.push_str(&String::from_utf8_lossy(&bytes));
                    }
                    PrintFormat::String => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        let val = self.eval_operand(frame_idx, op, *span)?;
                        let bytes = self.read_string_bytes(&val, *span)?;
                        self.stdout.push_str(&String::from_utf8_lossy(&bytes));
                    }
                    PrintFormat::Bool => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        let Value::Bool(b) = self.eval_operand(frame_idx, op, *span)? else {
                            return Err(VmError::Runtime("expected bool for print".into()));
                        };
                        self.stdout.push_str(if b { "true" } else { "false" });
                    }
                    PrintFormat::Signed => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        match self.eval_operand(frame_idx, op, *span)? {
                            Value::I32(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            Value::I64(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            other => return Err(VmError::Runtime(format!("expected signed int for print, got {other:?}"))),
                        }
                    }
                    PrintFormat::Unsigned => {
                        let op = value.as_ref().ok_or_else(|| VmError::Runtime("missing print operand".into()))?;
                        match self.eval_operand(frame_idx, op, *span)? {
                            Value::U32(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            Value::U64(n) => {
                                use std::fmt::Write as _;
                                let _ = write!(self.stdout, "{n}");
                            }
                            other => return Err(VmError::Runtime(format!("expected unsigned int for print, got {other:?}"))),
                        }
                    }
                }
                if *newline {
                    self.stdout.push('\n');
                }
                if let Some(hook) = tracer.as_deref_mut() {
                    hook.on_print_in_task(self.task_id, &self.stdout[start..]);
                }
            }

            _ => unreachable!("statement routed to wrong operation group"),
        }
        Ok(())
    }
}

//! Universal `print`/`println`, dev-only `dbg`, pre-sized Edition 0.5 string
//! interpolation, and `@no_alloc` `fmt_into(mut buf: [u8], "...") -> Result<str, FmtError>`.
use super::*;
use slime_syntax::{FormatAlign, FormatRadix, FormatSpec};
use std::sync::OnceLock;

const FMT_BUF_CAP: u32 = 128;
const FLOAT_FMT_CAP: u32 = 336;

/// Compile the embedded Slime formatter once per pointer width. Every backend
/// executes these MIR functions, so there is one shortest round-trip printer
/// and one fixed-precision printer for all engines.
fn float_fmt_template(width: slime_check::PointerWidth) -> &'static slime_mir::Module {
    static W64: OnceLock<Result<slime_mir::Module, String>> = OnceLock::new();
    static W32: OnceLock<Result<slime_mir::Module, String>> = OnceLock::new();
    let slot = if width == slime_check::PointerWidth::W64 { &W64 } else { &W32 };
    let result = slot.get_or_init(|| {
        let float_fmt_src =
            slime_gpu::wgsl_embeds::gunzip_str(crate::lower_embeds::FLOAT_FMT_SLIME_GZ);
        let mut module = crate::compile_to_mir_for_target_with_edition(
            "float_fmt_template",
            &float_fmt_src,
            BuildProfile::Dev,
            width,
            slime_syntax::Edition::V05,
        )
        .map_err(|d| format!("{d:?}"))?;
        if !module.structs.is_empty()
            || !module.enums.is_empty()
            || !module.table_types.is_empty()
            || !module.tables.is_empty()
            || !module.globals.is_empty()
            || !module.func_sigs.is_empty()
            || !module.extern_fns.is_empty()
        {
            return Err("unexpected module metadata in float formatter template".to_owned());
        }
        // Dotted MIR names cannot collide with user identifiers. The embedded
        // entry points belong to the compiler, not the program's exported ABI.
        for func in &mut module.functions {
            func.name = func.name.replacen("__slime_float_fmt_", "__slime.float_fmt.", 1);
            func.is_pub = false;
        }
        Ok(module)
    });
    match result {
        Ok(module) => module,
        Err(message) => panic!("embedded float formatter failed to compile: {message}"),
    }
}

impl<'a> MirLowerCtx<'a> {
    fn float_fmt_func(&mut self, name: &str) -> FuncId {
        if let Some(index) = self.module.functions.iter().position(|f| f.name == name) {
            return FuncId(index as u32);
        }
        let template = float_fmt_template(self.check.pointer_width);
        let base = self.module.functions.len() as u32;
        let mut ids = HashMap::new();
        for (index, _func) in template.functions.iter().enumerate() {
            ids.insert(FuncId(index as u32), FuncId(base + index as u32));
        }
        for func in &template.functions {
            let mut copy = func.clone();
            let new_id = ids[&func.id];
            copy.remap_function_ids(new_id, &ids)
                .expect("float formatter template has external function references");
            self.module.add_function(copy);
        }
        let index = template
            .functions
            .iter()
            .position(|f| f.name == name)
            .expect("float formatter entry point exists");
        FuncId(base + index as u32)
    }

    fn emit_float_fmt_call(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        is_f64: bool,
        precision: Option<u32>,
        span: MirSpan,
    ) -> (LocalId, LocalId) {
        let name = match (is_f64, precision.is_some()) {
            (true, false) => "__slime.float_fmt.f64",
            (false, false) => "__slime.float_fmt.f32",
            (true, true) => "__slime.float_fmt.f64_fixed",
            (false, true) => "__slime.float_fmt.f32_fixed",
        };
        let callee = self.float_fmt_func(name);
        let buf = if let Some(existing) = bc.float_scratch {
            existing
        } else {
            let scratch = bc.new_temp(Type::Array(Box::new(Type::U32), FLOAT_FMT_CAP), span);
            // The first format lowered may be in a branch skipped at runtime.
            // Initialize once in the entry block so every use is dominated.
            bc.func.block_mut(bc.func.entry_block).push(Statement::Assign {
                place: Place::local(scratch),
                rvalue: Rvalue::Aggregate {
                    kind: AggregateKind::Array(Type::U32),
                    operands: vec![Operand::Const(ConstValue::U32(0)); FLOAT_FMT_CAP as usize],
                },
                span,
            });
            bc.float_scratch = Some(scratch);
            scratch
        };
        let ref_ty = Type::Ref {
            mutable: true,
            inner: Box::new(Type::Array(Box::new(Type::U32), FLOAT_FMT_CAP)),
        };
        let out_ref = bc.new_temp(ref_ty.clone(), span);
        bc.emit(Statement::Assign {
            place: Place::local(out_ref),
            rvalue: Rvalue::Borrow {
                mutable: true,
                place: Place::local(buf),
            },
            span,
        });
        let mut args = vec![Operand::Move(Place::local(out_ref)), value];
        if let Some(prec) = precision {
            args.push(Operand::Const(ConstValue::U32(prec)));
        }
        let len = bc.new_temp(Type::U32, span);
        let next = bc.func.add_block();
        bc.func.block_mut(bc.cur_block).set_term(Terminator::Call {
            callee: Operand::FuncRef(callee),
            args,
            dst: Some(Place::local(len)),
            next,
            span,
        });
        bc.cur_block = next;
        (buf, len)
    }

    fn emit_float_fmt_to_sink(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        is_f64: bool,
        precision: Option<u32>,
        sink: &mut ByteSink,
        span: MirSpan,
    ) {
        let (buf, len) = self.emit_float_fmt_call(bc, value, is_f64, precision, span);
        let slice = Self::subslice_fmt_buf(bc, buf, len, span);
        sink.push_slice(bc, &Place::local(slice), span);
    }

    fn emit_float_layout(
        &mut self,
        bc: &mut BodyCtx,
        value: Operand,
        ty: Type,
        spec: FormatSpec,
        sink: &mut ByteSink,
        span: MirSpan,
    ) {
        // Split off the sign bit before formatting so -0 keeps its sign and
        // the padding goes between the sign and digits. NaNs ignore their sign.
        let is_f64 = ty == Type::F64;
        let (bits, word, mask, inf, from_bits) = if is_f64 {
            (
                emit_cast(bc, CastKind::F64ToBits, value, Type::U64, span),
                Type::U64,
                ConstValue::U64(i64::MAX as u64),
                ConstValue::U64(f64::INFINITY.to_bits()),
                CastKind::BitsToF64,
            )
        } else {
            (
                emit_cast(bc, CastKind::F32ToBits, value, Type::U32, span),
                Type::U32,
                ConstValue::U32(i32::MAX as u32),
                ConstValue::U32(f32::INFINITY.to_bits()),
                CastKind::BitsToF32,
            )
        };
        let magnitude = bc.value(
            word,
            Rvalue::BinaryOp { op: BinOp::BitAnd, lhs: bits.clone(), rhs: Operand::Const(mask) },
            span,
        );
        let negative = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Ne, lhs: bits, rhs: magnitude.clone() },
            span,
        );
        let nan = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Gt, lhs: magnitude.clone(), rhs: Operand::Const(inf.clone()) },
            span,
        );
        let sign = bc.select_operand(
            Type::U32, nan, span,
            |_| Operand::Const(ConstValue::U32(0)),
            |bc| bc.select_operand(
                Type::U32, negative, span,
                |_| Operand::Const(ConstValue::U32(u32::from(b'-'))),
                |_| Operand::Const(ConstValue::U32(if spec.plus { u32::from(b'+') } else { 0 })),
            ),
        );
        let sign = bc.value_local(sign, Type::U32, span);
        let abs = emit_cast(bc, from_bits, magnitude.clone(), ty, span);
        let (buf, len) = self.emit_float_fmt_call(bc, abs, is_f64, spec.precision, span);
        let slice = Self::subslice_fmt_buf(bc, buf, len, span);
        let mut align = |bc: &mut BodyCtx, layout| {
            sink.emit_aligned(
                bc, Some(sign), &Place::local(slice), Operand::copy_local(len),
                layout, span,
            );
        };
        if !spec.zero_pad {
            align(bc, spec);
            return;
        }
        let finite = bc.value(
            Type::Bool,
            Rvalue::BinaryOp { op: BinOp::Lt, lhs: magnitude, rhs: Operand::Const(inf) },
            span,
        );
        let digits_bb = bc.func.add_block();
        let special_bb = bc.func.add_block();
        let done_bb = bc.func.add_block();
        bc.fork(finite, digits_bb, special_bb, span);
        bc.cur_block = digits_bb;
        align(bc, spec);
        bc.jumps(done_bb);
        bc.cur_block = special_bb;
        align(bc, FormatSpec { zero_pad: false, ..spec });
        bc.jumps(done_bb);
        bc.cur_block = done_bb;
    }
}

pub(crate) mod sink;
pub(crate) mod methods;

pub(crate) enum ByteSink {
    Owned {
        table: Place,
        table_id: slime_mir::TableId,
        span: MirSpan,
    },
    Slice {
        buf: Place,
        pos: LocalId,
        cap: Operand,
        err_bb: BlockId,
        span: MirSpan,
    },
    Array {
        buf: LocalId,
        pos: LocalId,
        span: MirSpan,
    },
    Print,
}

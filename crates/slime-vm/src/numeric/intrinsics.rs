
use slime_mir::*;

use crate::caps::*;
use crate::trace::*;
use crate::value::*;
use crate::vm::*;

impl<'m> Vm<'m> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn exec_numeric_intrinsic(
        &mut self,
        intr: MirIntrinsic,
        args: Vec<Value>,
        _span: Span,
        _caps: &mut dyn CapabilityProvider,
        _tracer: &mut Option<&mut dyn WriteTraceHook>,
    ) -> Result<Value, VmError> {
        match intr {
            MirIntrinsic::FAsinF32 => match args.first() {
                Some(Value::F32(x)) => Ok(Value::F32(slime_math::asinf(*x))),
                _ => Err(VmError::Runtime("FAsinF32 expects f32".into())),
            },

            MirIntrinsic::FAcosF32 => match args.first() {
                Some(Value::F32(x)) => Ok(Value::F32(slime_math::acosf(*x))),
                _ => Err(VmError::Runtime("FAcosF32 expects f32".into())),
            },

            MirIntrinsic::FAsinF64 => match args.first() {
                Some(Value::F64(x)) => Ok(Value::F64(slime_math::asin(*x))),
                _ => Err(VmError::Runtime("FAsinF64 expects f64".into())),
            },

            MirIntrinsic::FAcosF64 => match args.first() {
                Some(Value::F64(x)) => Ok(Value::F64(slime_math::acos(*x))),
                _ => Err(VmError::Runtime("FAcosF64 expects f64".into())),
            },
            MirIntrinsic::SecretMarkBuf => Ok(Value::Unit),

            _ => unreachable!("intrinsic routed to wrong operation group"),
        }
    }
}

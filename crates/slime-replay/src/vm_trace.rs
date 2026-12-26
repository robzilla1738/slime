//! Bounded observations of source-level scalar stores and provider calls.
//! The VM owns address resolution. This layer never reads a live pointer.
use slime_mir::{Module, Span, TrapCode};
use slime_vm::{Value, WriteEvent, WriteTraceHook};

/// Floats retain their exact bits, including signed zero and NaN payloads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Bool(bool),
    I32(i32),
    I64(i64),
    U32(u32),
    U64(u64),
    F32(u32),
    F64(u64),
}

impl Scalar {
    pub fn value(self) -> Value {
        match self {
            Self::Bool(x) => Value::Bool(x),
            Self::I32(x) => Value::I32(x),
            Self::I64(x) => Value::I64(x),
            Self::U32(x) => Value::U32(x),
            Self::U64(x) => Value::U64(x),
            Self::F32(x) => Value::F32(f32::from_bits(x)),
            Self::F64(x) => Value::F64(f64::from_bits(x)),
        }
    }

    pub fn from_value(v: &Value) -> Option<Self> {
        Some(match v {
            Value::Bool(x) => Self::Bool(*x),
            Value::I32(x) => Self::I32(*x),
            Value::I64(x) => Self::I64(*x),
            Value::U32(x) => Self::U32(*x),
            Value::U64(x) => Self::U64(*x),
            Value::F32(x) => Self::F32(x.to_bits()),
            Value::F64(x) => Self::F64(x.to_bits()),
            _ => return None,
        })
    }

    pub fn bytes(self) -> Vec<u8> {
        match self {
            Self::Bool(x) => vec![u8::from(x)],
            Self::I32(x) => x.to_le_bytes().to_vec(),
            Self::I64(x) => x.to_le_bytes().to_vec(),
            Self::U32(x) | Self::F32(x) => x.to_le_bytes().to_vec(),
            Self::U64(x) | Self::F64(x) => x.to_le_bytes().to_vec(),
        }
    }

    /// String encodings keep large integers lossless through JSON/JS readers.
    pub fn encode(self) -> String {
        match self {
            Self::Bool(x) => format!("bool:{x}"),
            Self::I32(x) => format!("i32:{x}"),
            Self::I64(x) => format!("i64:{x}"),
            Self::U32(x) => format!("u32:{x}"),
            Self::U64(x) => format!("u64:{x}"),
            Self::F32(x) => format!("f32:0x{x:08x}"),
            Self::F64(x) => format!("f64:0x{x:016x}"),
        }
    }

    pub fn decode(raw: &str) -> Option<Self> {
        let (ty, value) = raw.split_once(':')?;
        Some(match ty {
            "bool" => Self::Bool(value.parse().ok()?),
            "i32" => Self::I32(value.parse().ok()?),
            "i64" => Self::I64(value.parse().ok()?),
            "u32" => Self::U32(value.parse().ok()?),
            "u64" => Self::U64(value.parse().ok()?),
            "f32" => Self::F32(u32::from_str_radix(value.strip_prefix("0x")?, 16).ok()?),
            "f64" => Self::F64(u64::from_str_radix(value.strip_prefix("0x")?, 16).ok()?),
            _ => return None,
        })
    }
}

#[derive(Debug)]
pub enum Observation {
    Store {
        task_id: u32,
        tick: u64,
        frame: u64,
        object: slime_vm::trace::WriteTarget,
        function: slime_mir::FuncId,
        span: Span,
        before: Option<Scalar>,
        after: Scalar,
    },
    Provider {
        task_id: u32,
        cap: String,
        method: String,
        arguments: String,
        outcome: String,
    },
}

pub const MAX_OBSERVATIONS: usize = 2048;
const MAX_TEXT: usize = 4096;

#[derive(Default)]
pub struct VmTrace {
    pub events: Vec<Observation>,
    pub truncated: bool,
    pub redacted: bool,
    pub active: bool,
}

impl VmTrace {
    pub fn new(module: &Module) -> Self {
        Self {
            redacted: module.contains_secrets,
            ..Self::default()
        }
    }

    pub fn hook(&mut self, enabled: bool) -> Option<&mut dyn WriteTraceHook> {
        self.active = enabled;
        if enabled && !self.redacted {
            Some(self)
        } else {
            None
        }
    }

    fn room(&mut self) -> bool {
        self.truncated |= self.events.len() >= MAX_OBSERVATIONS;
        !self.truncated
    }
}

impl WriteTraceHook for VmTrace {
    fn wants_write(&mut self, temporary: bool, value: &Value) -> bool {
        !temporary && Scalar::from_value(value).is_some() && self.room()
    }

    fn on_write(&mut self, event: WriteEvent) {
        let (Some(object), Some(after)) = (event.target, Scalar::from_value(&event.new_value))
        else {
            return;
        };
        if object.name.len() > MAX_TEXT {
            self.truncated = true;
            return;
        }
        self.events.push(Observation::Store {
            task_id: event.task_id,
            tick: event.tick,
            frame: event.frame,
            object,
            function: event.func,
            span: event.span,
            before: event.old_value.as_ref().and_then(Scalar::from_value),
            after,
        });
    }

    fn on_print(&mut self, text: &str) {
        self.on_print_in_task(0, text);
    }

    fn on_print_in_task(&mut self, task_id: u32, text: &str) {
        if text.len() > MAX_TEXT {
            self.truncated = true;
        }
        if self.room() {
            self.events.push(Observation::Provider {
                task_id,
                cap: "Console".into(),
                method: "write".into(),
                arguments: text.into(),
                outcome: "ok".into(),
            });
        }
    }

    fn on_capability(
        &mut self,
        cap: &str,
        method: &str,
        args: &[Value],
        result: Result<&Value, TrapCode>,
    ) {
        self.on_capability_in_task(0, cap, method, args, result);
    }

    fn on_capability_in_task(
        &mut self,
        task_id: u32,
        cap: &str,
        method: &str,
        args: &[Value],
        result: Result<&Value, TrapCode>,
    ) {
        if !self.room() {
            return;
        }
        // Only an explicitly supported provider may expose its input/output.
        // Never stringify opaque storage, handles, entropy or arbitrary host data.
        let scalar_args = (cap == "Clock")
            .then(|| {
                args.iter()
                    .map(|arg| Scalar::from_value(arg).map(Scalar::encode))
                    .collect::<Option<Vec<_>>>()
            })
            .flatten();
        let arguments = scalar_args
            .as_ref()
            .map_or_else(|| "<unavailable>".into(), |a| a.join(","));
        let outcome = match result {
            Ok(_) if scalar_args.is_none() => "ok".into(),
            Ok(Value::Unit) => "unit".into(),
            Ok(v) => Scalar::from_value(v).map_or_else(|| "<unavailable>".into(), Scalar::encode),
            Err(code) => format!("error:{code:?}"),
        };
        self.events.push(Observation::Provider {
            task_id,
            cap: cap.into(),
            method: method.into(),
            arguments,
            outcome,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scalar_roundtrip_preserves_bits() {
        for v in [
            Scalar::Bool(false),
            Scalar::I32(-9),
            Scalar::I64(i64::MIN),
            Scalar::U32(42),
            Scalar::U64(u64::MAX),
            Scalar::F32((-0.0f32).to_bits()),
            Scalar::F64(0x7ff8_0000_0000_0001),
        ] {
            assert_eq!(Scalar::decode(&v.encode()), Some(v));
        }
    }
}

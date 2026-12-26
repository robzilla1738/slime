//! Ordered, host-independent clock fixtures. No provider is consulted on a mismatch.

use std::fmt::Write;

use crate::vm_trace::{Scalar, MAX_OBSERVATIONS};
use slime_mir::TrapCode;
use slime_vm::{CapabilityProvider, Value};

const PREFIX: &str = "clock-v1";
const MAX_CALL_BYTES: usize =
    "|4294967295,sleep_until_ns,u64:18446744073709551615,u64:18446744073709551615".len();

#[derive(Clone, Debug, PartialEq, Eq)]
struct ClockCall {
    task: u32,
    method: String,
    deadline: Option<u64>,
    outcome: Scalar,
}

fn canonical(raw: &str) -> Option<Scalar> {
    let value = Scalar::decode(raw)?;
    (value.encode() == raw).then_some(value)
}

impl ClockCall {
    fn parse(task: u32, method: &str, args: &str, result: &str) -> Option<Self> {
        let outcome = canonical(result)?;
        let deadline = match (method, args, outcome) {
            ("delta_secs", "", Scalar::F32(_)) => None,
            ("now_ns" | "unix_ms" | "poll_ready_timers", "", Scalar::U64(_)) => None,
            ("sleep_until_ns", _, Scalar::U64(_)) => match canonical(args)? {
                Scalar::U64(ns) => Some(ns),
                _ => return None,
            },
            _ => return None,
        };
        Some(Self {
            task,
            method: method.to_owned(),
            deadline,
            outcome,
        })
    }

    fn matches_args(&self, args: &[Value]) -> bool {
        match (self.deadline, args) {
            (None, []) => true,
            (Some(expected), [Value::U64(actual)]) => expected == *actual,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClockTape(Vec<ClockCall>);

impl ClockTape {
    /// Caller supplies the complete provider stream in observed order.
    pub fn from_rows(
        rows: impl IntoIterator<Item = (u32, String, String, String, String)>,
    ) -> Result<Self, String> {
        Self::collect(rows.into_iter().map(|(task, cap, method, args, outcome)| {
            if cap != "Clock" {
                return None;
            }
            ClockCall::parse(task, &method, &args, &outcome)
        }))
    }

    fn collect(rows: impl Iterator<Item = Option<ClockCall>>) -> Result<Self, String> {
        let mut calls = Vec::new();
        for row in rows {
            if calls.len() == MAX_OBSERVATIONS {
                return Err("clock trace exceeds the observation limit".into());
            }
            let call = row.ok_or_else(|| {
                format!("unsupported or incomplete clock call {}", calls.len() + 1)
            })?;
            calls.push(call);
        }
        if calls.is_empty() {
            return Err("empty clock trace".into());
        }
        Ok(Self(calls))
    }

    /// The alphabet excludes quotes, escapes and interpolation delimiters.
    pub fn encode(&self) -> String {
        let mut text = String::from(PREFIX);
        for call in &self.0 {
            let args = call
                .deadline
                .map(Scalar::U64)
                .map(Scalar::encode)
                .unwrap_or_default();
            write!(
                text,
                "|{},{},{},{}",
                call.task,
                call.method,
                args,
                call.outcome.encode()
            )
            .expect("writing to a String");
        }
        text
    }

    pub fn decode(text: &str) -> Result<Self, String> {
        if text.len() > PREFIX.len() + MAX_OBSERVATIONS * MAX_CALL_BYTES {
            return Err("clock fixture exceeds the byte limit".into());
        }
        let mut rows = text.split('|');
        if rows.next() != Some(PREFIX) {
            return Err("unsupported clock fixture version".into());
        }
        Self::collect(rows.map(|row| {
            let mut fields = row.split(',');
            let raw_task = fields.next()?;
            let task: u32 = raw_task.parse().ok()?;
            let call = ClockCall::parse(task, fields.next()?, fields.next()?, fields.next()?)?;
            if fields.next().is_some() || task.to_string() != raw_task {
                return None;
            }
            Some(call)
        }))
    }

    /// Schema 3 clock records use stable method IDs. The only argument is
    /// one u64 deadline, so it fits losslessly in the argument word.
    pub fn events(&self) -> impl Iterator<Item = crate::slimerun::RunEvent> + '_ {
        use crate::slimerun::{RunEvent, RunEventKind};
        self.0.iter().enumerate().map(|(i, call)| RunEvent {
            task_id: call.task,
            kind: RunEventKind::CapCall,
            target_id: match call.method.as_str() {
                "delta_secs" => 1,
                "now_ns" => 2,
                "unix_ms" => 3,
                "sleep_until_ns" => 4,
                "poll_ready_timers" => 5,
                _ => unreachable!("validated clock method"),
            },
            seq: i as u64 + 1,
            arg_hash: call.deadline.unwrap_or(0),
            value: match call.outcome {
                Scalar::F32(bits) => u64::from(bits),
                Scalar::U64(value) => value,
                _ => unreachable!("validated clock result"),
            },
        })
    }

    pub fn task_ids(&self) -> impl Iterator<Item = u32> + '_ {
        self.0.iter().map(|call| call.task)
    }

    pub fn call_count(&self) -> usize {
        self.0.len()
    }

    /// Check the complete provider stream even when execution ends in a trap.
    pub fn execute(
        &self,
        vm: &mut slime_vm::Vm<'_>,
        name: &str,
        args: Vec<Value>,
        hook: Option<&mut dyn slime_vm::WriteTraceHook>,
    ) -> Result<Result<Value, slime_vm::VmError>, String> {
        let mut provider = self.replay();
        let result = vm.call_by_name_with_caps(name, args, &mut provider, hook);
        provider.finish()?;
        Ok(result)
    }

    pub fn replay(&self) -> ClockReplay<'_> {
        ClockReplay {
            calls: &self.0,
            cursor: 0,
            mismatch: None,
        }
    }
}

pub struct ClockReplay<'a> {
    calls: &'a [ClockCall],
    cursor: usize,
    mismatch: Option<String>,
}

impl ClockReplay<'_> {
    /// Check even after a VM trap. Cancellation can issue further calls.
    pub fn finish(&self) -> Result<(), String> {
        if let Some(error) = &self.mismatch {
            return Err(error.clone());
        }
        if let Some(call) = self.calls.get(self.cursor) {
            return Err(format!(
                "skipped clock call {} (task {} Clock.{})",
                self.cursor + 1,
                call.task,
                call.method
            ));
        }
        Ok(())
    }
}

impl CapabilityProvider for ClockReplay<'_> {
    fn call(&mut self, cap: &str, method: &str, args: &[Value]) -> Result<Value, TrapCode> {
        self.call_in_task(0, cap, method, args)
    }

    fn call_in_task(
        &mut self,
        task_id: u32,
        cap: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, TrapCode> {
        if self.mismatch.is_some() {
            return Err(TrapCode::MissingCapability);
        }
        let index = self.cursor + 1;
        let message = match self.calls.get(self.cursor) {
            None => format!("unrecorded provider call {index} (task {task_id} {cap}.{method})"),
            Some(call) if call.task != task_id => format!(
                "clock call {index} changed task from {} to {task_id}",
                call.task
            ),
            Some(call) if cap != "Clock" || call.method != method => format!(
                "clock call {index} expected Clock.{}, got {cap}.{method}",
                call.method
            ),
            Some(call) if !call.matches_args(args) => format!(
                "clock call {index} changed arguments to Clock.{}",
                call.method
            ),
            Some(call) => {
                self.cursor += 1;
                return Ok(call.outcome.value());
            }
        };
        self.mismatch = Some(message);
        Err(TrapCode::MissingCapability)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserve_bits_and_replay_each_time_from_the_start() {
        let tape = ClockTape::from_rows([
            (
                0,
                "Clock".into(),
                "delta_secs".into(),
                "".into(),
                "f32:0x80000000".into(),
            ),
            (
                7,
                "Clock".into(),
                "sleep_until_ns".into(),
                Scalar::U64(u64::MAX).encode(),
                "u64:4".into(),
            ),
            (
                0,
                "Clock".into(),
                "now_ns".into(),
                "".into(),
                Scalar::U64(u64::MAX).encode(),
            ),
        ])
        .expect("valid typed trace");
        let encoded = tape.encode();
        assert_eq!(tape.call_count(), 3);
        assert!(tape.task_ids().eq([0, 7, 0]));
        assert_eq!(encoded, "clock-v1|0,delta_secs,,f32:0x80000000|7,sleep_until_ns,u64:18446744073709551615,u64:4|0,now_ns,,u64:18446744073709551615");
        assert_eq!(
            ClockTape::decode(&encoded).expect("canonical encoding"),
            tape
        );
        for _ in 0..2 {
            let mut provider = tape.replay();
            let value = provider
                .call("Clock", "delta_secs", &[])
                .expect("delta replay");
            assert_eq!(Scalar::from_value(&value), Some(Scalar::F32(0x80000000)));
            assert!(matches!(
                provider.call_in_task(7, "Clock", "sleep_until_ns", &[Value::U64(u64::MAX)]),
                Ok(Value::U64(4))
            ));
            assert!(matches!(
                provider.call("Clock", "now_ns", &[]),
                Ok(Value::U64(u64::MAX))
            ));
            provider.finish().expect("complete clock tape");
        }
    }

    #[test]
    fn reject_invalid_or_ambiguous_recordings() {
        for bad in [
            "",
            "clock-v1",
            "clock-v1|",
            "clock-v2|0,now_ns,,u64:1",
            "clock-v1|00,now_ns,,u64:1",
            "clock-v1|4294967296,now_ns,,u64:1",
            "clock-v1|0,now_ns,,u64:1,",
            "clock-v1|0,now_ns,,u64:1|",
            "clock-v1|0,now_ns,u64:0,u64:3",
            "clock-v1|0,now_ns,,u64:01",
            "clock-v1|0,now_ns,,u64:18446744073709551616",
            "clock-v1|0,delta_secs,,f32:0x0",
            "clock-v1|0,delta_secs,,u64:3",
            "clock-v1|0,now_ns,,error:Panic",
            "clock-v1|0,unknown,,u64:1",
            "clock-v1|0,sleep_until_ns,,u64:1",
            "clock-v1|0,sleep_until_ns,i64:1,u64:1",
            "clock-v1|0,sleep_until_ns,u64:0,u64:1,u64:2",
        ] {
            assert!(ClockTape::decode(bad).is_err(), "{bad}");
        }
        assert!(ClockTape::from_rows([(
            0,
            "Fs".into(),
            "now_ns".into(),
            "".into(),
            "u64:4".into()
        )])
        .is_err());
        let row = "|0,unix_ms,,u64:1";
        let full = format!("{PREFIX}{}", row.repeat(MAX_OBSERVATIONS));
        assert!(ClockTape::decode(&full).is_ok());
        assert!(ClockTape::decode(&(full + row)).is_err());
    }

    #[test]
    fn mismatch_is_sticky_and_never_discloses_arguments() {
        let tape = ClockTape::decode("clock-v1|4,sleep_until_ns,u64:12345,u64:2")
            .expect("deadline fixture");
        let correct = [Value::U64(12345)];
        let changed = [Value::U64(23456)];
        for (task, cap, method, args, reason) in [
            (0, "Clock", "sleep_until_ns", &correct, "task"),
            (4, "Clock", "sleep_until_ns", &changed, "arguments"),
            (
                4,
                "Clock",
                "sleep_until_ns",
                &[Value::I64(12345)],
                "arguments",
            ),
            (
                4,
                "Clock",
                "now_ns",
                &correct,
                "expected Clock.sleep_until_ns",
            ),
            (
                4,
                "Fs",
                "write_file",
                &correct,
                "expected Clock.sleep_until_ns",
            ),
        ] {
            let mut replay = tape.replay();
            assert_eq!(
                replay
                    .call_in_task(task, cap, method, args)
                    .expect_err("mismatched call"),
                TrapCode::MissingCapability
            );
            let first = replay.finish().expect_err("first divergence");
            assert!(first.contains(reason) && !first.contains("23456") && !first.contains("12345"));
            assert!(replay
                .call_in_task(4, "Clock", "sleep_until_ns", &correct)
                .is_err());
            assert_eq!(replay.finish().expect_err("persistent divergence"), first);
        }
    }

    #[test]
    fn detect_extra_and_unused_events() {
        let tape =
            ClockTape::decode("clock-v1|0,poll_ready_timers,,u64:1|0,poll_ready_timers,,u64:7")
                .expect("timer fixture");
        let mut provider = tape.replay();
        assert!(matches!(
            provider.call("Clock", "poll_ready_timers", &[]),
            Ok(Value::U64(1))
        ));
        assert!(provider
            .finish()
            .expect_err("missing second call")
            .contains("skipped clock call 2"));
        assert!(matches!(
            provider.call("Clock", "poll_ready_timers", &[]),
            Ok(Value::U64(7))
        ));
        provider.finish().expect("all calls consumed");
        assert!(provider.call("Clock", "poll_ready_timers", &[]).is_err());
        assert!(provider
            .finish()
            .expect_err("extra call")
            .contains("unrecorded provider call 3"));
    }
}

//! Explore complete, serial task dispatch orders of a verified VM candidate.
//! The normal order is the reference execution and never earns a second pass.
use super::{Value, Verdict, Vm, VmError};
use slime_replay::task_orders::{OrderError, TaskOrders};
use Verdict::{Diverged, Inconclusive, StillBroken};

#[derive(Default)]
pub(crate) struct Exploration {
    inputs: Option<([u8; 32], [u8; 32])>,
    orders: TaskOrders,
    digest: blake3::Hasher,
}

impl Exploration {
    pub(crate) fn new(requested: usize) -> Self {
        Self {
            orders: TaskOrders::new(requested, None),
            ..Self::default()
        }
    }

    pub(super) fn bind_inputs(&mut self, original: [u8; 32], candidate: [u8; 32]) {
        self.inputs = Some((original, candidate));
    }

    pub(super) fn requested(&self) -> bool {
        self.orders.requested()
    }

    pub(crate) fn reference(&mut self) -> Option<&mut slime_vm::TaskSchedule> {
        self.orders.reference()
    }

    pub(super) fn history_digest(&self) -> blake3::Hash {
        self.digest.finalize()
    }

    pub(crate) fn check_test(
        &mut self,
        vm: &Vm<'_>,
        function: &str,
        stdout: &str,
    ) -> Result<(), String> {
        self.check(vm, function, &[], &Value::Unit, stdout)
            .map_err(|error| {
                let (_, status, detail) = error.parts();
                format!("{status}: {detail}")
            })
    }

    pub(super) fn execute(
        &mut self,
        vm: &mut Vm<'_>,
        function: &str,
        args: &[Value],
    ) -> Result<Value, VmError> {
        match self.orders.reference() {
            Some(schedule) => vm.call_scheduled(function, args.to_vec(), schedule),
            None => vm.call_by_name(function, args.to_vec()),
        }
    }

    pub(super) fn check(
        &mut self,
        ordinary: &Vm<'_>,
        function: &str,
        args: &[Value],
        expected: &Value,
        stdout: &str,
    ) -> Result<(), Verdict> {
        let digest = &mut self.digest;
        self.orders
            .check(ordinary, function, args, expected, stdout, |history| {
                digest.update(&(history.len() as u64).to_le_bytes());
                for &(ready, offset) in history {
                    digest.update(&(ready as u64).to_le_bytes());
                    digest.update(&(offset as u64).to_le_bytes());
                }
            })
            .map_err(|err| match err {
                OrderError::Inconclusive(msg) => Inconclusive(msg),
                OrderError::StillBroken(msg) => StillBroken(msg),
                OrderError::Diverged(msg) => Diverged(msg),
            })
    }

    pub(crate) fn fields(&self) -> String {
        let mut fields = self.orders.fields();
        use std::fmt::Write;
        if let Some((original, candidate)) = &self.inputs {
            let _ = write!(
                fields,
                r#","original_sha256":"{}","candidate_sha256":"{}""#,
                slime_pkg::encode_hex(original),
                slime_pkg::encode_hex(candidate)
            );
        }
        self.orders
            .append_details(&mut fields, Some(&self.digest.finalize().to_hex()));
        fields
    }

    pub(crate) fn summary(&self) -> String {
        self.orders.summary()
    }
}

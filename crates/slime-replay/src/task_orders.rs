//! Explore complete, serial task dispatch orders of a verified VM candidate,
//! plus offline decision replay (`offline`) and bounded partial-order reduction (`por`).
//! The normal order is the reference execution and never earns a second pass.
pub mod offline;
pub mod por;

use slime_mir::TrapCode;
use slime_vm::{TaskSchedule, Value, Vm, VmError};
use std::fmt::Write;
use OrderError::{Diverged, Inconclusive, StillBroken};

pub enum OrderError {
    Diverged(String),
    Inconclusive(String),
    StillBroken(String),
}

pub fn program_trap(error: &VmError) -> bool {
    matches!(error, VmError::Trap { code, message, .. }
        if *code != TrapCode::MissingCapability
        && message != "VM step limit exceeded"
        && message != "call stack depth exceeded")
}

#[derive(Debug, PartialEq)]
pub struct Cleanup {
    allocations: u64,
    frees: u64,
    drops: u64,
}

impl Cleanup {
    pub fn read(vm: &Vm<'_>) -> Self {
        Self {
            allocations: vm.alloc_count,
            frees: vm.free_count,
            drops: vm.drop_count,
        }
    }
}

/// At a matching assertion or task boundary both histories must agree.
/// At an earlier scalar trap only releases already observed are required
/// when the original still had live owners.
pub fn compare_releases(
    original: &Vm<'_>,
    candidate: &Vm<'_>,
    at_trap: bool,
) -> Result<(), String> {
    let prior = original.collection_releases()?;
    let now = candidate.collection_releases()?;
    if at_trap {
        if let Some(start) = original.trap_cleanup_start().filter(|&start| start < prior.1.len()) {
            return crate::releases::compare_trap_cleanup(prior, now, start);
        }
    }
    crate::releases::compare(prior, now, at_trap)
}

// A completed ownership scope before a scalar failure is evidence we can
// compare. A trap with live allocations doesn't predict cleanup after return.
pub fn completed_cleanup(original: &Vm<'_>, candidate: &Vm<'_>) -> Result<(), String> {
    let prior = Cleanup::read(original);
    let now = Cleanup::read(candidate);
    if prior.drops > 0 && prior.allocations == prior.frees && prior != now {
        return Err(format!(
            "completed cleanup changed from {prior:?} to {now:?}"
        ));
    }
    compare_releases(original, candidate, true)
}

#[derive(Default)]
pub struct TaskOrders {
    requested: usize,
    passed: usize,
    attempted: usize,
    schedule: TaskSchedule,
    remaining: Option<u64>,
}

impl TaskOrders {
    pub fn new(requested: usize, total_step_budget: Option<u64>) -> Self {
        Self {
            requested,
            remaining: total_step_budget,
            ..Self::default()
        }
    }

    pub fn reference(&mut self) -> Option<&mut TaskSchedule> {
        (self.requested != 0).then_some(&mut self.schedule)
    }

    pub fn requested(&self) -> bool {
        self.requested != 0
    }

    pub fn check(
        &mut self,
        ordinary: &Vm<'_>,
        function: &str,
        args: &[Value],
        expected: &Value,
        stdout: &str,
        mut observe: impl FnMut(&[(usize, usize)]),
    ) -> Result<(), OrderError> {
        while self.passed < self.requested {
            if !self.schedule.advance() {
                return Err(Inconclusive(format!(
                    "exhausted sibling task orders after {} of {} requested alternatives",
                    self.passed, self.requested
                )));
            }
            let mut config = ordinary.config.clone();
            if let Some(remaining) = self.remaining {
                config.max_steps = config.max_steps.min(remaining);
            }
            let mut vm = Vm::with_config(ordinary.module, config);
            vm.trace_collections();
            let result = vm.call_scheduled(function, args.to_vec(), &mut self.schedule);
            if let Some(remaining) = &mut self.remaining {
                *remaining = remaining.saturating_sub(vm.steps);
            }
            self.attempted += 1;
            observe(self.schedule.history());
            let n = self.attempted;
            if let Err(error) = &result {
                if !program_trap(error) {
                    return Err(Inconclusive(format!("task order {n}: {error}")));
                }
            }
            if vm.take_stdout() != stdout {
                return Err(Diverged(format!("task order {n} changed console output")));
            }
            match result {
                Ok(value) if value != *expected => {
                    return Err(StillBroken(format!(
                        "task order {n} returned {value:?}, expected {expected:?}"
                    )))
                }
                Err(VmError::Trap { message, .. }) => {
                    return Err(StillBroken(format!("task order {n} trapped: {message}")));
                }
                Err(error) => return Err(Inconclusive(format!("task order {n}: {error}"))),
                Ok(_) => {}
            }
            if Cleanup::read(&vm) != Cleanup::read(ordinary) {
                return Err(Inconclusive(format!(
                    "task order {n} changed cleanup totals"
                )));
            }
            compare_releases(ordinary, &vm, false)
                .map_err(|detail| Inconclusive(format!("task order {n}: {detail}")))?;
            self.passed += 1;
        }
        Ok(())
    }

    pub fn fields(&self) -> String {
        format!(r#""sim_runs_passed":{}"#, self.passed)
    }

    pub fn append_details(&self, fields: &mut String, digest: Option<&str>) {
        if self.requested > 0 {
            let last = self.schedule.history();
            let _ = write!(
                fields,
                r#","sim_model":"vm_sibling_order","sim_requested":{},"sim_attempted":{}{},"sim_last_choices":["#,
                self.requested,
                self.attempted,
                digest
                    .map(|d| format!(r#","sim_history_blake3":"{d}""#))
                    .unwrap_or_default()
            );
            if self.attempted > 0 {
                for (i, (ready, offset)) in last.iter().enumerate() {
                    if i != 0 {
                        fields.push(',');
                    }
                    let _ = write!(fields, "[{ready},{offset}]");
                }
            }
            fields.push(']');
        }
    }

    pub fn summary(&self) -> String {
        if self.requested == 0 {
            return String::new();
        }
        format!(
            " ({} of {} alternative VM sibling orders passed)",
            self.passed, self.requested
        )
    }
}

//! Keep independent constraints on one call, including early exits.
use super::{BloodCtx, FnDecl};

pub(super) struct Limit {
    counter: &'static str,
    start: String,
    max: u64,
}

impl Limit {
    pub(super) fn start(&self) -> String {
        format!("let {} = {}()", self.start, self.counter)
    }

    pub(super) fn check(&self) -> String {
        format!(
            "assert {}() - {} <= {}u64",
            self.counter, self.start, self.max
        )
    }
}

impl BloodCtx<'_> {
    pub(super) fn runtime_limits(&mut self, f: &FnDecl) -> Vec<Limit> {
        let Some(budget) = f.attrs.iter().find(|a| a.name == "budget") else {
            return Vec::new();
        };
        let runtime = !budget.args.iter().any(|a| a == "runtime:false");
        let mut limits = Vec::new();
        for arg in &budget.args {
            if matches!(arg.as_str(), "runtime:true" | "runtime:false") {
                continue;
            }
            let parsed = arg.split_once(':').and_then(|(name, n)| {
                let counter = match name {
                    "max_heap_allocs" => "heap_allocs",
                    "max_steps" => "vm_steps",
                    "max_buffer_copies" => "buffer_copies",
                    _ => return None,
                };
                Some((counter, n.replace('_', "").parse::<u64>().ok()?))
            });
            let Some((counter, max)) = parsed else {
                self.em.diag(
                    "M_BLOOD_BUDGET",
                    f.line,
                    format!("unsupported budget {arg}"),
                );
                continue;
            };
            if !runtime {
                if counter == "heap_allocs" && max == 0 {
                    self.em.writeln("@no_alloc");
                } else {
                    self.em.diag(
                        "M_BLOOD_BUDGET",
                        f.line,
                        format!("cannot enforce static {arg}"),
                    );
                }
                continue;
            }
            if counter == "vm_steps" {
                self.em.writeln(&format!("@budget(steps <= {max})"));
                if self.uses_workers {
                    self.em.emit_obligation(
                        "blood",
                        "compiled_step_budget",
                        f.line,
                        arg,
                        "Verify that this bound includes worker execution and coroutine resumes.",
                    );
                }
                continue;
            }
            let shadowed =
                |name: &str| self.own.contains(name) || f.params.iter().any(|p| p.name == name);
            if shadowed(counter) {
                self.em.diag(
                    "M_BLOOD_BUDGET",
                    f.line,
                    format!("{counter} is shadowed at the runtime budget"),
                );
                continue;
            }
            let mut start = format!("_blood_before_{counter}");
            while shadowed(&start) {
                start.push('_');
            }
            limits.push(Limit {
                counter,
                start,
                max,
            });
        }
        limits
    }
}

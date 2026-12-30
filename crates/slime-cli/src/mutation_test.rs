//! Deterministic MIR fault-injection (mutation testing) to measure whether
//! a Slime test suite detects planted defects in production functions.

use slime_mir::{
    BinOp, ConstValue, FuncId, Module, Operand, Rvalue, Statement, Terminator,
};
use slime_vm::{NullCapabilities, VmConfig, VmImage};

/// Description of one planted MIR fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct MutantInfo {
    pub(crate) func_id: FuncId,
    pub(crate) func_name: String,
    pub(crate) block: usize,
    pub(crate) site: String,
    pub(crate) description: String,
}

/// Summary of running a test suite against all generated mutants.
#[derive(Clone, Debug)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct MutationReport {
    pub(crate) total: usize,
    pub(crate) killed: usize,
    pub(crate) survived: usize,
    pub(crate) timed_out: usize,
    pub(crate) baseline_failed: bool,
    pub(crate) survivors: Vec<MutantInfo>,
}

#[cfg(test)]
impl MutationReport {
    pub(crate) fn kill_ratio(&self) -> f64 {
        if self.total == 0 {
            1.0
        } else {
            (self.killed + self.timed_out) as f64 / self.total as f64
        }
    }
}

/// Generates single-site mutants for all non-test functions in `module`.
pub(crate) fn generate_mutants(module: &Module, max_mutants: usize) -> Vec<(MutantInfo, Module)> {
    let mut out = Vec::new();
    for func in &module.functions {
        if func.name.starts_with("__test_") || func.extern_c.is_some() || func.intrinsic.is_some() {
            continue;
        }
        for (bi, block) in func.blocks.iter().enumerate() {
            for (si, stmt) in block.stmts.iter().enumerate() {
                if out.len() >= max_mutants {
                    return out;
                }
                if let Statement::Assign {
                    rvalue: Rvalue::BinaryOp { op, .. },
                    ..
                } = stmt
                {
                    if let Some((replacement, desc)) = mutate_binop(*op) {
                        let mut mutated = module.clone();
                        if let Statement::Assign {
                            rvalue: Rvalue::BinaryOp { op: target_op, .. },
                            ..
                        } = &mut mutated.functions[func.id.index()].blocks[bi].stmts[si]
                        {
                            *target_op = replacement;
                        }
                        out.push((
                            MutantInfo {
                                func_id: func.id,
                                func_name: func.name.clone(),
                                block: bi,
                                site: format!("stmt:{si}"),
                                description: desc.to_owned(),
                            },
                            mutated,
                        ));
                    }
                }
            }
            if out.len() >= max_mutants {
                return out;
            }
            match &block.terminator {
                Terminator::Branch {
                    then_block,
                    else_block,
                    ..
                } if then_block != else_block => {
                    let mut mutated = module.clone();
                    if let Terminator::Branch {
                        then_block: t,
                        else_block: e,
                        ..
                    } = &mut mutated.functions[func.id.index()].blocks[bi].terminator
                    {
                        std::mem::swap(t, e);
                    }
                    out.push((
                        MutantInfo {
                            func_id: func.id,
                            func_name: func.name.clone(),
                            block: bi,
                            site: "term:branch".to_owned(),
                            description: "swap branch targets".to_owned(),
                        },
                        mutated,
                    ));
                }
                Terminator::Return {
                    value: Operand::Const(c),
                    ..
                } => {
                    if let Some((replacement, desc)) = mutate_const(c) {
                        let mut mutated = module.clone();
                        if let Terminator::Return { value, .. } =
                            &mut mutated.functions[func.id.index()].blocks[bi].terminator
                        {
                            *value = Operand::Const(replacement);
                        }
                        out.push((
                            MutantInfo {
                                func_id: func.id,
                                func_name: func.name.clone(),
                                block: bi,
                                site: "term:return".to_owned(),
                                description: desc.to_owned(),
                            },
                            mutated,
                        ));
                    }
                }
                _ => {}
            }
        }
    }
    out
}

fn mutate_binop(op: BinOp) -> Option<(BinOp, &'static str)> {
    Some(match op {
        BinOp::CheckedAdd => (BinOp::CheckedSub, "add -> sub"),
        BinOp::CheckedSub => (BinOp::CheckedAdd, "sub -> add"),
        BinOp::CheckedMul => (BinOp::CheckedDiv, "mul -> div"),
        BinOp::CheckedDiv => (BinOp::CheckedMul, "div -> mul"),
        BinOp::Lt => (BinOp::Le, "lt -> le"),
        BinOp::Le => (BinOp::Lt, "le -> lt"),
        BinOp::Gt => (BinOp::Ge, "gt -> ge"),
        BinOp::Ge => (BinOp::Gt, "ge -> gt"),
        BinOp::Eq => (BinOp::Ne, "eq -> ne"),
        BinOp::Ne => (BinOp::Eq, "ne -> eq"),
        _ => return None,
    })
}

fn mutate_const(c: &ConstValue) -> Option<(ConstValue, &'static str)> {
    Some(match c {
        ConstValue::Bool(b) => (ConstValue::Bool(!*b), "flip returned bool"),
        ConstValue::I32(n) => (
            ConstValue::I32(if *n == 0 { 1 } else { 0 }),
            "perturb returned i32",
        ),
        ConstValue::I64(n) => (
            ConstValue::I64(if *n == 0 { 1 } else { 0 }),
            "perturb returned i64",
        ),
        ConstValue::U32(n) => (
            ConstValue::U32(if *n == 0 { 1 } else { 0 }),
            "perturb returned u32",
        ),
        ConstValue::U64(n) => (
            ConstValue::U64(if *n == 0 { 1 } else { 0 }),
            "perturb returned u64",
        ),
        _ => return None,
    })
}

/// Runs `tests` against each mutant on fresh isolated VM instances.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn run_mutation_suite(
    module: &Module,
    tests: &[FuncId],
    max_mutants: usize,
    max_steps: u64,
) -> MutationReport {
    let mutants = generate_mutants(module, max_mutants);
    let total = mutants.len();
    // Verify unmutated tests pass before attributing failures to planted faults.
    let base_image = VmImage::new(module);
    for &tid in tests {
        let mut vm = base_image.instantiate();
        vm.config = VmConfig {
            max_steps,
            ..VmConfig::default()
        };
        let mut caps = NullCapabilities;
        if vm.call(tid, Vec::new(), &mut caps, None).is_err() {
            return MutationReport {
                total,
                killed: 0,
                survived: 0,
                timed_out: 0,
                baseline_failed: true,
                survivors: Vec::new(),
            };
        }
    }
    let mut killed = 0usize;
    let mut survived = 0usize;
    let mut timed_out = 0usize;
    let mut survivors = Vec::new();
    for (info, mutated) in mutants {
        let image = VmImage::new(&mutated);
        let mut saw_fail = false;
        let mut saw_timeout = false;
        for &tid in tests {
            let mut vm = image.instantiate();
            vm.config = VmConfig {
                max_steps,
                ..VmConfig::default()
            };
            let mut caps = NullCapabilities;
            match vm.call(tid, Vec::new(), &mut caps, None) {
                Ok(_) => {}
                Err(slime_vm::VmError::Trap { message, .. })
                    if message.contains("step limit exceeded") =>
                {
                    saw_timeout = true;
                    break;
                }
                Err(_) => {
                    saw_fail = true;
                    break;
                }
            }
        }
        if saw_fail {
            killed += 1;
        } else if saw_timeout {
            timed_out += 1;
        } else {
            survived += 1;
            survivors.push(info);
        }
    }
    MutationReport {
        total,
        killed,
        survived,
        timed_out,
        baseline_failed: false,
        survivors,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutation_suite_kills_tested_faults_and_reports_untested_survivor() {
        let mut mir = slime_lower::compile_to_mir(
            "mut_probe",
            r#"
fn add_one(x: i32) -> i32 { x + 1 }
fn untested() -> i32 { 7 }
test "checks add_one" {
    assert add_one(4) == 5
}
"#,
        )
        .expect("compile");
        slime_lower::verify_mir(&mut mir).expect("verify");
        let tests: Vec<FuncId> = mir
            .functions
            .iter()
            .filter(|f| f.name.starts_with("__test_"))
            .map(|f| f.id)
            .collect();
        let report = run_mutation_suite(&mir, &tests, 32, 10_000);
        assert!(!report.baseline_failed, "unmutated baseline must pass");
        assert!(report.total >= 2, "expected mutants for both functions: {report:?}");
        assert!(report.killed >= 1, "add_one mutant must be killed: {report:?}");
        assert!(
            report.survivors.iter().any(|m| m.func_name == "untested"),
            "untested survivor must be reported: {report:?}"
        );
        assert_eq!(report.survived, report.survivors.len());
        assert_eq!(report.killed + report.survived + report.timed_out, report.total);
        assert!(report.kill_ratio() > 0.0 && report.kill_ratio() < 1.0);

        let mut failing_mir = slime_lower::compile_to_mir(
            "mut_base_fail",
            r#"
fn add_one(x: i32) -> i32 { x + 1 }
test "broken baseline" {
    assert add_one(4) == 99
}
"#,
        )
        .expect("compile failing");
        slime_lower::verify_mir(&mut failing_mir).expect("verify failing");
        let ftests: Vec<FuncId> = failing_mir
            .functions
            .iter()
            .filter(|f| f.name.starts_with("__test_"))
            .map(|f| f.id)
            .collect();
        let bad_report = run_mutation_suite(&failing_mir, &ftests, 8, 10_000);
        assert!(bad_report.baseline_failed);
        assert_eq!(bad_report.killed, 0);
    }
}

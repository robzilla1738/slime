//! Checked source-level regressions for ordered, integer and bool observations.
use super::{scalar, Case, Module, Session};
use crate::program_inputs::Source;
use slime_mir::{Statement, TrapCode};
use slime_vm::{Vm, VmError};

impl Source {
    pub(super) fn verify(
        self,
        original: &Module,
        test: &str,
        expect_pass: bool,
    ) -> Result<(), String> {
        let (module, id) = self.with_test(original, test)?;
        let f = &module.functions[id.index()];
        match (expect_pass, Vm::new(&module).call_by_name(&f.name, vec![])) {
            (true, Ok(_)) => Ok(()),
            (
                false,
                Err(VmError::Trap {
                    code: TrapCode::AssertFailed,
                    span,
                    ..
                }),
            ) if f
                .blocks
                .iter()
                .flat_map(|block| &block.stmts)
                .any(|stmt| matches!(stmt, Statement::Assert { span: at, .. } if *at == span)) =>
            {
                Ok(())
            }
            (true, Err(e)) => Err(format!("baseline failed generated regression: {e}")),
            _ => Err("candidate must fail a generated assertion".into()),
        }
    }
}

// Only canonical values emitted by the VM enter generated source. Unsuffixed
// integers let the checker infer narrow field widths from the call or equality.
fn literal(value: &str) -> Result<&str, String> {
    match value.split_once(':') {
        Some(("i32" | "u32" | "i64" | "u64" | "bool", raw)) => Ok(raw),
        _ => Err("baseline tests currently require integer or bool observations and inputs".into()),
    }
}

pub(super) fn render(case: &Case<'_>, module: &Module) -> Result<String, String> {
    let mut session = Session::new(module, case.init)?;
    let mut source = format!("test \"baseline {}\" {{\n", case.name);
    if let Some(init) = case.init {
        source.push_str(&format!("    let mut observed_state = {init}()\n"));
    }
    for (index, step) in case.steps.iter().enumerate() {
        let observed = session.observe(step, case.watch)?;
        let mut args = Vec::new();
        if case.init.is_some() {
            args.push("mut observed_state".to_owned());
        }
        let f = module
            .func_by_name(step.function)
            .ok_or("missing step function")?;
        for (spec, param) in step.args.iter().zip(&f.locals[args.len()..]) {
            let value = super::parse_typed_arg(spec, &param.ty)?;
            args.push(literal(&scalar(&value)?)?.to_owned());
        }
        let result = format!("observed_result_{index}");
        let binding = if case
            .watch
            .iter()
            .any(|p| p.split('.').next() == Some("result"))
        {
            format!("let {result} = ")
        } else {
            String::new()
        };
        source.push_str(&format!(
            "    // {}\n    {binding}{}({})\n",
            step.id,
            step.function,
            args.join(", ")
        ));
        for (path, value) in case.watch.iter().zip(observed) {
            let mut fields = path.split('.');
            let mut expr = match fields.next() {
                Some("state") => "observed_state".to_owned(),
                Some("result") => result.clone(),
                _ => return Err("cannot emit assertions for stdout".into()),
            };
            for field in fields {
                if let Ok(n) = field.parse::<usize>() {
                    expr.push_str(&format!("[{n}usize]"));
                } else {
                    expr.push('.');
                    expr.push_str(field);
                }
            }
            source.push_str(&format!("    assert {expr} == {}\n", literal(&value)?));
        }
    }
    source.push_str("}\n");
    Ok(source)
}

//! Compile the reviewed test, with only scalar observations bound by the runner.
//! Never interpolate recorded text, paths or candidate output into Slime source.
use super::{decode, ProofContract};
use slime_replay::mini_json::{parse, Json};
use slime_vm::{Vm, VmError};
use std::{fs, io::Write, path::Path};

fn render(bytes: &[u8], limit: Option<u64>) -> String {
    let digest = slime_pkg::encode_hex(&slime_pkg::sha256(bytes));
    let budget = limit.map_or(String::new(), |n| {
        format!("    assert handle_opens() <= {n}u64\n")
    });
    format!("// Slime retained test v1\n// Companion SHA-256 {digest}\n// Run with slime test <file> --offline --candidate <path>\ntest \"retained requests\" {{\n    assert contract_passed()\n{budget}}}\n")
}

fn check_policy(policy: &str, limit: Option<u64>) -> Result<(), String> {
    if limit.is_some() && !ProofContract::parse_toml(policy)?.require_handle_cleanup {
        return Err("--max-opens requires a contract with handle cleanup enabled".into());
    }
    Ok(())
}

pub(crate) fn export(path: &str, out: &str, limit: Option<u64>) -> Result<i32, String> {
    if Path::new(out).with_extension("slimecase") != Path::new(path) {
        return Err("use the same directory and stem for the test and its .slimecase".into());
    }
    let bytes = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let (_, policy) = decode(&bytes)?;
    check_policy(policy, limit)?;
    fs::File::create_new(out)
        .and_then(|mut f| f.write_all(render(&bytes, limit).as_bytes()))
        .map_err(|e| format!("{out}: {e}"))?;
    println!("Run with slime test {out} --offline --candidate PATH");
    Ok(0)
}

fn verify(source: &str, bytes: &[u8]) -> Result<Option<u64>, String> {
    let limit = source.lines().find_map(|line| {
        line.strip_prefix("    assert handle_opens() <= ")?
            .strip_suffix("u64")?
            .parse::<u64>()
            .ok()
    });
    if source != render(bytes, limit) {
        return Err(
            "test source or companion digest mismatch. Regenerate from a reviewed .slimecase"
                .into(),
        );
    }
    Ok(limit)
}

fn evaluate(source: &str, pass: bool, opens: Option<u64>) -> Result<bool, String> {
    let mut bound = format!("{source}\nfn contract_passed() -> bool {{ {pass} }}\n");
    if let Some(n) = opens {
        bound.push_str(&format!("fn handle_opens() -> u64 {{ {n}u64 }}\n"));
    }
    let module = crate::commands::compile_verified_mir("retained.slime", &bound)?;
    let mut tests = module
        .functions
        .iter()
        .filter(|f| f.name.starts_with("__test_"));
    let test = tests.next().ok_or("retained test missing")?;
    if tests.next().is_some() {
        return Err("expected one retained test".into());
    }
    match Vm::new(&module).call_by_name(&test.name, vec![]) {
        Ok(_) => Ok(true),
        Err(VmError::Trap {
            code: slime_mir::TrapCode::AssertFailed,
            ..
        }) => Ok(false),
        Err(e) => Err(format!("retained test failed to execute: {e}")),
    }
}

fn measured(proof: &Json) -> Option<u64> {
    let ownership = proof.get("ownership")?;
    if ownership.get("complete")?.as_bool()? {
        ownership.get("opened")?.as_u64()
    } else {
        None
    }
}

pub(crate) fn run(path: &str, candidate: &str, json: bool) -> Result<i32, String> {
    let case = Path::new(path).with_extension("slimecase");
    let case = case.to_str().ok_or("invalid case path")?;
    let bytes = fs::read(case).map_err(|e| format!("{case}: {e}"))?;
    let source = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let limit = verify(&source, &bytes)?;
    let (run, policy) = decode(&bytes)?;
    check_policy(policy, limit)?;
    let (status, text) = crate::v05_cli::request::prove_recording_render(
        case,
        candidate,
        run,
        Some(policy),
        None,
        None,
        true,
    )?;
    let proof = parse(&text)?;
    let opens = measured(&proof);
    let exceeded = limit.zip(opens).is_some_and(|(max, n)| n > max);
    let verdict = proof.get("verdict").and_then(Json::as_str);
    let pass = status == 0 && verdict == Some("pass");
    let failed = status == 1 || verdict == Some("fail") || exceeded;
    let executed = if (limit.is_none() || opens.is_some()) && (pass || failed) {
        let success = evaluate(&source, pass, limit.and(opens))?;
        if success != (pass && !exceeded) {
            return Err("retained Slime assertion disagrees with proof".into());
        }
        true
    } else {
        false
    };
    let (code, outcome) = if failed {
        (1, "fail")
    } else if executed {
        (0, "pass")
    } else {
        (4, "inconclusive")
    };
    if json {
        println!(
            "{}",
            Json::obj([
                ("verdict", Json::s(outcome)),
                ("executed", Json::Bool(executed)),
                ("max_opens", limit.map_or(Json::Null, Json::Uint)),
                ("opened", opens.map_or(Json::Null, Json::Uint)),
                (
                    "budget_exceeded",
                    if limit.is_some() && opens.is_some() {
                        Json::Bool(exceeded)
                    } else {
                        Json::Null
                    }
                ),
                ("proof", proof),
            ])
            .to_compact()
        );
    } else {
        println!(
            "{outcome}: {path} — {}",
            proof
                .get("detail")
                .and_then(Json::as_str)
                .unwrap_or("see --json")
        );
        if let Some(n) = limit {
            println!(
                "Handle opens: {} (limit {n})",
                opens.map_or_else(|| "unknown".to_string(), |v| v.to_string())
            );
        }
    }
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn binds_exact_case_and_runs_both_assertions() {
        let source = render(b"first", Some(30));
        assert_eq!(verify(&source, b"first").unwrap(), Some(30));
        assert!(verify(&source, b"second").is_err());
        assert!(verify(
            &source.replace("assert contract_passed()", "assert true"),
            b"first"
        )
        .is_err());
        assert!(evaluate(&source, true, Some(30)).unwrap());
        assert!(!evaluate(&source, true, Some(31)).unwrap());
        assert!(!evaluate(&source, false, Some(29)).unwrap());
        assert!(evaluate(&render(b"first", None), true, None).unwrap());
        assert_eq!(
            measured(&parse(r#"{"ownership":{"complete":false,"opened":0}}"#).unwrap()),
            None
        );
    }
}

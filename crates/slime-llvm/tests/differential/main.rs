#![allow(clippy::unwrap_used, missing_docs)]
use std::fs;
use std::path::Path;
use std::process::Command;

use slime_llvm::*;
use slime_mir::*;
use slime_vm::*;

mod modules;
mod tests_a;
mod tests_b;
mod tests_c;
mod tests_struct_array;

use modules::*;

fn sp(s: u32, e: u32) -> Span {
    Span::new(0, s, e)
}

fn temp_out(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("slime_diff_{}", std::process::id()));
    let _ = fs::create_dir_all(&dir);
    dir.join(name)
}

/// Runs an exported wasm32 function via Node.js, returning `Ok(raw_i32_or_u32_string)`
/// or `Err(trap_code)` if a WebAssembly RuntimeError trap fired.
fn run_wasm_export(wasm_path: &Path, fn_name: &str, args: &[&str], read_trap_code: bool) -> Result<String, u32> {
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  const ex = instance.exports;
  try {{
    const r = ex[{fn_name:?}]({args});
    if (typeof r === "bigint") console.log("OK:" + r.toString());
    else if (r === undefined) console.log("OK:unit");
    else console.log("OK:" + r.toString());
  }} catch (e) {{
    if ({read_trap} && ex.__slime_trap_code) {{
      const mem = new DataView(ex.memory.buffer);
      const code = mem.getUint32(ex.__slime_trap_code.value, true);
      console.log("TRAP:" + code);
    }} else {{
      console.log("TRAP:0");
    }}
  }}
}})();
"#,
        path = wasm_path.to_str().unwrap(),
        fn_name = fn_name,
        args = args.join(", "),
        read_trap = if read_trap_code { "true" } else { "false" },
    );
    let out = Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .expect("node must be available");
    assert!(
        out.status.success(),
        "node execution failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if let Some(v) = s.strip_prefix("OK:") {
        Ok(v.to_string())
    } else if let Some(c) = s.strip_prefix("TRAP:") {
        Err(c.parse::<u32>().unwrap_or(0))
    } else {
        panic!("unexpected node output: {s}");
    }
}

fn run_native_harness(module: &Module, harness_c: &str, name: &str) -> Result<String, i32> {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        tree_shake: true,
        ..Default::default()
    };
    let emitted = emit_module(module, &opts).expect("native LLVM IR emission failed");
    let exe = temp_out(name);
    compile_native(&emitted.llvm_ir, &exe, &opts, Some(harness_c))
        .expect("native clang build failed");
    let out = Command::new(&exe).output().expect("native execution failed");
    let _ = fs::remove_file(&exe);
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(out.status.code().unwrap_or(-1))
    }
}


fn serde_json_quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

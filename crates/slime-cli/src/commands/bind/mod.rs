//! `slime bind` command declaration and implementation.

use std::fs;
use std::path::Path;
use std::process::Command;

use crate::cli::*;
use super::shared::*;

pub(crate) const COMMAND: CommandSpec = CommandSpec {
    name: r##"bind"##,
    about: r##"Generate safe Slime FFI bindings from a C11/C++ header or Rust crate"##,
    help: &[
        HelpBlock { order: 121, text: r##"  bind <header.h> --out DIR [--name N] [--lib L] [--umbrella] [--json]
    [--cpp [--std c++17|c++20|c++23] [--include DIR]...]
    [--rust <crate|rustdoc.json> [--max-workers W] [--max-queue Q] [--allow-unsafe] [--no-default-features] [--features LIST]]
                                                 Generate safe Slime FFI bindings from C11/C++ header or Rust crate"## },
    ],
    options: &[
        OptionSpec { flags: &[r##"--cpp"##], value: None, help: r##"Bind a C++17/20/23 header via clang++ AST JSON and emit exception-safe shim"## },
        OptionSpec { flags: &[r##"--std"##], value: Some(r##"STD"##), help: r##"C++ standard flag for --cpp (default: c++17)"## },
        OptionSpec { flags: &[r##"--include"##], value: Some(r##"DIR"##), help: r##"Extra include directory passed as -I to clang++ for --cpp (repeatable)"## },
        OptionSpec { flags: &[r##"--rust"##], value: None, help: r##"Bind a Rust crate directory, Cargo.toml, or rustdoc JSON payload"## },
        OptionSpec { flags: &[r##"--out"##], value: Some(r##"DIR"##), help: r##"Output package directory"## },
        OptionSpec { flags: &[r##"-o"##], value: Some(r##"DIR"##), help: r##"Alias for --out"## },
        OptionSpec { flags: &[r##"--name"##], value: Some(r##"N"##), help: r##"Package name"## },
        OptionSpec { flags: &[r##"--lib"##], value: Some(r##"L"##), help: r##"Link library name"## },
        OptionSpec { flags: &[r##"--link"##], value: Some(r##"L"##), help: r##"Alias for --lib"## },
        OptionSpec { flags: &[r##"--umbrella"##], value: None, help: r##"Include direct same-directory umbrella sibling headers"## },
        OptionSpec { flags: &[r##"--max-workers"##], value: Some(r##"W"##), help: r##"Rust async bridge worker count (1..=64)"## },
        OptionSpec { flags: &[r##"--max-queue"##], value: Some(r##"Q"##), help: r##"Rust async bridge ready-queue capacity (>= 1)"## },
        OptionSpec { flags: &[r##"--allow-unsafe"##], value: None, help: r##"Include unsafe Rust functions behind catch_unwind shims"## },
        OptionSpec { flags: &[r##"--no-default-features"##], value: None, help: r##"Disable default features in generated Rust shim Cargo.toml"## },
        OptionSpec { flags: &[r##"--features"##], value: Some(r##"LIST"##), help: r##"Comma-separated Cargo features to enable for --rust"## },
        OptionSpec { flags: &[r##"--json"##], value: None, help: r##"Emit JSON report"## },
    ],
    json: JsonSpec::Flag { flag: "--json", schema: "schema_version,package,out_dir,functions,structs,enums,linear_handles,audit" },
    agent: None,
    run,
};

struct BindArgs {
    target: String,
    out_dir: String,
    name: Option<String>,
    lib: Option<String>,
    umbrella: bool,
    cpp: bool,
    cpp_std: Option<String>,
    include_dirs: Vec<String>,
    rust: bool,
    max_workers: usize,
    max_queue: usize,
    allow_unsafe: bool,
    default_features: bool,
    features: Vec<String>,
    json: bool,
}

fn parse_bind(args: &[String]) -> Result<BindArgs, String> {
    let mut target = None;
    let mut out_dir = None;
    let mut name = None;
    let mut lib = None;
    let mut umbrella = false;
    let mut cpp = false;
    let mut cpp_std = None;
    let mut include_dirs = Vec::new();
    let mut rust = false;
    let mut max_workers = 4usize;
    let mut max_queue = 64usize;
    let mut allow_unsafe = false;
    let mut default_features = true;
    let mut features = Vec::new();
    let mut json = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--out" | "-o" => out_dir = Some(next_arg(args, &mut i, "--out")?),
            "--name" => name = Some(next_arg(args, &mut i, "--name")?),
            "--lib" | "--link" => lib = Some(next_arg(args, &mut i, "--link")?),
            "--umbrella" => umbrella = true,
            "--cpp" => cpp = true,
            "--std" => cpp_std = Some(next_arg(args, &mut i, "--std")?),
            "--include" => include_dirs.push(next_arg(args, &mut i, "--include")?),
            "--rust" => rust = true,
            "--max-workers" => {
                let raw = next_arg(args, &mut i, "--max-workers")?;
                max_workers = raw.parse::<usize>().map_err(|_| format!("invalid --max-workers `{raw}`"))?;
            }
            "--max-queue" => {
                let raw = next_arg(args, &mut i, "--max-queue")?;
                max_queue = raw.parse::<usize>().map_err(|_| format!("invalid --max-queue `{raw}`"))?;
            }
            "--allow-unsafe" => allow_unsafe = true,
            "--no-default-features" => default_features = false,
            "--features" => {
                let raw = next_arg(args, &mut i, "--features")?;
                // Preserve whitespace and duplicates so validate_cargo_features rejects them uniformly.
                for part in raw.split(',') {
                    features.push(part.to_owned());
                }
            }
            "--json" => json = true,
            f if f.starts_with('-') => return Err(format!("unknown option `{f}` for `slime bind`")),
            p => {
                if target.is_some() {
                    return Err(format!("unexpected extra argument `{p}`"));
                }
                target = Some(p.to_owned());
            }
        }
        i += 1;
    }
    Ok(BindArgs {
        target: target.ok_or_else(|| "missing <header.h> (or --rust <crate|rustdoc.json>) for `slime bind`".to_owned())?,
        out_dir: out_dir.ok_or_else(|| "missing `--out <pkg_dir>` for `slime bind`".to_owned())?,
        name,
        lib,
        umbrella,
        cpp,
        cpp_std,
        include_dirs,
        rust,
        max_workers,
        max_queue,
        allow_unsafe,
        default_features,
        features,
        json,
    })
}

pub(crate) fn run(args: &[String]) -> Result<i32, CliError> {
    let a = parse_bind(args).map_err(CliError::usage)?;
    if a.cpp && a.rust {
        return Err(CliError::usage("`--cpp` cannot be combined with `--rust`".to_owned()));
    }
    if a.cpp && a.umbrella {
        return Err(CliError::usage("`--cpp` cannot be combined with `--umbrella`".to_owned()));
    }
    if a.cpp {
        if !a.features.is_empty() {
            return Err(CliError::usage("`--features` requires `--rust`".to_owned()));
        }
        return run_cpp(&a);
    }
    if a.cpp_std.is_some() {
        return Err(CliError::usage("`--std` requires `--cpp`".to_owned()));
    }
    if !a.include_dirs.is_empty() {
        return Err(CliError::usage("`--include` requires `--cpp`".to_owned()));
    }
    if a.rust {
        return run_rust(&a).map_err(CliError::runtime);
    }
    if !a.features.is_empty() {
        return Err(CliError::usage("`--features` requires `--rust`".to_owned()));
    }
    if a.umbrella {
        return run_umbrella(&a).map_err(CliError::runtime);
    }
    crate::v05_cli::cmd_bind(&a.target, &a.out_dir, a.name.as_deref(), a.lib.as_deref(), a.json).map_err(CliError::runtime)
}

fn validate_cpp_package_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        || name.starts_with('-')
    {
        return Err(format!(
            "invalid --name `{name}` (expected non-empty ASCII [A-Za-z0-9_-], not starting with `-`)"
        ));
    }
    Ok(())
}

fn run_cpp(a: &BindArgs) -> Result<i32, CliError> {
    use slime_interop::cpp_bind::{bind_cpp_header, CppBindOptions};
    let std_ver = a.cpp_std.as_deref().unwrap_or("c++17");
    if !matches!(std_ver, "c++17" | "c++20" | "c++23") {
        return Err(CliError::runtime(format!(
            "unsupported --std `{std_ver}` (expected c++17, c++20, or c++23)"
        )));
    }
    let pkg_name = a.name.clone().unwrap_or_else(|| module_stem(&a.target));
    validate_cpp_package_name(&pkg_name).map_err(CliError::usage)?;
    let mut opts = CppBindOptions::new(&a.target, &pkg_name);
    opts.std = std_ver.to_owned();
    opts.include_dirs = a.include_dirs.iter().map(std::path::PathBuf::from).collect();
    let bound = bind_cpp_header(&opts).map_err(|e| CliError::runtime(e.to_string()))?;

    let out_dir = Path::new(&a.out_dir);
    fs::create_dir_all(out_dir)
        .map_err(|e| CliError::runtime(format!("mkdir `{}`: {e}", out_dir.display())))?;
    let toml = format!(
        "[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"0.4\"\n",
        bound.package_name.replace('\\', "\\\\").replace('"', "\\\"")
    );
    fs::write(out_dir.join("slime.toml"), toml)
        .map_err(|e| CliError::runtime(format!("write slime.toml: {e}")))?;
    fs::write(out_dir.join("lib.slime"), &bound.slime_source)
        .map_err(|e| CliError::runtime(format!("write lib.slime: {e}")))?;
    let shim_name = format!("{}_shim.cpp", bound.package_name);
    fs::write(out_dir.join(&shim_name), &bound.c_shim_cpp)
        .map_err(|e| CliError::runtime(format!("write {shim_name}: {e}")))?;
    fs::write(out_dir.join("build.sh"), &bound.build_script_sh)
        .map_err(|e| CliError::runtime(format!("write build.sh: {e}")))?;

    let template_insts = bound.classes.iter().filter(|c| c.is_template_inst).count();
    let ctors: usize = bound.classes.iter().map(|c| c.ctors.len()).sum();
    let methods: usize = bound.classes.iter().map(|c| c.methods.len()).sum();
    let zc_params: usize = bound
        .functions
        .iter()
        .chain(bound.classes.iter().flat_map(|c| c.ctors.iter().chain(&c.methods)))
        .flat_map(|m| &m.params)
        .filter(|p| p.zero_copy_view)
        .count();
    if a.json {
        println!(
            r#"{{"schema_version":1,"mode":"cpp","package":"{}","out_dir":"{}","source_header":"{}","std":"{}","classes":{},"template_insts":{},"ctors":{},"methods":{},"functions":{},"zero_copy_params":{},"shim":"{}","build_script":"build.sh"}}"#,
            json_escape(&bound.package_name),
            json_escape(&a.out_dir),
            json_escape(&bound.source_header),
            json_escape(std_ver),
            bound.classes.len(),
            template_insts,
            ctors,
            methods,
            bound.functions.len(),
            zc_params,
            json_escape(&shim_name)
        );
    } else {
        println!(
            "bound C++ `{}` ({std_ver}) -> `{}` ({} class(es), {template_insts} template inst(s), {ctors} ctor(s), {methods} method(s), {} fn(s), {zc_params} zero-copy param(s))",
            a.target,
            a.out_dir,
            bound.classes.len(),
            bound.functions.len(),
        );
    }
    Ok(0)
}

fn run_rust(a: &BindArgs) -> Result<i32, String> {
    use slime_interop::rust_bind::{
        bind_rust_crate_from_json_with_features, discover_dep_rustdoc_jsons_with_features,
        validate_cargo_features, RustBindOptions,
    };
    let feat_refs: Vec<&str> = a.features.iter().map(String::as_str).collect();
    validate_cargo_features(&feat_refs).map_err(|e| e.to_string())?;
    let input = Path::new(&a.target);
    let out_dir = Path::new(&a.out_dir);
    let mut dep_jsons = std::collections::BTreeMap::new();
    let mut dep_warnings = Vec::new();
    let mut cargo_package_name = None;

    let root_json = if input.extension().and_then(|e| e.to_str()) == Some("json") {
        fs::read_to_string(input).map_err(|e| format!("failed to read `{}`: {e}", input.display()))?
    } else {
        let manifest = if input.is_dir() {
            input.join("Cargo.toml")
        } else {
            input.to_path_buf()
        };
        if !manifest.is_file() {
            return Err(format!("expected a rustdoc `.json` file, crate directory, or `Cargo.toml`, got `{}`", input.display()));
        }
        let target_dir = out_dir.join(".rustdoc_target");
        let mut rd_cmd = Command::new("cargo");
        rd_cmd
            .args(["+nightly", "rustdoc", "--offline", "--manifest-path"])
            .arg(&manifest)
            .arg("--target-dir")
            .arg(&target_dir);
        if !a.default_features {
            rd_cmd.arg("--no-default-features");
        }
        if !a.features.is_empty() {
            rd_cmd.arg("--features").arg(a.features.join(","));
        }
        let cmd_out = rd_cmd
            .args(["--lib", "--", "-Z", "unstable-options", "--output-format", "json"])
            .output()
            .map_err(|e| format!("failed to run cargo +nightly rustdoc: {e}"))?;
        if !cmd_out.status.success() {
            return Err(format!(
                "cargo +nightly rustdoc --offline failed ({}): {}",
                cmd_out.status,
                String::from_utf8_lossy(&cmd_out.stderr).trim()
            ));
        }
        let meta_out = Command::new("cargo")
            .args(["metadata", "--offline", "--no-deps", "--format-version", "1", "--manifest-path"])
            .arg(&manifest)
            .output()
            .map_err(|e| format!("failed to run cargo metadata --offline: {e}"))?;
        if !meta_out.status.success() {
            return Err(format!(
                "cargo metadata --offline failed: {}",
                String::from_utf8_lossy(&meta_out.stderr).trim()
            ));
        }
        let meta_text = String::from_utf8_lossy(&meta_out.stdout);
        let parsed = slime_lsp::json::parse_json(&meta_text)
            .map_err(|e| format!("invalid cargo metadata JSON: {e}"))?;
        let pkg = parsed
            .get("packages")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .ok_or_else(|| "cargo metadata returned no root package".to_owned())?;
        cargo_package_name = pkg.get("name").and_then(|v| v.as_str()).map(str::to_owned);
        let lib_ident = pkg
            .get("targets")
            .and_then(|v| v.as_array())
            .and_then(|ts| {
                ts.iter().find(|t| {
                    t.get("kind")
                        .and_then(|k| k.as_array())
                        .is_some_and(|ks| ks.iter().any(|x| matches!(x.as_str(), Some("lib" | "proc-macro"))))
                })
            })
            .and_then(|t| t.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.replace('-', "_"))
            .ok_or_else(|| format!("package in `{}` has no library target", manifest.display()))?;
        let json_path = target_dir.join("doc").join(format!("{lib_ident}.json"));
        let root = fs::read_to_string(&json_path)
            .map_err(|e| format!("failed to read `{}`: {e}", json_path.display()))?;
        let disc = discover_dep_rustdoc_jsons_with_features(
            &root,
            &manifest,
            &target_dir,
            a.default_features,
            &feat_refs,
        )
        .map_err(|e| e.to_string())?;
        dep_jsons = disc.jsons;
        dep_warnings = disc.warnings;
        root
    };

    let opts = RustBindOptions {
        package_name: a.name.clone(),
        link_lib_name: a.lib.clone(),
        max_workers: a.max_workers,
        max_queue: a.max_queue,
        allow_unsafe: a.allow_unsafe,
        cargo_package_name,
        default_features: a.default_features,
        dep_jsons,
    };
    let mut bound = bind_rust_crate_from_json_with_features(&root_json, &opts, &feat_refs)
        .map_err(|e| e.to_string())?;
    for warn in &dep_warnings {
        *bound
            .report
            .missing_capabilities
            .entry(slime_interop::R_BIND_EXTERN_TYPE.to_owned())
            .or_insert(0) += 1;
        bound.report.skipped.push(slime_interop::RustSkippedItem {
            name: "<dep_discovery>".to_owned(),
            kind: "dependency".to_owned(),
            code: slime_interop::R_BIND_EXTERN_TYPE.to_owned(),
            reason: warn.clone(),
        });
    }
    if !dep_warnings.is_empty() && bound.report.status == "wrapped_complete" {
        bound.report.status = "wrapped_with_diagnostics".to_owned();
    }

    let shim_src_dir = out_dir.join("shim/src");
    fs::create_dir_all(&shim_src_dir).map_err(|e| format!("mkdir `{}`: {e}", shim_src_dir.display()))?;
    fs::write(out_dir.join("slime.toml"), &bound.slime_toml)
        .map_err(|e| format!("write slime.toml: {e}"))?;
    fs::write(out_dir.join("lib.slime"), &bound.slime_lib)
        .map_err(|e| format!("write lib.slime: {e}"))?;
    fs::write(out_dir.join("audit.json"), &bound.audit_json)
        .map_err(|e| format!("write audit.json: {e}"))?;
    fs::write(out_dir.join("report.json"), bound.report.to_json())
        .map_err(|e| format!("write report.json: {e}"))?;
    fs::write(out_dir.join("shim/Cargo.toml"), &bound.shim_cargo_toml)
        .map_err(|e| format!("write shim/Cargo.toml: {e}"))?;
    fs::write(shim_src_dir.join("lib.rs"), &bound.shim_lib_rs)
        .map_err(|e| format!("write shim/src/lib.rs: {e}"))?;

    if a.json {
        println!(
            r#"{{"schema_version":1,"mode":"rust","package":"{}","out_dir":"{}","status":"{}","total_wrapped":{},"wrapped_functions":{},"wrapped_methods":{},"wrapped_value_structs":{},"wrapped_handles":{},"wrapped_enums":{},"wrapped_traits":{},"wrapped_iterators":{},"wrapped_async_fns":{},"skipped_count":{},"dep_warnings":{},"audit":{}}}"#,
            json_escape(a.name.as_deref().unwrap_or(&bound.report.crate_name)),
            json_escape(&a.out_dir),
            json_escape(&bound.report.status),
            bound.report.total_wrapped(),
            bound.report.wrapped_functions,
            bound.report.wrapped_methods,
            bound.report.wrapped_value_structs,
            bound.report.wrapped_handles,
            bound.report.wrapped_enums,
            bound.report.wrapped_traits,
            bound.report.wrapped_iterators,
            bound.report.wrapped_async_fns,
            bound.report.skipped.len(),
            dep_warnings.len(),
            bound.audit_json.trim()
        );
    } else {
        print!("{}", bound.report.to_human());
        for w in &dep_warnings {
            eprintln!("warning: {w}");
        }
    }
    Ok(0)
}

fn run_umbrella(a: &BindArgs) -> Result<i32, String> {
    use slime_interop::audit::{format_audit_human, format_audit_json};
    use slime_interop::bind::{bind_header_to_package, BindOptions};
    let pkg_name = a.name.clone().unwrap_or_else(|| module_stem(&a.target));
    let mut opts = BindOptions::new(&a.target, &pkg_name, &a.out_dir);
    opts.link_lib = a.lib.clone();
    opts.include_umbrella_siblings = true;
    if let Some(grand) = std::path::Path::new(&a.target).parent().and_then(|p| p.parent()) {
        if !grand.as_os_str().is_empty() && grand != std::path::Path::new("/") {
            opts.include_dirs.push(grand.to_path_buf());
        }
    }
    let res = bind_header_to_package(&opts).map_err(|e| e.to_string())?;
    let audit = &res.audit;
    if a.json {
        println!(
            r#"{{"schema_version":1,"package":"{}","out_dir":"{}","functions":{},"structs":{},"enums":{},"linear_handles":{},"audit":{}}}"#,
            json_escape(&res.header.package_name),
            json_escape(&a.out_dir),
            res.header.functions.len(),
            res.header.structs.len(),
            res.header.enums.len(),
            res.header.linear_handles.len(),
            format_audit_json(audit)
        );
    } else {
        println!(
            "bound `{}` -> `{}` ({} fn(s), {} struct(s), {} enum(s), {} @linear handle pair(s))",
            a.target,
            a.out_dir,
            res.header.functions.len(),
            res.header.structs.len(),
            res.header.enums.len(),
            res.header.linear_handles.len()
        );
        print!("{}", format_audit_human(audit));
    }
    Ok(0)
}

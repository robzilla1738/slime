//! One-command installable package bundle generator across all P07 ecosystems:
//! Node/TypeScript, Python, Kotlin/JVM, C#/.NET, Go, Swift, C++, and Wasm WIT.

use std::fs;
use std::path::Path;

use crate::abi::{to_pascal_case, AbiError, ExportModule};
use crate::c_emit::{emit_c_header, emit_cpp_header, CEmitOptions};
use crate::conformance::{emit_conformance_c_header, emit_conformance_json};
use crate::csharp_emit::{emit_csharp_package, CSharpEmitOptions};
use crate::go_emit::{emit_go_package, GoEmitOptions};
use crate::kotlin_emit::{emit_kotlin_package, KotlinEmitOptions};
use crate::python_emit::{emit_python_package, PythonEmitOptions};
use crate::swift_emit::{emit_module_map, emit_swift_wrapper, SwiftEmitOptions};
use crate::ts_emit::{emit_mjs_wrapper, emit_ts_declarations, TsEmitOptions};
use crate::wit_emit::{emit_wit_interface, WitEmitOptions};
use crate::Passing;

/// Target ecosystem identifier for [`emit_ecosystem_package`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ecosystem {
    /// Node.js / TypeScript ES module package (`package.json`, `.mjs`, `.d.ts`).
    Node,
    /// Python 3.11+ `ctypes` package (`pyproject.toml`, `slime_<mod>/`).
    Python,
    /// Kotlin / JVM + zero-copy JNI C bridge (`build.gradle.kts`, `.kt`, `.java`, `_jni.c`).
    Kotlin,
    /// C# / .NET package (`.csproj`, `.cs`).
    CSharp,
    /// Go cgo package (`go.mod`, `.go`).
    Go,
    /// Swift package (`module.modulemap`, `.h`, `.swift`).
    Swift,
    /// C11 + C++17 companion package (`.h`, `.hpp`).
    Cpp,
    /// Versioned WebAssembly Component Interface (`.wit`).
    Wit,
}

impl Ecosystem {
    /// All supported P07 packaging ecosystems.
    pub const ALL: [Ecosystem; 8] = [
        Ecosystem::Node,
        Ecosystem::Python,
        Ecosystem::Kotlin,
        Ecosystem::CSharp,
        Ecosystem::Go,
        Ecosystem::Swift,
        Ecosystem::Cpp,
        Ecosystem::Wit,
    ];

    /// Subdirectory slug name.
    pub fn slug(self) -> &'static str {
        match self {
            Ecosystem::Node => "node",
            Ecosystem::Python => "python",
            Ecosystem::Kotlin => "kotlin",
            Ecosystem::CSharp => "csharp",
            Ecosystem::Go => "go",
            Ecosystem::Swift => "swift",
            Ecosystem::Cpp => "cpp",
            Ecosystem::Wit => "wit",
        }
    }
}

/// Writes an installable package scaffold for `ecosystem` into `out_dir`,
/// including shared conformance vectors.
pub fn emit_ecosystem_package(
    module: &ExportModule,
    ecosystem: Ecosystem,
    out_dir: &Path,
) -> Result<Vec<String>, AbiError> {
    fs::create_dir_all(out_dir).map_err(|e| AbiError::InvalidIdent {
        kind: "io error creating package directory",
        name: e.to_string(),
    })?;
    let mut written = Vec::new();
    let write = |rel: &str, contents: String, written: &mut Vec<String>| -> Result<(), AbiError> {
        let p = out_dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).map_err(|e| AbiError::InvalidIdent {
                kind: "io error creating parent directory",
                name: e.to_string(),
            })?;
        }
        fs::write(&p, contents).map_err(|e| AbiError::InvalidIdent {
            kind: "io error writing package file",
            name: format!("{}: {e}", p.display()),
        })?;
        written.push(rel.to_owned());
        Ok(())
    };

    let mod_name = &module.name;
    let mod_pascal = to_pascal_case(mod_name);
    let c_hdr = emit_c_header(module, &CEmitOptions::default())?;

    match ecosystem {
        Ecosystem::Node => {
            let pkg_json = format!(
                "{{\n\
                 \x20 \"name\": \"@slime/{mod_name}\",\n\
                 \x20 \"version\": \"0.1.0\",\n\
                 \x20 \"type\": \"module\",\n\
                 \x20 \"main\": \"./{mod_name}.mjs\",\n\
                 \x20 \"types\": \"./{mod_name}.d.ts\",\n\
                 \x20 \"exports\": {{\".\": {{\"types\": \"./{mod_name}.d.ts\", \"import\": \"./{mod_name}.mjs\"}}}}\n\
                 }}\n"
            );
            let ts_opts = TsEmitOptions::default();
            let dts = emit_ts_declarations(module, &ts_opts)?;
            let mjs = emit_mjs_wrapper(module, &ts_opts)?;
            write("package.json", pkg_json, &mut written)?;
            write(&format!("{mod_name}.d.ts"), dts, &mut written)?;
            write(&format!("{mod_name}.mjs"), mjs, &mut written)?;
        }
        Ecosystem::Python => {
            let pkg = format!("slime_{}", mod_name.replace('-', "_"));
            let files = emit_python_package(module, &PythonEmitOptions::default())?;
            write("pyproject.toml", files.pyproject_toml, &mut written)?;
            write(&format!("{pkg}/__init__.py"), files.init_py, &mut written)?;
            write(&format!("{pkg}/_native.py"), files.native_py, &mut written)?;
            write(&format!("{mod_name}.h"), c_hdr, &mut written)?;
        }
        Ecosystem::Kotlin => {
            let files = emit_kotlin_package(module, &KotlinEmitOptions::default())?;
            write("build.gradle.kts", files.build_gradle_kts, &mut written)?;
            write(
                &format!("src/main/kotlin/slime/generated/{mod_pascal}.kt"),
                files.kotlin_src,
                &mut written,
            )?;
            write(
                &format!("src/main/java/slime/generated/{mod_pascal}Jni.java"),
                files.java_jni_src,
                &mut written,
            )?;
            write(
                &format!("src/main/c/{mod_name}_jni.c"),
                files.jni_c_src,
                &mut written,
            )?;
            write(&format!("src/main/c/{mod_name}.h"), c_hdr, &mut written)?;
        }
        Ecosystem::CSharp => {
            let files = emit_csharp_package(module, &CSharpEmitOptions::default())?;
            write(&format!("{mod_pascal}.csproj"), files.csproj, &mut written)?;
            write(&format!("{mod_pascal}.cs"), files.cs_src, &mut written)?;
            write(&format!("{mod_name}.h"), c_hdr, &mut written)?;
        }
        Ecosystem::Go => {
            let files = emit_go_package(module, &GoEmitOptions::default())?;
            write("go.mod", files.go_mod, &mut written)?;
            write(&format!("{mod_name}.go"), files.go_src, &mut written)?;
            write(&format!("{mod_name}.h"), c_hdr, &mut written)?;
        }
        Ecosystem::Swift => {
            let c_mod = format!("Slime{mod_pascal}C");
            let hdr_name = format!("{mod_name}.h");
            let mm = emit_module_map(&c_mod, &hdr_name);
            let sw = emit_swift_wrapper(
                module,
                &SwiftEmitOptions {
                    c_module_name: c_mod,
                    ..SwiftEmitOptions::default()
                },
                |_, _| Passing::Value,
                |_| None,
            )?;
            write(&hdr_name, c_hdr, &mut written)?;
            write("module.modulemap", mm, &mut written)?;
            write(&format!("{mod_pascal}.swift"), sw, &mut written)?;
        }
        Ecosystem::Cpp => {
            let hdr_name = format!("{mod_name}.h");
            let hpp = emit_cpp_header(module, &CEmitOptions::default(), &hdr_name)?;
            write(&hdr_name, c_hdr, &mut written)?;
            write(&format!("{mod_name}.hpp"), hpp, &mut written)?;
        }
        Ecosystem::Wit => {
            let wit = emit_wit_interface(module, &WitEmitOptions::default())?;
            write(&format!("{mod_name}.wit"), wit, &mut written)?;
        }
    }

    write("conformance_vectors.json", emit_conformance_json(), &mut written)?;
    write("slime_p07_conformance.h", emit_conformance_c_header(), &mut written)?;
    Ok(written)
}

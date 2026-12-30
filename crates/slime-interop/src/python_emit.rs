//! Typed Python 3.11+ cartridge emitter (`pyproject.toml`, `__init__.py`, `_native.py`).
//!
//! Uses `ctypes` over the generated C ABI (`slime_abi_v1.h`) with:
//! - Zero-copy buffer protocol (`memoryview` / `ctypes` / NumPy `__array_interface__`)
//!   with strict element `itemsize` validation (prevents buffer overreads).
//! - Topological struct emission preventing forward-reference `NameError`.
//! - Callback retention table preventing GC collection during native calls.
//! - Thread-safe `CancelToken`, `RetainedBuffer`, `ThreadAffinity`, and
//!   `weakref.finalize` + `with`-block deterministic handle teardown.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::abi::{to_pascal_case, AbiError, AbiType, ExportModule};
use crate::c_emit::validate_c_names;

/// Options for [`emit_python_package`].
#[derive(Debug, Clone)]
pub struct PythonEmitOptions {
    /// Shared library base name without `lib` prefix or `.so`/`.dylib`/`.dll` suffix.
    pub lib_name: String,
    /// Package version string written to `pyproject.toml`.
    pub version: String,
}

impl Default for PythonEmitOptions {
    fn default() -> Self {
        Self {
            lib_name: String::new(),
            version: "0.1.0".to_owned(),
        }
    }
}

/// Files comprising an installable Python package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PythonPackageFiles {
    /// `pyproject.toml` PEP 621 manifest.
    pub pyproject_toml: String,
    /// `slime_<mod>/__init__.py` typed public surface.
    pub init_py: String,
    /// `slime_<mod>/_native.py` ctypes structs, loaders, and lifecycle guards.
    pub native_py: String,
}

fn validate_py_type(module: &ExportModule, ty: &AbiType) -> Result<(), AbiError> {
    fn check(module: &ExportModule, ty: &AbiType, visiting: &mut Vec<(u8, usize)>) -> Result<(), AbiError> {
        match ty {
            AbiType::Void
            | AbiType::Bool
            | AbiType::I8
            | AbiType::U8
            | AbiType::I16
            | AbiType::U16
            | AbiType::I32
            | AbiType::U32
            | AbiType::I64
            | AbiType::U64
            | AbiType::Isize
            | AbiType::Usize
            | AbiType::F32
            | AbiType::F64
            | AbiType::Vec2
            | AbiType::Vec3
            | AbiType::Vec4
            | AbiType::Mat4
            | AbiType::Str
            | AbiType::Handle(_)
            | AbiType::CallerBuffer
            | AbiType::OwnedBuffer
            | AbiType::AbiError => Ok(()),
            AbiType::Struct(id) => {
                if visiting.contains(&(0, id.0)) {
                    return Err(AbiError::CyclicType {
                        name: module.structs[id.0].name.clone(),
                    });
                }
                visiting.push((0, id.0));
                for f in &module.structs[id.0].fields {
                    check(module, &f.ty, visiting)?;
                }
                visiting.pop();
                Ok(())
            }
            AbiType::Enum(id) => {
                if module.enums[id.0].is_unit_only() {
                    return Ok(());
                }
                if visiting.contains(&(1, id.0)) {
                    return Err(AbiError::CyclicType {
                        name: module.enums[id.0].name.clone(),
                    });
                }
                visiting.push((1, id.0));
                for v in &module.enums[id.0].variants {
                    if let Some(p) = &v.payload {
                        check(module, p, visiting)?;
                    }
                }
                visiting.pop();
                Ok(())
            }
            AbiType::Slice { elem, .. } | AbiType::Array(elem, _) => check(module, elem, visiting),
            AbiType::Option(inner) => {
                if matches!(inner.as_ref(), AbiType::Void) {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "Python emitter does not support Option<Void>".to_owned(),
                    });
                }
                check(module, inner, visiting)
            }
            AbiType::Tuple(elems) => {
                if elems.is_empty() {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "Python emitter does not support empty Tuple".to_owned(),
                    });
                }
                for e in elems {
                    check(module, e, visiting)?;
                }
                Ok(())
            }
            AbiType::Result { ok, err } => {
                check(module, ok, visiting)?;
                check(module, err, visiting)
            }
            AbiType::Callback { params, ret, .. } => {
                for p in params {
                    check(module, p, visiting)?;
                }
                check(module, ret, visiting)
            }
            AbiType::AsyncCompletion { result } => check(module, result, visiting),
        }
    }
    check(module, ty, &mut Vec::new())
}

fn collect_all_slices(module: &ExportModule) -> Vec<(AbiType, bool)> {
    fn visit(ty: &AbiType, seen: &mut BTreeSet<String>, out: &mut Vec<(AbiType, bool)>, module: &ExportModule) {
        match ty {
            AbiType::Slice { elem, mutable } => {
                visit(elem, seen, out, module);
                let key = module.mangle_type_name(ty);
                if seen.insert(key) {
                    out.push((elem.as_ref().clone(), *mutable));
                }
            }
            AbiType::Array(inner, _) | AbiType::Option(inner) => visit(inner, seen, out, module),
            AbiType::Tuple(elems) => {
                for e in elems {
                    visit(e, seen, out, module);
                }
            }
            AbiType::Result { ok, err } => {
                visit(ok, seen, out, module);
                visit(err, seen, out, module);
            }
            AbiType::Callback { params, ret, .. } => {
                for p in params {
                    visit(p, seen, out, module);
                }
                visit(ret, seen, out, module);
            }
            AbiType::AsyncCompletion { result } => visit(result, seen, out, module),
            _ => {}
        }
    }
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for s in &module.structs {
        for f in &s.fields {
            visit(&f.ty, &mut seen, &mut out, module);
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                visit(p, &mut seen, &mut out, module);
            }
        }
    }
    for f in &module.functions {
        for p in &f.params {
            visit(&p.ty, &mut seen, &mut out, module);
        }
        visit(&f.ret, &mut seen, &mut out, module);
    }
    out
}

fn emit_py_type_deps(
    module: &ExportModule,
    ty: &AbiType,
    emitted: &mut BTreeSet<String>,
    out: &mut String,
) {
    match ty {
        AbiType::Struct(id) => {
            let s = &module.structs[id.0];
            let sname = py_ident(&s.name);
            if !emitted.insert(format!("S:{}", s.name)) {
                return;
            }
            for f in &s.fields {
                emit_py_type_deps(module, &f.ty, emitted, out);
            }
            let _ = writeln!(out, "class {sname}(ctypes.Structure):");
            out.push_str("    _fields_ = [\n");
            for f in &s.fields {
                let _ = writeln!(out, "        (\"{}\", {}),", py_ident(&f.name), py_ctype(module, &f.ty));
            }
            out.push_str("    ]\n\n");
        }
        AbiType::Enum(id) => {
            let e = &module.enums[id.0];
            if e.is_unit_only() || !emitted.insert(format!("E:{}", e.name)) {
                return;
            }
            for v in &e.variants {
                if let Some(p) = &v.payload {
                    emit_py_type_deps(module, p, emitted, out);
                }
            }
            let ename = py_ident(&e.name);
            for v in &e.variants {
                let _ = writeln!(out, "{}_{} = {}", e.name, v.name, v.tag);
            }
            let has_payload = e.variants.iter().any(|v| v.payload.is_some());
            if has_payload {
                let _ = writeln!(out, "class {ename}_Payload(ctypes.Union):");
                out.push_str("    _fields_ = [\n");
                for v in &e.variants {
                    if let Some(p) = &v.payload {
                        let _ = writeln!(out, "        (\"{}\", {}),", py_ident(&v.name), py_ctype(module, p));
                    }
                }
                out.push_str("    ]\n\n");
            }
            let _ = writeln!(out, "class {ename}(ctypes.Structure):");
            if has_payload {
                let _ = writeln!(out, "    _fields_ = [(\"tag\", ctypes.c_int32), (\"payload\", {ename}_Payload)]\n");
            } else {
                out.push_str("    _fields_ = [(\"tag\", ctypes.c_int32)]\n\n");
            }
        }
        AbiType::Array(inner, _) => emit_py_type_deps(module, inner, emitted, out),
        AbiType::Tuple(elems) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            for e in elems {
                emit_py_type_deps(module, e, emitted, out);
            }
            let _ = writeln!(out, "class {name}(ctypes.Structure):");
            out.push_str("    _fields_ = [\n");
            for (i, e) in elems.iter().enumerate() {
                let _ = writeln!(out, "        (\"_{i}\", {}),", py_ctype(module, e));
            }
            out.push_str("    ]\n\n");
        }
        AbiType::Option(inner) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_py_type_deps(module, inner, emitted, out);
            let _ = writeln!(out, "class {name}(ctypes.Structure):");
            let _ = writeln!(out, "    _fields_ = [(\"is_some\", ctypes.c_uint8), (\"value\", {})]\n", py_ctype(module, inner));
        }
        AbiType::Result { ok, err } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_py_type_deps(module, ok, emitted, out);
            emit_py_type_deps(module, err, emitted, out);
            let has_ok = !matches!(ok.as_ref(), AbiType::Void);
            let has_err = !matches!(err.as_ref(), AbiType::Void);
            if has_ok || has_err {
                let _ = writeln!(out, "class {name}_Payload(ctypes.Union):");
                out.push_str("    _fields_ = [\n");
                if has_ok {
                    let _ = writeln!(out, "        (\"ok\", {}),", py_ctype(module, ok));
                }
                if has_err {
                    let _ = writeln!(out, "        (\"err\", {}),", py_ctype(module, err));
                }
                out.push_str("    ]\n\n");
                let _ = writeln!(out, "class {name}(ctypes.Structure):");
                let _ = writeln!(out, "    _fields_ = [(\"is_ok\", ctypes.c_uint8), (\"payload\", {name}_Payload)]\n");
            } else {
                let _ = writeln!(out, "class {name}(ctypes.Structure):");
                out.push_str("    _fields_ = [(\"is_ok\", ctypes.c_uint8)]\n\n");
            }
        }
        AbiType::Callback { params, ret, .. } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            for p in params {
                emit_py_type_deps(module, p, emitted, out);
            }
            emit_py_type_deps(module, ret, emitted, out);
            let mut sig = vec![py_ret_ctype(module, ret), "ctypes.c_void_p".to_owned()];
            for p in params {
                sig.push(py_ctype(module, p));
            }
            let _ = writeln!(out, "{name}_Fn = ctypes.CFUNCTYPE({})", sig.join(", "));
            let _ = writeln!(out, "class {name}(ctypes.Structure):");
            let _ = writeln!(
                out,
                "    _fields_ = [\n\
                 \x20       (\"fn\", {name}_Fn),\n\
                 \x20       (\"user_data\", ctypes.c_void_p),\n\
                 \x20       (\"drop_ctx\", _SlimeDropCtxFn),\n\
                 \x20       (\"flags\", ctypes.c_uint32),\n\
                 \x20       (\"reserved\", ctypes.c_uint32),\n\
                 \x20   ]\n"
            );
        }
        AbiType::AsyncCompletion { result } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_py_type_deps(module, result, emitted, out);
            let _ = writeln!(
                out,
                "{name}_Fn = ctypes.CFUNCTYPE(None, ctypes.c_void_p, ctypes.POINTER(SlimeAbiErrorC), ctypes.c_void_p, ctypes.c_size_t)"
            );
            let _ = writeln!(out, "class {name}(ctypes.Structure):");
            let _ = writeln!(
                out,
                "    _fields_ = [\n\
                 \x20       (\"on_complete\", {name}_Fn),\n\
                 \x20       (\"user_data\", ctypes.c_void_p),\n\
                 \x20       (\"drop_ctx\", _SlimeDropCtxFn),\n\
                 \x20       (\"cancel\", ctypes.POINTER(SlimeCancelTokenC)),\n\
                 \x20       (\"state\", ctypes.c_uint32),\n\
                 \x20       (\"reserved\", ctypes.c_uint32),\n\
                 \x20   ]\n"
            );
        }
        _ => {}
    }
}

fn py_ident(raw: &str) -> String {
    if matches!(
        raw,
        "False" | "None" | "True" | "and" | "as" | "assert" | "async" | "await" | "break"
            | "class" | "continue" | "def" | "del" | "elif" | "else" | "except" | "finally"
            | "for" | "from" | "global" | "if" | "import" | "in" | "is" | "lambda" | "nonlocal"
            | "not" | "or" | "pass" | "raise" | "return" | "try" | "while" | "with" | "yield"
    ) {
        format!("{raw}_")
    } else {
        raw.to_owned()
    }
}

/// Emits a zero-dependency installable Python 3.11+ package for `module`.
pub fn emit_python_package(
    module: &ExportModule,
    options: &PythonEmitOptions,
) -> Result<PythonPackageFiles, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    for s in &module.structs {
        for f in &s.fields {
            validate_py_type(module, &f.ty)?;
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                validate_py_type(module, p)?;
            }
        }
    }
    for f in &module.functions {
        for p in &f.params {
            validate_py_type(module, &p.ty)?;
        }
        validate_py_type(module, &f.ret)?;
    }

    let pkg = format!("slime_{}", module.name.replace('-', "_"));
    let lib = if options.lib_name.is_empty() {
        module.name.as_str()
    } else {
        options.lib_name.as_str()
    };
    let mod_pascal = to_pascal_case(&module.name);

    let pyproject_toml = format!(
        "[build-system]\n\
         requires = [\"setuptools>=61.0\"]\n\
         build-backend = \"setuptools.build_meta\"\n\
         \n\
         [project]\n\
         name = \"{pkg}\"\n\
         version = \"{}\"\n\
         requires-python = \">=3.11\"\n\
         description = \"Generated Slime native binding for `{}`\"\n\
         \n\
         [tool.setuptools.packages.find]\n\
         include = [\"{pkg}*\"]\n",
        options.version, module.name
    );

    let mut native = String::with_capacity(6144);
    let _ = writeln!(native, "# Generated by slime-interop for module `{}` — do not edit.", module.name);
    native.push_str(
        "from __future__ import annotations\n\
         import ctypes\n\
         import sys\n\
         import threading\n\
         import weakref\n\
         from pathlib import Path\n\
         from typing import Any, Callable, Optional\n\n\
         class SlimeError(RuntimeError):\n\
         \x20   def __init__(self, code: int, message: str = \"\", trap_code: int = 0, required_len: int = 0) -> None:\n\
         \x20       super().__init__(message or f\"Slime ABI error {code}\")\n\
         \x20       self.code = code\n\
         \x20       self.trap_code = trap_code\n\
         \x20       self.required_len = required_len\n\n\
         class SlimeStr(ctypes.Structure):\n\
         \x20   _fields_ = [(\"ptr\", ctypes.c_void_p), (\"len\", ctypes.c_size_t)]\n\n\
         class SlimeCancelTokenC(ctypes.Structure):\n\
         \x20   _fields_ = [(\"cancelled\", ctypes.c_uint32)]\n\n\
         class SlimeAbiErrorC(ctypes.Structure):\n\
         \x20   _fields_ = [\n\
         \x20       (\"code\", ctypes.c_int32),\n\
         \x20       (\"trap_code\", ctypes.c_int32),\n\
         \x20       (\"domain\", ctypes.c_uint32),\n\
         \x20       (\"reserved\", ctypes.c_uint32),\n\
         \x20       (\"required_len\", ctypes.c_uint64),\n\
         \x20       (\"message\", SlimeStr),\n\
         \x20   ]\n\n\
         class SlimeCallerBuffer(ctypes.Structure):\n\
         \x20   _fields_ = [\n\
         \x20       (\"ptr\", ctypes.c_void_p),\n\
         \x20       (\"cap\", ctypes.c_size_t),\n\
         \x20       (\"len\", ctypes.c_size_t),\n\
         \x20       (\"align\", ctypes.c_size_t),\n\
         \x20   ]\n\n\
         class SlimeOwnedBuffer(ctypes.Structure):\n\
         \x20   _fields_ = [\n\
         \x20       (\"ptr\", ctypes.c_void_p),\n\
         \x20       (\"len\", ctypes.c_size_t),\n\
         \x20       (\"cap\", ctypes.c_size_t),\n\
         \x20       (\"align\", ctypes.c_size_t),\n\
         \x20       (\"flags\", ctypes.c_uint32),\n\
         \x20       (\"reserved\", ctypes.c_uint32),\n\
         \x20       (\"owner_id\", ctypes.c_uint64),\n\
         \x20       (\"vtable\", ctypes.c_void_p),\n\
         \x20       (\"ctx\", ctypes.c_void_p),\n\
         \x20   ]\n\n\
         class CancelToken:\n\
         \x20   def __init__(self) -> None:\n\
         \x20       self._lock = threading.Lock()\n\
         \x20       self.raw = SlimeCancelTokenC(0)\n\
         \x20   def cancel(self) -> None:\n\
         \x20       with self._lock:\n\
         \x20           self.raw.cancelled = 1\n\
         \x20   @property\n\
         \x20   def is_cancelled(self) -> bool:\n\
         \x20       with self._lock:\n\
         \x20           return bool(self.raw.cancelled)\n\
         \x20   def raise_if_cancelled(self) -> None:\n\
         \x20       if self.is_cancelled:\n\
         \x20           raise SlimeError(13, \"operation cancelled\")\n\n\
         class ThreadAffinity:\n\
         \x20   def __init__(self) -> None:\n\
         \x20       self.owner_tid = threading.get_ident()\n\
         \x20   def is_owner_thread(self) -> bool:\n\
         \x20       return threading.get_ident() == self.owner_tid\n\
         \x20   def check(self) -> None:\n\
         \x20       if not self.is_owner_thread():\n\
         \x20           raise SlimeError(1, \"thread affinity violation\")\n\n\
         class RetainedBuffer:\n\
         \x20   def __init__(self, obj: Any, on_release: Optional[Callable[[], None]] = None) -> None:\n\
         \x20       self._lock = threading.Lock()\n\
         \x20       self._obj: Any = obj\n\
         \x20       self._on_release = on_release\n\
         \x20       self._active = True\n\
         \x20       self._view = memoryview(obj)\n\
         \x20   @property\n\
         \x20   def active(self) -> bool:\n\
         \x20       return self._active\n\
         \x20   @property\n\
         \x20   def address(self) -> int:\n\
         \x20       if not self._active:\n\
         \x20           raise SlimeError(9, \"retained buffer already released\")\n\
         \x20       return buffer_address(self._view)\n\
         \x20   @property\n\
         \x20   def nbytes(self) -> int:\n\
         \x20       if not self._active:\n\
         \x20           raise SlimeError(9, \"retained buffer already released\")\n\
         \x20       return self._view.nbytes\n\
         \x20   def release(self) -> None:\n\
         \x20       with self._lock:\n\
         \x20           if not self._active:\n\
         \x20               return\n\
         \x20           self._active = False\n\
         \x20           cb = self._on_release\n\
         \x20           self._on_release = None\n\
         \x20           self._view.release()\n\
         \x20           self._obj = None\n\
         \x20       if cb is not None:\n\
         \x20           cb()\n\
         \x20   def __enter__(self) -> RetainedBuffer:\n\
         \x20       return self\n\
         \x20   def __exit__(self, *_: Any) -> None:\n\
         \x20       self.release()\n\n\
         class _CallbackRegistry:\n\
         \x20   def __init__(self) -> None:\n\
         \x20       self._lock = threading.Lock()\n\
         \x20       self._next = 1\n\
         \x20       self._live: dict[int, tuple[Any, Optional[Callable[[], None]]]] = {}\n\
         \x20   def retain(self, cb: Any, drop_ctx: Optional[Callable[[], None]] = None) -> int:\n\
         \x20       with self._lock:\n\
         \x20           cid = self._next\n\
         \x20           self._next += 1\n\
         \x20           self._live[cid] = (cb, drop_ctx)\n\
         \x20           return cid\n\
         \x20   def release(self, cid: int) -> None:\n\
         \x20       with self._lock:\n\
         \x20           entry = self._live.pop(cid, None)\n\
         \x20       if entry is not None and entry[1] is not None:\n\
         \x20           entry[1]()\n\n\
         def buffer_address(obj: Any) -> int:\n\
         \x20   ai = getattr(obj, \"__array_interface__\", None)\n\
         \x20   if ai is not None:\n\
         \x20       return int(ai[\"data\"][0])\n\
         \x20   if isinstance(obj, ctypes.Array):\n\
         \x20       return ctypes.addressof(obj)\n\
         \x20   mv = memoryview(obj)\n\
         \x20   if not mv.c_contiguous:\n\
         \x20       raise SlimeError(1, \"slice buffer must be C-contiguous for zero-copy\")\n\
         \x20   if mv.nbytes == 0:\n\
         \x20       return 0\n\
         \x20   if not mv.readonly:\n\
         \x20       arr = (ctypes.c_char * mv.nbytes).from_buffer(mv)\n\
         \x20       return ctypes.addressof(arr)\n\
         \x20   raise SlimeError(1, f\"read-only non-ctypes buffer ({mv.nbytes} bytes) requires writable/array backing for zero-copy\")\n\n\
         def load_library(path: Optional[str | Path] = None) -> ctypes.CDLL:\n\
         \x20   if path is not None:\n\
         \x20       return ctypes.CDLL(str(path))\n\
         \x20   ext = \".dylib\" if sys.platform == \"darwin\" else (\".dll\" if sys.platform == \"win32\" else \".so\")\n\
         \x20   prefix = \"\" if sys.platform == \"win32\" else \"lib\"\n",
    );
    let _ = writeln!(native, "    return ctypes.CDLL(f\"{{prefix}}{lib}{{ext}}\")\n");
    native.push_str("_SlimeDropCtxFn = ctypes.CFUNCTYPE(None, ctypes.c_void_p)\n\n");

    for e in &module.enums {
        if e.is_unit_only() {
            for v in &e.variants {
                let _ = writeln!(native, "{}_{} = {}", e.name, v.name, v.tag);
            }
            native.push('\n');
        }
    }

    // Emit slice descriptors before structs/enums/helpers so embedded slice fields resolve.
    for (elem, mutable) in collect_all_slices(module) {
        let sty = AbiType::Slice { elem: Box::new(elem.clone()), mutable };
        let name = format!("Slime{}", module.mangle_type_name(&sty));
        let _ = writeln!(native, "class {name}(ctypes.Structure):");
        let ptr_ty = if mutable {
            match elem {
                AbiType::Bool | AbiType::I8 | AbiType::U8 | AbiType::I16 | AbiType::U16
                | AbiType::I32 | AbiType::U32 | AbiType::I64 | AbiType::U64 | AbiType::Isize
                | AbiType::Usize | AbiType::F32 | AbiType::F64 => {
                    format!("ctypes.POINTER({})", py_ctype(module, &elem))
                }
                _ => "ctypes.c_void_p".to_owned(),
            }
        } else {
            "ctypes.c_void_p".to_owned()
        };
        let _ = writeln!(native, "    _fields_ = [(\"ptr\", {ptr_ty}), (\"len\", ctypes.c_size_t)]\n");
    }

    let mut emitted_types = BTreeSet::new();
    for i in 0..module.structs.len() {
        emit_py_type_deps(module, &AbiType::Struct(crate::abi::StructId(i)), &mut emitted_types, &mut native);
    }
    for (i, e) in module.enums.iter().enumerate() {
        if !e.is_unit_only() {
            emit_py_type_deps(module, &AbiType::Enum(crate::abi::EnumId(i)), &mut emitted_types, &mut native);
        }
    }
    for ty in module.collect_helper_types() {
        emit_py_type_deps(module, &ty, &mut emitted_types, &mut native);
    }

    for h in &module.handles {
        let hname = py_ident(&h.name);
        let _ = writeln!(native, "class {hname}:");
        native.push_str("    def __init__(self, raw: int, destroy: Callable[[int], None]) -> None:\n");
        native.push_str("        self._lock = threading.Lock()\n");
        native.push_str("        self._raw = raw\n");
        native.push_str("        self._destroy = destroy\n");
        native.push_str("        self._closed = False\n");
        native.push_str("        self._affinity = ThreadAffinity()\n");
        native.push_str("        self._finalizer = weakref.finalize(self, destroy, raw)\n");
        native.push_str("    @property\n");
        native.push_str("    def closed(self) -> bool:\n");
        native.push_str("        return self._closed\n");
        native.push_str("    @property\n");
        native.push_str("    def raw(self) -> int:\n");
        native.push_str("        self._affinity.check()\n");
        native.push_str("        with self._lock:\n");
        native.push_str("            if self._closed:\n");
        let _ = writeln!(native, "                raise SlimeError(9, \"{hname} handle used after close\")");
        native.push_str("            return self._raw\n");
        native.push_str("    def close(self) -> None:\n");
        native.push_str("        with self._lock:\n");
        native.push_str("            if self._closed:\n");
        native.push_str("                return\n");
        native.push_str("            self._closed = True\n");
        native.push_str("            self._finalizer.detach()\n");
        native.push_str("            raw = self._raw\n");
        native.push_str("        self._destroy(raw)\n");
        let _ = writeln!(native, "    def __enter__(self) -> {hname}:\n        return self");
        native.push_str("    def __exit__(self, *_: Any) -> None:\n        self.close()\n\n");
    }

    let _ = writeln!(native, "class {mod_pascal}Client:");
    native.push_str("    def __init__(self, lib: Optional[ctypes.CDLL | str | Path] = None) -> None:\n");
    native.push_str("        self._lib = lib if isinstance(lib, ctypes.CDLL) else load_library(lib)\n");
    native.push_str("        self._callbacks = _CallbackRegistry()\n");
    native.push_str("        self.affinity = ThreadAffinity()\n");
    for f in &module.functions {
        let argtypes: Vec<String> = f.params.iter().map(|p| py_arg_ctype(module, &p.ty)).collect();
        let restype = py_ret_ctype(module, &f.ret);
        let _ = writeln!(native, "        self._lib.{}.argtypes = [{}]", f.export_symbol, argtypes.join(", "));
        let _ = writeln!(native, "        self._lib.{}.restype = {restype}", f.export_symbol);
    }
    native.push('\n');
    native.push_str(
        "    def retain_callback(self, cb_fn: Any, drop_cb: Any = None) -> int:\n\
         \x20       return self._callbacks.retain(cb_fn, drop_cb)\n\n\
         \x20   def release_callback(self, cid: int) -> None:\n\
         \x20       self._callbacks.release(cid)\n\n",
    );
    for f in &module.functions {
        let fname = py_ident(&f.name);
        let params: Vec<String> = f.params.iter().map(|p| format!("{}: Any", py_ident(&p.name))).collect();
        let sig = if params.is_empty() {
            "self".to_owned()
        } else {
            format!("self, {}", params.join(", "))
        };
        let _ = writeln!(native, "    def {fname}({sig}) -> Any:");
        let mut call_args = Vec::new();
        for p in &f.params {
            let pname = py_ident(&p.name);
            match &p.ty {
                AbiType::Slice { elem, mutable } => {
                    let sname = format!("Slime{}", module.mangle_type_name(&p.ty));
                    let elem_ct = py_ctype(module, elem);
                    let _ = writeln!(native, "        _mv_{pname} = memoryview({pname})");
                    let _ = writeln!(native, "        _esz_{pname} = ctypes.sizeof({elem_ct})");
                    let _ = writeln!(native, "        if _mv_{pname}.itemsize != _esz_{pname}:");
                    let _ = writeln!(
                        native,
                        "            raise SlimeError(1, f\"slice element size mismatch: expected {{_esz_{pname}}} bytes, got {{_mv_{pname}.itemsize}}\")"
                    );
                    let _ = writeln!(native, "        _addr_{pname} = buffer_address(_mv_{pname})");
                    let ptr_expr = if *mutable {
                        format!("ctypes.cast(_addr_{pname}, ctypes.POINTER({elem_ct})) if _addr_{pname} else None")
                    } else {
                        format!("ctypes.c_void_p(_addr_{pname})")
                    };
                    call_args.push(format!("{sname}({ptr_expr}, _mv_{pname}.nbytes // _esz_{pname})"));
                }
                AbiType::Str => {
                    let _ = writeln!(native, "        _sb_{pname} = {pname}.encode(\"utf-8\") if isinstance({pname}, str) else bytes({pname})");
                    let _ = writeln!(native, "        _buf_{pname} = ctypes.create_string_buffer(_sb_{pname}, len(_sb_{pname}))");
                    call_args.push(format!("SlimeStr(ctypes.addressof(_buf_{pname}) if len(_sb_{pname}) else None, len(_sb_{pname}))"));
                }
                AbiType::Handle(_) => call_args.push(format!("{pname}.raw")),
                _ => call_args.push(pname),
            }
        }
        let call = format!("self._lib.{}({})", f.export_symbol, call_args.join(", "));
        if matches!(f.ret, AbiType::Void) {
            let _ = writeln!(native, "        {call}");
        } else {
            let _ = writeln!(native, "        return {call}");
        }
        native.push('\n');
    }

    let mut out_helpers = Vec::new();
    for ty in module.collect_helper_types() {
        out_helpers.push(format!("Slime{}", module.mangle_type_name(&ty)));
    }
    for s in &module.structs {
        out_helpers.push(py_ident(&s.name));
    }
    for e in &module.enums {
        if !e.is_unit_only() {
            out_helpers.push(py_ident(&e.name));
        }
        for v in &e.variants {
            out_helpers.push(format!("{}_{}", e.name, v.name));
        }
    }
    let extra_imports = if out_helpers.is_empty() {
        String::new()
    } else {
        out_helpers.iter().map(|n| format!("    {n},\n")).collect()
    };
    let extra_all = if out_helpers.is_empty() {
        String::new()
    } else {
        out_helpers.iter().map(|n| format!("    \"{n}\",\n")).collect()
    };
    let mut init_py = String::new();
    let _ = writeln!(init_py, "\"\"\"Generated Slime Python package for `{}`.\"\"\"", module.name);
    let _ = writeln!(
        init_py,
        "from ._native import (\n\
         \x20   CancelToken,\n\
         \x20   RetainedBuffer,\n\
         \x20   SlimeAbiErrorC,\n\
         \x20   SlimeCallerBuffer,\n\
         \x20   SlimeError,\n\
         \x20   SlimeOwnedBuffer,\n\
         \x20   SlimeStr,\n\
         \x20   ThreadAffinity,\n\
         \x20   buffer_address,\n\
         \x20   load_library,\n\
         \x20   {mod_pascal}Client,\n\
         {extra_imports}\
         )\n"
    );
    let _ = writeln!(
        init_py,
        "__all__ = [\n\
         \x20   \"CancelToken\", \"RetainedBuffer\", \"SlimeAbiErrorC\", \"SlimeCallerBuffer\",\n\
         \x20   \"SlimeError\", \"SlimeOwnedBuffer\", \"SlimeStr\", \"ThreadAffinity\",\n\
         \x20   \"buffer_address\", \"load_library\", \"{mod_pascal}Client\",\n\
         {extra_all}\
         ]"
    );

    Ok(PythonPackageFiles {
        pyproject_toml,
        init_py,
        native_py: native,
    })
}

fn py_ctype(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Bool | AbiType::U8 => "ctypes.c_uint8".to_owned(),
        AbiType::I8 => "ctypes.c_int8".to_owned(),
        AbiType::I16 => "ctypes.c_int16".to_owned(),
        AbiType::U16 => "ctypes.c_uint16".to_owned(),
        AbiType::I32 => "ctypes.c_int32".to_owned(),
        AbiType::U32 | AbiType::Handle(_) => "ctypes.c_uint32".to_owned(),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "ctypes.c_int32".to_owned(),
        AbiType::Enum(id) => py_ident(&module.enums[id.0].name),
        AbiType::I64 => "ctypes.c_int64".to_owned(),
        AbiType::U64 => "ctypes.c_uint64".to_owned(),
        AbiType::Isize => "ctypes.c_ssize_t".to_owned(),
        AbiType::Usize => "ctypes.c_size_t".to_owned(),
        AbiType::F32 => "ctypes.c_float".to_owned(),
        AbiType::F64 => "ctypes.c_double".to_owned(),
        AbiType::Vec2 => "(ctypes.c_float * 2)".to_owned(),
        AbiType::Vec3 => "(ctypes.c_float * 3)".to_owned(),
        AbiType::Vec4 => "(ctypes.c_float * 4)".to_owned(),
        AbiType::Mat4 => "(ctypes.c_float * 16)".to_owned(),
        AbiType::Str => "SlimeStr".to_owned(),
        AbiType::Slice { .. }
        | AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. } => format!("Slime{}", module.mangle_type_name(ty)),
        AbiType::Struct(id) => py_ident(&module.structs[id.0].name),
        AbiType::Array(elem, len) => format!("({} * {len})", py_ctype(module, elem)),
        AbiType::CallerBuffer => "SlimeCallerBuffer".to_owned(),
        AbiType::OwnedBuffer => "SlimeOwnedBuffer".to_owned(),
        AbiType::AbiError => "SlimeAbiErrorC".to_owned(),
        AbiType::Void => "None".to_owned(),
    }
}

fn py_arg_ctype(module: &ExportModule, ty: &AbiType) -> String {
    py_ctype(module, ty)
}

fn py_ret_ctype(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "None".to_owned(),
        other => py_ctype(module, other),
    }
}

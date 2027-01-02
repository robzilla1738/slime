//! Typed C# / .NET cartridge emitter (`<Mod>.csproj` and `<Mod>.cs`).
//!
//! Uses P/Invoke (`DllImport`) with zero-copy `Span<T>` / `ReadOnlySpan<T>` / `fixed`
//! wrapper methods for large arrays, `GCHandle` retention, `SlimeCancelToken`,
//! `SlimeThreadAffinity`, and `IDisposable` + finalizer teardown.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::abi::{to_pascal_case, AbiError, AbiType, ExportModule};
use crate::c_emit::validate_c_names;

/// Options for [`emit_csharp_package`].
#[derive(Debug, Clone)]
pub struct CSharpEmitOptions {
    /// Native library name passed to `DllImport`.
    pub lib_name: String,
    /// .NET target framework moniker (e.g. `"net10.0"`).
    pub target_framework: String,
    /// Package version string.
    pub version: String,
}

impl Default for CSharpEmitOptions {
    fn default() -> Self {
        Self {
            lib_name: String::new(),
            target_framework: "net10.0".to_owned(),
            version: "0.1.0".to_owned(),
        }
    }
}

/// Generated C#/.NET package files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CSharpPackageFiles {
    /// `<Mod>.csproj` SDK-style project manifest.
    pub csproj: String,
    /// `<Mod>.cs` typed wrapper source.
    pub cs_src: String,
}

const MAX_CS_UNROLLED_ARRAY_LEN: usize = 4096;

fn is_cs_fixed_elem(ty: &AbiType) -> bool {
    matches!(
        ty,
        AbiType::Bool
            | AbiType::I8
            | AbiType::U8
            | AbiType::I16
            | AbiType::U16
            | AbiType::I32
            | AbiType::U32
            | AbiType::I64
            | AbiType::U64
            | AbiType::F32
            | AbiType::F64
    )
}

fn validate_cs_type(module: &ExportModule, ty: &AbiType) -> Result<(), AbiError> {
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
            AbiType::Slice { elem, .. } => check(module, elem, visiting),
            AbiType::Array(elem, len) => {
                if *len > MAX_CS_UNROLLED_ARRAY_LEN {
                    if i32::try_from(*len).is_err() {
                        return Err(AbiError::InvalidSliceElement {
                            detail: format!("C# emitter fixed array length {len} exceeds i32::MAX"),
                        });
                    }
                    if !is_cs_fixed_elem(elem) {
                        return Err(AbiError::InvalidSliceElement {
                            detail: format!(
                                "C# emitter cannot emit fixed array of length {len} for non-primitive element {elem:?}"
                            ),
                        });
                    }
                }
                check(module, elem, visiting)
            }
            AbiType::Option(inner) => {
                if matches!(inner.as_ref(), AbiType::Void) {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "C# emitter does not support Option<Void>".to_owned(),
                    });
                }
                check(module, inner, visiting)
            }
            AbiType::Tuple(elems) => {
                if elems.is_empty() {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "C# emitter does not support empty Tuple".to_owned(),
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

fn collect_all_cs_slices(module: &ExportModule) -> BTreeSet<String> {
    fn visit(ty: &AbiType, out: &mut BTreeSet<String>, module: &ExportModule) {
        match ty {
            AbiType::Slice { elem, .. } => {
                visit(elem, out, module);
                out.insert(format!("Slime{}", module.mangle_type_name(ty)));
            }
            AbiType::Array(inner, _) | AbiType::Option(inner) => visit(inner, out, module),
            AbiType::Tuple(elems) => {
                for e in elems {
                    visit(e, out, module);
                }
            }
            AbiType::Result { ok, err } => {
                visit(ok, out, module);
                visit(err, out, module);
            }
            AbiType::Callback { params, ret, .. } => {
                for p in params {
                    visit(p, out, module);
                }
                visit(ret, out, module);
            }
            AbiType::AsyncCompletion { result } => visit(result, out, module),
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    for s in &module.structs {
        for f in &s.fields {
            visit(&f.ty, &mut out, module);
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                visit(p, &mut out, module);
            }
        }
    }
    for f in &module.functions {
        for p in &f.params {
            visit(&p.ty, &mut out, module);
        }
        visit(&f.ret, &mut out, module);
    }
    out
}

fn emit_cs_type_deps(
    module: &ExportModule,
    ty: &AbiType,
    emitted: &mut BTreeSet<String>,
    out: &mut String,
) {
    match ty {
        AbiType::Struct(id) => {
            let s = &module.structs[id.0];
            if !emitted.insert(format!("S:{}", s.name)) {
                return;
            }
            for f in &s.fields {
                emit_cs_type_deps(module, &f.ty, emitted, out);
            }
            out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
            let _ = writeln!(out, "public struct {} {{", cs_ident(&s.name));
            for f in &s.fields {
                let _ = writeln!(out, "    public {} {};", cs_type(module, &f.ty), cs_ident(&to_pascal_case(&f.name)));
            }
            out.push_str("}\n\n");
        }
        AbiType::Enum(id) => {
            let e = &module.enums[id.0];
            if e.is_unit_only() || !emitted.insert(format!("E:{}", e.name)) {
                return;
            }
            for v in &e.variants {
                if let Some(p) = &v.payload {
                    emit_cs_type_deps(module, p, emitted, out);
                }
            }
            let ename = cs_ident(&e.name);
            for v in &e.variants {
                let _ = writeln!(out, "public static class {}_{}Tag {{ public const int Value = {}; }}", e.name, v.name, v.tag);
            }
            let has_payload = e.variants.iter().any(|v| v.payload.is_some());
            if has_payload {
                out.push_str("[StructLayout(LayoutKind.Explicit)]\n");
                let _ = writeln!(out, "public struct {ename}_Payload {{");
                for v in &e.variants {
                    if let Some(p) = &v.payload {
                        let _ = writeln!(out, "    [FieldOffset(0)] public {} {};", cs_type(module, p), cs_ident(&v.name));
                    }
                }
                out.push_str("}\n\n");
                out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
                let _ = writeln!(out, "public struct {ename} {{ public int Tag; public {ename}_Payload Payload; }}\n");
            } else {
                out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
                let _ = writeln!(out, "public struct {ename} {{ public int Tag; }}\n");
            }
        }
        AbiType::Array(inner, len) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_cs_type_deps(module, inner, emitted, out);
            out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
            let _ = writeln!(out, "public struct {name} {{");
            let ety = cs_type(module, inner);
            if *len > MAX_CS_UNROLLED_ARRAY_LEN {
                let _ = writeln!(out, "    public unsafe fixed {ety} Data[{len}];");
            } else {
                for i in 0..*len {
                    let _ = writeln!(out, "    public {ety} E{i};");
                }
            }
            out.push_str("}\n\n");
        }
        AbiType::Tuple(elems) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            for e in elems {
                emit_cs_type_deps(module, e, emitted, out);
            }
            out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
            let _ = writeln!(out, "public struct {name} {{");
            for (i, e) in elems.iter().enumerate() {
                let _ = writeln!(out, "    public {} Item{i};", cs_type(module, e));
            }
            out.push_str("}\n\n");
        }
        AbiType::Option(inner) => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_cs_type_deps(module, inner, emitted, out);
            out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
            let _ = writeln!(out, "public struct {name} {{ public byte IsSome; public {} Value; }}\n", cs_type(module, inner));
        }
        AbiType::Result { ok, err } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_cs_type_deps(module, ok, emitted, out);
            emit_cs_type_deps(module, err, emitted, out);
            let has_ok = !matches!(ok.as_ref(), AbiType::Void);
            let has_err = !matches!(err.as_ref(), AbiType::Void);
            if has_ok || has_err {
                out.push_str("[StructLayout(LayoutKind.Explicit)]\n");
                let _ = writeln!(out, "public struct {name}_Payload {{");
                if has_ok {
                    let _ = writeln!(out, "    [FieldOffset(0)] public {} Ok;", cs_type(module, ok));
                }
                if has_err {
                    let _ = writeln!(out, "    [FieldOffset(0)] public {} Err;", cs_type(module, err));
                }
                out.push_str("}\n\n");
                out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
                let _ = writeln!(out, "public struct {name} {{ public byte IsOk; public {name}_Payload Payload; }}\n");
            } else {
                out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
                let _ = writeln!(out, "public struct {name} {{ public byte IsOk; }}\n");
            }
        }
        AbiType::Callback { params, ret, .. } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            for p in params {
                emit_cs_type_deps(module, p, emitted, out);
            }
            emit_cs_type_deps(module, ret, emitted, out);
            let mut dparams = vec!["IntPtr userData".to_owned()];
            for (i, p) in params.iter().enumerate() {
                dparams.push(format!("{} arg{i}", cs_type(module, p)));
            }
            let _ = writeln!(out, "[UnmanagedFunctionPointer(CallingConvention.Cdecl)]\npublic delegate {} {name}Fn({});", cs_type(module, ret), dparams.join(", "));
            out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
            let _ = writeln!(out, "public struct {name} {{ public IntPtr Fn; public IntPtr UserData; public IntPtr DropCtx; public uint Flags; public uint Reserved; }}\n");
        }
        AbiType::AsyncCompletion { result } => {
            let name = format!("Slime{}", module.mangle_type_name(ty));
            if !emitted.insert(format!("H:{name}")) {
                return;
            }
            emit_cs_type_deps(module, result, emitted, out);
            let _ = writeln!(out, "[UnmanagedFunctionPointer(CallingConvention.Cdecl)]\npublic delegate void {name}Fn(IntPtr userData, IntPtr err, IntPtr resultPtr, nuint resultLen);");
            out.push_str("[StructLayout(LayoutKind.Sequential)]\n");
            let _ = writeln!(out, "public struct {name} {{ public IntPtr OnComplete; public IntPtr UserData; public IntPtr DropCtx; public IntPtr Cancel; public uint State; public uint Reserved; }}\n");
        }
        _ => {}
    }
}

fn cs_ident(raw: &str) -> String {
    if matches!(
        raw,
        "abstract" | "as" | "base" | "bool" | "break" | "byte" | "case" | "catch" | "char"
            | "checked" | "class" | "const" | "continue" | "decimal" | "default" | "delegate"
            | "do" | "double" | "else" | "enum" | "event" | "explicit" | "extern" | "false"
            | "finally" | "fixed" | "float" | "for" | "foreach" | "goto" | "if" | "implicit"
            | "in" | "int" | "interface" | "internal" | "is" | "lock" | "long" | "namespace"
            | "new" | "null" | "object" | "operator" | "out" | "override" | "params" | "private"
            | "protected" | "public" | "readonly" | "ref" | "return" | "sbyte" | "sealed"
            | "short" | "sizeof" | "stackalloc" | "static" | "string" | "struct" | "switch"
            | "this" | "throw" | "true" | "try" | "typeof" | "uint" | "ulong" | "unchecked"
            | "unsafe" | "ushort" | "using" | "virtual" | "void" | "volatile" | "while"
    ) {
        format!("@{raw}")
    } else {
        raw.to_owned()
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Emits a typed C#/.NET package with zero-copy `Span<T>` P/Invoke bindings.
pub fn emit_csharp_package(
    module: &ExportModule,
    options: &CSharpEmitOptions,
) -> Result<CSharpPackageFiles, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    for s in &module.structs {
        for f in &s.fields {
            validate_cs_type(module, &f.ty)?;
        }
    }
    for e in &module.enums {
        for v in &e.variants {
            if let Some(p) = &v.payload {
                validate_cs_type(module, p)?;
            }
        }
    }
    for f in &module.functions {
        for p in &f.params {
            validate_cs_type(module, &p.ty)?;
        }
        validate_cs_type(module, &f.ret)?;
    }

    let mod_pascal = to_pascal_case(&module.name);
    let lib = if options.lib_name.is_empty() {
        module.name.as_str()
    } else {
        options.lib_name.as_str()
    };

    let csproj = format!(
        "<Project Sdk=\"Microsoft.NET.Sdk\">\n\
         \x20 <PropertyGroup>\n\
         \x20   <TargetFramework>{}</TargetFramework>\n\
         \x20   <Nullable>enable</Nullable>\n\
         \x20   <AllowUnsafeBlocks>true</AllowUnsafeBlocks>\n\
         \x20   <PackageId>Slime.{mod_pascal}</PackageId>\n\
         \x20   <Version>{}</Version>\n\
         \x20 </PropertyGroup>\n\
         </Project>\n",
        xml_escape(&options.target_framework),
        xml_escape(&options.version)
    );

    let mut cs = String::with_capacity(6144);
    let _ = writeln!(cs, "// Generated by slime-interop for module `{}` — do not edit.", module.name);
    cs.push_str(
        "using System;\n\
         using System.Runtime.InteropServices;\n\
         using System.Text;\n\
         using System.Threading;\n\n",
    );
    let _ = writeln!(cs, "namespace Slime.{mod_pascal};\n");
    cs.push_str(
        "public sealed class SlimeException : Exception\n\
         {\n\
         \x20   public int Code { get; }\n\
         \x20   public int TrapCode { get; }\n\
         \x20   public ulong RequiredLen { get; }\n\
         \x20   public SlimeException(int code, string message, int trapCode = 0, ulong requiredLen = 0)\n\
         \x20       : base(message) { Code = code; TrapCode = trapCode; RequiredLen = requiredLen; }\n\
         }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeStr { public IntPtr Ptr; public nuint Len; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeCancelTokenRaw { public uint Cancelled; }\n\n\
         public sealed class SlimeCancelToken\n\
         {\n\
         \x20   private int _cancelled;\n\
         \x20   public void Cancel() => Volatile.Write(ref _cancelled, 1);\n\
         \x20   public bool IsCancelled => Volatile.Read(ref _cancelled) != 0;\n\
         \x20   public void ThrowIfCancelled()\n\
         \x20   {\n\
         \x20       if (IsCancelled) throw new SlimeException(13, \"operation cancelled\");\n\
         \x20   }\n\
         }\n\n\
         public sealed class SlimeThreadAffinity\n\
         {\n\
         \x20   public int OwnerThreadId { get; } = Environment.CurrentManagedThreadId;\n\
         \x20   public void Check()\n\
         \x20   {\n\
         \x20       if (Environment.CurrentManagedThreadId != OwnerThreadId)\n\
         \x20           throw new SlimeException(1, \"thread affinity violation\");\n\
         \x20   }\n\
         }\n\n\
         public sealed class SlimeRetainedBuffer : IDisposable\n\
         {\n\
         \x20   private GCHandle _pin;\n\
         \x20   private Action? _onRelease;\n\
         \x20   private int _active = 1;\n\
         \x20   public IntPtr Address => IsActive ? _pin.AddrOfPinnedObject() : throw new SlimeException(9, \"buffer released\");\n\
         \x20   public bool IsActive => Volatile.Read(ref _active) != 0;\n\
         \x20   public SlimeRetainedBuffer(object pinnedArray, Action? onRelease = null)\n\
         \x20   {\n\
         \x20       _pin = GCHandle.Alloc(pinnedArray, GCHandleType.Pinned);\n\
         \x20       _onRelease = onRelease;\n\
         \x20   }\n\
         \x20   public void Dispose()\n\
         \x20   {\n\
         \x20       if (Interlocked.Exchange(ref _active, 0) != 0)\n\
         \x20       {\n\
         \x20           if (_pin.IsAllocated) _pin.Free();\n\
         \x20           var cb = _onRelease;\n\
         \x20           _onRelease = null;\n\
         \x20           cb?.Invoke();\n\
         \x20           GC.SuppressFinalize(this);\n\
         \x20       }\n\
         \x20   }\n\
         \x20   ~SlimeRetainedBuffer() => Dispose();\n\
         }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeVec2 { public float X; public float Y; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeVec3 { public float X; public float Y; public float Z; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeVec4 { public float X; public float Y; public float Z; public float W; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeMat4 { public unsafe fixed float Cols[16]; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeAbiError { public int Code; public int TrapCode; public uint Domain; public uint Reserved; public ulong RequiredLen; public SlimeStr Message; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeCallerBuffer { public IntPtr Ptr; public nuint Cap; public nuint Len; public nuint Align; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeAllocProvenance { public ulong OwnerId; public IntPtr Vtable; public IntPtr Ctx; }\n\n\
         [StructLayout(LayoutKind.Sequential)]\n\
         public struct SlimeOwnedBuffer { public IntPtr Ptr; public nuint Len; public nuint Cap; public nuint Align; public uint Flags; public uint Reserved; public SlimeAllocProvenance Provenance; }\n\n\
         [UnmanagedFunctionPointer(CallingConvention.Cdecl)]\n\
         public delegate void SlimeDropCtxFn(IntPtr userData);\n\n\
         public sealed class SlimeCallbackPin : IDisposable\n\
         {\n\
         \x20   private readonly GCHandle _fnPin;\n\
         \x20   private readonly GCHandle _dropPin;\n\
         \x20   private int _disposed;\n\
         \x20   public IntPtr FnPtr { get; }\n\
         \x20   public IntPtr DropPtr { get; }\n\
         \x20   public SlimeCallbackPin(Delegate fn, SlimeDropCtxFn? dropCtx = null)\n\
         \x20   {\n\
         \x20       _fnPin = GCHandle.Alloc(fn);\n\
         \x20       FnPtr = Marshal.GetFunctionPointerForDelegate(fn);\n\
         \x20       if (dropCtx != null) { _dropPin = GCHandle.Alloc(dropCtx); DropPtr = Marshal.GetFunctionPointerForDelegate(dropCtx); }\n\
         \x20   }\n\
         \x20   public void Dispose()\n\
         \x20   {\n\
         \x20       if (Interlocked.Exchange(ref _disposed, 1) == 0)\n\
         \x20       {\n\
         \x20           if (_fnPin.IsAllocated) _fnPin.Free();\n\
         \x20           if (_dropPin.IsAllocated) _dropPin.Free();\n\
         \x20           GC.SuppressFinalize(this);\n\
         \x20       }\n\
         \x20   }\n\
         \x20   ~SlimeCallbackPin() => Dispose();\n\
         }\n\n",
    );

    for e in &module.enums {
        if e.is_unit_only() {
            let _ = writeln!(cs, "public enum {} : int {{", cs_ident(&e.name));
            for v in &e.variants {
                let _ = writeln!(cs, "    {} = {},", cs_ident(&v.name), v.tag);
            }
            cs.push_str("}\n\n");
        }
    }

    for sname in collect_all_cs_slices(module) {
        let _ = writeln!(cs, "[StructLayout(LayoutKind.Sequential)]\npublic struct {sname} {{ public IntPtr Ptr; public nuint Len; }}\n");
    }

    let mut emitted_types = BTreeSet::new();
    for i in 0..module.structs.len() {
        emit_cs_type_deps(module, &AbiType::Struct(crate::abi::StructId(i)), &mut emitted_types, &mut cs);
    }
    for (i, e) in module.enums.iter().enumerate() {
        if !e.is_unit_only() {
            emit_cs_type_deps(module, &AbiType::Enum(crate::abi::EnumId(i)), &mut emitted_types, &mut cs);
        }
    }
    for ty in module.collect_helper_types() {
        emit_cs_type_deps(module, &ty, &mut emitted_types, &mut cs);
    }

    for h in &module.handles {
        let hname = cs_ident(&h.name);
        let _ = writeln!(cs, "public sealed class {hname} : IDisposable {{");
        cs.push_str("    private uint _raw;\n    private readonly Action<uint> _destroy;\n    private readonly SlimeThreadAffinity _affinity = new();\n    private int _disposed;\n");
        let _ = writeln!(cs, "    internal {hname}(uint raw, Action<uint> destroy) {{ _raw = raw; _destroy = destroy; }}");
        cs.push_str("    internal uint Raw { get { _affinity.Check(); if (Volatile.Read(ref _disposed) != 0) throw new SlimeException(9, \"handle disposed\"); return _raw; } }\n");
        cs.push_str("    public void Dispose() { if (Interlocked.Exchange(ref _disposed, 1) == 0) { _destroy(_raw); GC.SuppressFinalize(this); } }\n");
        let _ = writeln!(cs, "    ~{hname}() => Dispose();\n}}\n");
    }

    let _ = writeln!(cs, "public static class {mod_pascal}Native {{");
    let _ = writeln!(cs, "    private const string LibName = \"{lib}\";");
    for f in &module.functions {
        let ret = cs_type(module, &f.ret);
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{} {}", cs_type(module, &p.ty), cs_ident(&p.name)))
            .collect();
        let _ = writeln!(
            cs,
            "    [DllImport(LibName, EntryPoint = \"{}\", CallingConvention = CallingConvention.Cdecl)]",
            f.export_symbol
        );
        let _ = writeln!(cs, "    public static extern {ret} {}({});", cs_ident(&to_pascal_case(&f.name)), params.join(", "));
    }
    cs.push_str("}\n\n");

    // Emit safe Span<T>/ReadOnlySpan<T> wrapper methods pinning buffers zero-copy.
    let _ = writeln!(cs, "public static class {mod_pascal} {{");
    for f in &module.functions {
        if !f.params.iter().any(|p| matches!(p.ty, AbiType::Slice { .. })) {
            continue;
        }
        let ret = cs_type(module, &f.ret);
        let fname = cs_ident(&to_pascal_case(&f.name));
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| match &p.ty {
                AbiType::Slice { elem, mutable: true } => {
                    format!("Span<{}> {}", cs_type(module, elem), cs_ident(&p.name))
                }
                AbiType::Slice { elem, mutable: false } => {
                    format!("ReadOnlySpan<{}> {}", cs_type(module, elem), cs_ident(&p.name))
                }
                other => format!("{} {}", cs_type(module, other), cs_ident(&p.name)),
            })
            .collect();
        let _ = writeln!(cs, "    public static unsafe {ret} {fname}Span({}) {{", params.join(", "));
        let mut indent = "        ".to_owned();
        let mut close_braces = 0usize;
        let mut call_args = Vec::new();
        for (i, p) in f.params.iter().enumerate() {
            let pname = cs_ident(&p.name);
            if let AbiType::Slice { elem, .. } = &p.ty {
                let ety = cs_type(module, elem);
                let sname = format!("Slime{}", module.mangle_type_name(&p.ty));
                let _ = writeln!(cs, "{indent}fixed ({ety}* _p{i} = {pname}) {{");
                indent.push_str("    ");
                close_braces += 1;
                call_args.push(format!("new {sname} {{ Ptr = (IntPtr)_p{i}, Len = (nuint){pname}.Length }}"));
            } else {
                call_args.push(pname);
            }
        }
        let call = format!("{mod_pascal}Native.{fname}({})", call_args.join(", "));
        if matches!(f.ret, AbiType::Void) {
            let _ = writeln!(cs, "{indent}{call};");
        } else {
            let _ = writeln!(cs, "{indent}return {call};");
        }
        for _ in 0..close_braces {
            indent.truncate(indent.len() - 4);
            let _ = writeln!(cs, "{indent}}}");
        }
        cs.push_str("    }\n");
    }
    cs.push_str("}\n");

    Ok(CSharpPackageFiles { csproj, cs_src: cs })
}

fn cs_type(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "void".to_owned(),
        AbiType::Bool | AbiType::U8 => "byte".to_owned(),
        AbiType::I8 => "sbyte".to_owned(),
        AbiType::I16 => "short".to_owned(),
        AbiType::U16 => "ushort".to_owned(),
        AbiType::I32 => "int".to_owned(),
        AbiType::U32 | AbiType::Handle(_) => "uint".to_owned(),
        AbiType::Enum(id) => cs_ident(&module.enums[id.0].name),
        AbiType::Vec2 => "SlimeVec2".to_owned(),
        AbiType::Vec3 => "SlimeVec3".to_owned(),
        AbiType::Vec4 => "SlimeVec4".to_owned(),
        AbiType::Mat4 => "SlimeMat4".to_owned(),
        AbiType::CallerBuffer => "SlimeCallerBuffer".to_owned(),
        AbiType::OwnedBuffer => "SlimeOwnedBuffer".to_owned(),
        AbiType::AbiError => "SlimeAbiError".to_owned(),
        AbiType::I64 => "long".to_owned(),
        AbiType::U64 => "ulong".to_owned(),
        AbiType::Isize => "nint".to_owned(),
        AbiType::Usize => "nuint".to_owned(),
        AbiType::F32 => "float".to_owned(),
        AbiType::F64 => "double".to_owned(),
        AbiType::Str => "SlimeStr".to_owned(),
        AbiType::Struct(id) => cs_ident(&module.structs[id.0].name),
        AbiType::Slice { .. }
        | AbiType::Array(..)
        | AbiType::Tuple(_)
        | AbiType::Option(_)
        | AbiType::Result { .. }
        | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. } => format!("Slime{}", module.mangle_type_name(ty)),
    }
}

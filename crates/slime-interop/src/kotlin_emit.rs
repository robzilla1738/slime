//! Typed Kotlin/JVM cartridge emitter (`build.gradle.kts`, `.kt`, `.java` JNI facade,
//! and JNI C11 bridge using zero-copy `GetDirectBufferAddress`).

use std::fmt::Write as _;

use crate::abi::{to_pascal_case, AbiError, AbiType, ExportModule};
use crate::c_emit::validate_c_names;

/// Options for [`emit_kotlin_package`].
#[derive(Debug, Clone)]
pub struct KotlinEmitOptions {
    /// JVM package prefix (e.g. `"com.slime.generated"`).
    pub jvm_package: String,
    /// Shared library base name without `lib` prefix or platform suffix.
    pub lib_name: String,
    /// Package version string.
    pub version: String,
}

impl Default for KotlinEmitOptions {
    fn default() -> Self {
        Self {
            jvm_package: "slime.generated".to_owned(),
            lib_name: String::new(),
            version: "0.1.0".to_owned(),
        }
    }
}

/// Generated Kotlin + JNI package files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KotlinPackageFiles {
    /// `build.gradle.kts` Gradle build script.
    pub build_gradle_kts: String,
    /// Idiomatic Kotlin wrapper source (`<Mod>.kt`).
    pub kotlin_src: String,
    /// Companion Java JNI facade (`<Mod>Jni.java`) usable directly with `javac`/`java`.
    pub java_jni_src: String,
    /// C11 JNI bridge (`<mod>_jni.c`) using `GetDirectBufferAddress` for zero-copy arrays.
    pub jni_c_src: String,
}

fn is_jni_scalar(ty: &AbiType) -> bool {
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
            | AbiType::Isize
            | AbiType::Usize
            | AbiType::F32
            | AbiType::F64
    )
}

fn is_jni_slice_elem(ty: &AbiType) -> bool {
    matches!(
        ty,
        AbiType::I8
            | AbiType::U8
            | AbiType::Bool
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

fn jni_cb_c_type(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Str => "SlimeStr",
        AbiType::Handle(_) => "uint64_t",
        other => c_scalar_cast(other),
    }
}

fn validate_jni_callback(params: &[AbiType], ret: &AbiType, allow_str_ret: bool) -> Result<(), AbiError> {
    for p in params {
        if !is_jni_scalar(p) && !matches!(p, AbiType::Str | AbiType::Handle(_)) {
            return Err(AbiError::InvalidSliceElement {
                detail: format!("Kotlin/JNI Callback parameter must be scalar, Str, or Handle, got {p:?}"),
            });
        }
    }
    let ret_ok = matches!(ret, AbiType::Void)
        || is_jni_scalar(ret)
        || matches!(ret, AbiType::Handle(_))
        || (allow_str_ret && matches!(ret, AbiType::Str));
    if !ret_ok {
        return Err(AbiError::InvalidSliceElement {
            detail: format!("Kotlin/JNI Callback return must be scalar/Void/Handle (Str allowed only on returned native callbacks), got {ret:?}"),
        });
    }
    Ok(())
}

fn validate_jni_struct_field(module: &ExportModule, ty: &AbiType, allow_str_cb_ret: bool) -> Result<(), AbiError> {
    fn check(module: &ExportModule, ty: &AbiType, allow_str_cb_ret: bool, visiting: &mut Vec<(u8, usize)>) -> Result<(), AbiError> {
        match ty {
            t if is_jni_scalar(t) => Ok(()),
            AbiType::Str | AbiType::Handle(_) => Ok(()),
            AbiType::Slice { elem, .. } => {
                if is_jni_slice_elem(elem) {
                    Ok(())
                } else {
                    Err(AbiError::InvalidSliceElement {
                        detail: format!("Kotlin/JNI emitter does not yet support slice element {elem:?}"),
                    })
                }
            }
            AbiType::Array(elem, len) => {
                if i32::try_from(*len).is_err() {
                    return Err(AbiError::InvalidSliceElement {
                        detail: format!("Kotlin/JNI emitter array length {len} exceeds JNI jsize max"),
                    });
                }
                check(module, elem, allow_str_cb_ret, visiting)
            }
            AbiType::Enum(id) => {
                if module.enums[id.0].is_unit_only() {
                    return Ok(());
                }
                if visiting.contains(&(1, id.0)) {
                    return Err(AbiError::CyclicType { name: module.enums[id.0].name.clone() });
                }
                visiting.push((1, id.0));
                for v in &module.enums[id.0].variants {
                    if let Some(p) = &v.payload {
                        check(module, p, allow_str_cb_ret, visiting)?;
                    }
                }
                visiting.pop();
                Ok(())
            }
            AbiType::Struct(id) => {
                if visiting.contains(&(0, id.0)) {
                    return Err(AbiError::CyclicType { name: module.structs[id.0].name.clone() });
                }
                visiting.push((0, id.0));
                for f in &module.structs[id.0].fields {
                    check(module, &f.ty, allow_str_cb_ret, visiting)?;
                }
                visiting.pop();
                Ok(())
            }
            AbiType::Option(inner) => {
                if matches!(inner.as_ref(), AbiType::Void) {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "Kotlin/JNI emitter does not support Option<Void>".to_owned(),
                    });
                }
                check(module, inner, allow_str_cb_ret, visiting)
            }
            AbiType::Tuple(elems) => {
                if elems.is_empty() {
                    return Err(AbiError::InvalidSliceElement {
                        detail: "Kotlin/JNI emitter does not support empty Tuple".to_owned(),
                    });
                }
                for e in elems {
                    check(module, e, allow_str_cb_ret, visiting)?;
                }
                Ok(())
            }
            AbiType::Result { ok, err } => {
                if !matches!(ok.as_ref(), AbiType::Void) {
                    check(module, ok, allow_str_cb_ret, visiting)?;
                }
                if !matches!(err.as_ref(), AbiType::Void) {
                    check(module, err, allow_str_cb_ret, visiting)?;
                }
                Ok(())
            }
            AbiType::Callback { params, ret, .. } => validate_jni_callback(params, ret, allow_str_cb_ret),
            AbiType::AsyncCompletion { .. } => Ok(()),
            other => Err(AbiError::InvalidSliceElement {
                detail: format!("Kotlin/JNI emitter does not yet support struct field type {other:?}"),
            }),
        }
    }
    check(module, ty, allow_str_cb_ret, &mut Vec::new())
}

fn validate_jni_type(module: &ExportModule, ty: &AbiType, allow_str_cb_ret: bool) -> Result<(), AbiError> {
    match ty {
        AbiType::Void | AbiType::Str | AbiType::Handle(_) => Ok(()),
        t if is_jni_scalar(t) => Ok(()),
        AbiType::Struct(_) | AbiType::Enum(_) | AbiType::Option(_) | AbiType::Tuple(_) | AbiType::Result { .. } => {
            validate_jni_struct_field(module, ty, allow_str_cb_ret)
        }
        AbiType::Callback { params, ret, .. } => validate_jni_callback(params, ret, allow_str_cb_ret),
        AbiType::AsyncCompletion { .. } => Ok(()),
        AbiType::Slice { elem, .. } => {
            if is_jni_slice_elem(elem) {
                Ok(())
            } else {
                Err(AbiError::InvalidSliceElement {
                    detail: format!("Kotlin/JNI emitter does not yet support slice element {elem:?}"),
                })
            }
        }
        other => Err(AbiError::InvalidSliceElement {
            detail: format!("Kotlin/JNI emitter does not yet support ABI type {other:?}"),
        }),
    }
}

fn jni_is_composite(module: &ExportModule, ty: &AbiType) -> bool {
    match ty {
        AbiType::Struct(_) | AbiType::Tuple(_) | AbiType::Option(_) | AbiType::Result { .. }
        | AbiType::Callback { .. } | AbiType::AsyncCompletion { .. } => true,
        AbiType::Enum(id) => !module.enums[id.0].is_unit_only(),
        _ => false,
    }
}

fn jni_record_c_name(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Struct(id) => module.structs[id.0].name.clone(),
        AbiType::Enum(id) => module.enums[id.0].name.clone(),
        _ => format!("Slime{}", module.mangle_type_name(ty)),
    }
}

fn collect_jni_composites(module: &ExportModule) -> Vec<AbiType> {
    fn visit(module: &ExportModule, ty: &AbiType, seen: &mut std::collections::BTreeSet<String>, out: &mut Vec<AbiType>) {
        match ty {
            AbiType::Struct(id) => {
                let key = module.structs[id.0].name.clone();
                if seen.contains(&key) {
                    return;
                }
                for f in &module.structs[id.0].fields {
                    visit(module, &f.ty, seen, out);
                }
                if seen.insert(key) {
                    out.push(ty.clone());
                }
            }
            AbiType::Enum(id) if !module.enums[id.0].is_unit_only() => {
                let key = module.enums[id.0].name.clone();
                if seen.contains(&key) {
                    return;
                }
                for v in &module.enums[id.0].variants {
                    if let Some(p) = &v.payload {
                        visit(module, p, seen, out);
                    }
                }
                if seen.insert(key) {
                    out.push(ty.clone());
                }
            }
            AbiType::Option(inner) => {
                let key = format!("Slime{}", module.mangle_type_name(ty));
                if seen.contains(&key) {
                    return;
                }
                visit(module, inner, seen, out);
                if seen.insert(key) {
                    out.push(ty.clone());
                }
            }
            AbiType::Tuple(elems) => {
                let key = format!("Slime{}", module.mangle_type_name(ty));
                if seen.contains(&key) {
                    return;
                }
                for e in elems {
                    visit(module, e, seen, out);
                }
                if seen.insert(key) {
                    out.push(ty.clone());
                }
            }
            AbiType::Result { ok, err } => {
                let key = format!("Slime{}", module.mangle_type_name(ty));
                if seen.contains(&key) {
                    return;
                }
                visit(module, ok, seen, out);
                visit(module, err, seen, out);
                if seen.insert(key) {
                    out.push(ty.clone());
                }
            }
            AbiType::Array(elem, _) => visit(module, elem, seen, out),
            AbiType::Callback { .. } | AbiType::AsyncCompletion { .. } => {
                let key = format!("Slime{}", module.mangle_type_name(ty));
                if seen.insert(key) {
                    out.push(ty.clone());
                }
            }
            _ => {}
        }
    }
    let mut seen = std::collections::BTreeSet::new();
    let mut out = Vec::new();
    for i in 0..module.structs.len() {
        visit(module, &AbiType::Struct(crate::abi::StructId(i)), &mut seen, &mut out);
    }
    for (i, e) in module.enums.iter().enumerate() {
        if !e.is_unit_only() {
            visit(module, &AbiType::Enum(crate::abi::EnumId(i)), &mut seen, &mut out);
        }
    }
    for f in &module.functions {
        for p in &f.params {
            visit(module, &p.ty, &mut seen, &mut out);
        }
        visit(module, &f.ret, &mut seen, &mut out);
    }
    out
}

fn topo_sort_structs(module: &ExportModule) -> Result<Vec<usize>, AbiError> {
    fn visit(
        idx: usize,
        module: &ExportModule,
        state: &mut [u8],
        out: &mut Vec<usize>,
    ) -> Result<(), AbiError> {
        if state[idx] == 2 {
            return Ok(());
        }
        if state[idx] == 1 {
            return Err(AbiError::CyclicType {
                name: module.structs[idx].name.clone(),
            });
        }
        state[idx] = 1;
        for f in &module.structs[idx].fields {
            if let AbiType::Struct(dep) = f.ty {
                visit(dep.0, module, state, out)?;
            }
        }
        state[idx] = 2;
        out.push(idx);
        Ok(())
    }
    let mut state = vec![0u8; module.structs.len()];
    let mut out = Vec::with_capacity(module.structs.len());
    for i in 0..module.structs.len() {
        visit(i, module, &mut state, &mut out)?;
    }
    Ok(out)
}

fn jni_mangle_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '_' => out.push_str("_1"),
            ';' => out.push_str("_2"),
            '[' => out.push_str("_3"),
            '.' | '/' => out.push('_'),
            c => out.push(c),
        }
    }
    out
}

/// Emits a typed Kotlin/JVM + zero-copy JNI package for `module`.
pub fn emit_kotlin_package(
    module: &ExportModule,
    options: &KotlinEmitOptions,
) -> Result<KotlinPackageFiles, AbiError> {
    module.validate()?;
    validate_c_names(module)?;
    for f in &module.functions {
        for p in &f.params {
            validate_jni_type(module, &p.ty, false)?;
        }
        validate_jni_type(module, &f.ret, true)?;
    }
    let struct_order = topo_sort_structs(module)?;
    let _ = &struct_order;
    let composites = collect_jni_composites(module);
    let mut param_composites = std::collections::BTreeSet::new();
    let mut ret_composites = std::collections::BTreeSet::new();
    fn mark_composites(module: &ExportModule, ty: &AbiType, out: &mut std::collections::BTreeSet<String>) {
        if let AbiType::Array(elem, _) = ty {
            mark_composites(module, elem, out);
            return;
        }
        if !jni_is_composite(module, ty) {
            return;
        }
        let name = jni_record_c_name(module, ty);
        if !out.insert(name) {
            return;
        }
        match ty {
            AbiType::Struct(id) => {
                for f in &module.structs[id.0].fields {
                    mark_composites(module, &f.ty, out);
                }
            }
            AbiType::Enum(id) => {
                for v in &module.enums[id.0].variants {
                    if let Some(p) = &v.payload {
                        mark_composites(module, p, out);
                    }
                }
            }
            AbiType::Tuple(elems) => {
                for e in elems {
                    mark_composites(module, e, out);
                }
            }
            AbiType::Option(inner) => mark_composites(module, inner, out),
            AbiType::Result { ok, err } => {
                mark_composites(module, ok, out);
                mark_composites(module, err, out);
            }
            _ => {}
        }
    }
    for f in &module.functions {
        for p in &f.params {
            mark_composites(module, &p.ty, &mut param_composites);
        }
        mark_composites(module, &f.ret, &mut ret_composites);
    }

    let pkg = &options.jvm_package;
    let pkg_slash = pkg.replace('.', "/");
    let jni_pkg = jni_mangle_segment(pkg);
    let mod_pascal = to_pascal_case(&module.name);
    let jni_cls_name = format!("{mod_pascal}Jni");
    let jni_cls = jni_mangle_segment(&jni_cls_name);
    let lib = if options.lib_name.is_empty() {
        module.name.as_str()
    } else {
        options.lib_name.as_str()
    };

    let build_gradle_kts = format!(
        "plugins {{\n\
         \x20   kotlin(\"jvm\") version \"2.0.0\"\n\
         }}\n\n\
         group = \"{pkg}\"\n\
         version = \"{}\"\n\n\
         java {{\n\
         \x20   toolchain {{\n\
         \x20       languageVersion.set(JavaLanguageVersion.of(21))\n\
         \x20   }}\n\
         }}\n",
        options.version
    );

    let mut kt = String::with_capacity(4096);
    let _ = writeln!(kt, "// Generated by slime-interop for module `{}` — do not edit.", module.name);
    let _ = writeln!(kt, "package {pkg}\n");
    kt.push_str(
        "import java.lang.ref.Cleaner\n\
         import java.nio.ByteBuffer\n\
         import java.nio.ByteOrder\n\
         import java.util.concurrent.atomic.AtomicBoolean\n\n\
         class SlimeException(val code: Int, message: String, val requiredLen: Long = 0L) : RuntimeException(message)\n\n\
         class SlimeCancelToken {\n\
         \x20   private val cancelled = AtomicBoolean(false)\n\
         \x20   fun cancel() { cancelled.set(true) }\n\
         \x20   val isCancelled: Boolean get() = cancelled.get()\n\
         \x20   fun throwIfCancelled() {\n\
         \x20       if (isCancelled) throw SlimeException(13, \"operation cancelled\")\n\
         \x20   }\n\
         }\n\n\
         class SlimeThreadAffinity {\n\
         \x20   @Suppress(\"DEPRECATION\")\n\
         \x20   val ownerThreadId: Long = Thread.currentThread().id\n\
         \x20   @Suppress(\"DEPRECATION\")\n\
         \x20   fun check() {\n\
         \x20       if (Thread.currentThread().id != ownerThreadId) {\n\
         \x20           throw SlimeException(1, \"thread affinity violation\")\n\
         \x20       }\n\
         \x20   }\n\
         }\n\n\
         class SlimeRetainedBuffer(val buffer: ByteBuffer, private var onRelease: (() -> Unit)? = null) : AutoCloseable {\n\
         \x20   init { require(buffer.isDirect) { \"zero-copy Slime buffers must be direct ByteBuffers\" } }\n\
         \x20   private val active = AtomicBoolean(true)\n\
         \x20   val isActive: Boolean get() = active.get()\n\
         \x20   override fun close() {\n\
         \x20       if (active.compareAndSet(true, false)) {\n\
         \x20           val cb = onRelease\n\
         \x20           onRelease = null\n\
         \x20           cb?.invoke()\n\
         \x20       }\n\
         \x20   }\n\
         }\n\n\
         internal val SLIME_CLEANER: Cleaner = Cleaner.create()\n\n",
    );

    for h in &module.handles {
        let _ = writeln!(kt, "class {} internal constructor(private val raw: Long, destroy: (Long) -> Unit) : AutoCloseable {{", h.name);
        kt.push_str("    private val closed = AtomicBoolean(false)\n");
        kt.push_str("    private val affinity = SlimeThreadAffinity()\n");
        kt.push_str("    private val cleanable = SLIME_CLEANER.register(this) { destroy(raw) }\n");
        kt.push_str("    internal fun rawHandle(): Long {\n");
        kt.push_str("        affinity.check()\n");
        let _ = writeln!(kt, "        if (closed.get()) throw SlimeException(9, \"{} handle used after close\")", h.name);
        kt.push_str("        return raw\n    }\n");
        kt.push_str("    override fun close() {\n");
        kt.push_str("        if (closed.compareAndSet(false, true)) cleanable.clean()\n    }\n}\n\n");
    }

    for cty in &composites {
        let name = jni_record_c_name(module, cty);
        let _ = writeln!(kt, "typealias {name} = {jni_cls_name}.{name}");
    }
    if !composites.is_empty() {
        kt.push('\n');
    }

    let _ = writeln!(kt, "object {mod_pascal} {{");
    let _ = writeln!(kt, "    fun loadLibrary(name: String = \"{lib}\") {{ System.loadLibrary(name) }}");
    let _ = writeln!(kt, "    fun load(path: String) {{ System.load(path) }}");
    kt.push_str("    fun allocateDirect(byteCount: Int): ByteBuffer =\n");
    kt.push_str("        ByteBuffer.allocateDirect(byteCount).order(ByteOrder.nativeOrder())\n");
    let _ = writeln!(kt, "    fun directBufferAddress(buf: ByteBuffer): Long = {jni_cls_name}.directBufferAddress(buf)");
    for f in &module.functions {
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{}: {}", p.name, kt_type(module, &p.ty)))
            .collect();
        let args: Vec<&str> = f.params.iter().map(|p| p.name.as_str()).collect();
        let ret = kt_type(module, &f.ret);
        let _ = writeln!(
            kt,
            "    fun {}({}): {ret} = {jni_cls_name}.{}({})",
            f.name,
            params.join(", "),
            f.name,
            args.join(", ")
        );
    }
    kt.push_str("}\n");

    let mut java = String::with_capacity(2048);
    let _ = writeln!(java, "// Generated Java JNI facade for module `{}` — do not edit.", module.name);
    let _ = writeln!(java, "package {pkg};\n");
    java.push_str("import java.lang.ref.Cleaner;\nimport java.lang.ref.Reference;\nimport java.nio.ByteBuffer;\nimport java.util.concurrent.atomic.AtomicBoolean;\nimport java.util.concurrent.atomic.AtomicInteger;\n\n");
    let _ = writeln!(java, "public final class {mod_pascal}Jni {{");
    java.push_str("    public static final Cleaner CLEANER = Cleaner.create();\n");
    java.push_str("    public static final class CancelToken {\n");
    java.push_str("        private final AtomicBoolean cancelled = new AtomicBoolean(false);\n");
    java.push_str("        public void cancel() { cancelled.set(true); }\n");
    java.push_str("        public boolean isCancelled() { return cancelled.get(); }\n    }\n");
    java.push_str("    public static final class RetainedBuffer implements AutoCloseable {\n");
    java.push_str("        private final ByteBuffer buffer;\n");
    java.push_str("        private final AtomicBoolean active = new AtomicBoolean(true);\n");
    java.push_str("        private Runnable onRelease;\n");
    java.push_str("        public RetainedBuffer(ByteBuffer buffer, Runnable onRelease) {\n");
    java.push_str("            if (!buffer.isDirect()) throw new IllegalArgumentException(\"direct buffer required\");\n");
    java.push_str("            this.buffer = buffer; this.onRelease = onRelease;\n        }\n");
    java.push_str("        public ByteBuffer buffer() {\n");
    java.push_str("            if (!active.get()) throw new IllegalStateException(\"released\");\n");
    java.push_str("            return buffer;\n        }\n");
    java.push_str("        @Override public void close() {\n");
    java.push_str("            if (active.compareAndSet(true, false) && onRelease != null) { onRelease.run(); onRelease = null; }\n        }\n    }\n");
    for e in &module.enums {
        if e.is_unit_only() {
            for v in &e.variants {
                let _ = writeln!(java, "    public static final int {}_{} = {};", e.name, v.name, v.tag);
            }
        }
    }
    for cty in &composites {
        let name = jni_record_c_name(module, cty);
        match cty {
            AbiType::Struct(id) => {
                let s = &module.structs[id.0];
                let _ = writeln!(java, "    public static final class {name} {{");
                for f in &s.fields {
                    let _ = writeln!(java, "        public {} {};", java_type(module, &f.ty), f.name);
                }
                let _ = writeln!(java, "        public {name}() {{}}");
                if !s.fields.is_empty() {
                    let params: Vec<String> = s.fields.iter().map(|f| format!("{} {}", java_type(module, &f.ty), f.name)).collect();
                    let _ = writeln!(java, "        public {name}({}) {{", params.join(", "));
                    for f in &s.fields {
                        let _ = writeln!(java, "            this.{} = {};", f.name, f.name);
                    }
                    java.push_str("        }\n");
                }
                java.push_str("    }\n");
            }
            AbiType::Enum(id) => {
                let e = &module.enums[id.0];
                for v in &e.variants {
                    let _ = writeln!(java, "    public static final int {}_{} = {};", e.name, v.name, v.tag);
                }
                let _ = writeln!(java, "    public static final class {name} {{");
                java.push_str("        public int tag;\n");
                for v in &e.variants {
                    if let Some(p) = &v.payload {
                        let _ = writeln!(java, "        public {} {};", java_type(module, p), v.name);
                    }
                }
                let _ = writeln!(java, "        public {name}() {{}}");
                java.push_str("    }\n");
            }
            AbiType::Tuple(elems) => {
                let _ = writeln!(java, "    public static final class {name} {{");
                for (i, e) in elems.iter().enumerate() {
                    let _ = writeln!(java, "        public {} f{i};", java_type(module, e));
                }
                let _ = writeln!(java, "        public {name}() {{}}");
                let params: Vec<String> = elems.iter().enumerate().map(|(i, e)| format!("{} f{i}", java_type(module, e))).collect();
                let _ = writeln!(java, "        public {name}({}) {{", params.join(", "));
                for i in 0..elems.len() {
                    let _ = writeln!(java, "            this.f{i} = f{i};");
                }
                java.push_str("        }\n    }\n");
            }
            AbiType::Option(inner) => {
                let jt = java_type(module, inner);
                let _ = writeln!(java, "    public static final class {name} {{");
                java.push_str("        public boolean isSome;\n");
                let _ = writeln!(java, "        public {jt} value;");
                let _ = writeln!(java, "        public {name}() {{}}");
                let _ = writeln!(java, "        public {name}(boolean isSome, {jt} value) {{ this.isSome = isSome; this.value = value; }}");
                java.push_str("    }\n");
            }
            AbiType::Result { ok, err } => {
                let _ = writeln!(java, "    public static final class {name} {{");
                java.push_str("        public boolean isOk;\n");
                if !matches!(ok.as_ref(), AbiType::Void) {
                    let _ = writeln!(java, "        public {} ok;", java_type(module, ok));
                }
                if !matches!(err.as_ref(), AbiType::Void) {
                    let _ = writeln!(java, "        public {} err;", java_type(module, err));
                }
                let _ = writeln!(java, "        public {name}() {{}}");
                java.push_str("    }\n");
            }
            AbiType::Callback { params, ret, .. } => {
                let jp: Vec<String> = params.iter().enumerate().map(|(i, p)| format!("{} arg{i}", java_type(module, p))).collect();
                let jret = java_type(module, ret);
                let _ = writeln!(java, "    public interface {name} {{ {jret} invoke({}); }}", jp.join(", "));
                if ret_composites.contains(&name) {
                    let jargs: Vec<String> = (0..params.len()).map(|i| format!("arg{i}")).collect();
                    let call_args = if jargs.is_empty() { "handle".to_owned() } else { format!("handle, {}", jargs.join(", ")) };
                    let call = if matches!(ret.as_ref(), AbiType::Void) {
                        format!("invokeNative_{name}({call_args});")
                    } else {
                        format!("return invokeNative_{name}({call_args});")
                    };
                    let _ = writeln!(
                        java,
                        "    public static final class Native{name} implements {name}, AutoCloseable {{\n\
                         \x20       private final long handle;\n\
                         \x20       private final AtomicInteger state = new AtomicInteger(0);\n\
                         \x20       private final Cleaner.Cleanable cleanable;\n\
                         \x20       private static Runnable dropper(final long h) {{ return () -> dropNative_{name}(h); }}\n\
                         \x20       private Native{name}(long handle) {{ this.handle = handle; this.cleanable = CLEANER.register(this, dropper(handle)); }}\n\
                         \x20       private boolean enter() {{\n\
                         \x20           for (;;) {{\n\
                         \x20               int s = state.get();\n\
                         \x20               if ((s & 1) != 0) return false;\n\
                         \x20               if (state.compareAndSet(s, s + 2)) return true;\n\
                         \x20           }}\n\
                         \x20       }}\n\
                         \x20       private void exit() {{ if (state.addAndGet(-2) == 1) cleanable.clean(); }}\n\
                         \x20       @Override public {jret} invoke({}) {{\n\
                         \x20           if (!enter()) throw new IllegalStateException(\"{name} closed\");\n\
                         \x20           try {{ {call} }} finally {{ exit(); Reference.reachabilityFence(this); }}\n\
                         \x20       }}\n\
                         \x20       @Override public void close() {{\n\
                         \x20           for (;;) {{\n\
                         \x20               int s = state.get();\n\
                         \x20               if ((s & 1) != 0) return;\n\
                         \x20               if (state.compareAndSet(s, s | 1)) {{ if (s == 0) cleanable.clean(); return; }}\n\
                         \x20           }}\n\
                         \x20       }}\n\
                         \x20   }}",
                        jp.join(", ")
                    );
                }
            }
            AbiType::AsyncCompletion { .. } => {
                let _ = writeln!(java, "    public interface {name} {{ void onComplete(int errCode, String errMsg, byte[] resultBytes); }}");
                if ret_composites.contains(&name) {
                    let _ = writeln!(
                        java,
                        "    public static final class Native{name} implements {name}, AutoCloseable {{\n\
                         \x20       private final long handle;\n\
                         \x20       private final AtomicInteger state = new AtomicInteger(0);\n\
                         \x20       private final Cleaner.Cleanable cleanable;\n\
                         \x20       private static Runnable dropper(final long h) {{ return () -> dropNative_{name}(h); }}\n\
                         \x20       private Native{name}(long handle) {{ this.handle = handle; this.cleanable = CLEANER.register(this, dropper(handle)); }}\n\
                         \x20       @Override public void onComplete(int errCode, String errMsg, byte[] resultBytes) {{\n\
                         \x20           if (!state.compareAndSet(0, 6)) {{\n\
                         \x20               throw new IllegalStateException((state.get() & 4) != 0 ? \"{name} already completed\" : \"{name} closed\");\n\
                         \x20           }}\n\
                         \x20           try {{ completeNative_{name}(handle, errCode, errMsg, resultBytes); }}\n\
                         \x20           finally {{ state.set(5); cleanable.clean(); Reference.reachabilityFence(this); }}\n\
                         \x20       }}\n\
                         \x20       @Override public void close() {{\n\
                         \x20           for (;;) {{\n\
                         \x20               int s = state.get();\n\
                         \x20               if ((s & 1) != 0) return;\n\
                         \x20               if (state.compareAndSet(s, s | 1)) {{ if ((s & 2) == 0) cleanable.clean(); return; }}\n\
                         \x20           }}\n\
                         \x20       }}\n\
                         \x20   }}"
                    );
                }
            }
            _ => {}
        }
    }
    for cty in &composites {
        let name = jni_record_c_name(module, cty);
        if !ret_composites.contains(&name) {
            continue;
        }
        match cty {
            AbiType::Callback { params, ret, .. } => {
                let mut jp = vec!["long handle".to_owned()];
                for (i, p) in params.iter().enumerate() {
                    jp.push(format!("{} arg{i}", java_type(module, p)));
                }
                let _ = writeln!(java, "    private static native {} invokeNative_{name}({});", java_type(module, ret), jp.join(", "));
                let _ = writeln!(java, "    private static native void dropNative_{name}(long handle);");
            }
            AbiType::AsyncCompletion { .. } => {
                let _ = writeln!(java, "    private static native void completeNative_{name}(long handle, int errCode, String errMsg, byte[] resultBytes);");
                let _ = writeln!(java, "    private static native void dropNative_{name}(long handle);");
            }
            _ => {}
        }
    }
    java.push_str("    public static native long directBufferAddress(ByteBuffer buf);\n");
    for f in &module.functions {
        let params: Vec<String> = f
            .params
            .iter()
            .map(|p| format!("{} {}", java_type(module, &p.ty), p.name))
            .collect();
        let ret = java_type(module, &f.ret);
        let _ = writeln!(java, "    public static native {ret} {}({});", f.name, params.join(", "));
    }
    java.push_str("}\n");

    let mut jni_c = String::with_capacity(3072);
    let _ = writeln!(jni_c, "/* Generated C11 JNI bridge for module `{}`. Zero-copy via GetDirectBufferAddress. */", module.name);
    jni_c.push_str("#include <jni.h>\n#include <stdatomic.h>\n#include <stddef.h>\n#include <stdint.h>\n#include <stdlib.h>\n#include <string.h>\n");
    let _ = writeln!(jni_c, "#include \"{}.h\"\n", module.name);
    let needs_utf8_param = module.functions.iter().any(|f| {
        f.params.iter().any(|p| jni_type_contains(module, &p.ty, &|t| matches!(t, AbiType::Str)))
            || jni_type_contains(module, &f.ret, &|t| matches!(t, AbiType::AsyncCompletion { .. }))
    }) || composites.iter().any(|c| {
        matches!(c, AbiType::Callback { params, .. }
            if ret_composites.contains(&jni_record_c_name(module, c))
                && params.iter().any(|p| matches!(p, AbiType::Str)))
    });
    let needs_str_ret = module.functions.iter().any(|f| {
        jni_is_composite(module, &f.ret)
            && jni_type_contains(module, &f.ret, &|t| matches!(t, AbiType::Str))
    }) || composites.iter().any(|c| match c {
        AbiType::Callback { params, ret, .. } => {
            let cname = jni_record_c_name(module, c);
            (param_composites.contains(&cname) && params.iter().any(|p| matches!(p, AbiType::Str)))
                || (ret_composites.contains(&cname) && matches!(ret.as_ref(), AbiType::Str))
        }
        _ => false,
    });
    let needs_tmp = module.functions.iter().any(|f| {
        f.params.iter().any(|p| {
            jni_is_composite(module, &p.ty)
                && jni_type_contains(module, &p.ty, &|t| matches!(t, AbiType::Str))
        })
    }) || composites.iter().any(|c| {
        matches!(c, AbiType::Callback { params, .. }
            if ret_composites.contains(&jni_record_c_name(module, c))
                && params.iter().any(|p| matches!(p, AbiType::Str)))
    });
    let needs_slice_param = module.functions.iter().any(|f| {
        f.params.iter().any(|p| {
            matches!(p.ty, AbiType::Slice { .. })
                || (jni_is_composite(module, &p.ty)
                    && jni_type_contains(module, &p.ty, &|t| matches!(t, AbiType::Slice { .. })))
        })
    });
    let needs_slice_ret = module.functions.iter().any(|f| {
        jni_is_composite(module, &f.ret)
            && jni_type_contains(module, &f.ret, &|t| matches!(t, AbiType::Slice { .. }))
    });

    jni_c.push_str(
        "static void slime_jni_throw_iae(JNIEnv *env, const char *msg) {\n\
         \x20   jclass ex = (*env)->FindClass(env, \"java/lang/IllegalArgumentException\");\n\
         \x20   if (ex) {\n\
         \x20       (*env)->ThrowNew(env, ex, msg);\n\
         \x20       (*env)->DeleteLocalRef(env, ex);\n\
         \x20   }\n\
         }\n\n",
    );
    if needs_utf8_param {
        jni_c.push_str(
            "static jbyteArray slime_jni_utf8_bytes(JNIEnv *env, jstring s) {\n\
             \x20   if (!s) return NULL;\n\
             \x20   jclass sc = (*env)->FindClass(env, \"java/lang/String\");\n\
             \x20   if (!sc) return NULL;\n\
             \x20   jmethodID mid = (*env)->GetMethodID(env, sc, \"getBytes\", \"(Ljava/lang/String;)[B\");\n\
             \x20   if (!mid) { (*env)->DeleteLocalRef(env, sc); return NULL; }\n\
             \x20   jstring cs = (*env)->NewStringUTF(env, \"UTF-8\");\n\
             \x20   if (!cs) { (*env)->DeleteLocalRef(env, sc); return NULL; }\n\
             \x20   jbyteArray arr = (jbyteArray)(*env)->CallObjectMethod(env, s, mid, cs);\n\
             \x20   (*env)->DeleteLocalRef(env, cs);\n\
             \x20   (*env)->DeleteLocalRef(env, sc);\n\
             \x20   if ((*env)->ExceptionCheck(env)) {\n\
             \x20       if (arr) (*env)->DeleteLocalRef(env, arr);\n\
             \x20       return NULL;\n\
             \x20   }\n\
             \x20   return arr;\n\
             }\n\n",
        );
    }
    if needs_tmp {
        jni_c.push_str(
            "typedef struct SlimeJniTmpList { void **ptrs; size_t len; size_t cap; } SlimeJniTmpList;\n\
             static int slime_jni_tmp_push(SlimeJniTmpList *t, void *p) {\n\
             \x20   if (!t || !p) return 0;\n\
             \x20   if (t->len == t->cap) {\n\
             \x20       size_t ncap = t->cap == 0u ? 8u : t->cap * 2u;\n\
             \x20       if (ncap < t->cap || ncap > SIZE_MAX / sizeof(void *)) return 0;\n\
             \x20       void **nptrs = (void **)realloc(t->ptrs, ncap * sizeof(void *));\n\
             \x20       if (!nptrs) return 0;\n\
             \x20       t->ptrs = nptrs; t->cap = ncap;\n\
             \x20   }\n\
             \x20   t->ptrs[t->len++] = p;\n\
             \x20   return 1;\n\
             }\n\
             static void slime_jni_tmp_free(SlimeJniTmpList *t) {\n\
             \x20   if (!t) return;\n\
             \x20   for (size_t i = 0u; i < t->len; i++) free(t->ptrs[i]);\n\
             \x20   free(t->ptrs);\n\
             \x20   t->ptrs = NULL; t->len = 0u; t->cap = 0u;\n\
             }\n\
             static int slime_jni_str_to_c(JNIEnv *env, jstring s, SlimeStr *out, SlimeJniTmpList *tmp) {\n\
             \x20   out->ptr = NULL; out->len = 0u;\n\
             \x20   if (!s) return 1;\n\
             \x20   jbyteArray arr = slime_jni_utf8_bytes(env, s);\n\
             \x20   if (!arr) return (*env)->ExceptionCheck(env) ? 0 : 1;\n\
             \x20   jsize len = (*env)->GetArrayLength(env, arr);\n\
             \x20   if (len <= 0) { (*env)->DeleteLocalRef(env, arr); return 1; }\n\
             \x20   char *buf = (char *)malloc((size_t)len);\n\
             \x20   if (!buf) { (*env)->DeleteLocalRef(env, arr); return 0; }\n\
             \x20   (*env)->GetByteArrayRegion(env, arr, 0, len, (jbyte *)buf);\n\
             \x20   (*env)->DeleteLocalRef(env, arr);\n\
             \x20   if ((*env)->ExceptionCheck(env) || !slime_jni_tmp_push(tmp, buf)) { free(buf); return 0; }\n\
             \x20   out->ptr = buf; out->len = (size_t)len;\n\
             \x20   return 1;\n\
             }\n\n",
        );
    }
    if needs_slice_param {
        jni_c.push_str(
            "static int slime_jni_slice_to_c(JNIEnv *env, jobject bb, size_t esz, void **out_ptr, size_t *out_len) {\n\
             \x20   *out_ptr = NULL; *out_len = 0u;\n\
             \x20   if (!bb) return 1;\n\
             \x20   void *p = (*env)->GetDirectBufferAddress(env, bb);\n\
             \x20   jlong cap = (*env)->GetDirectBufferCapacity(env, bb);\n\
             \x20   if (!p || cap < 0) { slime_jni_throw_iae(env, \"zero-copy Slime slice requires a direct ByteBuffer\"); return 0; }\n\
             \x20   if (esz == 0u || (uint64_t)cap > (uint64_t)SIZE_MAX) { slime_jni_throw_iae(env, \"slice byte length overflow\"); return 0; }\n\
             \x20   if (((uint64_t)cap % (uint64_t)esz) != 0u) { slime_jni_throw_iae(env, \"slice byte length is not a multiple of element size\"); return 0; }\n\
             \x20   if (cap > 0 && ((uintptr_t)p % esz) != 0u) { slime_jni_throw_iae(env, \"slice direct ByteBuffer pointer is misaligned\"); return 0; }\n\
             \x20   *out_ptr = p; *out_len = (size_t)cap / esz;\n\
             \x20   return 1;\n\
             }\n\n",
        );
    }
    if needs_slice_ret {
        jni_c.push_str(
            "static jobject slime_jni_slice_from_c(JNIEnv *env, const void *ptr, size_t len, size_t esz) {\n\
             \x20   if (!ptr || len == 0u) return NULL;\n\
             \x20   if (esz == 0u || len > (size_t)0x7fffffffffffffffULL / esz) { slime_jni_throw_iae(env, \"slice byte length overflow\"); return NULL; }\n\
             \x20   return (*env)->NewDirectByteBuffer(env, (void *)(uintptr_t)ptr, (jlong)(len * esz));\n\
             }\n\n",
        );
    }
    let addr_jname = format!("Java_{jni_pkg}_{jni_cls}_directBufferAddress");
    let _ = writeln!(
        jni_c,
        "JNIEXPORT jlong JNICALL {addr_jname}(JNIEnv *env, jclass cls, jobject buf) {{\n\
         \x20   (void)cls;\n\
         \x20   if (!buf) return 0;\n\
         \x20   void *p = (*env)->GetDirectBufferAddress(env, buf);\n\
         \x20   if (!p) {{ slime_jni_throw_iae(env, \"direct ByteBuffer required\"); return 0; }}\n\
         \x20   return (jlong)(uintptr_t)p;\n\
         }}\n"
    );

    let needs_cb_ctx = composites.iter().any(|c| {
        matches!(c, AbiType::Callback { .. } | AbiType::AsyncCompletion { .. })
            && param_composites.contains(&jni_record_c_name(module, c))
    });
    let needs_nat_cb = composites.iter().any(|c| {
        matches!(c, AbiType::Callback { .. } | AbiType::AsyncCompletion { .. })
            && ret_composites.contains(&jni_record_c_name(module, c))
    });
    let needs_ac_param = composites.iter().any(|c| {
        matches!(c, AbiType::AsyncCompletion { .. })
            && param_composites.contains(&jni_record_c_name(module, c))
    });
    if needs_nat_cb {
        jni_c.push_str(
            "static void slime_jni_throw_ise(JNIEnv *env, const char *msg) {\n\
             \x20   jclass ex = (*env)->FindClass(env, \"java/lang/IllegalStateException\");\n\
             \x20   if (ex) {\n\
             \x20       (*env)->ThrowNew(env, ex, msg);\n\
             \x20       (*env)->DeleteLocalRef(env, ex);\n\
             \x20   }\n\
             }\n\
             static void slime_jni_throw_oom(JNIEnv *env, const char *msg) {\n\
             \x20   jclass ex = (*env)->FindClass(env, \"java/lang/OutOfMemoryError\");\n\
             \x20   if (ex) {\n\
             \x20       (*env)->ThrowNew(env, ex, msg);\n\
             \x20       (*env)->DeleteLocalRef(env, ex);\n\
             \x20   }\n\
             }\n\n",
        );
    }
    if needs_ac_param || needs_str_ret {
        jni_c.push_str(
            "static jstring slime_jni_utf8_from_bytes(JNIEnv *env, const uint8_t *ptr, size_t len) {\n\
             \x20   if (!ptr || len == 0u) return NULL;\n\
             \x20   if (len > (size_t)0x7fffffffu) { slime_jni_throw_iae(env, \"UTF-8 string exceeds JNI limit\"); return NULL; }\n\
             \x20   jbyteArray bytes = (*env)->NewByteArray(env, (jsize)len);\n\
             \x20   if (!bytes) return NULL;\n\
             \x20   (*env)->SetByteArrayRegion(env, bytes, 0, (jsize)len, (const jbyte *)ptr);\n\
             \x20   jclass sc = (*env)->FindClass(env, \"java/lang/String\");\n\
             \x20   if (!sc) { (*env)->DeleteLocalRef(env, bytes); return NULL; }\n\
             \x20   jmethodID mid = (*env)->GetMethodID(env, sc, \"<init>\", \"([BLjava/lang/String;)V\");\n\
             \x20   jstring cs = (*env)->NewStringUTF(env, \"UTF-8\");\n\
             \x20   jstring out = NULL;\n\
             \x20   if (mid && cs) out = (jstring)(*env)->NewObject(env, sc, mid, bytes, cs);\n\
             \x20   if (cs) (*env)->DeleteLocalRef(env, cs);\n\
             \x20   (*env)->DeleteLocalRef(env, sc);\n\
             \x20   (*env)->DeleteLocalRef(env, bytes);\n\
             \x20   if ((*env)->ExceptionCheck(env)) { if (out) (*env)->DeleteLocalRef(env, out); return NULL; }\n\
             \x20   return out;\n\
             }\n\n",
        );
    }
    if needs_str_ret {
        jni_c.push_str(
            "static jstring slime_jni_str_from_c(JNIEnv *env, SlimeStr s) {\n\
             \x20   if (!s.ptr || s.len == 0u) return (*env)->NewStringUTF(env, \"\");\n\
             \x20   return slime_jni_utf8_from_bytes(env, (const uint8_t *)s.ptr, s.len);\n\
             }\n\n",
        );
    }
    if needs_cb_ctx || needs_nat_cb {
        jni_c.push_str(
            "static int slime_jni_ref_enter(_Atomic int *dropped, _Atomic int *refs) {\n\
             \x20   int r = atomic_load_explicit(refs, memory_order_acquire);\n\
             \x20   while (r > 0) {\n\
             \x20       if (atomic_load_explicit(dropped, memory_order_acquire)) return 0;\n\
             \x20       if (atomic_compare_exchange_weak_explicit(refs, &r, r + 1, memory_order_acq_rel, memory_order_acquire)) return 1;\n\
             \x20   }\n\
             \x20   return 0;\n\
             }\n\n",
        );
    }
    if needs_cb_ctx {
        jni_c.push_str(
            "/* Single-ownership contract: caller must invoke drop_ctx at most once.\n\
             \x20* Atomic `dropped` and `refs` prevent races between concurrent callbacks and drop_ctx. */\n\
             typedef struct SlimeJniCbCtx { JavaVM *vm; jobject ref; jmethodID mid; _Atomic int dropped; _Atomic int refs; } SlimeJniCbCtx;\n\
             static void slime_jni_cb_release(SlimeJniCbCtx *c) {\n\
             \x20   if (atomic_fetch_sub_explicit(&c->refs, 1, memory_order_acq_rel) != 1) return;\n\
             \x20   if (c->vm && c->ref) {\n\
             \x20       JNIEnv *env = NULL;\n\
             \x20       int detached = 0;\n\
             \x20       if ((*c->vm)->GetEnv(c->vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) {\n\
             \x20           if ((*c->vm)->AttachCurrentThread(c->vm, (void **)&env, NULL) == JNI_OK) detached = 1;\n\
             \x20       }\n\
             \x20       if (env) (*env)->DeleteGlobalRef(env, c->ref);\n\
             \x20       if (detached) (*c->vm)->DetachCurrentThread(c->vm);\n\
             \x20   }\n\
             \x20   free(c);\n\
             }\n\
             static int slime_jni_cb_enter(SlimeJniCbCtx *c) {\n\
             \x20   return c ? slime_jni_ref_enter(&c->dropped, &c->refs) : 0;\n\
             }\n\
             static void slime_jni_cb_drop(void *raw) {\n\
             \x20   SlimeJniCbCtx *c = (SlimeJniCbCtx *)raw;\n\
             \x20   if (!c) return;\n\
             \x20   if (atomic_exchange_explicit(&c->dropped, 1, memory_order_acq_rel) != 0) return;\n\
             \x20   slime_jni_cb_release(c);\n\
             }\n\n",
        );
    }
    let tmp_param = if needs_tmp { ", SlimeJniTmpList *tmp" } else { "" };
    let tmp_arg = if needs_tmp { ", tmp" } else { "" };
    let tmp_call = if needs_tmp { ", &_tmp" } else { "" };
    for cty in &composites {
        let name = jni_record_c_name(module, cty);
        let cls_sig = format!("{pkg_slash}/{jni_cls_name}${name}");
        match cty {
            AbiType::Callback { params, ret, .. } => {
                let mut c_args = vec!["void *raw".to_owned()];
                let mut j_args = Vec::new();
                let mut j_prep = Vec::new();
                let mut j_cleanup = Vec::new();
                let mut j_sig = String::from("(");
                for (i, p) in params.iter().enumerate() {
                    c_args.push(format!("{} arg{i}", jni_cb_c_type(p)));
                    j_sig.push_str(&jni_field_sig(module, &pkg_slash, &jni_cls_name, p));
                    match p {
                        AbiType::Bool => j_args.push(format!("(jboolean)(arg{i} ? JNI_TRUE : JNI_FALSE)")),
                        AbiType::Str => {
                            j_prep.push(format!("    jstring _jarg{i} = slime_jni_str_from_c(env, arg{i});\n"));
                            j_cleanup.push(format!("    if (_jarg{i}) (*env)->DeleteLocalRef(env, _jarg{i});\n"));
                            j_args.push(format!("_jarg{i}"));
                        }
                        AbiType::Handle(_) => j_args.push(format!("(jlong)arg{i}")),
                        _ => j_args.push(format!("({})arg{i}", jni_c_type(module, p))),
                    }
                }
                j_sig.push(')');
                if matches!(ret.as_ref(), AbiType::Void) {
                    j_sig.push('V');
                } else {
                    j_sig.push_str(&jni_field_sig(module, &pkg_slash, &jni_cls_name, ret));
                }
                let c_ret = if matches!(ret.as_ref(), AbiType::Void) { "void" } else { jni_cb_c_type(ret) };
                if param_composites.contains(&name) {
                    if matches!(ret.as_ref(), AbiType::Str) {
                        return Err(AbiError::InvalidSliceElement {
                            detail: format!("Kotlin/JNI callback `{name}` passed into native code cannot return borrowed Str without caller-owned buffer lifetime"),
                        });
                    }
                    let _ = writeln!(jni_c, "static {c_ret} slime_jni_cb_tramp_{name}({}) {{", c_args.join(", "));
                    let zero = if matches!(ret.as_ref(), AbiType::Void) { "" } else { " 0" };
                    jni_c.push_str("    SlimeJniCbCtx *c = (SlimeJniCbCtx *)raw;\n");
                    let _ = writeln!(jni_c, "    if (!slime_jni_cb_enter(c)) return{zero};");
                    let _ = writeln!(jni_c, "    if (!c->vm || !c->ref) {{ slime_jni_cb_release(c); return{zero}; }}");
                    jni_c.push_str("    JNIEnv *env = NULL;\n    int detached = 0;\n");
                    jni_c.push_str("    if ((*c->vm)->GetEnv(c->vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) {\n");
                    let _ = writeln!(jni_c, "        if ((*c->vm)->AttachCurrentThread(c->vm, (void **)&env, NULL) != JNI_OK) {{ slime_jni_cb_release(c); return{zero}; }}");
                    jni_c.push_str("        detached = 1;\n    }\n");
                    for s in &j_prep {
                        jni_c.push_str(s);
                    }
                    let call_args = if j_args.is_empty() { String::new() } else { format!(", {}", j_args.join(", ")) };
                    if matches!(ret.as_ref(), AbiType::Void) {
                        let _ = writeln!(jni_c, "    (*env)->CallVoidMethod(env, c->ref, c->mid{call_args});");
                        for s in &j_cleanup {
                            jni_c.push_str(s);
                        }
                        jni_c.push_str("    if (detached) (*c->vm)->DetachCurrentThread(c->vm);\n    slime_jni_cb_release(c);\n}\n\n");
                    } else {
                        let jm = match ret.as_ref() {
                            AbiType::Bool => "CallBooleanMethod",
                            AbiType::I8 | AbiType::U8 => "CallByteMethod",
                            AbiType::I16 | AbiType::U16 => "CallShortMethod",
                            AbiType::I32 | AbiType::U32 => "CallIntMethod",
                            AbiType::F32 => "CallFloatMethod",
                            AbiType::F64 => "CallDoubleMethod",
                            _ => "CallLongMethod",
                        };
                        let _ = writeln!(jni_c, "    {c_ret} res = ({c_ret})(*env)->{jm}(env, c->ref, c->mid{call_args});");
                        if matches!(ret.as_ref(), AbiType::Bool) {
                            jni_c.push_str("    res = res ? 1u : 0u;\n");
                        }
                        for s in &j_cleanup {
                            jni_c.push_str(s);
                        }
                        jni_c.push_str("    if ((*env)->ExceptionCheck(env)) res = 0;\n");
                        jni_c.push_str("    if (detached) (*c->vm)->DetachCurrentThread(c->vm);\n    slime_jni_cb_release(c);\n    return res;\n}\n\n");
                    }
                    let _ = writeln!(jni_c, "static int slime_jni_to_c_{name}(JNIEnv *env, jobject obj, {name} *out{tmp_param}) {{");
                    if needs_tmp {
                        jni_c.push_str("    (void)tmp;\n");
                    }
                    jni_c.push_str("    memset(out, 0, sizeof(*out));\n");
                    jni_c.push_str("    if (!obj) return 1;\n");
                    jni_c.push_str("    SlimeJniCbCtx *c = (SlimeJniCbCtx *)calloc(1u, sizeof(*c));\n");
                    jni_c.push_str("    if (!c) return 0;\n");
                    jni_c.push_str("    atomic_init(&c->dropped, 0);\n    atomic_init(&c->refs, 1);\n");
                    jni_c.push_str("    if ((*env)->GetJavaVM(env, &c->vm) != 0) { free(c); return 0; }\n");
                    jni_c.push_str("    jclass cls = (*env)->GetObjectClass(env, obj);\n");
                    jni_c.push_str("    if (!cls) { free(c); return 0; }\n");
                    let _ = writeln!(jni_c, "    c->mid = (*env)->GetMethodID(env, cls, \"invoke\", \"{j_sig}\");");
                    jni_c.push_str("    (*env)->DeleteLocalRef(env, cls);\n");
                    jni_c.push_str("    if (!c->mid) { free(c); return 0; }\n");
                    jni_c.push_str("    c->ref = (*env)->NewGlobalRef(env, obj);\n");
                    jni_c.push_str("    if (!c->ref) { free(c); return 0; }\n");
                    let _ = writeln!(jni_c, "    out->fn = slime_jni_cb_tramp_{name};\n    out->user_data = c;\n    out->drop_ctx = slime_jni_cb_drop;\n    return 1;\n}}\n\n");
                }
                if ret_composites.contains(&name) {
                    let nat_cls_sig = format!("{pkg_slash}/{jni_cls_name}$Native{name}");
                    let invoke_jname = format!("Java_{jni_pkg}_{jni_cls}_{}", jni_mangle_segment(&format!("invokeNative_{name}")));
                    let drop_jname = format!("Java_{jni_pkg}_{jni_cls}_{}", jni_mangle_segment(&format!("dropNative_{name}")));
                    let jret = jni_c_type(module, ret);
                    let zero = if matches!(ret.as_ref(), AbiType::Void) {
                        ""
                    } else if matches!(ret.as_ref(), AbiType::Str) {
                        " NULL"
                    } else {
                        " 0"
                    };
                    let nat_has_str_param = params.iter().any(|p| matches!(p, AbiType::Str));
                    let mut n_params = vec!["JNIEnv *env".to_owned(), "jclass cls".to_owned(), "jlong handle".to_owned()];
                    let mut n_args = vec!["c->cb.user_data".to_owned()];
                    let mut n_prep = Vec::new();
                    for (i, p) in params.iter().enumerate() {
                        n_params.push(format!("{} arg{i}", jni_c_type(module, p)));
                        match p {
                            AbiType::Bool => n_args.push(format!("(uint8_t)(arg{i} != JNI_FALSE ? 1u : 0u)")),
                            AbiType::Str => {
                                n_prep.push(format!(
                                    "    SlimeStr _sarg{i} = {{0}};\n    if (!slime_jni_str_to_c(env, arg{i}, &_sarg{i}, &_tmp)) {{ slime_jni_tmp_free(&_tmp); slime_jni_nat_release_{name}(c); return{zero}; }}\n"
                                ));
                                n_args.push(format!("_sarg{i}"));
                            }
                            AbiType::Handle(_) => n_args.push(format!("(uint64_t)arg{i}")),
                            _ => n_args.push(format!("({})arg{i}", c_scalar_cast(p))),
                        }
                    }
                    let _ = writeln!(
                        jni_c,
                        "typedef struct SlimeJniNatCb_{name} {{ {name} cb; _Atomic int dropped; _Atomic int refs; }} SlimeJniNatCb_{name};\n\
                         static void slime_jni_nat_release_{name}(SlimeJniNatCb_{name} *c) {{\n\
                         \x20   if (atomic_fetch_sub_explicit(&c->refs, 1, memory_order_acq_rel) != 1) return;\n\
                         \x20   if (c->cb.drop_ctx) c->cb.drop_ctx(c->cb.user_data);\n\
                         \x20   free(c);\n\
                         }}\n\
                         static void slime_jni_nat_drop_{name}(SlimeJniNatCb_{name} *c) {{\n\
                         \x20   if (!c) return;\n\
                         \x20   if (atomic_exchange_explicit(&c->dropped, 1, memory_order_acq_rel) != 0) return;\n\
                         \x20   slime_jni_nat_release_{name}(c);\n\
                         }}\n\
                         static jobject slime_jni_from_c_{name}(JNIEnv *env, {name} val) {{\n\
                         \x20   if (!val.fn) {{ if (val.drop_ctx) val.drop_ctx(val.user_data); return NULL; }}\n\
                         \x20   SlimeJniNatCb_{name} *c = (SlimeJniNatCb_{name} *)calloc(1u, sizeof(*c));\n\
                         \x20   if (!c) {{ if (val.drop_ctx) val.drop_ctx(val.user_data); slime_jni_throw_oom(env, \"out of memory allocating {name}\"); return NULL; }}\n\
                         \x20   c->cb = val; atomic_init(&c->dropped, 0); atomic_init(&c->refs, 1);\n\
                         \x20   jclass cls = (*env)->FindClass(env, \"{nat_cls_sig}\");\n\
                         \x20   if (!cls) {{ slime_jni_nat_drop_{name}(c); return NULL; }}\n\
                         \x20   jmethodID ctor = (*env)->GetMethodID(env, cls, \"<init>\", \"(J)V\");\n\
                         \x20   if (!ctor) {{ (*env)->DeleteLocalRef(env, cls); slime_jni_nat_drop_{name}(c); return NULL; }}\n\
                         \x20   jobject obj = (*env)->NewObject(env, cls, ctor, (jlong)(uintptr_t)c);\n\
                         \x20   (*env)->DeleteLocalRef(env, cls);\n\
                         \x20   if (!obj) {{ slime_jni_nat_drop_{name}(c); return NULL; }}\n\
                         \x20   return obj;\n\
                         }}\n\
                         JNIEXPORT {jret} JNICALL {invoke_jname}({}) {{\n\
                         \x20   (void)cls;\n\
                         \x20   SlimeJniNatCb_{name} *c = (SlimeJniNatCb_{name} *)(uintptr_t)handle;\n\
                         \x20   if (!c || !slime_jni_ref_enter(&c->dropped, &c->refs)) {{ slime_jni_throw_ise(env, \"{name} closed\"); return{zero}; }}",
                        n_params.join(", ")
                    );
                    if nat_has_str_param {
                        jni_c.push_str("    SlimeJniTmpList _tmp = {0};\n");
                    }
                    for s in &n_prep {
                        jni_c.push_str(s);
                    }
                    let free_tmp = if nat_has_str_param { "    slime_jni_tmp_free(&_tmp);\n" } else { "" };
                    if matches!(ret.as_ref(), AbiType::Void) {
                        let _ = writeln!(jni_c, "    c->cb.fn({});\n{free_tmp}    slime_jni_nat_release_{name}(c);\n}}", n_args.join(", "));
                    } else if matches!(ret.as_ref(), AbiType::Bool) {
                        let _ = writeln!(
                            jni_c,
                            "    jboolean _res = (jboolean)(c->cb.fn({}) ? JNI_TRUE : JNI_FALSE);\n{free_tmp}    slime_jni_nat_release_{name}(c);\n    return _res;\n}}",
                            n_args.join(", ")
                        );
                    } else if matches!(ret.as_ref(), AbiType::Str) {
                        let _ = writeln!(
                            jni_c,
                            "    jstring _res = slime_jni_str_from_c(env, c->cb.fn({}));\n{free_tmp}    slime_jni_nat_release_{name}(c);\n    return _res;\n}}",
                            n_args.join(", ")
                        );
                    } else {
                        let _ = writeln!(
                            jni_c,
                            "    {jret} _res = ({jret})c->cb.fn({});\n{free_tmp}    slime_jni_nat_release_{name}(c);\n    return _res;\n}}",
                            n_args.join(", ")
                        );
                    }
                    let _ = writeln!(
                        jni_c,
                        "JNIEXPORT void JNICALL {drop_jname}(JNIEnv *env, jclass cls, jlong handle) {{\n\
                         \x20   (void)env; (void)cls;\n\
                         \x20   slime_jni_nat_drop_{name}((SlimeJniNatCb_{name} *)(uintptr_t)handle);\n\
                         }}\n"
                    );
                }
                continue;
            }
            AbiType::AsyncCompletion { .. } => {
                if param_composites.contains(&name) {
                    let _ = writeln!(jni_c, "static void slime_jni_ac_tramp_{name}(void *raw, const SlimeAbiError *err, const uint8_t *result_ptr, size_t result_len) {{");
                    jni_c.push_str("    SlimeJniCbCtx *c = (SlimeJniCbCtx *)raw;\n");
                    jni_c.push_str("    if (!slime_jni_cb_enter(c)) return;\n");
                    jni_c.push_str("    if (!c->vm || !c->ref) { slime_jni_cb_release(c); return; }\n");
                    jni_c.push_str("    JNIEnv *env = NULL;\n    int detached = 0;\n");
                    jni_c.push_str("    if ((*c->vm)->GetEnv(c->vm, (void **)&env, JNI_VERSION_1_6) != JNI_OK) {\n");
                    jni_c.push_str("        if ((*c->vm)->AttachCurrentThread(c->vm, (void **)&env, NULL) != JNI_OK) { slime_jni_cb_release(c); return; }\n");
                    jni_c.push_str("        detached = 1;\n    }\n");
                    jni_c.push_str("    jint code = err ? (jint)err->code : 0;\n");
                    jni_c.push_str("    jstring msg = (err && err->message.ptr && err->message.len > 0u) ? slime_jni_utf8_from_bytes(env, (const uint8_t *)err->message.ptr, err->message.len) : NULL;\n");
                    jni_c.push_str("    jbyteArray arr = NULL;\n");
                    jni_c.push_str("    if (result_ptr && result_len > 0u && result_len <= (size_t)0x7fffffffu) {\n");
                    jni_c.push_str("        arr = (*env)->NewByteArray(env, (jsize)result_len);\n");
                    jni_c.push_str("        if (arr) (*env)->SetByteArrayRegion(env, arr, 0, (jsize)result_len, (const jbyte *)result_ptr);\n    }\n");
                    jni_c.push_str("    (*env)->CallVoidMethod(env, c->ref, c->mid, code, msg, arr);\n");
                    jni_c.push_str("    if (msg) (*env)->DeleteLocalRef(env, msg);\n");
                    jni_c.push_str("    if (arr) (*env)->DeleteLocalRef(env, arr);\n");
                    jni_c.push_str("    if (detached) (*c->vm)->DetachCurrentThread(c->vm);\n    slime_jni_cb_release(c);\n}\n\n");
                    let _ = writeln!(jni_c, "static int slime_jni_to_c_{name}(JNIEnv *env, jobject obj, {name} *out{tmp_param}) {{");
                    if needs_tmp {
                        jni_c.push_str("    (void)tmp;\n");
                    }
                    jni_c.push_str("    memset(out, 0, sizeof(*out));\n");
                    jni_c.push_str("    if (!obj) return 1;\n");
                    jni_c.push_str("    SlimeJniCbCtx *c = (SlimeJniCbCtx *)calloc(1u, sizeof(*c));\n");
                    jni_c.push_str("    if (!c) return 0;\n");
                    jni_c.push_str("    atomic_init(&c->dropped, 0);\n    atomic_init(&c->refs, 1);\n");
                    jni_c.push_str("    if ((*env)->GetJavaVM(env, &c->vm) != 0) { free(c); return 0; }\n");
                    jni_c.push_str("    jclass cls = (*env)->GetObjectClass(env, obj);\n");
                    jni_c.push_str("    if (!cls) { free(c); return 0; }\n");
                    jni_c.push_str("    c->mid = (*env)->GetMethodID(env, cls, \"onComplete\", \"(ILjava/lang/String;[B)V\");\n");
                    jni_c.push_str("    (*env)->DeleteLocalRef(env, cls);\n");
                    jni_c.push_str("    if (!c->mid) { free(c); return 0; }\n");
                    jni_c.push_str("    c->ref = (*env)->NewGlobalRef(env, obj);\n");
                    jni_c.push_str("    if (!c->ref) { free(c); return 0; }\n");
                    let _ = writeln!(jni_c, "    out->on_complete = slime_jni_ac_tramp_{name};\n    out->user_data = c;\n    out->drop_ctx = slime_jni_cb_drop;\n    return 1;\n}}\n\n");
                }
                if ret_composites.contains(&name) {
                    let nat_cls_sig = format!("{pkg_slash}/{jni_cls_name}$Native{name}");
                    let comp_jname = format!("Java_{jni_pkg}_{jni_cls}_{}", jni_mangle_segment(&format!("completeNative_{name}")));
                    let drop_jname = format!("Java_{jni_pkg}_{jni_cls}_{}", jni_mangle_segment(&format!("dropNative_{name}")));
                    let _ = writeln!(
                        jni_c,
                        "typedef struct SlimeJniNatCb_{name} {{ {name} cb; _Atomic int dropped; _Atomic int refs; }} SlimeJniNatCb_{name};\n\
                         static void slime_jni_nat_release_{name}(SlimeJniNatCb_{name} *c) {{\n\
                         \x20   if (atomic_fetch_sub_explicit(&c->refs, 1, memory_order_acq_rel) != 1) return;\n\
                         \x20   if (c->cb.drop_ctx) c->cb.drop_ctx(c->cb.user_data);\n\
                         \x20   free(c);\n\
                         }}\n\
                         static void slime_jni_nat_drop_{name}(SlimeJniNatCb_{name} *c) {{\n\
                         \x20   if (!c) return;\n\
                         \x20   if (atomic_exchange_explicit(&c->dropped, 1, memory_order_acq_rel) != 0) return;\n\
                         \x20   slime_jni_nat_release_{name}(c);\n\
                         }}\n\
                         static jobject slime_jni_from_c_{name}(JNIEnv *env, {name} val) {{\n\
                         \x20   if (!val.on_complete) {{ if (val.drop_ctx) val.drop_ctx(val.user_data); return NULL; }}\n\
                         \x20   SlimeJniNatCb_{name} *c = (SlimeJniNatCb_{name} *)calloc(1u, sizeof(*c));\n\
                         \x20   if (!c) {{ if (val.drop_ctx) val.drop_ctx(val.user_data); slime_jni_throw_oom(env, \"out of memory allocating {name}\"); return NULL; }}\n\
                         \x20   c->cb = val; atomic_init(&c->dropped, 0); atomic_init(&c->refs, 1);\n\
                         \x20   jclass cls = (*env)->FindClass(env, \"{nat_cls_sig}\");\n\
                         \x20   if (!cls) {{ slime_jni_nat_drop_{name}(c); return NULL; }}\n\
                         \x20   jmethodID ctor = (*env)->GetMethodID(env, cls, \"<init>\", \"(J)V\");\n\
                         \x20   if (!ctor) {{ (*env)->DeleteLocalRef(env, cls); slime_jni_nat_drop_{name}(c); return NULL; }}\n\
                         \x20   jobject obj = (*env)->NewObject(env, cls, ctor, (jlong)(uintptr_t)c);\n\
                         \x20   (*env)->DeleteLocalRef(env, cls);\n\
                         \x20   if (!obj) {{ slime_jni_nat_drop_{name}(c); return NULL; }}\n\
                         \x20   return obj;\n\
                         }}\n\
                         JNIEXPORT void JNICALL {comp_jname}(JNIEnv *env, jclass cls, jlong handle, jint errCode, jstring errMsg, jbyteArray resultBytes) {{\n\
                         \x20   (void)cls;\n\
                         \x20   SlimeJniNatCb_{name} *c = (SlimeJniNatCb_{name} *)(uintptr_t)handle;\n\
                         \x20   if (!c || !slime_jni_ref_enter(&c->dropped, &c->refs)) {{ slime_jni_throw_ise(env, \"{name} closed\"); return; }}\n\
                         \x20   jbyteArray _marr = errMsg ? slime_jni_utf8_bytes(env, errMsg) : NULL;\n\
                         \x20   if (errMsg && !_marr && (*env)->ExceptionCheck(env)) {{ slime_jni_nat_release_{name}(c); return; }}\n\
                         \x20   jsize _ml = _marr ? (*env)->GetArrayLength(env, _marr) : 0;\n\
                         \x20   jbyte *_mb = (_marr && _ml > 0) ? (*env)->GetByteArrayElements(env, _marr, NULL) : NULL;\n\
                         \x20   if (_marr && _ml > 0 && !_mb) {{ (*env)->DeleteLocalRef(env, _marr); slime_jni_nat_release_{name}(c); return; }}\n\
                         \x20   jsize _rl = resultBytes ? (*env)->GetArrayLength(env, resultBytes) : 0;\n\
                         \x20   jbyte *_rb = (resultBytes && _rl > 0) ? (*env)->GetByteArrayElements(env, resultBytes, NULL) : NULL;\n\
                         \x20   if (resultBytes && _rl > 0 && !_rb) {{\n\
                         \x20       if (_marr && _mb) (*env)->ReleaseByteArrayElements(env, _marr, _mb, JNI_ABORT);\n\
                         \x20       if (_marr) (*env)->DeleteLocalRef(env, _marr);\n\
                         \x20       slime_jni_nat_release_{name}(c); return;\n\
                         \x20   }}\n\
                         \x20   SlimeAbiError _err; memset(&_err, 0, sizeof(_err));\n\
                         \x20   const SlimeAbiError *_err_ptr = NULL;\n\
                         \x20   if (errCode != 0 || _mb) {{\n\
                         \x20       _err.code = (int32_t)errCode; _err.domain = errCode == 0 ? 0u : 2u;\n\
                         \x20       _err.message.ptr = _mb ? (const char *)_mb : NULL; _err.message.len = _mb ? (size_t)_ml : 0u;\n\
                         \x20       _err_ptr = &_err;\n\
                         \x20   }}\n\
                         \x20   c->cb.on_complete(c->cb.user_data, _err_ptr, _rb ? (const uint8_t *)_rb : NULL, _rb ? (size_t)_rl : 0u);\n\
                         \x20   if (resultBytes && _rb) (*env)->ReleaseByteArrayElements(env, resultBytes, _rb, JNI_ABORT);\n\
                         \x20   if (_marr && _mb) (*env)->ReleaseByteArrayElements(env, _marr, _mb, JNI_ABORT);\n\
                         \x20   if (_marr) (*env)->DeleteLocalRef(env, _marr);\n\
                         \x20   slime_jni_nat_release_{name}(c);\n\
                         }}\n\
                         JNIEXPORT void JNICALL {drop_jname}(JNIEnv *env, jclass cls, jlong handle) {{\n\
                         \x20   (void)env; (void)cls;\n\
                         \x20   slime_jni_nat_drop_{name}((SlimeJniNatCb_{name} *)(uintptr_t)handle);\n\
                         }}\n"
                    );
                }
                continue;
            }
            _ => {}
        }
        let mut fields: Vec<(String, String, AbiType, Option<i32>)> = Vec::new(); // (jfield, c_target, ty, tag_guard)
        match cty {
            AbiType::Struct(id) => {
                for f in &module.structs[id.0].fields {
                    fields.push((f.name.clone(), f.name.clone(), f.ty.clone(), None));
                }
            }
            AbiType::Tuple(elems) => {
                for (i, e) in elems.iter().enumerate() {
                    fields.push((format!("f{i}"), format!("_{i}"), e.clone(), None));
                }
            }
            AbiType::Option(inner) => {
                fields.push(("isSome".to_owned(), "is_some".to_owned(), AbiType::Bool, None));
                fields.push(("value".to_owned(), "value".to_owned(), inner.as_ref().clone(), Some(1)));
            }
            AbiType::Result { ok, err } => {
                fields.push(("isOk".to_owned(), "is_ok".to_owned(), AbiType::Bool, None));
                if !matches!(ok.as_ref(), AbiType::Void) {
                    fields.push(("ok".to_owned(), "payload.ok".to_owned(), ok.as_ref().clone(), Some(1)));
                }
                if !matches!(err.as_ref(), AbiType::Void) {
                    fields.push(("err".to_owned(), "payload.err".to_owned(), err.as_ref().clone(), Some(0)));
                }
            }
            AbiType::Enum(id) => {
                fields.push(("tag".to_owned(), "tag".to_owned(), AbiType::I32, None));
                for v in &module.enums[id.0].variants {
                    if let Some(p) = &v.payload {
                        fields.push((v.name.clone(), format!("payload.{}", v.name), p.clone(), Some(v.tag)));
                    }
                }
            }
            _ => {}
        }
        if param_composites.contains(&name) {
            let _ = writeln!(jni_c, "static int slime_jni_to_c_{name}(JNIEnv *env, jobject obj, {name} *out{tmp_param}) {{");
            if needs_tmp {
                jni_c.push_str("    (void)tmp;\n");
            }
            jni_c.push_str("    memset(out, 0, sizeof(*out));\n");
            let _ = writeln!(jni_c, "    if (!obj) {{ slime_jni_throw_iae(env, \"null {name}\"); return 0; }}");
            jni_c.push_str("    jclass cls = (*env)->GetObjectClass(env, obj);\n");
            jni_c.push_str("    if (!cls) return 0;\n");
            let in_struct = matches!(cty, AbiType::Struct(_));
            for (jf, cf, fty, guard) in &fields {
                let fsig = jni_field_sig(module, &pkg_slash, &jni_cls_name, fty);
                if let Some(t) = guard {
                    let disc = match cty {
                        AbiType::Option(_) => "out->is_some",
                        AbiType::Result { .. } => "out->is_ok",
                        _ => "out->tag",
                    };
                    let _ = writeln!(jni_c, "    if ({disc} == {t}) {{");
                } else {
                    jni_c.push_str("    {\n");
                }
                let _ = writeln!(jni_c, "        jfieldID fid = (*env)->GetFieldID(env, cls, \"{jf}\", \"{fsig}\");");
                jni_c.push_str("        if (!fid) { (*env)->DeleteLocalRef(env, cls); return 0; }\n");
                emit_jni_field_to_c(
                    module,
                    &mut jni_c,
                    fty,
                    &format!("out->{cf}"),
                    in_struct,
                    tmp_arg,
                    "        ",
                    "(*env)->DeleteLocalRef(env, cls); return 0;",
                );
                jni_c.push_str("    }\n");
            }
            if let AbiType::Enum(id) = cty {
                let conds: Vec<String> = module.enums[id.0].variants.iter().map(|v| format!("out->tag != {}", v.tag)).collect();
                if !conds.is_empty() {
                    let _ = writeln!(jni_c, "    if ({}) {{ (*env)->DeleteLocalRef(env, cls); slime_jni_throw_iae(env, \"invalid enum tag\"); return 0; }}", conds.join(" && "));
                }
            }
            jni_c.push_str("    (*env)->DeleteLocalRef(env, cls);\n    return 1;\n}\n\n");
        }
        if ret_composites.contains(&name) {
            let _ = writeln!(jni_c, "static jobject slime_jni_from_c_{name}(JNIEnv *env, {name} val) {{");
            let _ = writeln!(jni_c, "    jclass cls = (*env)->FindClass(env, \"{cls_sig}\");");
            jni_c.push_str("    if (!cls) return NULL;\n");
            jni_c.push_str("    jmethodID ctor = (*env)->GetMethodID(env, cls, \"<init>\", \"()V\");\n");
            jni_c.push_str("    if (!ctor) { (*env)->DeleteLocalRef(env, cls); return NULL; }\n");
            jni_c.push_str("    jobject obj = (*env)->NewObject(env, cls, ctor);\n");
            jni_c.push_str("    if (!obj) { (*env)->DeleteLocalRef(env, cls); return NULL; }\n");
            let in_struct = matches!(cty, AbiType::Struct(_));
            for (jf, cf, fty, guard) in &fields {
                let fsig = jni_field_sig(module, &pkg_slash, &jni_cls_name, fty);
                if let Some(t) = guard {
                    let disc = match cty {
                        AbiType::Option(_) => "val.is_some",
                        AbiType::Result { .. } => "val.is_ok",
                        _ => "val.tag",
                    };
                    let _ = writeln!(jni_c, "    if ({disc} == {t}) {{");
                } else {
                    jni_c.push_str("    {\n");
                }
                let _ = writeln!(jni_c, "        jfieldID fid = (*env)->GetFieldID(env, cls, \"{jf}\", \"{fsig}\");");
                jni_c.push_str("        if (!fid) { (*env)->DeleteLocalRef(env, obj); (*env)->DeleteLocalRef(env, cls); return NULL; }\n");
                emit_jni_field_from_c(
                    module,
                    &pkg_slash,
                    &jni_cls_name,
                    &mut jni_c,
                    fty,
                    &format!("val.{cf}"),
                    in_struct,
                    "        ",
                    "(*env)->DeleteLocalRef(env, obj); (*env)->DeleteLocalRef(env, cls); return NULL;",
                );
                jni_c.push_str("    }\n");
            }
            jni_c.push_str("    (*env)->DeleteLocalRef(env, cls);\n    return obj;\n}\n\n");
        }
    }

    for f in &module.functions {
        let jname = format!("Java_{jni_pkg}_{jni_cls}_{}", jni_mangle_segment(&f.name));
        let mut c_params = vec!["JNIEnv *env".to_owned(), "jclass cls".to_owned()];
        for p in &f.params {
            c_params.push(format!("{} {}", jni_c_type(module, &p.ty), p.name));
        }
        let jret = jni_c_type(module, &f.ret);
        let default_ret = if matches!(f.ret, AbiType::Void) {
            ""
        } else if jni_is_composite(module, &f.ret) {
            " NULL"
        } else {
            " 0"
        };
        let _ = writeln!(jni_c, "JNIEXPORT {jret} JNICALL {jname}({}) {{", c_params.join(", "));
        jni_c.push_str("    (void)env; (void)cls;\n");
        if needs_tmp {
            jni_c.push_str("    SlimeJniTmpList _tmp = { NULL, 0u, 0u };\n");
        }
        let mut call_args = Vec::new();
        let mut str_cleanups = Vec::new();
        for p in &f.params {
            match &p.ty {
                AbiType::Slice { elem, mutable } => {
                    let sname = format!("Slime{}", module.mangle_type_name(&p.ty));
                    let esz = elem_size_hint(elem);
                    let _ = writeln!(jni_c, "    void *_ptr_{} = NULL;", p.name);
                    let _ = writeln!(jni_c, "    size_t _len_{} = 0u;", p.name);
                    let _ = writeln!(jni_c, "    if (!slime_jni_slice_to_c(env, {}, {esz}u, &_ptr_{}, &_len_{})) {{", p.name, p.name, p.name);
                    for name in &str_cleanups {
                        let _ = writeln!(jni_c, "        if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                        let _ = writeln!(jni_c, "        if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                    }
                    if needs_tmp {
                        jni_c.push_str("        slime_jni_tmp_free(&_tmp);\n");
                    }
                    let _ = writeln!(jni_c, "        return{default_ret};");
                    jni_c.push_str("    }\n");
                    let cast = if *mutable { "" } else { "const " };
                    let _ = writeln!(jni_c, "    {sname} _slice_{} = {{ ({cast}{} *)_ptr_{}, _len_{} }};", p.name, c_elem_hint(elem), p.name, p.name);
                    call_args.push(format!("_slice_{}", p.name));
                }
                t if jni_is_composite(module, t) => {
                    let sname = jni_record_c_name(module, t);
                    let _ = writeln!(jni_c, "    {sname} _st_{};", p.name);
                    let _ = writeln!(jni_c, "    if (!slime_jni_to_c_{sname}(env, {}, &_st_{}{tmp_call})) {{", p.name, p.name);
                    for name in &str_cleanups {
                        let _ = writeln!(jni_c, "        if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                        let _ = writeln!(jni_c, "        if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                    }
                    if needs_tmp {
                        jni_c.push_str("        slime_jni_tmp_free(&_tmp);\n");
                    }
                    let _ = writeln!(jni_c, "        return{default_ret};");
                    jni_c.push_str("    }\n");
                    call_args.push(format!("_st_{}", p.name));
                }
                AbiType::Str => {
                    let _ = writeln!(jni_c, "    jbyteArray _sarr_{} = slime_jni_utf8_bytes(env, {name});", p.name, name = p.name);
                    let _ = writeln!(jni_c, "    if (!_sarr_{} && (*env)->ExceptionCheck(env)) {{", p.name);
                    for name in &str_cleanups {
                        let _ = writeln!(jni_c, "        if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                        let _ = writeln!(jni_c, "        if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                    }
                    if needs_tmp {
                        jni_c.push_str("        slime_jni_tmp_free(&_tmp);\n");
                    }
                    let _ = writeln!(jni_c, "        return{default_ret};");
                    jni_c.push_str("    }\n");
                    let _ = writeln!(jni_c, "    jsize _sl_{} = _sarr_{} ? (*env)->GetArrayLength(env, _sarr_{}) : 0;", p.name, p.name, p.name);
                    let _ = writeln!(jni_c, "    jbyte *_s_{} = _sarr_{} ? (*env)->GetByteArrayElements(env, _sarr_{}, NULL) : NULL;", p.name, p.name, p.name);
                    let _ = writeln!(jni_c, "    if (_sarr_{} && !_s_{} && _sl_{} > 0) {{", p.name, p.name, p.name);
                    let _ = writeln!(jni_c, "        (*env)->DeleteLocalRef(env, _sarr_{});", p.name);
                    for name in &str_cleanups {
                        let _ = writeln!(jni_c, "        if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                        let _ = writeln!(jni_c, "        if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                    }
                    if needs_tmp {
                        jni_c.push_str("        slime_jni_tmp_free(&_tmp);\n");
                    }
                    let _ = writeln!(jni_c, "        return{default_ret};");
                    jni_c.push_str("    }\n");
                    let _ = writeln!(jni_c, "    size_t _slen_{} = _s_{} ? (size_t)_sl_{} : 0u;", p.name, p.name, p.name);
                    call_args.push(format!("(SlimeStr){{ (const char *)_s_{}, _slen_{} }}", p.name, p.name));
                    str_cleanups.push(p.name.clone());
                }
                AbiType::Handle(hid) => call_args.push(format!("({}){{ (uint32_t){} }}", module.handles[hid.0].name, p.name)),
                _ => call_args.push(p.name.clone()),
            }
        }
        let call = format!("{}({})", f.export_symbol, call_args.join(", "));
        match &f.ret {
            AbiType::Void => {
                let _ = writeln!(jni_c, "    {call};");
                for name in &str_cleanups {
                    let _ = writeln!(jni_c, "    if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                    let _ = writeln!(jni_c, "    if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                }
                if needs_tmp {
                    jni_c.push_str("    slime_jni_tmp_free(&_tmp);\n");
                }
            }
            t if jni_is_composite(module, t) => {
                let sname = jni_record_c_name(module, t);
                let _ = writeln!(jni_c, "    {sname} _ret_c = {call};");
                for name in &str_cleanups {
                    let _ = writeln!(jni_c, "    if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                    let _ = writeln!(jni_c, "    if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                }
                let _ = writeln!(jni_c, "    jobject _ret_obj = slime_jni_from_c_{sname}(env, _ret_c);");
                if needs_tmp {
                    jni_c.push_str("    slime_jni_tmp_free(&_tmp);\n");
                }
                jni_c.push_str("    return _ret_obj;\n");
            }
            AbiType::Handle(_) => {
                let _ = writeln!(jni_c, "    {jret} _ret = ({jret})(uint64_t)({call}).id;");
                for name in &str_cleanups {
                    let _ = writeln!(jni_c, "    if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                    let _ = writeln!(jni_c, "    if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                }
                if needs_tmp {
                    jni_c.push_str("    slime_jni_tmp_free(&_tmp);\n");
                }
                jni_c.push_str("    return _ret;\n");
            }
            _ => {
                let _ = writeln!(jni_c, "    {jret} _ret = ({jret})({call});");
                for name in &str_cleanups {
                    let _ = writeln!(jni_c, "    if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                    let _ = writeln!(jni_c, "    if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                }
                if needs_tmp {
                    jni_c.push_str("    slime_jni_tmp_free(&_tmp);\n");
                }
                jni_c.push_str("    return _ret;\n");
            }
        }
        jni_c.push_str("}\n\n");
    }

    Ok(KotlinPackageFiles {
        build_gradle_kts,
        kotlin_src: kt,
        java_jni_src: java,
        jni_c_src: jni_c,
    })
}

fn kt_type(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "Unit".to_owned(),
        AbiType::Bool => "Boolean".to_owned(),
        AbiType::I8 | AbiType::U8 => "Byte".to_owned(),
        AbiType::I16 | AbiType::U16 => "Short".to_owned(),
        AbiType::I32 | AbiType::U32 => "Int".to_owned(),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "Int".to_owned(),
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "Long".to_owned(),
        AbiType::F32 => "Float".to_owned(),
        AbiType::F64 => "Double".to_owned(),
        AbiType::Str => "String".to_owned(),
        AbiType::Slice { .. } => "ByteBuffer".to_owned(),
        AbiType::Array(elem, _) => match elem.as_ref() {
            AbiType::Bool => "BooleanArray".to_owned(),
            AbiType::I8 | AbiType::U8 => "ByteArray".to_owned(),
            AbiType::I16 | AbiType::U16 => "ShortArray".to_owned(),
            AbiType::I32 | AbiType::U32 => "IntArray".to_owned(),
            AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "IntArray".to_owned(),
            AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "LongArray".to_owned(),
            AbiType::F32 => "FloatArray".to_owned(),
            AbiType::F64 => "DoubleArray".to_owned(),
            _ => format!("Array<{}>", kt_type(module, elem)),
        },
        t if jni_is_composite(module, t) => jni_record_c_name(module, t),
        _ => "Long".to_owned(),
    }
}

fn java_type(module: &ExportModule, ty: &AbiType) -> String {
    match ty {
        AbiType::Void => "void".to_owned(),
        AbiType::Bool => "boolean".to_owned(),
        AbiType::I8 | AbiType::U8 => "byte".to_owned(),
        AbiType::I16 | AbiType::U16 => "short".to_owned(),
        AbiType::I32 | AbiType::U32 => "int".to_owned(),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "int".to_owned(),
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "long".to_owned(),
        AbiType::F32 => "float".to_owned(),
        AbiType::F64 => "double".to_owned(),
        AbiType::Str => "String".to_owned(),
        AbiType::Slice { .. } => "ByteBuffer".to_owned(),
        AbiType::Array(elem, _) => format!("{}[]", java_type(module, elem)),
        t if jni_is_composite(module, t) => jni_record_c_name(module, t),
        _ => "long".to_owned(),
    }
}

fn jni_c_type(module: &ExportModule, ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Void => "void",
        AbiType::Bool => "jboolean",
        AbiType::I8 | AbiType::U8 => "jbyte",
        AbiType::I16 | AbiType::U16 => "jshort",
        AbiType::I32 | AbiType::U32 => "jint",
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "jint",
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "jlong",
        AbiType::F32 => "jfloat",
        AbiType::F64 => "jdouble",
        AbiType::Str => "jstring",
        AbiType::Slice { .. } | AbiType::Struct(_) | AbiType::Enum(_) | AbiType::Tuple(_)
        | AbiType::Option(_) | AbiType::Result { .. } | AbiType::Callback { .. }
        | AbiType::AsyncCompletion { .. } => "jobject",
        _ => "jlong",
    }
}

fn jni_field_sig(module: &ExportModule, pkg_slash: &str, jni_cls_name: &str, ty: &AbiType) -> String {
    match ty {
        AbiType::Bool => "Z".to_owned(),
        AbiType::I8 | AbiType::U8 => "B".to_owned(),
        AbiType::I16 | AbiType::U16 => "S".to_owned(),
        AbiType::I32 | AbiType::U32 => "I".to_owned(),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => "I".to_owned(),
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "J".to_owned(),
        AbiType::F32 => "F".to_owned(),
        AbiType::F64 => "D".to_owned(),
        AbiType::Str => "Ljava/lang/String;".to_owned(),
        AbiType::Slice { .. } => "Ljava/nio/ByteBuffer;".to_owned(),
        AbiType::Array(elem, _) => format!("[{}", jni_field_sig(module, pkg_slash, jni_cls_name, elem)),
        t if jni_is_composite(module, t) => format!("L{pkg_slash}/{jni_cls_name}${};", jni_record_c_name(module, t)),
        _ => "J".to_owned(),
    }
}

fn jni_type_contains(module: &ExportModule, ty: &AbiType, pred: &impl Fn(&AbiType) -> bool) -> bool {
    if pred(ty) {
        return true;
    }
    match ty {
        AbiType::Struct(id) => module.structs[id.0].fields.iter().any(|f| jni_type_contains(module, &f.ty, pred)),
        AbiType::Enum(id) => module.enums[id.0]
            .variants
            .iter()
            .filter_map(|v| v.payload.as_ref())
            .any(|p| jni_type_contains(module, p, pred)),
        AbiType::Tuple(elems) => elems.iter().any(|e| jni_type_contains(module, e, pred)),
        AbiType::Option(inner) | AbiType::Array(inner, _) => jni_type_contains(module, inner, pred),
        AbiType::Result { ok, err } => jni_type_contains(module, ok, pred) || jni_type_contains(module, err, pred),
        _ => false,
    }
}

fn jni_prim_array_info(module: &ExportModule, ty: &AbiType) -> Option<(&'static str, &'static str, &'static str, &'static str)> {
    match ty {
        AbiType::Bool => Some(("jbooleanArray", "jboolean", "Boolean", "Boolean")),
        AbiType::I8 | AbiType::U8 => Some(("jbyteArray", "jbyte", "Byte", "Byte")),
        AbiType::I16 | AbiType::U16 => Some(("jshortArray", "jshort", "Short", "Short")),
        AbiType::I32 | AbiType::U32 => Some(("jintArray", "jint", "Int", "Int")),
        AbiType::Enum(id) if module.enums[id.0].is_unit_only() => Some(("jintArray", "jint", "Int", "Int")),
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => Some(("jlongArray", "jlong", "Long", "Long")),
        AbiType::F32 => Some(("jfloatArray", "jfloat", "Float", "Float")),
        AbiType::F64 => Some(("jdoubleArray", "jdouble", "Double", "Double")),
        _ => None,
    }
}

fn jni_class_internal_name(module: &ExportModule, pkg_slash: &str, jni_cls_name: &str, ty: &AbiType) -> String {
    match ty {
        AbiType::Str => "java/lang/String".to_owned(),
        AbiType::Slice { .. } => "java/nio/ByteBuffer".to_owned(),
        AbiType::Array(elem, _) => format!("[{}", jni_field_sig(module, pkg_slash, jni_cls_name, elem)),
        t if jni_is_composite(module, t) => format!("{pkg_slash}/{jni_cls_name}${}", jni_record_c_name(module, t)),
        _ => "java/lang/Object".to_owned(),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_jni_value_to_c(
    module: &ExportModule,
    out: &mut String,
    ty: &AbiType,
    jexpr: &str,
    cdst: &str,
    in_struct: bool,
    tmp_arg: &str,
    ind: &str,
    on_err: &str,
) {
    match ty {
        AbiType::Str => {
            let _ = writeln!(out, "{ind}if (!slime_jni_str_to_c(env, (jstring){jexpr}, &{cdst}{tmp_arg})) {{ {on_err} }}");
        }
        AbiType::Handle(_) => {
            let _ = writeln!(out, "{ind}{cdst}.id = (uint32_t)(jlong){jexpr};");
        }
        AbiType::Slice { elem, mutable } => {
            let esz = elem_size_hint(elem);
            let cast = if *mutable { "" } else { "const " };
            let ct = c_elem_hint(elem);
            let _ = writeln!(out, "{ind}{{ void *_sp = NULL; size_t _sl = 0u; if (!slime_jni_slice_to_c(env, {jexpr}, {esz}u, &_sp, &_sl)) {{ {on_err} }} {cdst}.ptr = ({cast}{ct} *)_sp; {cdst}.len = _sl; }}");
        }
        AbiType::Array(elem, len) => {
            let base = if in_struct { cdst.to_owned() } else { format!("{cdst}.data") };
            emit_jni_array_to_c(module, out, elem, *len, jexpr, &base, in_struct, tmp_arg, ind, on_err);
        }
        t if jni_is_composite(module, t) => {
            let sub = jni_record_c_name(module, t);
            let _ = writeln!(out, "{ind}if (!slime_jni_to_c_{sub}(env, {jexpr}, &{cdst}{tmp_arg})) {{ {on_err} }}");
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_jni_array_to_c(
    module: &ExportModule,
    out: &mut String,
    elem: &AbiType,
    len: usize,
    jarr: &str,
    cbase: &str,
    in_struct: bool,
    tmp_arg: &str,
    ind: &str,
    on_err: &str,
) {
    let _ = writeln!(out, "{ind}if (!{jarr} || (*env)->GetArrayLength(env, (jarray){jarr}) != (jsize){len}u) {{ slime_jni_throw_iae(env, \"array length mismatch (expected {len})\"); {on_err} }}");
    if len == 0 {
        return;
    }
    if let Some((jarr_ty, je_ty, reg, _)) = jni_prim_array_info(module, elem) {
        let c_ty = c_scalar_cast(elem);
        let _ = writeln!(out, "{ind}{{ if ((size_t){len}u > SIZE_MAX / sizeof({je_ty})) {{ slime_jni_throw_iae(env, \"array byte length overflow\"); {on_err} }}");
        let _ = writeln!(out, "{ind}  {je_ty} *_abuf = ({je_ty} *)malloc((size_t){len}u * sizeof({je_ty}));");
        let _ = writeln!(out, "{ind}  if (!_abuf) {{ {on_err} }}");
        let _ = writeln!(out, "{ind}  (*env)->Get{reg}ArrayRegion(env, ({jarr_ty}){jarr}, 0, (jsize){len}u, _abuf);");
        let _ = writeln!(out, "{ind}  if ((*env)->ExceptionCheck(env)) {{ free(_abuf); {on_err} }}");
        let _ = writeln!(out, "{ind}  for (size_t _ai = 0u; _ai < (size_t){len}u; _ai++) {{");
        match elem {
            AbiType::Bool => {
                let _ = writeln!(out, "{ind}    {cbase}[_ai] = (uint8_t)(_abuf[_ai] != JNI_FALSE ? 1u : 0u);");
            }
            AbiType::Handle(_) => {
                let _ = writeln!(out, "{ind}    {cbase}[_ai].id = (uint32_t)_abuf[_ai];");
            }
            _ => {
                let _ = writeln!(out, "{ind}    {cbase}[_ai] = ({c_ty})_abuf[_ai];");
            }
        }
        let _ = writeln!(out, "{ind}  }} free(_abuf); }}");
        return;
    }
    let idx = format!("_ai{}", ind.len());
    let je = format!("_ae{}", ind.len());
    let inner_err = format!("(*env)->DeleteLocalRef(env, {je}); {on_err}");
    let _ = writeln!(out, "{ind}for (jsize {idx} = 0; {idx} < (jsize){len}u; {idx}++) {{");
    let _ = writeln!(out, "{ind}    jobject {je} = (*env)->GetObjectArrayElement(env, (jobjectArray){jarr}, {idx});");
    let _ = writeln!(out, "{ind}    if ((*env)->ExceptionCheck(env)) {{ {on_err} }}");
    let sub_ind = format!("{ind}    ");
    emit_jni_value_to_c(
        module,
        out,
        elem,
        &je,
        &format!("{cbase}[{idx}]"),
        in_struct,
        tmp_arg,
        &sub_ind,
        &inner_err,
    );
    let _ = writeln!(out, "{ind}    if ({je}) (*env)->DeleteLocalRef(env, {je});");
    let _ = writeln!(out, "{ind}}}");
}

#[allow(clippy::too_many_arguments)]
fn emit_jni_field_to_c(
    module: &ExportModule,
    out: &mut String,
    fty: &AbiType,
    cdst: &str,
    in_struct: bool,
    tmp_arg: &str,
    ind: &str,
    on_err: &str,
) {
    match fty {
        AbiType::Bool => {
            let _ = writeln!(out, "{ind}{cdst} = (uint8_t)((*env)->GetBooleanField(env, obj, fid) != JNI_FALSE ? 1u : 0u);");
        }
        AbiType::Handle(_) => {
            let _ = writeln!(out, "{ind}{cdst}.id = (uint32_t)(*env)->GetLongField(env, obj, fid);");
        }
        AbiType::Str | AbiType::Slice { .. } | AbiType::Array(_, _) => {
            let _ = writeln!(out, "{ind}jobject sub = (*env)->GetObjectField(env, obj, fid);");
            let sub_err = format!("if (sub) (*env)->DeleteLocalRef(env, sub); {on_err}");
            emit_jni_value_to_c(module, out, fty, "sub", cdst, in_struct, tmp_arg, ind, &sub_err);
            let _ = writeln!(out, "{ind}if (sub) (*env)->DeleteLocalRef(env, sub);");
        }
        t if jni_is_composite(module, t) => {
            let sub_name = jni_record_c_name(module, t);
            let _ = writeln!(out, "{ind}jobject sub = (*env)->GetObjectField(env, obj, fid);");
            let _ = writeln!(out, "{ind}int ok = slime_jni_to_c_{sub_name}(env, sub, &{cdst}{tmp_arg});");
            let _ = writeln!(out, "{ind}if (sub) (*env)->DeleteLocalRef(env, sub);");
            let _ = writeln!(out, "{ind}if (!ok) {{ {on_err} }}");
        }
        _ => {
            let getter = jni_field_getter(fty);
            let c_ty = c_scalar_cast(fty);
            let _ = writeln!(out, "{ind}{cdst} = ({c_ty})(*env)->{getter}(env, obj, fid);");
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_jni_value_from_c(
    module: &ExportModule,
    pkg_slash: &str,
    jni_cls_name: &str,
    out: &mut String,
    ty: &AbiType,
    csrc: &str,
    in_struct: bool,
    jvar: &str,
    ind: &str,
    on_err: &str,
) {
    match ty {
        AbiType::Str => {
            let _ = writeln!(out, "{ind}jobject {jvar} = (jobject)slime_jni_str_from_c(env, {csrc});");
            let _ = writeln!(out, "{ind}if (!{jvar}) {{ {on_err} }}");
        }
        AbiType::Slice { elem, .. } => {
            let esz = elem_size_hint(elem);
            let _ = writeln!(out, "{ind}jobject {jvar} = slime_jni_slice_from_c(env, {csrc}.ptr, {csrc}.len, {esz}u);");
            let _ = writeln!(out, "{ind}if ((*env)->ExceptionCheck(env)) {{ {on_err} }}");
        }
        AbiType::Array(elem, len) => {
            let base = if in_struct { csrc.to_owned() } else { format!("{csrc}.data") };
            emit_jni_array_from_c(module, pkg_slash, jni_cls_name, out, elem, *len, &base, in_struct, jvar, ind, on_err);
        }
        t if jni_is_composite(module, t) => {
            let sub = jni_record_c_name(module, t);
            let _ = writeln!(out, "{ind}jobject {jvar} = slime_jni_from_c_{sub}(env, {csrc});");
            if matches!(t, AbiType::Callback { .. } | AbiType::AsyncCompletion { .. }) {
                let _ = writeln!(out, "{ind}if (!{jvar} && (*env)->ExceptionCheck(env)) {{ {on_err} }}");
            } else {
                let _ = writeln!(out, "{ind}if (!{jvar}) {{ {on_err} }}");
            }
        }
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_jni_array_from_c(
    module: &ExportModule,
    pkg_slash: &str,
    jni_cls_name: &str,
    out: &mut String,
    elem: &AbiType,
    len: usize,
    cbase: &str,
    in_struct: bool,
    jvar: &str,
    ind: &str,
    on_err: &str,
) {
    if let Some((jarr_ty, je_ty, reg, new_suf)) = jni_prim_array_info(module, elem) {
        let _ = writeln!(out, "{ind}{jarr_ty} {jvar} = (*env)->New{new_suf}Array(env, (jsize){len}u);");
        let _ = writeln!(out, "{ind}if (!{jvar}) {{ {on_err} }}");
        if len > 0 {
            let _ = writeln!(out, "{ind}{{ if ((size_t){len}u > SIZE_MAX / sizeof({je_ty})) {{ (*env)->DeleteLocalRef(env, {jvar}); slime_jni_throw_iae(env, \"array byte length overflow\"); {on_err} }}");
            let _ = writeln!(out, "{ind}  {je_ty} *_abuf = ({je_ty} *)malloc((size_t){len}u * sizeof({je_ty}));");
            let _ = writeln!(out, "{ind}  if (!_abuf) {{ (*env)->DeleteLocalRef(env, {jvar}); {on_err} }}");
            let _ = writeln!(out, "{ind}  for (size_t _ai = 0u; _ai < (size_t){len}u; _ai++) {{");
            match elem {
                AbiType::Bool => {
                    let _ = writeln!(out, "{ind}    _abuf[_ai] = (jboolean)({cbase}[_ai] ? JNI_TRUE : JNI_FALSE);");
                }
                AbiType::Handle(_) => {
                    let _ = writeln!(out, "{ind}    _abuf[_ai] = (jlong)(uint64_t){cbase}[_ai].id;");
                }
                _ => {
                    let _ = writeln!(out, "{ind}    _abuf[_ai] = ({je_ty}){cbase}[_ai];");
                }
            }
            let _ = writeln!(out, "{ind}  }} (*env)->Set{reg}ArrayRegion(env, {jvar}, 0, (jsize){len}u, _abuf); free(_abuf);");
            let _ = writeln!(out, "{ind}  if ((*env)->ExceptionCheck(env)) {{ (*env)->DeleteLocalRef(env, {jvar}); {on_err} }} }}");
        }
        return;
    }
    let ecls = jni_class_internal_name(module, pkg_slash, jni_cls_name, elem);
    let cls_v = format!("_acls{}", ind.len());
    let _ = writeln!(out, "{ind}jclass {cls_v} = (*env)->FindClass(env, \"{ecls}\");");
    let _ = writeln!(out, "{ind}if (!{cls_v}) {{ {on_err} }}");
    let _ = writeln!(out, "{ind}jobjectArray {jvar} = (*env)->NewObjectArray(env, (jsize){len}u, {cls_v}, NULL);");
    let _ = writeln!(out, "{ind}(*env)->DeleteLocalRef(env, {cls_v});");
    let _ = writeln!(out, "{ind}if (!{jvar}) {{ {on_err} }}");
    if len > 0 {
        let idx = format!("_ai{}", ind.len());
        let ev = format!("_ae{}", ind.len());
        let inner_err = format!("(*env)->DeleteLocalRef(env, {jvar}); {on_err}");
        let sub_ind = format!("{ind}    ");
        let _ = writeln!(out, "{ind}for (jsize {idx} = 0; {idx} < (jsize){len}u; {idx}++) {{");
        emit_jni_value_from_c(
            module,
            pkg_slash,
            jni_cls_name,
            out,
            elem,
            &format!("{cbase}[{idx}]"),
            in_struct,
            &ev,
            &sub_ind,
            &inner_err,
        );
        let _ = writeln!(out, "{ind}    (*env)->SetObjectArrayElement(env, {jvar}, {idx}, {ev});");
        let _ = writeln!(out, "{ind}    if ({ev}) (*env)->DeleteLocalRef(env, {ev});");
        let _ = writeln!(out, "{ind}}}");
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_jni_field_from_c(
    module: &ExportModule,
    pkg_slash: &str,
    jni_cls_name: &str,
    out: &mut String,
    fty: &AbiType,
    csrc: &str,
    in_struct: bool,
    ind: &str,
    on_err: &str,
) {
    match fty {
        AbiType::Bool => {
            let _ = writeln!(out, "{ind}(*env)->SetBooleanField(env, obj, fid, (jboolean)({csrc} ? JNI_TRUE : JNI_FALSE));");
        }
        AbiType::Handle(_) => {
            let _ = writeln!(out, "{ind}(*env)->SetLongField(env, obj, fid, (jlong)(uint64_t){csrc}.id);");
        }
        AbiType::Str | AbiType::Slice { .. } | AbiType::Array(_, _) => {
            emit_jni_value_from_c(module, pkg_slash, jni_cls_name, out, fty, csrc, in_struct, "sub", ind, on_err);
            let _ = writeln!(out, "{ind}(*env)->SetObjectField(env, obj, fid, (jobject)sub);");
            let _ = writeln!(out, "{ind}if (sub) (*env)->DeleteLocalRef(env, sub);");
        }
        t if jni_is_composite(module, t) => {
            let sub_name = jni_record_c_name(module, t);
            let _ = writeln!(out, "{ind}jobject sub = slime_jni_from_c_{sub_name}(env, {csrc});");
            if matches!(t, AbiType::Callback { .. } | AbiType::AsyncCompletion { .. }) {
                let _ = writeln!(out, "{ind}if (!sub && (*env)->ExceptionCheck(env)) {{ {on_err} }}");
                let _ = writeln!(out, "{ind}(*env)->SetObjectField(env, obj, fid, sub);");
                let _ = writeln!(out, "{ind}if (sub) (*env)->DeleteLocalRef(env, sub);");
            } else {
                let _ = writeln!(out, "{ind}if (!sub) {{ {on_err} }}");
                let _ = writeln!(out, "{ind}(*env)->SetObjectField(env, obj, fid, sub);");
                let _ = writeln!(out, "{ind}(*env)->DeleteLocalRef(env, sub);");
            }
        }
        _ => {
            let setter = jni_field_setter(fty);
            let j_ty = jni_c_type(module, fty);
            let _ = writeln!(out, "{ind}(*env)->{setter}(env, obj, fid, ({j_ty}){csrc});");
        }
    }
}

fn jni_field_getter(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Bool => "GetBooleanField",
        AbiType::I8 | AbiType::U8 => "GetByteField",
        AbiType::I16 | AbiType::U16 => "GetShortField",
        AbiType::I32 | AbiType::U32 | AbiType::Enum(_) => "GetIntField",
        AbiType::F32 => "GetFloatField",
        AbiType::F64 => "GetDoubleField",
        _ => "GetLongField",
    }
}

fn jni_field_setter(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Bool => "SetBooleanField",
        AbiType::I8 | AbiType::U8 => "SetByteField",
        AbiType::I16 | AbiType::U16 => "SetShortField",
        AbiType::I32 | AbiType::U32 | AbiType::Enum(_) => "SetIntField",
        AbiType::F32 => "SetFloatField",
        AbiType::F64 => "SetDoubleField",
        _ => "SetLongField",
    }
}

fn c_scalar_cast(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Bool | AbiType::U8 => "uint8_t",
        AbiType::I8 => "int8_t",
        AbiType::I16 => "int16_t",
        AbiType::U16 => "uint16_t",
        AbiType::I32 => "int32_t",
        AbiType::U32 => "uint32_t",
        AbiType::Enum(_) => "int32_t",
        AbiType::I64 => "int64_t",
        AbiType::U64 => "uint64_t",
        AbiType::Isize => "ptrdiff_t",
        AbiType::Usize => "size_t",
        AbiType::F32 => "float",
        AbiType::F64 => "double",
        _ => "int64_t",
    }
}

fn c_elem_hint(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::U8 | AbiType::Bool => "uint8_t",
        AbiType::I8 => "int8_t",
        AbiType::I16 => "int16_t",
        AbiType::U16 => "uint16_t",
        AbiType::I32 => "int32_t",
        AbiType::U32 => "uint32_t",
        AbiType::Enum(_) => "int32_t",
        AbiType::I64 => "int64_t",
        AbiType::U64 => "uint64_t",
        AbiType::F32 => "float",
        AbiType::F64 => "double",
        _ => "uint8_t",
    }
}

fn elem_size_hint(ty: &AbiType) -> usize {
    match ty {
        AbiType::I8 | AbiType::U8 | AbiType::Bool => 1,
        AbiType::I16 | AbiType::U16 => 2,
        AbiType::I32 | AbiType::U32 | AbiType::F32 => 4,
        AbiType::I64 | AbiType::U64 | AbiType::F64 => 8,
        _ => 1,
    }
}

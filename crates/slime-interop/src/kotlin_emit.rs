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

fn validate_jni_struct_field(module: &ExportModule, ty: &AbiType) -> Result<(), AbiError> {
    match ty {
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
        | AbiType::F64 => Ok(()),
        AbiType::Struct(id) => {
            for f in &module.structs[id.0].fields {
                validate_jni_struct_field(module, &f.ty)?;
            }
            Ok(())
        }
        other => Err(AbiError::InvalidSliceElement {
            detail: format!("Kotlin/JNI emitter does not yet support struct field type {other:?}"),
        }),
    }
}

fn validate_jni_type(module: &ExportModule, ty: &AbiType) -> Result<(), AbiError> {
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
        | AbiType::Str
        | AbiType::Handle(_) => Ok(()),
        AbiType::Struct(id) => {
            for f in &module.structs[id.0].fields {
                validate_jni_struct_field(module, &f.ty)?;
            }
            Ok(())
        }
        AbiType::Slice { elem, .. } => match elem.as_ref() {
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
            | AbiType::F64 => Ok(()),
            other => Err(AbiError::InvalidSliceElement {
                detail: format!("Kotlin/JNI emitter does not yet support slice element {other:?}"),
            }),
        },
        other => Err(AbiError::InvalidSliceElement {
            detail: format!("Kotlin/JNI emitter does not yet support ABI type {other:?}"),
        }),
    }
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
            validate_jni_type(module, &p.ty)?;
        }
        validate_jni_type(module, &f.ret)?;
    }
    let struct_order = topo_sort_structs(module)?;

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

    for &sidx in &struct_order {
        let s = &module.structs[sidx];
        let _ = writeln!(kt, "typealias {} = {jni_cls_name}.{}", s.name, s.name);
    }
    if !struct_order.is_empty() {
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
    java.push_str("import java.lang.ref.Cleaner;\nimport java.nio.ByteBuffer;\nimport java.util.concurrent.atomic.AtomicBoolean;\n\n");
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
    for &sidx in &struct_order {
        let s = &module.structs[sidx];
        let _ = writeln!(java, "    public static final class {} {{", s.name);
        for f in &s.fields {
            let _ = writeln!(java, "        public {} {};", java_type(module, &f.ty), f.name);
        }
        let _ = writeln!(java, "        public {}() {{}}", s.name);
        if !s.fields.is_empty() {
            let params: Vec<String> = s
                .fields
                .iter()
                .map(|f| format!("{} {}", java_type(module, &f.ty), f.name))
                .collect();
            let _ = writeln!(java, "        public {}({}) {{", s.name, params.join(", "));
            for f in &s.fields {
                let _ = writeln!(java, "            this.{} = {};", f.name, f.name);
            }
            java.push_str("        }\n");
        }
        java.push_str("    }\n");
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
    jni_c.push_str("#include <jni.h>\n#include <stddef.h>\n#include <stdint.h>\n");
    let _ = writeln!(jni_c, "#include \"{}.h\"\n", module.name);
    let needs_utf8 = module
        .functions
        .iter()
        .any(|f| f.params.iter().any(|p| matches!(p.ty, AbiType::Str)));
    let mut param_structs = std::collections::BTreeSet::new();
    let mut ret_structs = std::collections::BTreeSet::new();
    fn mark_structs(module: &ExportModule, ty: &AbiType, out: &mut std::collections::BTreeSet<usize>) {
        if let AbiType::Struct(id) = ty {
            if out.insert(id.0) {
                for f in &module.structs[id.0].fields {
                    mark_structs(module, &f.ty, out);
                }
            }
        }
    }
    for f in &module.functions {
        for p in &f.params {
            mark_structs(module, &p.ty, &mut param_structs);
        }
        mark_structs(module, &f.ret, &mut ret_structs);
    }

    jni_c.push_str(
        "static void slime_jni_throw_iae(JNIEnv *env, const char *msg) {\n\
         \x20   jclass ex = (*env)->FindClass(env, \"java/lang/IllegalArgumentException\");\n\
         \x20   if (ex) {\n\
         \x20       (*env)->ThrowNew(env, ex, msg);\n\
         \x20       (*env)->DeleteLocalRef(env, ex);\n\
         \x20   }\n\
         }\n\n",
    );
    if needs_utf8 {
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

    for &sidx in &struct_order {
        let s = &module.structs[sidx];
        let sname = &s.name;
        let cls_sig = format!("{pkg_slash}/{jni_cls_name}${sname}");
        if param_structs.contains(&sidx) {
            let _ = writeln!(jni_c, "static int slime_jni_to_c_{sname}(JNIEnv *env, jobject obj, {sname} *out) {{");
            let _ = writeln!(jni_c, "    if (!obj) {{ slime_jni_throw_iae(env, \"null struct {sname}\"); return 0; }}");
            jni_c.push_str("    jclass cls = (*env)->GetObjectClass(env, obj);\n");
            jni_c.push_str("    if (!cls) return 0;\n");
            for f in &s.fields {
                let fsig = jni_field_sig(module, &pkg_slash, &jni_cls_name, &f.ty);
                let _ = writeln!(jni_c, "    {{");
                let _ = writeln!(jni_c, "        jfieldID fid = (*env)->GetFieldID(env, cls, \"{}\", \"{fsig}\");", f.name);
                jni_c.push_str("        if (!fid) { (*env)->DeleteLocalRef(env, cls); return 0; }\n");
                match &f.ty {
                    AbiType::Struct(sub) => {
                        let sub_name = &module.structs[sub.0].name;
                        jni_c.push_str("        jobject sub = (*env)->GetObjectField(env, obj, fid);\n");
                        let _ = writeln!(jni_c, "        int ok = slime_jni_to_c_{sub_name}(env, sub, &out->{});", f.name);
                        jni_c.push_str("        if (sub) (*env)->DeleteLocalRef(env, sub);\n");
                        jni_c.push_str("        if (!ok) { (*env)->DeleteLocalRef(env, cls); return 0; }\n");
                    }
                    _ => {
                        let getter = jni_field_getter(&f.ty);
                        let c_ty = c_scalar_cast(&f.ty);
                        if matches!(f.ty, AbiType::Bool) {
                            let _ = writeln!(jni_c, "        out->{} = (uint8_t)((*env)->{getter}(env, obj, fid) != JNI_FALSE ? 1u : 0u);", f.name);
                        } else {
                            let _ = writeln!(jni_c, "        out->{} = ({c_ty})(*env)->{getter}(env, obj, fid);", f.name);
                        }
                    }
                }
                jni_c.push_str("    }\n");
            }
            jni_c.push_str("    (*env)->DeleteLocalRef(env, cls);\n    return 1;\n}\n\n");
        }

        if ret_structs.contains(&sidx) {
            let _ = writeln!(jni_c, "static jobject slime_jni_from_c_{sname}(JNIEnv *env, {sname} val) {{");
            let _ = writeln!(jni_c, "    jclass cls = (*env)->FindClass(env, \"{cls_sig}\");");
            jni_c.push_str("    if (!cls) return NULL;\n");
            jni_c.push_str("    jmethodID ctor = (*env)->GetMethodID(env, cls, \"<init>\", \"()V\");\n");
            jni_c.push_str("    if (!ctor) { (*env)->DeleteLocalRef(env, cls); return NULL; }\n");
            jni_c.push_str("    jobject obj = (*env)->NewObject(env, cls, ctor);\n");
            jni_c.push_str("    if (!obj) { (*env)->DeleteLocalRef(env, cls); return NULL; }\n");
            for f in &s.fields {
                let fsig = jni_field_sig(module, &pkg_slash, &jni_cls_name, &f.ty);
                let _ = writeln!(jni_c, "    {{");
                let _ = writeln!(jni_c, "        jfieldID fid = (*env)->GetFieldID(env, cls, \"{}\", \"{fsig}\");", f.name);
                jni_c.push_str("        if (!fid) { (*env)->DeleteLocalRef(env, obj); (*env)->DeleteLocalRef(env, cls); return NULL; }\n");
                match &f.ty {
                    AbiType::Struct(sub) => {
                        let sub_name = &module.structs[sub.0].name;
                        let _ = writeln!(jni_c, "        jobject sub = slime_jni_from_c_{sub_name}(env, val.{});", f.name);
                        jni_c.push_str("        if (!sub) { (*env)->DeleteLocalRef(env, obj); (*env)->DeleteLocalRef(env, cls); return NULL; }\n");
                        jni_c.push_str("        (*env)->SetObjectField(env, obj, fid, sub);\n");
                        jni_c.push_str("        (*env)->DeleteLocalRef(env, sub);\n");
                    }
                    _ => {
                        let setter = jni_field_setter(&f.ty);
                        let j_ty = jni_c_type(&f.ty);
                        let val_expr = if matches!(f.ty, AbiType::Bool) {
                            format!("(jboolean)(val.{} ? JNI_TRUE : JNI_FALSE)", f.name)
                        } else {
                            format!("({j_ty})val.{}", f.name)
                        };
                        let _ = writeln!(jni_c, "        (*env)->{setter}(env, obj, fid, {val_expr});");
                    }
                }
                jni_c.push_str("    }\n");
            }
            jni_c.push_str("    (*env)->DeleteLocalRef(env, cls);\n    return obj;\n}\n\n");
        }
    }

    for f in &module.functions {
        let jname = format!("Java_{jni_pkg}_{jni_cls}_{}", jni_mangle_segment(&f.name));
        let mut c_params = vec!["JNIEnv *env".to_owned(), "jclass cls".to_owned()];
        for p in &f.params {
            c_params.push(format!("{} {}", jni_c_type(&p.ty), p.name));
        }
        let jret = jni_c_type(&f.ret);
        let default_ret = match f.ret {
            AbiType::Void => "",
            AbiType::Struct(_) => " NULL",
            _ => " 0",
        };
        let _ = writeln!(jni_c, "JNIEXPORT {jret} JNICALL {jname}({}) {{", c_params.join(", "));
        jni_c.push_str("    (void)env; (void)cls;\n");
        let mut call_args = Vec::new();
        let mut str_cleanups = Vec::new();
        for p in &f.params {
            match &p.ty {
                AbiType::Slice { elem, mutable } => {
                    let sname = format!("Slime{}", module.mangle_type_name(&p.ty));
                    let _ = writeln!(jni_c, "    void *_ptr_{} = NULL;", p.name);
                    let _ = writeln!(jni_c, "    jlong _cap_{} = 0;", p.name);
                    let _ = writeln!(jni_c, "    if ({name}) {{", name = p.name);
                    let _ = writeln!(jni_c, "        _ptr_{} = (*env)->GetDirectBufferAddress(env, {name});", p.name, name = p.name);
                    let _ = writeln!(jni_c, "        _cap_{} = (*env)->GetDirectBufferCapacity(env, {name});", p.name, name = p.name);
                    let _ = writeln!(jni_c, "        if (!_ptr_{} || _cap_{} < 0) {{", p.name, p.name);
                    for name in &str_cleanups {
                        let _ = writeln!(jni_c, "            if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                        let _ = writeln!(jni_c, "            if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                    }
                    let _ = writeln!(jni_c, "            slime_jni_throw_iae(env, \"zero-copy Slime slice requires a direct ByteBuffer\");");
                    let _ = writeln!(jni_c, "            return{default_ret};");
                    jni_c.push_str("        }\n    }\n");
                    let esz = elem_size_hint(elem);
                    let _ = writeln!(jni_c, "    size_t _len_{} = _cap_{} > 0 ? (size_t)_cap_{} / {esz}u : 0u;", p.name, p.name, p.name);
                    let cast = if *mutable { "" } else { "const " };
                    let _ = writeln!(jni_c, "    {sname} _slice_{} = {{ ({cast}{} *)_ptr_{}, _len_{} }};", p.name, c_elem_hint(elem), p.name, p.name);
                    call_args.push(format!("_slice_{}", p.name));
                }
                AbiType::Struct(id) => {
                    let sname = &module.structs[id.0].name;
                    let _ = writeln!(jni_c, "    {sname} _st_{};", p.name);
                    let _ = writeln!(jni_c, "    if (!slime_jni_to_c_{sname}(env, {}, &_st_{})) {{", p.name, p.name);
                    for name in &str_cleanups {
                        let _ = writeln!(jni_c, "        if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                        let _ = writeln!(jni_c, "        if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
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
                    let _ = writeln!(jni_c, "        return{default_ret};");
                    jni_c.push_str("    }\n");
                    let _ = writeln!(jni_c, "    size_t _slen_{} = _s_{} ? (size_t)_sl_{} : 0u;", p.name, p.name, p.name);
                    call_args.push(format!("(SlimeStr){{ (const char *)_s_{}, _slen_{} }}", p.name, p.name));
                    str_cleanups.push(p.name.clone());
                }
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
            }
            AbiType::Struct(id) => {
                let sname = &module.structs[id.0].name;
                let _ = writeln!(jni_c, "    {sname} _ret_c = {call};");
                for name in &str_cleanups {
                    let _ = writeln!(jni_c, "    if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                    let _ = writeln!(jni_c, "    if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
                }
                let _ = writeln!(jni_c, "    return slime_jni_from_c_{sname}(env, _ret_c);");
            }
            _ => {
                let _ = writeln!(jni_c, "    {jret} _ret = ({jret})({call});");
                for name in &str_cleanups {
                    let _ = writeln!(jni_c, "    if (_sarr_{name} && _s_{name}) (*env)->ReleaseByteArrayElements(env, _sarr_{name}, _s_{name}, JNI_ABORT);");
                    let _ = writeln!(jni_c, "    if (_sarr_{name}) (*env)->DeleteLocalRef(env, _sarr_{name});");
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
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "Long".to_owned(),
        AbiType::F32 => "Float".to_owned(),
        AbiType::F64 => "Double".to_owned(),
        AbiType::Str => "String".to_owned(),
        AbiType::Slice { .. } => "ByteBuffer".to_owned(),
        AbiType::Struct(id) => module.structs[id.0].name.clone(),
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
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "long".to_owned(),
        AbiType::F32 => "float".to_owned(),
        AbiType::F64 => "double".to_owned(),
        AbiType::Str => "String".to_owned(),
        AbiType::Slice { .. } => "ByteBuffer".to_owned(),
        AbiType::Struct(id) => module.structs[id.0].name.clone(),
        _ => "long".to_owned(),
    }
}

fn jni_c_type(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Void => "void",
        AbiType::Bool => "jboolean",
        AbiType::I8 | AbiType::U8 => "jbyte",
        AbiType::I16 | AbiType::U16 => "jshort",
        AbiType::I32 | AbiType::U32 => "jint",
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize | AbiType::Handle(_) => "jlong",
        AbiType::F32 => "jfloat",
        AbiType::F64 => "jdouble",
        AbiType::Str => "jstring",
        AbiType::Slice { .. } | AbiType::Struct(_) => "jobject",
        _ => "jlong",
    }
}

fn jni_field_sig(module: &ExportModule, pkg_slash: &str, jni_cls_name: &str, ty: &AbiType) -> String {
    match ty {
        AbiType::Bool => "Z".to_owned(),
        AbiType::I8 | AbiType::U8 => "B".to_owned(),
        AbiType::I16 | AbiType::U16 => "S".to_owned(),
        AbiType::I32 | AbiType::U32 => "I".to_owned(),
        AbiType::I64 | AbiType::U64 | AbiType::Isize | AbiType::Usize => "J".to_owned(),
        AbiType::F32 => "F".to_owned(),
        AbiType::F64 => "D".to_owned(),
        AbiType::Struct(id) => format!("L{pkg_slash}/{jni_cls_name}${};", module.structs[id.0].name),
        _ => "J".to_owned(),
    }
}

fn jni_field_getter(ty: &AbiType) -> &'static str {
    match ty {
        AbiType::Bool => "GetBooleanField",
        AbiType::I8 | AbiType::U8 => "GetByteField",
        AbiType::I16 | AbiType::U16 => "GetShortField",
        AbiType::I32 | AbiType::U32 => "GetIntField",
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
        AbiType::I32 | AbiType::U32 => "SetIntField",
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

//! iOS (Swift/Metal `.xcframework`) and Android (NDK C ABI) host template generators
//! wrapping Slime cartridges with zero user-written platform glue (`T21`).

use crate::AppError;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MobileCartridgeConfig {
    pub app_name: String,
    pub bundle_id: String,
    pub version: String,
    pub c_symbol_prefix: String,
    pub min_ios: String,
    pub min_android_sdk: u32,
}

fn is_valid_version(v: &str) -> bool {
    !v.is_empty()
        && !v.starts_with('.')
        && !v.ends_with('.')
        && !v.contains("..")
        && v.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn validate_config(cfg: &MobileCartridgeConfig) -> Result<(), AppError> {
    if cfg.app_name.is_empty()
        || cfg.app_name.as_bytes()[0].is_ascii_digit()
        || !cfg
            .app_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(AppError::new(
            "mobile",
            format!("invalid app_name '{}': must be a valid Swift/C identifier", cfg.app_name),
        ));
    }
    if !is_valid_version(&cfg.min_ios) || !is_valid_version(&cfg.version) {
        return Err(AppError::new(
            "mobile",
            format!("invalid version '{}' / min_ios '{}'", cfg.version, cfg.min_ios),
        ));
    }
    if cfg.bundle_id.is_empty()
        || !cfg.bundle_id.contains('.')
        || !cfg
            .bundle_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
        || cfg.bundle_id.contains("..")
    {
        return Err(AppError::new(
            "mobile",
            format!("invalid bundle_id '{}'", cfg.bundle_id),
        ));
    }
    if cfg.c_symbol_prefix.is_empty()
        || !cfg.c_symbol_prefix.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        || cfg.c_symbol_prefix.as_bytes()[0].is_ascii_digit()
    {
        return Err(AppError::new(
            "mobile",
            format!("invalid c_symbol_prefix '{}'", cfg.c_symbol_prefix),
        ));
    }
    Ok(())
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// Generates a minimal iOS SwiftUI + MetalKit host consuming a Slime `.xcframework`.
pub fn generate_ios_template(
    cfg: &MobileCartridgeConfig,
) -> Result<Vec<(String, String)>, AppError> {
    validate_config(cfg)?;
    let name = &cfg.app_name;
    let pfx = &cfg.c_symbol_prefix;
    let pkg_swift = format!(
        "// swift-tools-version: 5.10\n\
import PackageDescription\n\n\
let package = Package(\n\
    name: \"{name}Host\",\n\
    platforms: [.iOS(\"{}\")],\n\
    products: [.library(name: \"{name}Host\", targets: [\"{name}Host\"])],\n\
    targets: [\n\
        .binaryTarget(name: \"{name}Cartridge\", path: \"Frameworks/{name}.xcframework\"),\n\
        .target(name: \"{name}Host\", dependencies: [\"{name}Cartridge\"])\n\
    ]\n\
)\n",
        xml_escape(&cfg.min_ios)
    );
    let swift_host = format!(
        "import SwiftUI\n\
import MetalKit\n\
import {name}Cartridge\n\n\
public struct SlimeHostView: UIViewRepresentable {{\n\
    public init() {{}}\n\
    public func makeCoordinator() -> Coordinator {{ Coordinator() }}\n\
    public func makeUIView(context: Context) -> MTKView {{\n\
        let view = MTKView(frame: .zero, device: MTLCreateSystemDefaultDevice())\n\
        view.delegate = context.coordinator\n\
        view.enableSetNeedsDisplay = false\n\
        view.preferredFramesPerSecond = 60\n\
        return view\n\
    }}\n\
    public func updateUIView(_ uiView: MTKView, context: Context) {{}}\n\n\
    public final class Coordinator: NSObject, MTKViewDelegate {{\n\
        private var state = {pfx}_create()\n\
        deinit {{ {pfx}_destroy(state) }}\n\
        public func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {{\n\
            {pfx}_resize(state, UInt32(max(1, size.width)), UInt32(max(1, size.height)))\n\
        }}\n\
        public func draw(in view: MTKView) {{\n\
            {pfx}_step(state, Float(1.0 / Double(max(1, view.preferredFramesPerSecond))))\n\
        }}\n\
    }}\n\
}}\n"
    );
    let info_plist = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\"><dict>\n\
  <key>CFBundleIdentifier</key><string>{}</string>\n\
  <key>CFBundleName</key><string>{}</string>\n\
  <key>CFBundleShortVersionString</key><string>{}</string>\n\
</dict></plist>\n",
        xml_escape(&cfg.bundle_id),
        xml_escape(name),
        xml_escape(&cfg.version)
    );
    Ok(vec![
        ("Package.swift".to_owned(), pkg_swift),
        ("Sources/SlimeHostView.swift".to_owned(), swift_host),
        ("Info.plist".to_owned(), info_plist),
    ])
}

/// Generates a minimal Android NDK C ABI + JNI host wrapping a Slime cartridge.
pub fn generate_android_template(
    cfg: &MobileCartridgeConfig,
) -> Result<Vec<(String, String)>, AppError> {
    validate_config(cfg)?;
    let name = &cfg.app_name;
    let pfx = &cfg.c_symbol_prefix;
    let jni_pkg = cfg
        .bundle_id
        .replace('_', "_1")
        .replace(['.', '-'], "_");
    let cmake = format!(
        "cmake_minimum_required(VERSION 3.22)\n\
project({name}_android LANGUAGES C)\n\
add_library({name}_host SHARED slime_jni_bridge.c)\n\
add_library({name}_cartridge STATIC IMPORTED)\n\
set_target_properties({name}_cartridge PROPERTIES IMPORTED_LOCATION ${{CMAKE_CURRENT_SOURCE_DIR}}/libs/${{ANDROID_ABI}}/lib{name}.a)\n\
target_link_libraries({name}_host {name}_cartridge android log)\n"
    );
    let bridge = format!(
        "#include <jni.h>\n\
#include <stdint.h>\n\n\
extern void *{pfx}_create(void);\n\
extern void {pfx}_destroy(void *state);\n\
extern void {pfx}_resize(void *state, uint32_t w, uint32_t h);\n\
extern void {pfx}_step(void *state, float dt);\n\n\
JNIEXPORT jlong JNICALL Java_{jni_pkg}_MainActivity_nativeCreate(JNIEnv *e, jobject t) {{\n\
    (void)e; (void)t; return (jlong)(uintptr_t){pfx}_create();\n\
}}\n\
JNIEXPORT void JNICALL Java_{jni_pkg}_MainActivity_nativeDestroy(JNIEnv *e, jobject t, jlong h) {{\n\
    (void)e; (void)t; {pfx}_destroy((void *)(uintptr_t)h);\n\
}}\n\
JNIEXPORT void JNICALL Java_{jni_pkg}_MainActivity_nativeResize(JNIEnv *e, jobject t, jlong h, jint w, jint ht) {{\n\
    (void)e; (void)t; {pfx}_resize((void *)(uintptr_t)h, (uint32_t)(w > 0 ? w : 1), (uint32_t)(ht > 0 ? ht : 1));\n\
}}\n\
JNIEXPORT void JNICALL Java_{jni_pkg}_MainActivity_nativeStep(JNIEnv *e, jobject t, jlong h, jfloat dt) {{\n\
    (void)e; (void)t; {pfx}_step((void *)(uintptr_t)h, dt);\n\
}}\n"
    );
    let manifest = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n\
<manifest xmlns:android=\"http://schemas.android.com/apk/res/android\" package=\"{}\">\n\
  <uses-sdk android:minSdkVersion=\"{}\" />\n\
  <application android:label=\"{}\">\n\
    <activity android:name=\".MainActivity\" android:exported=\"true\" />\n\
  </application>\n\
</manifest>\n",
        xml_escape(&cfg.bundle_id),
        cfg.min_android_sdk,
        xml_escape(name)
    );
    Ok(vec![
        ("CMakeLists.txt".to_owned(), cmake),
        ("slime_jni_bridge.c".to_owned(), bridge),
        ("AndroidManifest.xml".to_owned(), manifest),
    ])
}

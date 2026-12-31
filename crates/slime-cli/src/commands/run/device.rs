//! `slime run --device` host discovery, store-readiness validation, plan emission,
//! iOS Simulator build/install/launch, and `SLMRUN02` crash-to-replay pulling.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use slime_lsp::json::{parse_json, JsonValue};

const BUNDLE_ID: &str = "com.slime.mobilehost";

fn jstr(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn jarr(items: &[String]) -> String {
    let mut out = String::from("[");
    for (i, s) in items.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&jstr(s));
    }
    out.push(']');
    out
}

fn tool_exists(name: &str) -> bool {
    Command::new("which")
        .arg(name)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn scan_host_paths(dir: &Path, exts: &[&str], out: &mut Vec<String>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        if name == ".build" || name == "build" || name == ".gradle" {
            continue;
        }
        if path.is_dir() {
            scan_host_paths(&path, exts, out);
            continue;
        }
        let matches = name
            .to_str()
            .is_some_and(|n| exts.iter().any(|e| n.ends_with(e) || n == *e));
        if !matches {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        if text.contains("/Users/") || text.contains("/home/") {
            out.push(format!("host_path_leak: {}", path.display()));
        }
    }
}

fn plist_has_nonempty_key(xml: &str, key: &str) -> bool {
    let needle = format!("<key>{key}</key>");
    let Some((_, rest)) = xml.split_once(&needle) else {
        return false;
    };
    let rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix("<string>") {
        return after
            .split_once("</string>")
            .is_some_and(|(v, _)| !v.trim().is_empty());
    }
    if let Some(after) = rest.strip_prefix("<array>") {
        return after
            .split_once("</array>")
            .is_some_and(|(v, _)| v.contains("<string>") || v.contains("<dict>"));
    }
    rest.starts_with("<dict") || rest.starts_with("<true") || rest.starts_with("<false")
}

fn strip_xml_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut rest = src;
    while let Some((before, after)) = rest.split_once("<!--") {
        out.push_str(before);
        match after.split_once("-->") {
            Some((_, tail)) => rest = tail,
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn validate_store_ios(app_root: &Path, errors: &mut Vec<String>) {
    let ios_dir = app_root.join("ios");
    let plist_path = ios_dir.join("Info.plist");
    let Ok(plist_raw) = fs::read_to_string(&plist_path) else {
        errors.push(format!("missing_info_plist: {}", plist_path.display()));
        return;
    };
    let plist = strip_xml_comments(&plist_raw);
    for key in [
        "CFBundleIdentifier",
        "CFBundleShortVersionString",
        "CFBundleVersion",
        "UILaunchScreen",
        "NSCameraUsageDescription",
        "NSLocationWhenInUseUsageDescription",
        "BGTaskSchedulerPermittedIdentifiers",
        "UISupportedInterfaceOrientations",
    ] {
        if !plist_has_nonempty_key(&plist, key) {
            errors.push(format!("missing_{key}: Info.plist missing {key}"));
        }
    }
    if !plist.contains("UIInterfaceOrientationPortrait") || !plist.contains("Landscape") {
        errors.push("missing_orientations: Must declare portrait and landscape".to_owned());
    }
    if let Some((_, rest)) = plist.split_once("<key>NSAllowsArbitraryLoads</key>") {
        if rest.trim_start().starts_with("<true") {
            errors.push("insecure_ats: NSAllowsArbitraryLoads must be false".to_owned());
        }
    }
    let privacy_path = ios_dir.join("PrivacyInfo.xcprivacy");
    let Ok(privacy_raw) = fs::read_to_string(&privacy_path) else {
        errors.push("missing_privacy_manifest: Missing PrivacyInfo.xcprivacy".to_owned());
        return;
    };
    let privacy = strip_xml_comments(&privacy_raw);
    if let Some((_, rest)) = privacy.split_once("<key>NSPrivacyTracking</key>") {
        if !rest.trim_start().starts_with("<false") {
            errors.push("tracking_enabled: NSPrivacyTracking must be false".to_owned());
        }
    } else {
        errors.push("tracking_enabled: PrivacyInfo.xcprivacy missing NSPrivacyTracking".to_owned());
    }
    if !plist_has_nonempty_key(&privacy, "NSPrivacyAccessedAPITypes") {
        errors.push(
            "missing_required_reason_api: PrivacyInfo.xcprivacy missing NSPrivacyAccessedAPITypes"
                .to_owned(),
        );
    }
    scan_host_paths(
        &ios_dir,
        &[".swift", ".c", ".h", ".yml", ".sh", ".plist", ".xcprivacy"],
        errors,
    );
    let shared = app_root.join("shared");
    if shared.is_dir() {
        scan_host_paths(&shared, &[".c", ".h"], errors);
    }
}

fn validate_store_android(app_root: &Path, errors: &mut Vec<String>) {
    let android_dir = app_root.join("android");
    let manifest_path = android_dir.join("app/src/main/AndroidManifest.xml");
    let Ok(manifest_raw) = fs::read_to_string(&manifest_path) else {
        errors.push(format!("missing_manifest: {}", manifest_path.display()));
        return;
    };
    let manifest = strip_xml_comments(&manifest_raw);
    if manifest.contains("android.permission.INTERNET") {
        errors.push(
            "unexpected_internet: Offline-first core must not declare android.permission.INTERNET"
                .to_owned(),
        );
    }
    if manifest.contains("android:usesCleartextTraffic=\"true\"") {
        errors.push(
            "insecure_cleartext: android:usesCleartextTraffic must not be true".to_owned(),
        );
    }
    if manifest.contains("android:allowBackup=\"true\"")
        && (!manifest.contains("android:fullBackupContent=")
            || !manifest.contains("android:dataExtractionRules="))
    {
        errors.push(
            "unrestricted_backup: allowBackup=true requires backup_rules and data_extraction_rules"
                .to_owned(),
        );
    }
    for tag in ["<activity", "<service", "<receiver", "<provider"] {
        for chunk in manifest.split(tag).skip(1) {
            let head = chunk.split('>').next().unwrap_or("");
            if !head.contains("android:exported=") {
                errors.push(format!(
                    "missing_exported: {tag}> missing explicit android:exported"
                ));
            }
        }
    }
    let gradle_path = android_dir.join("app/build.gradle.kts");
    let Ok(gradle) = fs::read_to_string(&gradle_path) else {
        errors.push(format!("missing_gradle: {}", gradle_path.display()));
        return;
    };
    let parse_sdk = |key: &str| -> Option<u32> {
        let (_, rest) = gradle.split_once(key)?;
        let rest = rest.trim_start();
        let rest = rest.strip_prefix('=')?;
        let digits: String = rest
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        digits.parse().ok()
    };
    if parse_sdk("minSdk").is_none_or(|v| v < 26) {
        errors.push("min_sdk_too_low: minSdk must be >= 26".to_owned());
    }
    if parse_sdk("targetSdk").is_none_or(|v| v < 35) {
        errors.push("target_sdk_outdated: targetSdk must be >= 35".to_owned());
    }
    scan_host_paths(
        &android_dir,
        &[".kt", ".kts", ".java", ".c", ".h", ".xml", ".sh", "CMakeLists.txt"],
        errors,
    );
    let shared = app_root.join("shared");
    if shared.is_dir() {
        scan_host_paths(&shared, &[".c", ".h"], errors);
    }
}

fn validate_store(app_root: &Path, platform: &str) -> Result<(), String> {
    let mut errors = Vec::new();
    match platform {
        "ios" => validate_store_ios(app_root, &mut errors),
        "android" => validate_store_android(app_root, &mut errors),
        _ => {}
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "store_check failed for {platform}: {}",
            errors.join("; ")
        ))
    }
}

fn list_devices(json: bool) -> Result<i32, String> {
    let has_xcrun = tool_exists("xcrun");
    let has_adb = tool_exists("adb");
    let mut ios_sims: Vec<(String, String, String, String)> = Vec::new();
    if has_xcrun {
        if let Ok(out) = Command::new("xcrun")
            .args(["simctl", "list", "devices", "available", "-j"])
            .output()
        {
            if out.status.success() {
                if let Ok(txt) = String::from_utf8(out.stdout) {
                    if let Ok(JsonValue::Object(root)) = parse_json(&txt) {
                        if let Some((_, JsonValue::Object(devs))) =
                            root.iter().find(|(k, _)| k.as_str() == "devices")
                        {
                            for (runtime, val) in devs {
                                if !runtime.contains("iOS") {
                                    continue;
                                }
                                let rt_short = runtime.rsplit('.').next().unwrap_or(runtime);
                                if let JsonValue::Array(rows) = val {
                                    for row in rows {
                                        if let JsonValue::Object(fields) = row {
                                            let get = |k: &str| {
                                                fields
                                                    .iter()
                                                    .find(|(fk, _)| fk.as_str() == k)
                                                    .and_then(|(_, fv)| match fv {
                                                        JsonValue::String(s) => Some(s.clone()),
                                                        _ => None,
                                                    })
                                                    .unwrap_or_default()
                                            };
                                            ios_sims.push((
                                                get("udid"),
                                                get("name"),
                                                get("state"),
                                                rt_short.to_owned(),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    let mut android: Vec<(String, String)> = Vec::new();
    if has_adb {
        if let Ok(out) = Command::new("adb").args(["devices", "-l"]).output() {
            if out.status.success() {
                if let Ok(txt) = String::from_utf8(out.stdout) {
                    for line in txt.lines().skip(1) {
                        let line = line.trim();
                        if line.is_empty() || line.starts_with('*') {
                            continue;
                        }
                        let mut parts = line.split_whitespace();
                        if let (Some(serial), Some(state)) = (parts.next(), parts.next()) {
                            android.push((serial.to_owned(), state.to_owned()));
                        }
                    }
                }
            }
        }
    }
    if json {
        let mut sims_json = String::from("[");
        for (i, (udid, name, state, rt)) in ios_sims.iter().enumerate() {
            if i > 0 {
                sims_json.push(',');
            }
            sims_json.push_str(&format!(
                "{{\"udid\":{},\"name\":{},\"state\":{},\"runtime\":{}}}",
                jstr(udid),
                jstr(name),
                jstr(state),
                jstr(rt)
            ));
        }
        sims_json.push(']');
        let mut and_json = String::from("[");
        for (i, (serial, state)) in android.iter().enumerate() {
            if i > 0 {
                and_json.push(',');
            }
            and_json.push_str(&format!(
                "{{\"serial\":{},\"state\":{}}}",
                jstr(serial),
                jstr(state)
            ));
        }
        and_json.push(']');
        println!(
            "{{\"tools\":{{\"xcrun\":{has_xcrun},\"adb\":{has_adb}}},\"devices\":{{\"ios_sim\":{sims_json},\"ios_device\":[],\"android\":{and_json}}}}}"
        );
    } else {
        println!("Tools: xcrun={has_xcrun} adb={has_adb}");
        println!("iOS Simulators: {}", ios_sims.len());
        println!("Android Devices: {}", android.len());
    }
    Ok(0)
}

fn build_plan_commands(
    target: &str,
    app_root: &Path,
    device_id: Option<&str>,
    replay_pull: Option<&str>,
) -> Vec<Vec<String>> {
    match target {
        "ios-sim" => {
            let dev = device_id.unwrap_or("booted");
            let mut cmds = vec![
                vec![
                    "sh".to_owned(),
                    app_root.join("ios/build_ios.sh").display().to_string(),
                    "--ios-sim".to_owned(),
                ],
                vec![
                    "xcrun".to_owned(),
                    "simctl".to_owned(),
                    "install".to_owned(),
                    dev.to_owned(),
                    app_root
                        .join("ios/.build/SlimeMobileHost.app")
                        .display()
                        .to_string(),
                ],
                vec![
                    "xcrun".to_owned(),
                    "simctl".to_owned(),
                    "launch".to_owned(),
                    "--console".to_owned(),
                    dev.to_owned(),
                    BUNDLE_ID.to_owned(),
                ],
            ];
            if let Some(dest) = replay_pull {
                cmds.push(vec![
                    "xcrun".to_owned(),
                    "simctl".to_owned(),
                    "get_app_container".to_owned(),
                    dev.to_owned(),
                    BUNDLE_ID.to_owned(),
                    "data".to_owned(),
                ]);
                cmds.push(vec![
                    "slime".to_owned(),
                    "open".to_owned(),
                    dest.to_owned(),
                    "--json".to_owned(),
                ]);
            }
            cmds
        }
        "ios" => {
            let dev = device_id.unwrap_or("<PHYSICAL_IOS_UDID>");
            let mut cmds = vec![
                vec![
                    "xcodebuild".to_owned(),
                    "-project".to_owned(),
                    app_root
                        .join("ios/SlimeMobileHost.xcodeproj")
                        .display()
                        .to_string(),
                    "-scheme".to_owned(),
                    "SlimeMobileHost".to_owned(),
                    "-destination".to_owned(),
                    format!("id={dev}"),
                    "build".to_owned(),
                ],
                vec![
                    "xcrun".to_owned(),
                    "devicectl".to_owned(),
                    "device".to_owned(),
                    "install".to_owned(),
                    "app".to_owned(),
                    "--device".to_owned(),
                    dev.to_owned(),
                    "<SlimeMobileHost.app>".to_owned(),
                ],
                vec![
                    "xcrun".to_owned(),
                    "devicectl".to_owned(),
                    "device".to_owned(),
                    "process".to_owned(),
                    "launch".to_owned(),
                    "--device".to_owned(),
                    dev.to_owned(),
                    BUNDLE_ID.to_owned(),
                ],
            ];
            if let Some(dest) = replay_pull {
                cmds.push(vec![
                    "xcrun".to_owned(),
                    "devicectl".to_owned(),
                    "device".to_owned(),
                    "copy".to_owned(),
                    "from".to_owned(),
                    "--device".to_owned(),
                    dev.to_owned(),
                    "--domain-type".to_owned(),
                    "appDataContainer".to_owned(),
                    "--domain-identifier".to_owned(),
                    BUNDLE_ID.to_owned(),
                    "--source".to_owned(),
                    "Library/Application Support/SlimeMobileHost/crash_latest.slimerun".to_owned(),
                    "--destination".to_owned(),
                    dest.to_owned(),
                ]);
                cmds.push(vec![
                    "slime".to_owned(),
                    "open".to_owned(),
                    dest.to_owned(),
                    "--json".to_owned(),
                ]);
            }
            cmds
        }
        _ => {
            let dev = device_id.unwrap_or("<ANDROID_SERIAL>");
            let mut cmds = vec![
                vec![
                    "sh".to_owned(),
                    app_root
                        .join("android/build_android.sh")
                        .display()
                        .to_string(),
                ],
                vec![
                    "adb".to_owned(),
                    "-s".to_owned(),
                    dev.to_owned(),
                    "install".to_owned(),
                    "-r".to_owned(),
                    app_root
                        .join("android/app/build/outputs/apk/debug/app-debug.apk")
                        .display()
                        .to_string(),
                ],
                vec![
                    "adb".to_owned(),
                    "-s".to_owned(),
                    dev.to_owned(),
                    "shell".to_owned(),
                    "am".to_owned(),
                    "start".to_owned(),
                    "-W".to_owned(),
                    "-n".to_owned(),
                    format!("{BUNDLE_ID}/.MainActivity"),
                ],
            ];
            if let Some(dest) = replay_pull {
                cmds.push(vec![
                    "adb".to_owned(),
                    "-s".to_owned(),
                    dev.to_owned(),
                    "exec-out".to_owned(),
                    "run-as".to_owned(),
                    BUNDLE_ID.to_owned(),
                    "cat".to_owned(),
                    "files/slime_mobile/crash_latest.slimerun".to_owned(),
                ]);
                cmds.push(vec![
                    "slime".to_owned(),
                    "open".to_owned(),
                    dest.to_owned(),
                    "--json".to_owned(),
                ]);
            }
            cmds
        }
    }
}

pub(super) fn run_device(
    target: &str,
    app_dir: Option<&str>,
    udid: Option<&str>,
    serial: Option<&str>,
    replay_pull: Option<&str>,
    dry_run: bool,
    json: bool,
) -> Result<i32, String> {
    if target == "list" {
        return list_devices(json);
    }
    let app_root = PathBuf::from(app_dir.unwrap_or("apps/mobile_host"));
    if !app_root.is_dir() {
        return Err(format!(
            "mobile host directory `{}` does not exist",
            app_root.display()
        ));
    }
    let app_root = fs::canonicalize(&app_root).unwrap_or(app_root);
    let platform = if target == "android" { "android" } else { "ios" };
    validate_store(&app_root, platform)?;

    let device_id = if target == "android" { serial.or(udid) } else { udid };
    let cmds = build_plan_commands(target, &app_root, device_id, replay_pull);

    if dry_run {
        if json {
            let cmds_json: Vec<String> = cmds.iter().map(|c| jarr(c)).collect();
            let redir = match (target, replay_pull) {
                ("android", Some(dest)) => {
                    format!(",\"stdout_redirects\":{{\"3\":{}}}", jstr(dest))
                }
                _ => String::new(),
            };
            println!(
                "{{\"target\":{},\"platform\":{},\"bundle_id\":{},\"store_check_ok\":true,\"commands\":[{}]{redir}}}",
                jstr(target),
                jstr(platform),
                jstr(BUNDLE_ID),
                cmds_json.join(",")
            );
        } else {
            for c in &cmds {
                println!("{}", c.join(" "));
            }
        }
        return Ok(0);
    }

    match target {
        "android" => {
            if !tool_exists("adb") {
                return Err("BLOCKED: Android SDK / adb not installed on this host.".to_owned());
            }
            let st = Command::new("sh")
                .arg(app_root.join("android/build_android.sh"))
                .status()
                .map_err(|e| format!("failed to run build_android.sh: {e}"))?;
            if !st.success() {
                return Err(format!("build_android.sh failed with {st}"));
            }
            let dev = device_id.ok_or_else(|| {
                "missing --serial <SERIAL> for `slime run --device android`".to_owned()
            })?;
            let apk = app_root.join("android/app/build/outputs/apk/debug/app-debug.apk");
            let st = Command::new("adb")
                .args(["-s", dev, "install", "-r"])
                .arg(&apk)
                .status()
                .map_err(|e| format!("adb install failed: {e}"))?;
            if !st.success() {
                return Err(format!("adb install failed with {st}"));
            }
            let st = Command::new("adb")
                .args(["-s", dev, "shell", "am", "start", "-W", "-n"])
                .arg(format!("{BUNDLE_ID}/.MainActivity"))
                .status()
                .map_err(|e| format!("adb am start failed: {e}"))?;
            if !st.success() {
                return Err(format!("adb am start failed with {st}"));
            }
            if let Some(dest) = replay_pull {
                let pulled = Command::new("adb")
                    .args([
                        "-s",
                        dev,
                        "exec-out",
                        "run-as",
                        BUNDLE_ID,
                        "cat",
                        "files/slime_mobile/crash_latest.slimerun",
                    ])
                    .output()
                    .map_err(|e| format!("adb replay pull failed: {e}"))?;
                if !pulled.status.success() || !pulled.stdout.starts_with(b"SLMRUN02") {
                    return Err(
                        "pulled crash replay is missing or does not start with SLMRUN02".to_owned(),
                    );
                }
                fs::write(dest, &pulled.stdout)
                    .map_err(|e| format!("failed to write `{dest}`: {e}"))?;
                return crate::v05_cli::cmd_open(dest, json);
            }
            Ok(0)
        }
        "ios" => Err(
            "BLOCKED: physical iOS deploy requires an iPhone and Apple Developer signing identity."
                .to_owned(),
        ),
        "ios-sim" => {
            if !tool_exists("xcrun") {
                return Err("BLOCKED: Xcode command-line tools (`xcrun`) not installed.".to_owned());
            }
            let exe = std::env::current_exe()
                .map_err(|e| format!("failed to resolve current slime binary: {e}"))?;
            let build_st = Command::new("sh")
                .arg(app_root.join("ios/build_ios.sh"))
                .arg("--ios-sim")
                .env("SLIME_BIN", exe)
                .status()
                .map_err(|e| format!("failed to run build_ios.sh: {e}"))?;
            if !build_st.success() {
                return Err(format!("build_ios.sh --ios-sim failed with {build_st}"));
            }
            let dev = device_id.unwrap_or("booted");
            let app_bundle = app_root.join("ios/.build/SlimeMobileHost.app");
            let install_out = Command::new("xcrun")
                .args(["simctl", "install", dev])
                .arg(&app_bundle)
                .output()
                .map_err(|e| format!("xcrun simctl install failed: {e}"))?;
            if !install_out.status.success() {
                let err = String::from_utf8_lossy(&install_out.stderr);
                return Err(format!(
                    "xcrun simctl install failed on `{dev}` (boot a simulator with `xcrun simctl boot <UDID>`): {}",
                    err.trim()
                ));
            }
            let launch_st = Command::new("xcrun")
                .args(["simctl", "launch", "--console", dev, BUNDLE_ID])
                .status()
                .map_err(|e| format!("xcrun simctl launch failed: {e}"))?;
            if !launch_st.success() {
                return Err(format!("xcrun simctl launch failed with {launch_st}"));
            }
            if let Some(dest) = replay_pull {
                let cont = Command::new("xcrun")
                    .args(["simctl", "get_app_container", dev, BUNDLE_ID, "data"])
                    .output()
                    .map_err(|e| format!("simctl get_app_container failed: {e}"))?;
                if !cont.status.success() {
                    return Err("failed to resolve iOS simulator app data container".to_owned());
                }
                let src = PathBuf::from(String::from_utf8_lossy(&cont.stdout).trim())
                    .join("Library/Application Support/SlimeMobileHost/crash_latest.slimerun");
                let bytes = fs::read(&src)
                    .map_err(|e| format!("failed to read `{}`: {e}", src.display()))?;
                if !bytes.starts_with(b"SLMRUN02") {
                    return Err("crash replay does not start with SLMRUN02".to_owned());
                }
                fs::write(dest, &bytes).map_err(|e| format!("failed to write `{dest}`: {e}"))?;
                return crate::v05_cli::cmd_open(dest, json);
            }
            Ok(0)
        }
        _ => Err(format!("unsupported --device target `{target}`")),
    }
}

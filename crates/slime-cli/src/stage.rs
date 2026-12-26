//! `--lib --target web --bundle-html` for packages that export `stage_frame`:
//! one self-contained page holding the module, its shaders and the generic
//! stage host from `runtime/slime-rt-web/slime_stage.mjs`.

use std::fs;
use std::path::Path;

const HOST: &str = include_str!("../../../runtime/slime-rt-web/slime_stage.mjs");

/// Exports every stage application must provide.
pub(crate) const EXPORTS: [&str; 7] = [
    "stage_need",
    "stage_start",
    "stage_load",
    "stage_save",
    "stage_frame",
    "stage_voice_start",
    "stage_voice",
];

const PAGE: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>@TITLE@</title>
<meta name="generator" content="slime build --bundle-html">
<meta name="viewport" content="width=device-width, initial-scale=1, maximum-scale=1, user-scalable=no, viewport-fit=cover">
<style>
:root { color-scheme: dark; }
html, body { margin: 0; height: 100%; overflow: hidden; overscroll-behavior: none; background: #05070a; }
body { position: fixed; inset: 0; touch-action: none; -webkit-user-select: none; user-select: none; -webkit-touch-callout: none; -webkit-tap-highlight-color: transparent; }
canvas { position: absolute; inset: 0; width: 100%; height: 100%; display: block; outline: none; }
#edge { position: absolute; visibility: hidden; padding: env(safe-area-inset-top, 0px) env(safe-area-inset-right, 0px) env(safe-area-inset-bottom, 0px) env(safe-area-inset-left, 0px); }
#tell:not(:empty) { position: absolute; inset: 0; margin: 0; display: grid; place-content: center; padding: 24px 12vw; text-align: center; white-space: pre-wrap; font: 500 16px/1.5 system-ui, sans-serif; color: #cfd8e3; }
</style>
</head>
<body>
<canvas id="view" tabindex="0" role="application" aria-label="@TITLE@"></canvas>
<div id="edge"></div>
<p id="tell" role="status">Loading</p>
<script id="wgsl" type="text/plain">@WGSL@</script>
<script type="module">
@HOST@
const find = id => document.getElementById(id), tell = t => { if (find("tell").textContent !== t) find("tell").textContent = t; };
const wasm = Uint8Array.from(atob("@WASM@"), c => c.charCodeAt(0));
runStage({ wasm, wgsl: find("wgsl").textContent, manifest: @MANIFEST@, name: "@TITLE@", canvas: find("view"), edge: find("edge"), tell })
  .then(stage => { globalThis.slimeStage = stage; }, e => { console.error(e); tell("This page can't start: " + e.message); });
</script>
</body>
</html>
"##;

fn base64(input: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i > chunk.len() {
                out.push('=');
            } else {
                out.push(char::from(ABC[(n >> (18 - 6 * i)) as usize & 63]));
            }
        }
    }
    out
}

/// Writes the page. Text placed in the script is checked for early endings.
pub(crate) fn bundle(
    title: &str,
    wasm: &Path,
    wgsl: Option<&Path>,
    manifest: Option<&Path>,
    out: &Path,
) -> Result<(), String> {
    let read = |p: &Path| fs::read(p).map_err(|e| format!("failed to read {}: {e}", p.display()));
    let text = |p: Option<&Path>, what: &str| -> Result<String, String> {
        let p = p.ok_or_else(|| format!("a stage application needs {what}"))?;
        String::from_utf8(read(p)?).map_err(|e| format!("{}: {e}", p.display()))
    };
    let shaders = text(wgsl, "at least one @gpu entry point")?;
    let manifest = text(manifest, "a binding manifest")?.replace('<', "\\u003c");
    if shaders.contains("</script") || HOST.contains("</script") {
        return Err("shader or host text would end its script element".into());
    }
    if title.contains(['<', '>', '"', '\\', '&']) {
        return Err(format!("package name `{title}` can't be a page title"));
    }
    // The large parts go in last, so that their text is never searched.
    let mut page = String::new();
    let host = HOST
        .replace("export async function", "async function")
        .replace("export function", "function");
    let shell = PAGE.replace("@TITLE@", title);
    for (i, piece) in shell.split("@WGSL@").enumerate() {
        if i > 0 {
            page.push_str(&shaders);
        }
        for (j, piece) in piece.split("@HOST@").enumerate() {
            if j > 0 {
                page.push_str(&host);
            }
            for (k, piece) in piece.split("@WASM@").enumerate() {
                if k > 0 {
                    page.push_str(&base64(&read(wasm)?));
                }
                page.push_str(&piece.replace("@MANIFEST@", &manifest));
            }
        }
    }
    fs::write(out, page).map_err(|e| format!("failed to write {}: {e}", out.display()))
}

#[cfg(test)]
mod tests {
    use super::base64;

    #[test]
    fn base64_pads_every_length() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(&[0xff, 0xfe, 0xfd, 0xfc]), "//79/A==");
    }
}

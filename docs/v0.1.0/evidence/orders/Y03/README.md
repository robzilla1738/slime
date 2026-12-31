# Y03 · Shared application UI checkpoint

[Brief](../../../work/Y03.md) · **Paused, partial implementation. No submission or acceptance.**

The model test at `88138460` failed with ERR_MODULE_NOT_FOUND before the shared implementation. Slime reducer `51eed25d`, browser host `74004281` and SwiftUI host `c369a472` build against integration `6788a5b2`. Measured on Apple M5 Max, arm64 macOS 27.3.1, Swift 6.4.4, Node 26.15.1 and Chrome 159.0.8154.113. Use a Slime CLI built from integration. Playwright must be resolvable by Node, with local Google Chrome installed.

## Reproduce

From the repository root in fish, with Slime on PATH, prepare the static directory and run the native model and app builds.

```fish
mkdir -p target/y03/web
slime build packages/ui_kit --lib --target web --release --locked --out target/y03/web
cp apps/ledger_ui/{index.html,app.mjs,copy.mjs,style.css} packages/ui_kit/web/*.mjs target/y03/web/
node packages/ui_kit/tests/model.mjs target/y03/web/ui_kit.wasm
sh apps/ledger_ui/apple/build.sh target/y03
python3 -m http.server 51783 --bind 127.0.0.1 --directory target/y03/web
```

In another terminal, run the browser proof and, optionally, use an available simulator. Set SIM to its device identifier.

```fish
node bench/ui_kit/tests/browser.cjs http://127.0.0.1:51783 target/y03
xcrun simctl list devices available
xcrun simctl boot "$SIM"
xcrun simctl bootstatus "$SIM"
xcrun simctl install "$SIM" target/y03/iphonesimulator/Fieldwork.app
xcrun simctl launch "$SIM" org.slime.fieldwork
xcrun simctl io "$SIM" screenshot target/y03/sim.png
xcrun simctl shutdown "$SIM"
```

## Observations

- WebAssembly and native Swift host checks passed at 100,000 and 1,000,000 records. The web test also covers 128 undo entries through wraparound, redo invalidation, stable selection and snapshot restoration. Model storage was 401,568 and 4,001,568 bytes. WebAssembly artifact was 4,233 bytes.
- Headless Chrome mounted at most six rows at 390×844 and eight at 1150×800. The 24-frame scroll probes returned 16.7 ms median and p95 at both sizes. Browser-reported JS heap samples were 4,315,752 and 4,389,777 bytes respectively. They exclude other process and GPU memory. The 120 fps target is **unverified**. These small probes do not qualify refresh rate or one-frame typing.
- The browser test exercised the last item, focus, keyboard edit, invalid input, filtered undo/redo, Arabic digit input and RTL layout, accessibility snapshot and forced-color selection. Captures are local observations, not approved golden references.
- The Swift target emitted a three-slice XCFramework. macOS, iOS device and simulator applications linked. The 100,000-row inventory appeared on the iPhone 18 Pro simulator running iOS 27.0. The phone build has no distribution signature.

## Continue

Retain the ABI tests. Separate the reusable retained widget model from inventory-specific messages. Complete rich text and composition, whole-screen recording and replay including focus, native parity and Android, and exercise seven real applications with golden images. Verify accessibility with physical screen readers, high contrast, keyboard-only workflows, hardware phones, high DPI and realistic frame and memory measurements. Web search currently uses exact item number and category. Do not claim broad text search, screen reader certification or 120 fps. Request independent review after the remaining implementation.

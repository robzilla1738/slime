# mobile_core

Shared pure-Slime mobile core (`capabilities = []`, zero allocations). Used verbatim by both the iOS SwiftUI/UIKit host and the Android Kotlin/JNI host through an explicit C-ABI host boundary. Covers: - UTF-8-safe document editing, undo/redo, search, dirty tracking, checksum, and atomic write-journal recovery across mid-write suspend/crash. - Dispatch-compatible spatial compute queries (`dispatch_score`), chunked background jobs, GPU device-loss CPU fallback, rotation preservation, and battery/memory pressure throttling. - Deterministic 2D paddle/orb mini-game sharing lifecycle & replay state. - Safe-area, orientation, Dynamic Type, and keyboard-aware layout (>= 44pt touch targets), hit testing, accessibility tree, and focus persistence. - Explicit least-privilege capability state machine (files, keyboard, camera, location, notifications, background work). - Deterministic `SLMMOB01` binary snapshot encode/decode with FNV-1a64 check.

- **Version:** `0.1.0` (edition `2026`)
- **License:** `MIT OR Apache-2.0`
- **Slime compatibility:** `>=0.0.10`
- **Dependencies:** `dispatch_score`
- **Grants / effects:** none
- **Trust boundary:** untrusted (`trusted = false`)
- **Tests:** 4 in-package `test` block(s)
- **Library root:** `src/lib.slime`

## Public API

`DOC_CAP`, `UNDO_CAP`, `UNDO_TOTAL_BYTES`, `SNAPSHOT_HEADER_BYTES`, `SNAPSHOT_MAX_BYTES`, `OK`, `ERR_FULL`, `ERR_BOUNDS`, `ERR_INVALID_UTF8`, `ERR_NO_UNDO`, `ERR_NO_REDO`, `ERR_BAD_SNAPSHOT`, `ERR_CHECKSUM`, `ERR_CAP_DENIED`, `ERR_WRITE_CONFLICT`, `ERR_JOB_NOT_RUNNING` (+100 more)

## Usage

```sh
slime check packages/mobile_core --offline
slime verify packages/mobile_core --json
slime test packages/mobile_core --offline --no-record --json
```

# Slime Specification — 06 · Portable Standard Library & Collections

This document separates Slime's **portable pure-Slime subset** (identical results on VM, JIT, native, and Wasm32 with zero host syscalls and zero `trusted` code) from **built-in implementation modules** and **host-OS capability-gated operations**.

---

## 1. Built-in Implementation Modules vs. User Imports

Six files under `std/` supply inherent methods on built-in compiler types (`Option`, `Result`, `Vec`, `String`/`str`, `Map`, `Set`):

- `std/option.slime`, `std/result.slime`, `std/vec.slime`, `std/str.slime`, `std/map.slime`, `std/set.slime`

These are loaded automatically by the compiler as built-in implementations. User code (even inside `mod std`) cannot declare inherent `impl` blocks on built-in types (`E0316`). Directly running `slime check std/vec.slime` treats the file as user code and rejects it with `E0316`; use the methods directly on values (e.g., `v.reverse()`, `s.strip_prefix(...)`, `m.keys()`). Similarly, `std/cli.slime`'s generic `parse_flags<T>` relies on the compiler's `from_std`-only `TypeParam.clone()` rule, so import it via `use std.cli.*` rather than running `slime check std/cli.slime` as user code (`E0310`).

---

## 2. Deterministic Collections, Complexity & Replay Guarantees

All collections have completely defined iteration order so recording and replay are exact across engines and targets. Hashing utilities take explicit keys (`(k0, k1)`) so collision resistance never leaks ambient randomness into observable order.

| Module / Type | Layer | Growth & Allocation | Worst-Case / Amortized Time | Deterministic Order |
| :--- | :--- | :--- | :--- | :--- |
| `Vec<T>` | Built-in | Doubling heap buffer | `push`/`pop` O(1) amort., `drain` O(n) | Index `0..len` |
| `Map<K, V>` | Built-in | Power-of-two triple-word open-addressed index (load ≤ 0.5) | `get`/`insert`/`remove` O(1) amort. | First-insertion order |
| `Set<K>` | Built-in | Shares `Map`'s triple-word index | `contains`/`insert`/`remove` O(1) amort. | First-insertion order |
| `Deque<T>` (`std.collections`) | Collections | Doubling ring buffer (`try_push_*` never allocates) | `push_*`/`pop_*`/`get` O(1) amort. | Logical front-to-back |
| `MinHeap<T>` (`std.collections`) | Collections | Doubling binary heap (`MinHeap16` breaks ties by `seq`) | `push`/`pop` O(log n), `peek` O(1) | Min-first (`MinHeap16`: FIFO ties) |
| `OrderedMap<K, V>` (`std.ordered_map`) | Collections | Arena-backed balanced AA-tree with free-list reuse | `insert`/`get`/`remove`/`min`/`max` O(log n), range O(log n + k) | Strictly ascending key |
| `SmallVec8<T>` (`std.smallvec`) | Collections | Inline `[T; 8]` (0 heap allocs for `len ≤ 8`), spills once to `Vec<T>` | `push`/`pop`/`get`/`swap_remove` O(1) amort. | Index `0..len` |
| `BitSet` (`std.bitset`) | Collections | Packed `Vec<u64>`, trailing zero invariant | Bit ops O(1), set algebra O(words) | Ascending bit index |
| `SlotMap<T>` (`std.slotmap`) | Collections | Generational arena (`gen ≥ 1`; retired at `0xffffffff`) | `insert`/`get`/`set`/`remove` O(1) amort. | Ascending slot index |
| `Ring<T>` (`std.ring`) | Collections | Fixed runtime capacity (`@no_alloc` after construction) | All ops O(1) | FIFO oldest-to-newest |
| `Interner` (`std.interner`) | Collections | Contiguous `String` arena + SipHash-2-4 open-addressed table | `intern`/`get` O(1) amort., `resolve` O(1) | Monotonic `Symbol(0, 1, ...)` |
| `Graph` (`std.graph`) | Collections | Generational `table<GNode>`/`table<GEdge>`, doubly-linked adjacency, `node_pos` map | `add_node`/`add_edge` O(1) amort., `remove_edge` O(1), `remove_node` O(deg(v)) | Exact `node_ids` compaction |
| `SipHasher` (`std.hash`) | Freestanding | `@no_alloc`, 0 heap allocations | O(n) | Explicit `(k0, k1)` keyed |

```slime,run
use std.hash.{siphash24}
use std.ordered_map.{OrderedMap, omap_new, omap_insert, omap_keys, omap_remove}
use std.bitset.{BitSet}
use std.slotmap.{SlotMap, slotmap_new, slotmap_insert, slotmap_get, slotmap_remove}
use std.interner.{Interner}

pub fn main() {
    let k0 = 0x0706050403020100u64
    let k1 = 0x0f0e0d0c0b0a0908u64
    let msg: [u8; 15] = [0u8, 1u8, 2u8, 3u8, 4u8, 5u8, 6u8, 7u8, 8u8, 9u8, 10u8, 11u8, 12u8, 13u8, 14u8]
    assert siphash24(k0, k1, msg.as_slice()) == 0xa129ca6149be45e5u64

    let mut m: OrderedMap<i32, i32> = omap_new()
    let _ = omap_insert(mut m, 20, 2)
    let _ = omap_insert(mut m, 5, 1)
    let _ = omap_insert(mut m, 12, 3)
    let ks = omap_keys(m)
    assert ks[0usize] == 5 && ks[1usize] == 12 && ks[2usize] == 20
    assert omap_remove(mut m, 12) == Some(3)

    let mut bs = BitSet.new()
    assert bs.set(3usize) && bs.set(67usize) && bs.len() == 2usize

    let mut sm: SlotMap<i32> = slotmap_new()
    let k1_id = slotmap_insert(mut sm, 42)
    assert slotmap_remove(mut sm, k1_id) == Some(42)
    let k2_id = slotmap_insert(mut sm, 99)
    assert slotmap_get(sm, k1_id) == None && slotmap_get(sm, k2_id) == Some(99)

    let mut it = Interner.new()
    let s = it.intern("slime")
    assert it.resolve(s) == Some("slime")
}
```

---

## 3. Portable Tools Subset (Paths, Time, CLI, Terminal, Compression)

These modules run identically across VM, JIT, native, and Wasm32 with zero host capabilities:

- **`std.path`**: `PathFlavor.Posix` / `PathFlavor.Windows`, raw-byte `OsPath` preserving non-Unicode filenames losslessly, `to_str` (strict UTF-8), `to_string_lossy` (U+FFFD replacement), `join`, `join_checked` (rejects NUL, absolute override, and `..` escape), `normalize`, `parent`, `file_name`, `extension`.
- **`std.time`** (Freestanding, `@no_alloc`): Howard Hinnant proleptic Gregorian `days_from_civil` / `civil_from_days`, `is_leap_year`, `days_in_month`, `day_of_year`, `weekday`, `TzOffset`, `parse_rfc3339`, `fmt_rfc3339`, `MonotonicInstant`.
- **`std.cli`**: `parse_flags` / `parse_flags_into` (`key=val` reflection parser) and declarative `CliSpec` supporting `--long`, `-s`, `--k=v`, `--no-flag`, `--`, positionals, `render_help()`, and `render_completion(Shell.Bash | Shell.Zsh | Shell.Fish)`.
- **`std.term`**: `AnsiColor` (16/256/RGB), `TermStyle`, `should_color` (`NO_COLOR`, `TERM=dumb`, TTY), `style_text`, UTF-8-preserving `strip_ansi`, and CSI `parse_key_event`.
- **`std.compress`**: IEEE `crc32`, RFC 1950 `adler32`, `deflate_compress` (LZ77 + fixed Huffman), `deflate_decompress` (stored, fixed, and dynamic Huffman), `zlib_compress`/`zlib_decompress`, and `gzip_compress`/`gzip_decompress`.

```slime,run
use std.path.{OsPath, PathFlavor}
use std.time.{CivilDate, TzOffset, days_from_civil, parse_rfc3339, datetime_to_unix_secs}
use std.cli.{CliSpec, OptKind, Shell}
use std.term.{AnsiColor, TermStyle, style_text, strip_ansi}
use std.compress.{crc32, adler32, zlib_compress, zlib_decompress}

pub fn main() {
    let root = OsPath.from_str("/app")
    assert root.join_checked("../secret".as_bytes(), PathFlavor.Posix).is_err()
    assert days_from_civil(CivilDate { year: 1970i64, month: 1u32, day: 1u32 }) == 0i64
    let Ok(dt) = parse_rfc3339("2026-12-30T10:00:00Z") else { assert false; return }
    assert datetime_to_unix_secs(dt) > 0i64

    let mut cli = CliSpec.new("tool", "Example")
    cli.add_option("port", "p", "PORT", "Listen port", "8080", OptKind.UInt, false)
    assert cli.render_completion(Shell.Bash).contains("--port")
    assert strip_ansi(style_text("ok", TermStyle.fg(AnsiColor.Green), true).as_str()).as_str() == "ok"

    assert crc32("123456789".as_bytes()) == 0xcbf43926u32
    assert adler32("Wikipedia".as_bytes()) == 0x11e60398u32
    let data = "hello hello hello hello".as_bytes()
    let z = zlib_compress(data)
    let Ok(rt) = zlib_decompress(z.as_slice()) else { assert false; return }
    assert rt.len() == data.len()
}
```

---

## 4. Host-OS Capability Boundary

Host-dependent operations stay explicitly outside the portable subset:

- **Available today under explicit capabilities**: rooted `Fs` (`open`, `read`, `write`, `stat`, `rename`, `remove`, `mkdir_all`, `mkdir_p`, `read_dir`, `sync_dir`, `read_bytes`, `write_atomic`, `exists`), `Net` (`tcp_listen`, `tcp_connect`, `accept`, `poll_ready`, `wait`), `Db` (SQLite), `Clock` (`now_ns`, `unix_ms`, `delta_secs`, timers), `Process` (`arg_count`, `arg`, `env`, `current_dir`, `stdin_readline`, shutdown signals, `exit`), and `Stdio`.
- **Not yet exposed in `runtime/slime-rt-io` / `crates/slime-io`**: memory-mapped files (`mmap`), child process spawn/wait/exit status/signals, bounded OS pipes, OS directory notifications (`inotify`/`kqueue`/`ReadDirectoryChangesW`), host locale & IANA timezone database lookups, and raw non-Unicode OS `dirent` syscalls.

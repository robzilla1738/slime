# slimegrep

A native, byte-oriented search tool written in Slime. It searches one or more files, directory trees, or stdin. The [Boat comparison](../../bench/slimegrep/) measures the three grep workloads from Blood's homepage.

## Build and try it

Use the compiler from this checkout. Tested on Apple silicon macOS and x86-64 Linux with glibc.

```sh
cargo build --release --locked -p slime-cli
bash apps/slimegrep/build.sh
grepbin=target/slimegrep/bin/slimegrep
"$grepbin" -n 'pub fn' std
"$grepbin" -Fc '->' apps/slimegrep
printf 'ok\nfail 42\n' | "$grepbin" -n 'fail [0-9]+' -
python3 -B apps/slimegrep/test.py
```

The build selects the host directory layout (`linux.slime` / `darwin.slime`) and emits one Slime translation unit and one native executable. Use `CPU=x86-64-v3 bash apps/slimegrep/build.sh` to match the benchmark on a compatible x86-64 machine.

## Behavior

`slimegrep [-n] [-c] [-F] [-i] [-v] [-l] [-q] [-H|-h] [-j1..9] [--] PATTERN [PATH|- ...]`

- Paths default to `.`. Use `-` for stdin and `--` before a pattern starting with a dash. Multiple paths are searched in order.
- Each matching line prints once. Filename prefixes appear for directories, multiple path operands, or `-H`, and are suppressed by `-h`.
- `-n` prints one-based line numbers. `-i` performs ASCII case-insensitive matching (including negated classes such as `[^a]`). `-v` selects non-matching lines.
- `-c` prints one count per matching file. Directory counts partition top-level entries across four processes by default (`-j1` through `-j9`). Output order across files is unspecified.
- `-l` prints only matching file names (`<stdin>` for stdin) and stops reading each file on its first match. It overrides `-n` and `-c`.
- `-q` prints nothing and exits 0 immediately on the first match. It overrides `-l`, `-n`, and `-c`.
- `--help` prints usage and exits 0. `--version` prints `slimegrep 0.1.0` and exits 0.
- Traversal skips hidden entries, symlinks, and files with NUL in the first read's initial 8 KiB. It does not read ignore files. Explicit file operands and stdin are searched as raw bytes (binary-safe, including NUL and invalid UTF-8).
- Output ends in LF even for an unterminated final line.
- Pipes and cancellation: `SIGPIPE` is ignored; broken stdout (`EPIPE`) cancels scanning (stopping `-j` workers cleanly) and exits `0` with no stderr. `EINTR` is retried on `read`/`write`. On Linux, `-j` workers set `PR_SET_PDEATHSIG` to `SIGTERM` so parent termination never orphans workers. Output buffering is capped at 64 KiB (4 KiB `PIPE_BUF` batches for parallel `-c`), so slow downstream pipes apply kernel backpressure with bounded memory.
- Exit codes: `0` match (or broken pipe), `1` no match, `2` usage/regex/I/O error (or `128 + sig` if a worker is killed by a non-`SIGPIPE` signal).
- Arguments and paths hold up to 4,095 bytes; patterns cannot contain LF. Because POSIX argv entries are NUL-terminated, match NUL bytes in binary inputs via regex `.` or literal substrings around them.

### Matching

Plain strings and `-F` use a literal scanner comparing first and last bytes at 32 positions in parallel (case-insensitive `-i` mirrors ASCII case pairs in the mask). For numbered output the same pass counts skipped newlines.

The regex engine supports concatenation, grouping, alternation, dot, positive and negated byte classes, ranges, `?`, `*`, `+`, and exact `{n}` repetition of one consuming atom (1–64). It accepts ASCII `\d`, `\s`, and `\w` outside classes, escaped punctuation, `\t`, and `\r`. Use `^(a|b)$` to anchor an alternation; anchors apply to the whole expression. Matching is byte-based with no Unicode case folding, capture output, or backtracking. Regexes have up to 64 consuming positions and 32 nested groups.

[regex.slime](regex.slime) builds a bitset automaton at startup and finds mandatory byte pairs to skip impossible lines. The scanner keeps partial records across 128 KiB reads, spills only oversized lines into a growable vector, and drops allocations larger than 1 MiB after the line completes so steady-state RSS stays constant on multi-gigabyte streams.

### Native boundary

Matching, traversal, scheduling, line numbering, and output are implemented in ordinary Slime. [native.slime](native.slime) (kept byte-exact for compiler `editor_identity` tests), [posix.slime](posix.slime), [linux.slime](linux.slime), and [darwin.slime](darwin.slime) declare the thin POSIX boundary for `openat`/`readdir`/`fork`/`waitpid`/`read`/`write`/`signal`/`kill`/`prctl` and checked slice/SIMD intrinsics (`docs/spec/06-portable-stdlib.md` §4 lists host syscalls not yet exposed in `slime-io`). There is no external regex library, search subprocess, or C/C++ application host.

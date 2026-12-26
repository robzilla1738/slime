# slimegrep

A native, byte-oriented search tool written in Slime. It searches one file, a directory tree or stdin. The [Boat comparison](../../bench/slimegrep/) measures the three grep workloads from Blood's homepage.

## Build and try it

Use the compiler from this checkout. Tested on Apple silicon macOS and x86-64 Linux with glibc. The installed Slime release may predate native argument passing and byte masks.

```fish
cargo build --release --locked -p slime-cli
bash apps/slimegrep/build.sh
set grepbin target/slimegrep/bin/slimegrep
$grepbin -n 'pub fn' std
$grepbin -Fc '->' apps/slimegrep
printf 'ok\nfail 42\n' | $grepbin -n 'fail [0-9]+' -
python3 -B apps/slimegrep/test.py
```

The build selects the host directory layout and emits a single Slime translation unit and one native executable. By default it targets the build machine. Use `env CPU=x86-64-v3 bash apps/slimegrep/build.sh` to match the benchmark on a compatible x86-64 machine.

## Behavior

`slimegrep [-n] [-c] [-F] [-j N] [--] PATTERN [PATH|-]`

- The path defaults to the current directory. Use `-` for stdin and `--` before a pattern starting with a dash.
- Each matching line prints once. Directory output includes paths. `-n` includes one-based line numbers. Output ends in LF even for an unterminated final line.
- `-c` prints one count per matching file. Directory counts partition top-level entries across four processes by default. `-j1` through `-j9` set the worker count. Other searches run on one core. Output order across files is unspecified.
- Traversal skips hidden entries, symlinks and files with NUL in the first read's initial 8 KiB. It does not read ignore files. Explicit file operands are searched as bytes.
- Exit codes are 0 for a match, 1 for no match and 2 for errors. Paths and patterns can each hold up to 4,095 bytes. Patterns cannot contain LF.

### Matching

Plain strings and `-F` use a literal scanner. It compares the first and last bytes at 32 positions in parallel and verifies candidates. For numbered output the same pass counts skipped newlines.

The regex engine supports concatenation, grouping, alternation, dot, positive and negated byte classes, ranges, `?`, `*`, `+` and exact `{n}` repetition of one consuming atom (1–64). It accepts ASCII `\d`, `\s` and `\w` outside classes, escaped punctuation, `\t` and `\r`. Use `^(a|b)$` to anchor an alternation. Anchors apply to the whole expression. Matching is case sensitive and byte based. There is no Unicode folding, capture output or backtracking. Regexes have up to 64 consuming positions and 32 nested groups.

[regex.slime](regex.slime) builds a bitset automaton at startup. It finds mandatory byte pairs in the expression to skip impossible lines. Matching still checks candidates against the compiled expression. The scanner preserves partial records between 128 KiB reads and grows a vector only for lines that fill the buffer.

### Native boundary

The application implements argument parsing, traversal, scheduling, matching, line numbering and output in Slime. [native.slime](native.slime) declares trusted bindings for POSIX I/O, directory and process operations and memory copying. [linux.slime](linux.slime) and [darwin.slime](darwin.slime) contain the platform constants. This is a dynamically linked program. There is no external regex library, search subprocess or C/C++ application host.

The native compiler passes argc and argv to the two-argument entry point. The trusted memory primitives expose slice addresses, read host arguments and directory entries, and produce a bounds-checked 32-byte equality mask. The caller must keep raw addresses valid. The compiler changes are exercised by `cargo test --release -p slime-cli --test native_memory`.

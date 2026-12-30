# 1. Your first project

Create, run, test, change, format, and package a Slime program without accounts, global configuration, or network access.

## Create a project

```sh
slime new hello_slime --template app
cd hello_slime
slime check . --offline
slime run . --backend vm
slime test . --offline
```

`slime new` creates `slime.toml` (with `edition = "0.5"`), `.gitignore`, `main.slime`, and `inputs/sample.json`.

## Inside `main.slime`

Every `.slime` program can hold functions, `pub fn main()`, and inline `test "..."` blocks. Semicolons are optional at newlines, and string interpolation uses `{expr}` in edition `0.5`:

```slime,run
@!budget(binary_kb <= 512)

pub fn add_scaled(a: i32, b: i32, k: i32) -> i32 {
    (a + b) * k
}

pub fn main() -> i32 {
    let total = add_scaled(10, 11, 2)
    println("total={total}")
    total
}

test "add_scaled computes deterministically" {
    assert add_scaled(10, 11, 2) == 42
}
```

## Change, format, and package

1. Edit `add_scaled` in `main.slime`, then run `slime fmt .` and `slime test . --offline`.
2. Build a standalone native binary with zero required runtime installation:

```sh
slime build . --target native --release --out dist
./dist/hello_slime
```

3. Package it for distribution (`app` on macOS, `appdir` / `deb` / `appimage` on Linux, `nsis` on Windows):

```sh
slime package . --format app --out dist       # macOS
slime package . --format appdir --out dist    # Linux
```

## Exercise

Change `add_scaled` so `add_scaled(3, 4, 5)` returns `35`, update `main` to call `add_scaled(3, 4, 5)` and the `test` block to assert `35`, run `slime test . --offline`, and confirm `./dist/hello_slime` prints `35` (and exits with status `0`) after rebuilding.

# Slime Specification — 01 · Grammar and Type System (compiler 0.0.10)

---

## 1. Lexical Structure

Source files are UTF-8 `.slime` modules.

### 1.1 Comments & Whitespace
- Horizontal whitespace (`' '`, `'\t'`, `'\r'`) separates tokens. Newlines (`'\n'`) terminate statements per §1.5.
- Line comments: `// ...`; doc comments: `/// ...` (item) and `//! ...` (module).
- Block comments: `/* ... */`, supporting arbitrary nesting.

### 1.2 Identifiers & Keywords
Identifiers match ASCII `[A-Za-z_][A-Za-z0-9_]*` excluding reserved keywords. `_` is a wildcard pattern, not a readable binding.

The authoritative keyword list is generated from `crates/slime-syntax/src/token.rs` in [`docs/spec/generated/trap-codes-and-abi.md`](generated/trap-codes-and-abi.md) (**36 reserved keywords**, including `defer` and `errdefer`):

<!-- BEGIN GENERATED: spec_keywords -->
```text
Self        assert      break       capability  const       continue
defer       else        enum        errdefer    extern      false
fn          for         if          impl        in          let
loop        match       mod         mut         pub         return
self        struct      take        test        trait       true
type        use         uses        where       while       with
```
<!-- END GENERATED: spec_keywords -->

There is no `null`, `nil`, `unsafe`, `try`, `catch`, `throw`, `class`, `extends`, or `as` keyword. Built-in constructors (`table`, `columns`, `gpu_buf`, `gpu_columns`, `StrSpan`, `ByteSpan`, `StrSpan64`, `Owned`, `Shared`, `Chan`, `Lock`, `Secret`), console/formatting helpers (`print`, `println`, `fmt_into`, `dbg`), contextual v0.5 modifiers/clauses (`view`, `from`, `comptime`, `dyn`, `tasks`, `spawn`, `par`, `stored`), and `@`-attributes (`@world`, `@copy`, `@linear`, `@gpu`, `@cpu_gpu`, `@no_alloc`, `@fast_math`, `@on_cancel`, `@interpolate`, `@workgroup_var`, `@workgroup_size`, `@export`, `@budget`, `@step`, `@render`, `@params`) are not reserved keywords.

### 1.3 Literals
- **Integer (`INT_LIT`):** decimal, `0x` hex, `0o` octal, `0b` binary, with `_` separators and optional suffix (`i8 i16 i32 i64 isize u8 u16 u32 u64 usize`). Unsuffixed literals infer from context and default to `i32`. Out-of-range literals (including directly negated forms such as `-128i8` vs `128i8`) fail with `E0319`. `isize`/`usize` bounds match pointer width (32-bit on `wasm32`, 64-bit on native). Fixed array lengths must fit in `u32` (`E0320`). Digits before `..` or `.IDENT` do not lex as floats.
- **Float (`FLOAT_LIT`):** `[0-9_]+ '.' [0-9_]+ ([eE][+-]?[0-9_]+)? ('f32'|'f64')?` or scientific notation without dot. Trailing-dot floats (`1.`) are illegal. Unsuffixed floats default to `f32`.
- **String / Raw / Char / Bool / Interpolation:** `"..."` (escapes `\n \r \t \\ \" \' \0 \xHH \u{H+}`), `r"..."` / `r#"..."#`, `'c'` (Unicode scalar `char`), `true`, `false`. Under `edition = "0.5"`, double-quoted strings interpolate `{expr}` and format specs (`:x`, `:X`, `:b`, `:.N`), with `{{`/`}}` for literal braces; interpolation always evaluates to owned `String` (pre-sized buffer, `E0301` if assigned to `str`). Under `edition = "0.4"`, bare `{ident}` emits `W0101` (`slime fix --edition 0.5`).

**Default float display.** `print`, `println`, `dbg` and `{x}` without a precision specifier use one shortest round-trip decimal for both `f32` and `f64`, identical on VM, Cranelift JIT, native LLVM and freestanding `wasm32`. The digits are the fewest significant decimal digits that parse back to the same IEEE-754 bits when rounded to nearest-even; equidistant same-length candidates choose the even last digit. Trailing zeros are omitted. Decimal notation is used when the decimal exponent `p` (first digit has weight `10^p`) is `-6 <= p <= 20`, with no decimal point for integers; outside that range the form is `d[.ddd]e[-]ddd` with lowercase `e`, no `+` and no exponent leading zeros. Any NaN prints `NaN` regardless of sign or payload, infinities print `Inf` and `-Inf`, and zero keeps its sign (`0`, `-0`). Subnormals use the same rule (for example `5e-324`). Thus `0.001` stays `0.001`, finite `1e18` stays `1000000000000000000`, `1e-7` is `1e-7`, `19.995` is `19.995`, and `{f}` matches `print(f)`. Constant-folded values and values computed at run time follow the same IEEE-754 rules and the same formatter; NaN from any source or with either sign prints `NaN`.

**Fixed precision and layout.** Explicit `:.N` (`0 <= N <= 12`) formats the exact binary magnitude in fixed notation with exactly `N` fractional digits (no decimal point when `N == 0`), rounding the exact value to nearest with ties to the even last retained digit, so `"{78.125f64:.2}"` prints `78.12` and `"{0.375f64:.2}"` prints `0.38`. Preserve the sign of negative zero and negative magnitudes that round to zero (`-0.00`). NaN and infinity keep `NaN`, `Inf`, `-Inf` with no zero padding. Width, fill, alignment, `+` and zero padding lay out the signed result as `[[fill]align][sign][0][width]`. The explicit arithmetic function `round` still takes ties away from zero.

**Signed integer radix.** `:x`, `:X` and `:b` on signed integers print the unsigned two's-complement bit pattern of the operand's type: `-1i32` is `ffffffff`, `-42i32` is `ffffffd6`, and `i64` values keep 16 hex digits; positive values have no leading zeroes. Width and zero padding apply after that spelling.

### 1.4 Punctuation & Precedence
```text
Delimiters:   (  )  {  }  [  ]  ,  :  ;  .  @  ?
Arrows/Range: ->   =>   ..   ..=
Operators:    + - * / %   ~ & | ^ << >>   ! && ||   == != < <= > >=
Assign:       =  +=  -=  *=  /=  %=  &=  |=  ^=  <<=  >>=
```
- **No `::` separator** (`E0008`). Use `.` for module paths, associated functions, and user-defined enum variants (`ParseErr.Negative`, `columns.<Particle>.new()`). Built-in `Option`/`Result` constructors use bare `Some(v)`, `None`, `Ok(v)`, `Err(e)` (or `.Some(v)`/`.None` in `match` arms), **not** `Option.None` (`E0323`/`E0320`).
- In type argument lists, `>>` splits into two `>` tokens (`Vec<Option<i32>>`). In expressions, `expr.<T, U>(args)` specifies explicit generic arguments.
- `!` is logical NOT; `~` is bitwise NOT.

| Level | Category | Operators | Assoc. |
| :--- | :--- | :--- | :--- |
| 1 | Postfix | `()`, `[]`, `.field`, `.method()`, `.<T>()`, `?` | Left |
| 2 | Prefix | `!`, `-`, `~` | Right |
| 3 | Multiplicative | `*`, `/`, `%` | Left |
| 4 | Additive | `+`, `-` | Left |
| 5 | Shift | `<<`, `>>` | Left |
| 6–8 | Bitwise | `&`, then `^`, then `\|` | Left |
| 9–10 | Range / Compare | `..`, `..=` (non-assoc.), then `== != < <= > >=` (non-assoc.) | None |
| 11–12 | Logical | `&&`, then `\|\|` (short-circuit) | Left |
| 13 | Assignment | `=`, `+=`, ... (statement-only) | Right |

### 1.5 Optional Semicolons
Semicolons are optional at newlines when the previous token can end a statement (`IDENT`, literal, `true`, `false`, `self`, `return`, `break`, `continue`, `)`, `]`, `}`, `?`) and the next token is not a continuation token (`.`, `else`, `where`, `,`, `)`, `]`, `}`). Keep binary operators at the end of the preceding line; method chains may lead with `.`:

```slime,run
fn transform(xs: [i32]) -> i32 {
    let mut total = 0
    for x in xs {
        if x > 0 { total += x * 2 }
    }
    total
}

test "multiline chain and statement termination" {
    let xs = [1, -2, 3]
    let s = xs
        .len()
        .to_i32()
    assert s == 3 && transform(xs) == 8
}
```

---

## 2. Formal EBNF Grammar

```ebnf
Program       = ModuleAttr* Item* EOF ;
ModuleAttr    = '@!' IDENT ('(' AttrArgs ')')? ;
Attr          = '@' IDENT ('(' AttrArgs ')')? ;
AttrArgs      = AttrArg (',' AttrArg)* ','? ;
AttrArg       = IDENT (CmpOp | '=') Expr | Expr ;
CmpOp         = '<=' | '>=' | '<' | '>' | '==' | '!=' ;

Item          = Attr* 'pub'? (ModDecl | UseDecl | ConstDecl | TypeAlias
              | StructDecl | EnumDecl | TraitDecl | ImplBlock
              | CapabilityDecl | ExternFnDecl | FnDecl | TestDecl) ;

ModDecl       = 'mod' IDENT ('{' Item* '}' | ';'?) ;
UseDecl       = 'use' UseTree ';'? ;
UseTree       = Path ('as' IDENT | '.' '{' UseTree (',' UseTree)* ','? '}' | '.*')? ;
Path          = IDENT ('.' IDENT)* ;
ConstDecl     = 'const' IDENT ':' Type '=' Expr ';'? ;
TypeAlias     = 'type' IDENT GenericParams? '=' Type ';'? ;

StructDecl    = 'struct' IDENT GenericParams? WhereClause? '{' FieldList? '}' ;
FieldList     = StructField ((',' | NEWLINE) StructField)* (',' | NEWLINE)? ;
StructField   = Attr* 'pub'? IDENT ':' Type ('where' RefinementExpr)? ('=' Expr)? ;

EnumDecl      = 'enum' IDENT GenericParams? WhereClause? '{' VariantList? '}' ;
VariantList   = EnumVariant ((',' | NEWLINE) EnumVariant)* (',' | NEWLINE)? ;
EnumVariant   = Attr* IDENT ('(' Type (',' Type)* ','? ')' | '{' FieldList? '}')? ;

TraitDecl     = 'trait' IDENT GenericParams? WhereClause? '{' (Attr* (FnSig ';'? | FnDecl))* '}' ;
ImplBlock     = 'impl' GenericParams? (Path TypeArgs? 'for')? Type WhereClause? '{' (Attr* 'pub'? FnDecl)* '}' ;
CapabilityDecl = 'capability' IDENT '{' (Attr* FnSig ';'?)* '}' ;
ExternFnDecl  = 'extern' STR_LIT FnSig ';'? ;

FnDecl        = FnSig Block ;
FnSig         = 'fn' IDENT GenericParams? '(' ParamList? ')'
                ('->' Attr* Type)? ('uses' '{' Path (',' Path)* ','? '}')? WhereClause? ;
ParamList     = Param (',' Param)* ','? ;
Param         = Attr* ('mut' | 'take')? 'self'
              | Attr* ('mut' | 'take')? IDENT ':' Type ('where' RefinementExpr)? ('=' Expr)? ;

GenericParams = '<' GenericParam (',' GenericParam)* ','? '>' ;
GenericParam  = 'const' IDENT ':' Type
              | IDENT (':' TraitBounds)? ;
TraitBounds   = Path TypeArgs? ('+' Path TypeArgs?)* ;
WhereClause   = 'where' IDENT ':' TraitBounds (',' IDENT ':' TraitBounds)* ','? ;

TestDecl      = 'test' STR_LIT ('(' 'forall' ForallParam (',' ForallParam)* ','? ')')? Block ;
ForallParam   = IDENT ':' Type ;

Type          = Path TypeArgs?
              | '(' (Type (',' Type)* ','?)? ')'
              | '[' Type (';' ConstExpr)? ']'
              | 'fn' '(' (FnParamType (',' FnParamType)* ','?)? ')' ('->' Type)?
              | 'Self' ;
FnParamType   = ('mut' | 'take')? Type ;
TypeArgs      = '<' (Type | ConstExpr) (',' (Type | ConstExpr))* ','? '>' ;

Block         = '{' Stmt* Expr? '}' ;
Stmt          = 'let' 'mut'? Pattern (':' Type)? '=' Expr ('else' Block)? Term
              | 'assert' Expr (',' Expr)? Term
              | Expr AssignOp Expr Term
              | Expr Term
              | Item ;
Term          = ';' | NEWLINE | (?= '}') ;

Expr          = AssignFreeExpr ;   // levels 1–12
Primary       = Literal | 'self' | 'Self' | IDENT
              | '.' IDENT ('(' CallArgs? ')')?
              | StructLit | TupleOrGroup | ArrayLit | Closure | Block
              | IfExpr | MatchExpr | LoopExpr | WhileExpr | ForExpr
              | WithExpr | 'return' Expr? | 'break' Expr? | 'continue' ;
StructLit     = Path '{' (IDENT (':' Expr)? (',' IDENT (':' Expr)?)* ','?)? '}' ;
TupleOrGroup  = '(' (Expr (',' Expr)* ','?)? ')' ;
ArrayLit      = '[' (Expr (';' Expr | (',' Expr)* ','?))? ']' ;
Closure       = ('|' ClosureParams? '|' | '||') ('->' Type)? (Block | Expr) ;
ClosureParam  = ('mut' | 'take')? Pattern (':' Type)? ;
Postfix       = '(' CallArgs? ')' | '[' Expr ']' | '.' INT_LIT
              | '.' IDENT ('.<' TypeArgsInner '>')? ('(' CallArgs? ')')?
              | '.<' TypeArgsInner '>' ('(' CallArgs? ')')? | '?' ;
CallArgs      = CallArg (',' CallArg)* ','? ;
CallArg       = IDENT ':' ('mut' | 'take')? Expr | ('mut' | 'take') Expr | Expr ;

IfExpr        = 'if' ('let' Pattern '=')? NoStructExpr Block ('else' (IfExpr | Block))? ;
MatchExpr     = 'match' NoStructExpr '{' (Pattern ('if' Expr)? '=>' (Block | Expr) (',' | NEWLINE))* '}' ;
LoopExpr      = 'loop' Block ;
WhileExpr     = 'while' ('let' Pattern '=')? NoStructExpr Block ;
ForExpr       = 'for' Pattern (',' Pattern)* 'in' NoStructExpr Block ;
WithExpr      = 'with' '{' (Expr (',' Expr)* ','?)? '}' Block ;

Pattern       = SinglePattern ('|' SinglePattern)* ;
SinglePattern = '_' | 'mut'? IDENT ('@' SinglePattern)?
              | PatternBound ('..=' PatternBound | '..' PatternBound?)?
              | ('..' | '..=') PatternBound
              | '(' (Pattern (',' Pattern)* ','?)? ')' | '[' (Pattern (',' Pattern)* ','?)? ']'
              | '.' IDENT PatternPayload? | Path PatternPayload? ;
PatternBound  = Literal | '-' (INT_LIT | FLOAT_LIT) | Path ;
PatternPayload = '(' (Pattern (',' Pattern)* ','?)? ')' | '{' (FieldPat (',' FieldPat)* ','?)? '}' ;
FieldPat      = '..' | 'mut'? IDENT (':' Pattern)? ;
```

Disambiguation rules:
- `NoStructExpr` forbids bare `Path { ... }` in `if`/`while`/`match`/`for` headers; parenthesize when needed.
- `RefinementExpr` excludes struct literals and precedes `= default_expr` (`life: f32 where self >= 0.0 = 1.0`).
- `foo(mut x)` / `foo(take x)` are positional mode markers; `foo(a: mut x)` names parameter `a`.
- Explicit call arguments evaluate once in source order, followed by omitted defaults in declaration order. Callback `fn(...)` parameters reject named labels (`E0309`), and cyclic defaults fail with `E0301`.
- `loop` yields a value via `break value`; `while` cannot. `let ... else` requires a diverging `else` block (`E0314`).
- `assert cond, "msg"` and `assert(cond, "msg")` are equivalent.
- `[T]` is a non-escaping contiguous slice view (accepting `[T; N]`, `Vec<T>`, and conditional `if` arms of differing array lengths whose owners stay live).
- Top-level item recovery fences (`fn`, `struct`, `enum`, `capability`, `test`) isolate parse errors to the active item during incremental editing.
- Additional accepted forms beyond the core EBNF above (documented in their normative chapters): `defer Expr` / `errdefer Expr` scoped cleanup statements ([08](reference/08-concurrency-model.md)), typed `@when(<cond>)` item attributes and `when <cond> { ... }` conditional expressions (`E0218`/`E0219`), structured `tasks { spawn { ... } }` and `par for` blocks ([08](reference/08-concurrency-model.md)), `comptime for` reflection loops (§3.4), and `requires`/`ensures`/`invariant`/`decreases` contract clauses (`E0217`).
- Embedded standard-library modules (generated full table in [`docs/spec/generated/stdlib-and-packages.md`](generated/stdlib-and-packages.md)) resolve via standalone `use std.<mod>.*` or `use std.<mod>.{...}` across CLI, package, and `slime-wasm` builds (embedded `test` blocks are stripped). Unresolved `use` declarations fail with `E0211`.

---

### 2.1 Package imports and aliases

Within a package, `crate` starts at its root and each leading `super` climbs one module. For example, if the root declares `mod a` and `mod b`, code in `b` may write `use crate.a.*` or `use super.a.{Point as P}`. Module declaration order is immaterial. Imports select public items. A private child module is accessible from its parent and the parent's descendants. Import cycles produce `E0212` with the module path.

A facade can write `pub use core_pkg.{Point, Cmd, amount as weight}`. Its clients need only the facade as a direct dependency. The exported names refer to the original definitions. A plain type alias such as `pub type Point = CorePoint` also preserves nominal identity for construction, method calls, and patterns. Cyclic aliases are rejected.

## 3. Core Type System

### 3.1 Scalars & Math Types
| Type | Representation / Notes |
| :--- | :--- |
| `bool`, `char`, `()` | 1-byte logical, Unicode scalar, zero-sized unit |
| `i8..i128`, `isize`, `u8..u128`, `usize` | Two's complement; `isize`/`usize` are pointer-width (`wasm32`: 32-bit, native: 64-bit); `i128`/`u128` use on-demand pure-MIR limbs (`__SlimeWide128 { lo: u64, hi: u64 }`, 0 B when unused) |
| `f16`, `bf16`, `f32`, `f64` | IEEE-754 binary16 / bfloat16 / binary32 / binary64 (`f32` default; `f16` canonical qNaN `0x7e00`, `bf16` `0x7fc0`, round-to-nearest-even software conversions and arithmetic) |
| `Wrapping<T>` / `Saturating<T>` | Explicit modular / saturating integer wrapper types (`.new(v)`, `.value()`; supports `+ - * << >>`, unary `-`, comparisons, compound assignment) |
| `Decimal` | Exact base-10 signed 128-bit significand with scale `0..=38` (on-demand pure MIR; `from_str`, `from_i64`, `from_scaled`, `normalize`, `scale`, `round_to`, `checked_div`; rounding modes `0` half-even, `1` half-away, `2` trunc; traps on overflow) |
| `BigInt` | Arbitrary-precision signed base-`2^32` integer (on-demand pure MIR backed by deterministic RAII `Vec<u32>`; `from_i64`, `from_i128`, `from_u128`, `from_str`, `clone`, `neg`, `abs`, `add/sub/mul/div/rem`, `bitand/bitor/bitxor`, `shl/shr`, `to_i64/to_i128/to_u128`, `to_string`) |
| `str` / `String` | Borrowed UTF-8 view / owned heap UTF-8 buffer (move-only, RAII drop) |
| `vec2/3/4[i\|u]` | `@copy` CPU/GPU math vectors; `vec2` align 8, `vec3`/`vec4` align 16 (`vec3` padded to 16 in arrays/`std140`) |
| `mat2`, `mat3`, `mat4` | Column-major `@copy` matrices (`mat2`: `std430` 16 B / `std140` 32 B; `mat3`: 48 B; `mat4`: 64 B) |

Vector/matrix math supports component-wise `+ - * /` with scalar broadcast, matrix multiply, swizzles (`.xy`, `.rgb`; duplicate swizzles like `p.xx` are read-only, `E0306`), and built-ins `dot cross len len_sq normalize lerp clamp min max abs floor ceil round sqrt sin cos tan asin acos atan atan2 pow exp exp2 log log2 sign reflect refract mix smoothstep step`. Scalar `f32`/`f64` elementary functions use **CORE-MATH `0 ULP`** round-to-nearest-even software implementations (`crates/slime-math` and freestanding C `wasm_math/cr`, zero implicit FMA contraction, canonical quiet NaNs `0x7fc0_0000` / `0x7ff8_0000_0000_0000`) for bit-exact parity across VM, Cranelift, native LLVM, and `wasm32`. Floating-point remainder (`%`) computes exact IEEE-754 `fmod` (no truncation-multiply approximation), preserving signed zero and returning canonical quiet NaN when `b == 0` or `|a| == Inf`. `min`/`max` prefer the non-NaN operand, resolve `-0.0` vs `+0.0` ties deterministically (`-0.0 < +0.0`), and return canonical quiet NaN when both operands are NaN. `round` and `sqrt` return canonical quiet NaN on NaN inputs.

**Floating-point modes.** Slime defines three explicit floating-point modes:
- **Strict (default):** IEEE-754 round-to-nearest-even arithmetic with zero implicit FMA contraction, zero reassociation, exact `fmod` for `%`, canonical quiet NaNs on arithmetic/`fmod`/`min`/`max`/`round`/`sqrt`/transcendental outputs, and `0 ULP` software transcendentals (`slime-math`). Every backend (VM, Cranelift JIT, native LLVM `O0`/`O3`, freestanding `wasm32` `O0`/`Oz`) produces identical bit patterns.
- **Reproducible:** Identical bit-exact semantics to strict mode across targets and optimization profiles; hardware FMA is used only via explicit `fma`/`soft_fma`, and reductions never reorder operands.
- **Explicitly relaxed (`@fast_math`):** Opt-in per-function attribute allowing LLVM `fast` floating-point flags (reassociation, reciprocal approximations, and FMA contraction). Replay artifacts tag `.slimerun` fidelity as `LocalFastMath`. Relaxed mode is never enabled silently in release builds.

**Vector lanes, masks, comparison, and reduction order.** Vector operations (`vec2/3/4[i|u]`, `mat2/3/4`) execute strictly lane-by-lane in index order (`x`, `y`, `z`, `w`; matrices column-major). Relational comparisons evaluate per component; `NaN` comparisons return `false` except `!=` (`true`). Masks select lanes without short-circuiting pure lane arithmetic; integer vector negation and bitwise complement evaluate the operand once and trap on any overflowing lane (even if unused). Reductions (`dot`, `len_sq`, matrix-vector and matrix-matrix products) accumulate left-to-right in fixed source/lane order (`((a0*b0 + a1*b1) + a2*b2) + a3*b3`) with no silent tree reduction or reassociation in strict or reproducible modes.

Use `div_rn(x, y)` for division rounded to the nearest representable result, with exact halfway cases going to the even significand. Both arguments have the same floating-point type. CPU code accepts scalar `f32`, scalar `f64` or matching `vec2`, `vec3` and `vec4` values. Shader code accepts the binary32 forms. The operation is component-wise. Use an explicit splat such as `div_rn(vec4(1.0), v)` for a scalar numerator. The rule applies to the operands as received. Earlier arithmetic may already have rounded them differently.

For finite inputs, the explicit `round` operation returns the nearest integral value in the same floating-point type. Exact ties go away from zero, so `round(2.5)` is `3.0` and `round(-0.5)` is `-1.0`. A zero result retains the input sign. Vector rounding applies the same rule to each component. This operation is separate from rounding an arithmetic result to the nearest representable floating-point number.

For finite inputs, `fract(x)` computes `x - floor(x)`, so `fract(-0.25)` gives `0.75`. Mixed scalar and vector arithmetic preserves operand order in each lane. For example, `s - v` subtracts each component from `s`.

On the CPU, integer vector negation and bitwise complement evaluate the operand once and apply the scalar operation to every lane. Checked negation traps on the minimum signed value or any nonzero unsigned value, even when the caller uses only a different lane. GPU code that needs identical results must keep every lane within range.

### 3.2 Built-In Compound & Verification Types
| Type | Semantics |
| :--- | :--- |
| `struct` / `enum` | Move-by-default product / tagged union; opt-in `@copy` (all fields `Copy`) or `@linear` (must consume) |
| `Option<T>` / `Result<T, E>` | Built-in enums (`Some`/`None`, `Ok`/`Err`); single error channel via `?` |
| `[T; N]` / `[T]` | Inline fixed array (`N` literal or `const N: usize`) / borrowed slice view |
| `Range<T>` | `start..end` / `start..=end` with `.rev()` and `.step_by(n)` (zero/negative step traps `INVALID_REFINEMENT`) |
| `Vec<T>` | Owned growable buffer; supports recursive heap-backed element types (`Vec<Node<T>>`) and non-`Copy` place indexing (`v[i].field`, `v[i].field = ...`, borrowed args) |
| `columns<T>` / `columns<T, f...>` | Handle-free dense SoA container and disjoint projected view (see [02](02-memory-and-tables.md)) |
| `table<T>` / `Id<T>` | Generational SoA table and `@copy` handle `(table_tag, slot, gen)` |
| `gpu_buf<T>` / `gpu_columns<T>` | Exclusivity-tracked GPU storage buffer/column bindings (see [03](03-gpu-and-shaders.md)) |
| `Map<K, V>` / `Set<T>` | Deterministic insertion-ordered collections, including `String`/`str` keys with zero-alloc `str` lookup |
| `Tape<I>` / `Run<W, I>` / `Branch<W, I, P>` | Opt-in deterministic replay types (see [04](04-capabilities-and-worlds.md)) |

### 3.3 Numeric Conversions & Checked Arithmetic
- Integer conversions are explicit. Each source and destination can be `i8`, `i16`, `i32`, `i64`, `i128`, `isize`, `u8`, `u16`, `u32`, `u64`, `u128`, or `usize`. For example, `300u32.to_u8()` traps on overflow, `300u32.wrapping_to_u8()` produces `44u8`, and `300u32.saturating_to_u8()` produces `255u8`. Use `T.try_from(x)` for an `Option<T>` result. Pointer-sized conversions use the target width.
- `.to_bits()` exposes IEEE-754 bits (`u16` for `f16`/`bf16`, `u32` for `f32`, `u64` for `f64`), and `f16.from_bits(u16)` / `bf16.from_bits(u16)` / `f32.from_bits(u32)` / `f64.from_bits(u64)` bitcast back losslessly (preserving `-0.0`, subnormals, infinities, and NaN payloads). Cross-width float conversions include `.to_f16()`, `.to_bf16()`, `.to_f32()`, and `.to_f64()`. Bit helpers: `.count_ones()`, `.leading_zeros()`, `.trailing_zeros()`, `.rotate_left(n)`, `.rotate_right(n)`.
- `+ - * / %`, unary `-`, and compound assignments **trap on overflow/div-zero in debug and release**. Shifts `<<`/`>>` trap if shift `>= bit_width`. Signed integer `abs` traps on minimum value; unsigned unary `-` traps on nonzero values. A release check may be elided only when the compiler proves statically (via interval/induction analysis) that the operation cannot overflow or divide by zero.
- Explicit alternatives: `.wrapping_add/sub/mul/neg/shl/shr`, `.saturating_add/sub/mul`, `.checked_add/sub/mul/div/rem/neg -> Option<T>`, and the typed wrappers `Wrapping<T>` and `Saturating<T>`.
- **Endianness & byte conversions:** Integer wire encoding is explicit (little-endian or big-endian, never host-dependent): every integer type provides `.swap_bytes()`, `.to_le_bytes()`, `.to_be_bytes()`, `T.from_le_bytes(bytes)`, and `T.from_be_bytes(bytes)`. Fixed-width bit-pattern conversions preserve two's-complement bits for integers and IEEE-754 bits for floats; `std.wire` defines compact LEB128/zigzag encoding independent of host endianness.
- Indexing `a[i]` traps with `BOUNDS` if out of range unless LLVM `ScalarEvolution` proves safety; `.get(i)` returns `Option<T>`.

An unsuffixed numeric literal can take its type from a later use, including a function return reached through generic calls. Unconstrained integers default to `i32` and floats to `f32`. A suffix fixes the type immediately. Range checks use the inferred type and the target pointer width.

Integer and float methods such as `i.to_f32()`, `1.5.to_bits()`, `(-1.5).to_bits()`, and `1.5.to_i64()` work on unsuffixed literals, counters, and range variables without fixing their width early (defaulting unconstrained integers to `i32` and floats to `f32`). For scalar integers and floats, `x.min(y)`, `x.max(y)` and `x.clamp(lo, hi)` evaluate the receiver and arguments once in order and have the same behavior as `min(x, y)`, `max(x, y)` and `clamp(x, lo, hi)`. All operands must have the same type.

```slime,run
fn identity<T>(value: T) -> T { value }
fn wide() -> u64 {
    let start = identity(4294967296)
    identity(start + 3)
}
test "late integer constraint" {
    assert wide() == 4294967299u64
}
```

When the type is too narrow the error points to the original literal.

```slime,compile_fail(E0319)
fn identity<T>(value: T) -> T { value }
fn narrow() -> u8 {
    let start = identity(256)
    identity(start + 0)
}
```

### 3.4 Generics, Const Generics & Trait Methods
- Functions, structs, enums, traits, and `impl` blocks monomorphize statically, alongside lifetime-free borrowed **`dyn Trait`** (non-`Copy` view), owned **`Box<dyn Trait>`**, stored **`Fn`/`FnMut`/`FnOnce`** closures, acyclic **`Shared<T>`** (`T10`, `6f4a1ca`), operator traits (`Add`, `Sub`, `Mul`, `Div`, `Neg`, `Index`), fused iterator chains (`iter().filter().map().fold()`), target-typed `columns`/`table.with_capacity(n)`, and struct update `..prev`. Unused generic specializations are reclaimed by reference-counted MIR GC during incremental edits.
- **Generic trait method calls:** Inside bounded generic functions, structs, and `impl` blocks (`fn f<T: Trait>(x: T)`, multi-bounds `T: A + B`, `where T: A + B`, and supertraits `trait Sub: Base`), instance calls `x.method(...)` (`self`, `mut self`, `take self`) and associated calls `T.assoc(...)` type-check with `Self -> T` substitution and propagate across chained generic calls. Unsatisfied bounds fail with `E0318` (naming the concrete type and missing trait), ambiguous methods across active bounds fail with `E0317`, and methods absent from active bounds fail with `E0310`.
- **Const integer generic parameters (`const N: usize`):** parameterize fixed array lengths `[T; N]` across structs and functions, including bounded const-generic integer arithmetic (`[T; N + 1]`, `[T; N * 2]`) with compile-time overflow/underflow/div-zero checks (`E0320`, including in type positions). Concrete `@export` signatures must use concrete non-generic types (`E0611`).
- **`comptime` schema reflection (`T09`):** Pure, fuel-bounded (`1024` fields or `1024` variants per loop) `comptime for f in T.fields` exposes descriptor fields `f.name`, `f.ty`, `f.index`, `f.attrs`, `f.is_copy`, `f.is_struct`, `f.is_enum`, `f.is_option`, method `f.has_attr("...")`, and projected `val.(f)` read / `mut val.(f)` write; `T.variants` exposes enum `name`, `index`, and `field_count`. Descriptors cannot escape (`E0313`). Powers zero-macro `std.serde` (JSON + structural `Eq`/`Hash` + SQL row scan), `std.wire` (compact LEB128/zigzag codec), and `std.cli`. `slime-db` tracks `struct_shape`/`enum_variants` projection hashes for `< 5 ms` p95 incremental rechecks.
- Built-in marker traits: `Copy`, `Eq`, `Ord`, `Hash`, `Default`, `Display`, `Debug`.

### 3.5 Built-In Output (`print`/`println`/`dbg`), `@no_alloc` `fmt_into` & UTF-8 Text
- `print(val)`, `println(val)`, and zero-arg `println()` format **any** value universally (primitives, `str`, borrowed `String`, UTF-8 1–4 B `char`, structs, enums, arrays, slices, `Vec`, `Map`, `Set`, `table`, `columns`, tuples, `Option`, `Result`, `vec3`, `StrSpan`). Dev-only `dbg(expr)` prints `file:line expr = value` and returns `expr` (rejected in `--release` during lowering with `E_RELEASE_DEV_CAP` in `slime-lower/src/fmt.rs:633`).
- **`@no_alloc` `fmt_into(mut buf: [u8], fmt) -> Result<str, FmtError>`:** formats directly into caller-owned `[u8]` with zero heap allocation, tying the returned `Ok(str)` shared loan to `buf` (`E0404` on aliasing mutation) and returning `Err(FmtError.BufferTooSmall)` on overflow.
- **UTF-8 `str`/`String` methods:** `starts_with`, `ends_with`, `contains`, `find`, `split`, `split_once`, `lines`, `trim`, `trim_start`, `trim_end`, `replace`, `chars`, `bytes`, `to_string`, `parse.<T>()`, direct `str == String`, and visible literal coercion where `String` is expected.
- `print`/`println` remain rejected inside `@no_alloc` (`E_ALLOC_IN_NO_ALLOC`) and `@gpu` (direct or transitive, `E_GPU_EFFECT`). Unused formatting emits zero runtime helpers or imports.

**Native executable status.** A native `main() -> i32` prints its result on standard output and exits successfully on normal return. To report failure to a shell or supervisor, call `Process.exit(code)` with an `i32` in a function declaring the `Process` effect. This terminates the process immediately. Release resources before calling it. If standard output carries protocol data, use a unit-returning `main` and write diagnostics to standard error. See [Dispatch](../../apps/dispatch/server/dispatch.slime) and its [process tests](../../apps/dispatch/server/verify.py).

Use `s.as_bytes()[i]` for a byte of an owned `String` or `s.as_str()[i..j]` for a UTF-8 slice.

### 3.6 Exhaustive `match`, Single Error Channel & Refinements

`Option<T>.is_some()`, `.is_none()`, `Result<T, E>.is_ok()`, and `.is_err()` inspect the variant without consuming its payload. Comparing an option with `None` via `==` or `!=` also checks only its tag.
- `match` is exhaustive (`E0312`); guards (`if cond`) do not count toward coverage. Contextual `.Variant` shorthand works whenever the enum type is expected.
- Postfix `?` unwraps `Ok`/`Some` or returns `Err`/`None` (matching `From` error conversion; `E0313` on mismatch). `test` blocks provide an implicit `?` context.
- `where` refinements (`E0501` if non-`bool`) are proved statically where possible and checked dynamically otherwise; untrusted values validate via `T.check(value) -> Result<T, CheckError>`.

```slime,run
@copy
struct Particle {
    pos: vec2,
    life: f32 where self >= 0.0 = 1.0,
}

@copy
struct Ring<T, const N: usize> {
    buf: [T; N],
    head: usize,
}

test "const generic array and refinement default" {
    let mut r = Ring { buf: [0; 4], head: 0usize }
    r.buf[r.head] = 7
    let p = Particle { pos: vec2(1.0, 2.0) }
    assert r.buf[0usize] == 7 && p.life == 1.0
}
```

```slime,run
trait Scored {
    fn base(self) -> i32
}

struct Person {
    name: String,
    age: i32,
}

impl Scored for Person {
    fn base(self) -> i32 { self.age + self.name.len().to_i32() }
}

fn score_of<T: Scored>(x: T) -> i32 { x.base() }

test "print, generic trait, Vec place index, Map<String, i32>, closure var, and from_bits" {
    let mut people: Vec<Person> = Vec.new()
    people.push(Person { name: String.from("alice"), age: 30 })
    people[0usize].age = 31
    println(people[0usize].name)

    let mut scores: Map<String, i32> = Map.new()
    scores.insert(String.from("alice"), score_of(people[0usize]))
    let bonus = 6
    let add_bonus = |x: i32| x + bonus
    let total = match scores.get("alice") {
        .Some(v) => add_bonus(v),
        .None => 0,
    }
    assert total == 42 && people[0usize].age == 31
    assert f32.from_bits(0x3fc0_0000u32) == 1.5f32
    assert f64.from_bits(1.5f64.to_bits()) == 1.5f64
}
```

```slime,run
@copy
struct Pair { a: i32, b: i32 }

fn sum_fields(p: Pair) -> i32 {
    let mut s = 0
    comptime for f in Pair.fields {
        s += p.(f)
    }
    s
}

test "comptime schema reflection and text split_once" {
    assert sum_fields(Pair { a: 19, b: 23 }) == 42
    match "k=v".split_once("=") {
        Some((k, v)) => { assert k == "k" && v == "v" },
        None => { assert false },
    }
}
```

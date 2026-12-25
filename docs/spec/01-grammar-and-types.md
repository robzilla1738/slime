# Slime specification — 01 · Grammar and type system

This chapter includes v0.3 development changes to patterns, control flow and calls. See [generic layout limits](../v0.3-generics.md) and the [standard library](../v0.3-stdlib.md) for current implementation constraints.

---

## 1. Lexical Structure

Source files are UTF-8 encoded with extension `.slime`.

### 1.1 Comments & Whitespace
- Horizontal whitespace (`' '`, `'\t'`, `'\r'`) separates tokens and is otherwise ignored.
- Line comments: `// ...` until `'\n'` or EOF.
- Doc comments: `/// ...` documents the following item; `//! ...` documents the enclosing module.
- Block comments: `/* ... */`, which **nest** cleanly (e.g., `/* outer /* inner */ outer */`).
- Newlines (`'\n'`) are significant only for statement termination (see §1.6).

### 1.2 Identifiers & Keywords
Identifiers match ASCII `[A-Za-z_][A-Za-z0-9_]*` (excluding keywords). `_` alone is a wildcard pattern, not a readable binding.

Unchanged between v0.2.0 (`70c5170`) and v0.3 (`f0fdfff`), Slime has **34 reserved keywords**:

```text
assert      break       capability  const       continue    else
enum        extern      false       fn          for         if
impl        in          let         loop        match       mod
mut         needs       provide     pub         return      self
Self        struct      take        test        trait       true
type        use         where       while
```

Design notes:
- **No `fails` keyword.** `Result<T, E>` + `?` is the single error channel.
- **No `null` or `nil` keyword.** Absence is represented by `Option<T>`.
- **No `unsafe`, `try`, `catch`, `throw`, `class`, `extends`, or `as` keywords.**
- `table` is a built-in generic type constructor (not a reserved keyword).
- `@world`, `@copy`, `@gpu`, `@no_alloc`, `@step`, `@render`, `@params`, `@budget`, `@export`, etc. are parsed as attributes (`@IDENT`), not keywords.

### 1.3 Literals
- **Integer literals (`INT_LIT`)**:
  - Decimal: `[0-9][0-9_]*`
  - Hex: `0[xX][0-9A-Fa-f][0-9A-Fa-f_]*`
  - Octal: `0[oO][0-7][0-7_]*`
  - Binary: `0[bB][01][01_]*`
  - Optional type suffix: `i8`, `i16`, `i32`, `i64`, `isize`, `u8`, `u16`, `u32`, `u64`, `usize`.
  - Unsuffixed integer literals infer their type from context and default to `i32` when unconstrained.
  - After inference, a literal outside the type’s range produces `E0319`. A directly applied minus sign participates in this check. For example, `-128i8` is valid and `128i8` is out of range.
  - Literal bounds for `isize` and `usize` follow the build target. A native program may use `4294967296usize`. A WASM32 build rejects it with E0319. Fixed array lengths must fit in `u32` on both targets (E0320).
  - An integer literal followed by `..` or `.IDENT` is **not** a float literal (`0..10` lexes as `INT_LIT(0)`, `..`, `INT_LIT(10)`; `10.abs()` lexes as `INT_LIT(10)`, `.`, `IDENT(abs)`).
- **Float literals (`FLOAT_LIT`)**:
  - `[0-9][0-9_]* '.' [0-9][0-9_]* ([eE][+-]?[0-9][0-9_]*)? ('f32' | 'f64')?`
  - `[0-9][0-9_]* [eE][+-]?[0-9][0-9_]* ('f32' | 'f64')?`
  - Trailing-dot floats (`1.`) are forbidden; write `1.0`.
  - Un-suffixed float literals infer from context; if unconstrained, they default to **`f32`** (matching GPU, game, and DSP defaults).
- **String literals (`STR_LIT`)**: `"..."` with escapes `\n`, `\r`, `\t`, `\\`, `\"`, `\'`, `\0`, `\xHH`, `\u{H+}`.
- **Raw string literals (`RAW_STR_LIT`)**: `r"..."` or `r#"..."#` (matching `#` delimiter count).
- **Char literals (`CHAR_LIT`)**: `'a'`, `'\n'`, `'\u{...}'` (a single Unicode scalar value of type `char`).
- **Boolean literals**: `true`, `false`.

### 1.4 Punctuation & Operators
```text
Delimiters:   (  )  {  }  [  ]  ,  :  ;  .  @  ?
Arrows:       ->   =>
Ranges:       ..   ..=
Arithmetic:   +  -  *  /  %
Bitwise:      ~  &  |  ^  <<  >>
Logical:      !  &&  ||
Comparisons:  ==  !=  <  <=  >  >=
Assignment:   =  +=  -=  *=  /=  %=  &=  |=  ^=  <<=  >>=
```

Lexing and parsing notes:
- There is **no `::` path separator**. Module paths, associated functions, and explicit enum variants all use `.` (e.g., `World.new()`, `Option.None`, `math.vec2`).
- In **type argument lists**, a `>>` token must be split by the parser into two consecutive `>` tokens (so `Vec<Option<i32>>` parses cleanly).
- In **expression position**, `expr.<T, U>(args)` provides unambiguous explicit generic type arguments without conflicting with `<`.
- `!` is logical NOT (`bool -> bool`). `~` is bitwise NOT (integer types).

### 1.5 Operator Precedence (Highest to Lowest)

| Level | Category | Operators | Associativity |
| :--- | :--- | :--- | :--- |
| 1 | Postfix | `()`, `[]`, `.field`, `.method()`, `.<T>()`, `?` | Left |
| 2 | Prefix | `!`, `-`, `~` | Right |
| 3 | Multiplicative | `*`, `/`, `%` | Left |
| 4 | Additive | `+`, `-` | Left |
| 5 | Bitwise Shift | `<<`, `>>` | Left |
| 6 | Bitwise AND | `&` | Left |
| 7 | Bitwise XOR | `^` | Left |
| 8 | Bitwise OR | `\|` | Left |
| 9 | Range | `..`, `..=` | Non-associative |
| 10 | Comparison | `==`, `!=`, `<`, `<=`, `>`, `>=` | Non-associative |
| 11 | Logical AND | `&&` | Left (short-circuit) |
| 12 | Logical OR | `\|\|` | Left (short-circuit) |
| 13 | Assignment | `=`, `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `\|=`, `^=`, `<<=`, `>>=` | Right (statement-only) |

### 1.6 Statement Termination (Optional Semicolons)
Semicolons are optional at line endings and required to separate multiple statements on the same line. A newline terminates the current statement **when both** conditions hold:
1. The previous token can end a statement: `IDENT`, `INT_LIT`, `FLOAT_LIT`, `STR_LIT`, `RAW_STR_LIT`, `CHAR_LIT`, `true`, `false`, `self`, `return`, `break`, `continue`, `)`, `]`, `}`, or `?`.
2. The next token is **not** a continuation token: `.`, `else`, `where`, `,`, `)`, `]`, `}`.

A binary/assignment operator at the **end** of a line always continues the expression onto the next line. Because `-`, `(`, and `[` at the **start** of a new line begin a new statement, multiline binary expressions must place the operator at the end of the preceding line. Method chains may start lines with `.`:

```slime
let result = items
    .filter(|x| x > 0)
    .map(|x| x * 2)
```

---

## 2. Formal EBNF Grammar

Notation: `*` zero or more, `+` one or more, `?` optional, `|` alternation, `'...'` terminal.

### 2.1 Program & Top-Level Items
```ebnf
Program       = ModuleAttr* Item* EOF ;

ModuleAttr    = '@!' IDENT ('(' AttrArgs ')')? ;
Attr          = '@' IDENT ('(' AttrArgs ')')? ;
AttrArgs      = AttrArg (',' AttrArg)* ','? ;
AttrArg       = IDENT (CmpOp | '=') Expr
              | Expr ;
CmpOp         = '<=' | '>=' | '<' | '>' | '==' | '!=' ;

Item          = Attr* 'pub'? ItemKind ;
ItemKind      = ModDecl
              | UseDecl
              | ConstDecl
              | TypeAlias
              | StructDecl
              | EnumDecl
              | TraitDecl
              | ImplBlock
              | CapabilityDecl
              | ExternFnDecl
              | FnDecl
              | TestDecl ;

ModDecl       = 'mod' IDENT ';'? ;
UseDecl       = 'use' Path ('.' '{' UseTree (',' UseTree)* ','? '}' | '.*')? ';'? ;
UseTree       = IDENT ('.' UseTree)? ;
Path          = IDENT ('.' IDENT)* ;

ConstDecl     = 'const' IDENT ':' Type '=' Expr ';'? ;
TypeAlias     = 'type' IDENT GenericParams? '=' Type ';'? ;

StructDecl    = 'struct' IDENT GenericParams? WhereClause? '{' FieldList? '}' ;
FieldList     = StructField (FieldSep StructField)* FieldSep? ;
FieldSep      = ',' | NEWLINE ;
StructField   = Attr* 'pub'? IDENT ':' Type ('where' RefinementExpr)? ('=' Expr)? ;

EnumDecl      = 'enum' IDENT GenericParams? WhereClause? '{' VariantList? '}' ;
VariantList   = EnumVariant (FieldSep EnumVariant)* FieldSep? ;
EnumVariant   = Attr* IDENT VariantPayload? ;
VariantPayload = '(' Type (',' Type)* ','? ')'
               | '{' FieldList? '}' ;

TraitDecl     = 'trait' IDENT GenericParams? WhereClause? '{' TraitItem* '}' ;
TraitItem     = Attr* (FnSig ';'? | FnDecl) ;

ImplBlock     = 'impl' GenericParams? (Path TypeArgs? 'for')? Type WhereClause? '{' ImplItem* '}' ;
ImplItem      = Attr* 'pub'? FnDecl ;

CapabilityDecl = 'capability' IDENT '{' CapItem* '}' ;
CapItem        = Attr* FnSig ';'? ;

ExternFnDecl  = 'extern' STR_LIT FnSig ';'? ;

FnDecl        = FnSig Block ;
FnSig         = 'fn' IDENT GenericParams? '(' ParamList? ')'
                ('->' Attr* Type)?
                NeedsClause?
                WhereClause? ;
NeedsClause   = 'needs' '{' Path (',' Path)* ','? '}' ;

ParamList     = Param (',' Param)* ','? ;
Param         = Attr* SelfParam
              | Attr* ('mut' | 'take')? IDENT ':' Type ('where' RefinementExpr)? ('=' Expr)? ;
SelfParam     = ('mut' | 'take')? 'self' ;

GenericParams = '<' GenericParam (',' GenericParam)* ','? '>' ;
GenericParam  = IDENT (':' TraitBounds)? ;
TraitBounds   = Path TypeArgs? ('+' Path TypeArgs?)* ;
WhereClause   = 'where' WherePred (',' WherePred)* ','? ;
WherePred     = IDENT ':' TraitBounds ;

TestDecl      = 'test' STR_LIT Block ;
```

### 2.2 Types
```ebnf
Type          = Path TypeArgs?
              | '(' (Type (',' Type)* ','?)? ')'
              | '[' Type (';' ConstExpr)? ']'
              | 'fn' '(' (FnParamType (',' FnParamType)* ','?)? ')' ('->' Type)?
              | 'Self' ;
FnParamType   = ('mut' | 'take')? Type ;
TypeArgs      = '<' TypeArg (',' TypeArg)* ','? '>' ;
TypeArg       = Type | ConstExpr ;
ConstExpr     = Expr ;   // restricted to pure compile-time constant expressions
```

Notes:
- `()` is the unit type.
- `(T,)` is a 1-element tuple; `(T)` is grouping.
- `[T; N]` is a fixed-size inline array of compile-time length `N`.
- `[T]` is a borrowed contiguous slice view (valid in non-escaping parameter/view positions and `@storage` shader parameters). Passing `[T; N]` or `mut [T; N]` (or a `Vec<T>`) to a `[T]` / `mut [T]` parameter creates a zero-copy scoped slice view.
- When a shared slice is expected, the arms of an `if` may supply arrays with different lengths and the same element type. Only the selected arm runs. The resulting slice borrows its storage, so every possible owner must remain valid for the lifetime of the view. Without a slice context, array lengths remain part of the type.
- `fn(T, U) -> R` is a non-escaping callable parameter type.

### 2.3 Statements & Blocks
```ebnf
Block         = '{' Stmt* Expr? '}' ;

Stmt          = LetStmt
              | AssertStmt
              | AssignStmt
              | ExprStmt
              | Item ;

LetStmt       = 'let' 'mut'? Pattern (':' Type)? '=' Expr ('else' Block)? Term ;
AssertStmt    = 'assert' Expr (',' Expr)? Term ;
AssignStmt    = Expr AssignOp Expr Term ;
AssignOp      = '=' | '+=' | '-=' | '*=' | '/=' | '%=' | '&=' | '|=' | '^=' | '<<=' | '>>=' ;
ExprStmt      = Expr Term ;
Term          = ';' | NEWLINE | (?= '}') ;
```

A block evaluates to its trailing expression (if present without a trailing semicolon) or `()` otherwise.

### 2.4 Expressions
```ebnf
Expr          = AssignFreeExpr ;   // precedence levels 1–12 in §1.5 (excludes level-13 assignment)

Primary       = Literal
              | 'self'
              | 'Self'
              | IDENT
              | '.' IDENT ('(' CallArgs? ')')?     // contextual enum shorthand
              | StructLit                          // disallowed in header exprs
              | TupleOrGroup
              | ArrayLit
              | Closure
              | Block
              | IfExpr
              | MatchExpr
              | LoopExpr
              | WhileExpr
              | ForExpr
              | ProvideExpr
              | ReturnExpr
              | BreakExpr
              | ContinueExpr ;

Literal       = INT_LIT | FLOAT_LIT | STR_LIT | RAW_STR_LIT | CHAR_LIT | 'true' | 'false' ;

StructLit     = Path '{' (StructFieldInit (',' StructFieldInit)* ','?)? '}' ;
StructFieldInit = IDENT (':' Expr)? ;

TupleOrGroup  = '(' (Expr (',' Expr)* ','?)? ')' ;
ArrayLit      = '[' (Expr (';' Expr | (',' Expr)* ','?))? ']' ;

Closure       = '|' ClosureParams? '|' ('->' Type)? (Block | Expr)
              | '||' ('->' Type)? (Block | Expr) ;
ClosureParams = ClosureParam (',' ClosureParam)* ','? ;
ClosureParam  = ('mut' | 'take')? Pattern (':' Type)? ;

Postfix       = '(' CallArgs? ')'
              | '[' Expr ']'
              | '.' INT_LIT                                       // tuple index
              | '.' IDENT ('.<' TypeArg (',' TypeArg)* '>')? ('(' CallArgs? ')')?
              | '.<' TypeArg (',' TypeArg)* '>' ('(' CallArgs? ')')? // explicit generic type/call
              | '?' ;

CallArgs      = CallArg (',' CallArg)* ','? ;
CallArg       = IDENT ':' ('mut' | 'take')? Expr // named argument
              | ('mut' | 'take') Expr // call-site mode marker
              | Expr ;

IfExpr        = 'if' ('let' Pattern '=')? NoStructExpr Block ('else' (IfExpr | Block))? ;
MatchExpr     = 'match' NoStructExpr '{' (MatchArm (',' | NEWLINE))* MatchArm? '}' ;
MatchArm      = Pattern ('if' Expr)? '=>' (Block | Expr) ;

LoopExpr      = 'loop' Block ;
WhileExpr     = 'while' ('let' Pattern '=')? NoStructExpr Block ;
ForExpr       = 'for' Pattern (',' Pattern)* 'in' NoStructExpr Block ;

ProvideExpr   = 'provide' '{' (Expr (',' Expr)* ','?)? '}' Block ;

ReturnExpr    = 'return' Expr? ;
BreakExpr     = 'break' Expr? ;
ContinueExpr  = 'continue' ;
```

Disambiguation rules:
1. **`NoStructExpr`:** Struct literals `Path { ... }` are disallowed directly in `if`/`while`/`match` headers and `for` iterables to prevent ambiguity with the opening `{` of the body. Wrap in parentheses `(Foo { x: 1 })` when needed.
2. **`RefinementExpr`:** Expressions after `where` on struct fields or function parameters exclude struct literals and stop at `,`, `)`, or `}`.
3. **Call-site `mut` vs named arg:** `foo(mut x)` and `foo(take x)` are positional call-site mode markers (`mut` and `take` are keywords, never labels). `foo(ticks: 40)` is a named value argument; `foo(ticks: mut x)` names a mutable argument.
4. **Closures with `||`:** In prefix position, `|| expr` always lexes/parses as a zero-parameter closure. In infix position, `||` always parses as logical OR.
5. **Defaults after `where`:** When a struct field or function parameter has both a `where` refinement and a default value, the refinement precedes `= default_expr` (e.g., `life: f32 where self >= 0.0 = 1.0`). Default expressions on struct fields must be pure constant/constructor expressions validated against the field's `where` predicate (enabling deterministic schema upgrades in `slime dev`).

Explicit call arguments evaluate exactly once in source order, regardless of
their labels. Omitted defaults evaluate afterward in parameter declaration
order. Evaluated values are then passed in parameter order. Supplying one
parameter twice is an error. A default can read an earlier parameter.
Named argument labels on function-value callbacks (`fn(T, U) -> R`) are
rejected with `E0309`, and cyclic omitted default expressions are rejected
with `E0301` (rather than overflowing the compiler stack).

**Status** — The [five call-order, default, callback, and borrowed-range defects](../v0.3-open-call-order.md)
recorded at `b5417a6` were fixed at `9986c29`.

A `loop` expression takes its result type from compatible `break value`
exits. A loop with no reachable exit can diverge. A `while` loop cannot
return a value through `break`. Both `assert condition, "message"` and
`assert(condition, "message")` accept a string message.

### 2.5 Patterns
```ebnf
Pattern       = OrPattern ;
OrPattern     = SinglePattern ('|' SinglePattern)* ;
SinglePattern = '_'
              | 'mut'? IDENT ('@' SinglePattern)?
              | PatternBound ('..=' PatternBound | '..' PatternBound?)?
              | ('..' | '..=') PatternBound
              | '(' (Pattern (',' Pattern)* ','?)? ')'
              | '[' (Pattern (',' Pattern)* ','?)? ']'
              | '.' IDENT PatternPayload?
              | Path PatternPayload ;
PatternBound  = Literal | '-' (INT_LIT | FLOAT_LIT) | Path ;
PatternPayload = '(' (Pattern (',' Pattern)* ','?)? ')'
              | '{' (FieldPat (',' FieldPat)* ','?)? '}' ;
FieldPat      = '..'
              | 'mut'? IDENT (':' Pattern)? ;
```

A plain `let` requires an irrefutable pattern. For a pattern that can fail,
`let … else` requires the failure block to diverge. In `if let` and
`while let` the bindings are in scope on success. A name resolved as a
constant in a pattern compares against that constant. Range bounds must be
valid for the matched type. An inclusive range requires an upper bound.

`whole @ pattern` binds the complete matched value after the inner test
succeeds. An inner binding cannot also move a non-Copy field out of that
value. See the [control-flow examples and rejection cases](../../crates/slime-lower/tests/control_patterns.rs).

---

## 3. Core Type System

### 3.1 Scalar Primitives

| Type | Representation | Notes |
| :--- | :--- | :--- |
| `bool` | 1-bit logical (1 byte in memory) | `true` / `false`; never implicitly converts to integer |
| `i8`, `i16`, `i32`, `i64`, `isize` | Signed two's complement | Default unconstrained int literal is `i32` |
| `u8`, `u16`, `u32`, `u64`, `usize` | Unsigned | `usize`/`isize` are pointer-sized (32-bit on `wasm32`, 64-bit on x86-64/ARM64) |
| `f32`, `f64` | IEEE-754 binary32 / binary64 | Default unconstrained float literal is `f32` |
| `char` | Unicode scalar value (`u32` valid range) | Not a byte |
| `str` | Borrowed UTF-8 byte slice `(ptr, len)` | Non-escaping view |
| `String` | Owned heap UTF-8 buffer | Move-only; deterministic RAII drop |
| `()` | Zero-sized unit type | Returned by statements and side-effect functions |

### 3.2 First-Class Math Types (CPU & GPU Native)

All math primitives are `@copy`, layout-stable across CPU and GPU, and map 1:1 to Naga IR vectors/matrices:

| Type | Components | Default Alias | `std430` / `std140` Alignment & Size |
| :--- | :--- | :--- | :--- |
| `vec2` / `vec2f` | 2 × `f32` | `vec2` | align 8 / 8 (size 8) |
| `vec3` / `vec3f` | 3 × `f32` | `vec3` | align 16 / 16 (size 12, padded to 16 in arrays/`std140`) |
| `vec4` / `vec4f` | 4 × `f32` | `vec4` | align 16 / 16 (size 16) |
| `vec2i`, `vec3i`, `vec4i` | 2/3/4 × `i32` | — | align 8 / 16 / 16 (size 8 / 12 / 16) |
| `vec2u`, `vec3u`, `vec4u` | 2/3/4 × `u32` | — | align 8 / 16 / 16 (size 8 / 12 / 16) |
| `mat2` | 2 × `vec2` (column-major) | — | `std430`: 8/col (size 16); `std140`: 16/col (size 32, classic GLSL rounding) |
| `mat3` | 3 × `vec3` (column-major) | — | align 16/col (size 48 padded) |
| `mat4` | 4 × `vec4` (column-major) | `mat4` | align 16/col (size 64) |

*(See [03-gpu-and-shaders.md](03-gpu-and-shaders.md#4-std140--std430-layout-rules) for full struct and array-stride layout rules.)*

Operations:
- Component-wise `+`, `-`, `*`, `/` support scalar broadcast in either operand position. The scalar must match the vector element type. Subtraction and division preserve operand order.
- Matrix-vector (`mat4 * vec4 -> vec4`) and matrix-matrix (`mat4 * mat4 -> mat4`) multiplication.
- Constructors: `vec2(x, y)`, `vec3(x, y, z)`, `vec3(v2, z)`, `vec4(x, y, z, w)`, `vec4(v2, z, w)`, `vec4(v3, w)`, `vec4(s)` (splat), `mat4.identity()`, `mat4.from_cols(c0, c1, c2, c3)`.
- Swizzling: `.x/.y/.z/.w` and `.r/.g/.b/.a` (e.g., `c.rgb`, `p.xy`, `p.yx`). Duplicate components are read-only (`p.xx` cannot be assigned).
- Built-in math methods/functions: `dot`, `cross`, `len`, `len_sq`, `normalize`, `lerp`, `clamp`, `min`, `max`, `abs`, `floor`, `ceil`, `round`, `sqrt`, `sin`, `cos`, `tan`, `atan2`, `pow`, `exp`, `log`, `log2`, `mix`, `smoothstep`, `step`.

#### Scalar math

For scalar `f32` and `f64`, all operands of a math function have the same precision. Angles are in radians. `atan2(y, x)` takes the vertical coordinate first. `log` is the natural logarithm and `log2` is the base-two logarithm. Native LLVM builds use the system math library (link with `-lm` where required). WebAssembly builds include the needed freestanding math routines. Transcendental results can differ in their last bits across libraries.

- `sqrt` preserves signed zero and returns NaN for a negative argument. Floating-point `abs` clears the sign bit. Unsigned integer `abs` leaves the value unchanged. Signed integer `abs` traps on the minimum representable value.
- `floor` rounds down, `ceil` rounds up, and `round` rounds to the nearest integer with ties away from zero. They return the input float type. The methods `x.round_i32()` and `x.trunc_i32()` round or truncate toward zero, respectively, before a checked conversion. Non-finite or out-of-range conversion results trap.
- `step(edge, x)` returns one when `x >= edge` and zero otherwise. With unequal edges, `smoothstep(a, b, x)` evaluates `t*t*(3 - 2*t)` for `t = clamp((x-a)/(b-a), 0, 1)`. Reversed edges give a descending transition. Equal edges use `step(a, x)`.

### 3.3 Built-In Compound & Standard Types

| Type | Category | Semantics |
| :--- | :--- | :--- |
| `struct` | Product type | Move-by-default; opt into `@copy` if all fields are `Copy` |
| `enum` | Tagged union | Exhaustive `match` required; supports unit, tuple, and struct variants |
| `Option<T>` | Built-in enum | `Some(T)` \| `None` — replaces `null` |
| `Result<T, E>` | Built-in enum | `Ok(T)` \| `Err(E)` — single error channel |
| `[T; N]` | Fixed array | Inline stack/struct storage; `@copy` if `T: Copy` |
| `[T]` | Slice view | Contiguous borrowed view `(ptr, len)` |
| `Range<T>` | Integer sequence | `start..end` excludes the endpoint. `start..=end` includes it. |
| `Vec<T>` | Owned growable array | Deterministic RAII drop |
| `table<T>` | First-class SoA table | Dense parallel columns + generational `Id<T>` (see [02-memory-and-tables.md](02-memory-and-tables.md)) |
| `Id<T>` | Generational handle | `@copy`, `(table_tag: u32, slot: u32, gen: u32)` |
| `Map<K, V>` | Ordered map | Insertion-order deterministic iteration & serialization |
| `Set<T>` | Ordered set | Insertion-order deterministic iteration & serialization |
| `Tape<I>` | Recorded input stream | Immutable indexed input sequence (see [04-capabilities-and-worlds.md](04-capabilities-and-worlds.md)) |
| `Run<W, I>` | Recorded execution | Initial state, tape, pinned metadata, query/branch API |
| `Branch<W, I, P>` | Mutable experiment | Private fork of a `Run` with optional typed `@params` `P` |

A range can be stored, passed to a function or used directly in a loop. If the start exceeds the end, the sequence is empty. Calling `.rev()` reverses the current sequence. Calling `.step_by(n)` keeps its first element and then every nth element. A zero or negative step traps with `InvalidRefinement`. Adapter order matters. For example, `(0..8).step_by(3).rev()` yields 6, 3, 0 while `(0..8).rev().step_by(3)` yields 7, 4, 1.

### 3.4 Numeric Conversions & Checked Overflow
- **No implicit numeric widening or narrowing.** `i32` and `u32`, or `i32` and `f32`, never mix implicitly.
- **Explicit conversion methods:**
  - Integer conversions such as `.to_i32()`, `.to_u32()`, `.to_i64()`, `.to_u64()` and `.to_usize()` trap with `IntegerOverflow` when the destination cannot represent the value. Integer-to-float conversions `.to_f32()` and `.to_f64()` round directly to the requested IEEE format.
  - For any integer destination `T`, `T.try_from(x)` returns `Some(value)` when the integer fits and `None` otherwise. For example, `u8.try_from(256u32)` returns `None`.
  - The integer methods `.count_ones()`, `.leading_zeros()` and `.trailing_zeros()` return `u32` counts over the declared bit width. Both zero counts return the full width for zero. The methods `.rotate_left(n)` and `.rotate_right(n)` take a `u32` count modulo that width.
  - On the CPU, `f32` and `f64` values support `.to_u32()`. Inputs in `[0, 2^32)` truncate toward zero. Both signed zeros produce zero. Other inputs, including negative fractions, infinities and NaNs, trap with `IntegerOverflow`. GPU shaders use the target shader conversion and must keep inputs in range.
  - Floating-point `.to_bits()` preserves the exact IEEE representation as `u32` for `f32` and `u64` for `f64`.
  - Explicit lossy/truncating conversions: `.trunc_i32()`, `.round_i32()`, `.clamp_u8()`, `.wrap_u8()`.
- **Checked arithmetic everywhere:**
  - `+`, `-`, `*`, `/`, `%`, and unary `-` on integer types **always trap on overflow or division/modulo by zero** in both debug and release builds (deterministic trap codes in release, source spans in dev/VM).
  - Compound assignments check the same operations at the declared width before writing the result. Unsigned negation of a variable uses checked subtraction from zero.
  - Shifts `<<` and `>>` take a `u32` count and trap when the count reaches or exceeds the declared width. A valid left shift discards bits above that width. Right shift sign-extends signed operands and zero-extends unsigned operands.
  - Explicit wrapping methods: `.wrapping_add`, `.wrapping_sub`, `.wrapping_mul`, `.wrapping_neg`, `.wrapping_shl`, `.wrapping_shr`.
    The wrapping shifts take a `u32` count and reduce it modulo the declared bit width of the receiver.
  - Explicit saturating methods: `.saturating_add`, `.saturating_sub`, `.saturating_mul`.
  - Explicit fallible methods (returning `Option<T>`): `.checked_add`, `.checked_sub`, `.checked_mul`, `.checked_div`, `.checked_rem`.
    These return `Some(result)` on success and `None` on overflow or a zero divisor. Both signed division and remainder return `None` for the minimum signed value and a divisor of −1.
- **Bounds checking:** Indexing `a[i]` traps if `i >= a.len()` unless range analysis proves safety (in which case the compiler may elide the redundant check). Use `.get(i) -> Option<T>` for non-trapping access.

### 3.5 Generics & Traits
- A struct literal infers generic arguments from its fields and the expected type. The compiler shares a layout for all uses of the same concrete instance. Distinct types such as `B<u8>` and `B<u32>` retain their declared field widths in native storage. For C and WebAssembly exports, expose a named non-generic record or scalar signature. Generic records can be used inside the exported function.
- Generic functions, structs, enums, traits, and `impl` blocks are statically monomorphized (zero vtable overhead in v0.1).
- Built-in marker/core traits: `Copy`, `Eq`, `Ord`, `Hash`, `Default`, `Display`, `Debug`.
- Applying `@copy` to a struct or enum validates that every field/payload type implements `Copy` and generates the `Copy` implementation automatically.
- No dynamic trait objects (`dyn Trait`) in v0.1; use enums for closed sum types and generics for static polymorphism.

### 3.6 Pattern Matching & Exhaustiveness
- `match` is an expression; all arms must unify to a single type (or diverge via `return`/`break`/`continue`).
- The compiler verifies **exhaustiveness** (every reachable constructor must be covered) and warns on **unreachable arms**.
- Pattern guards (`if expr`) do not contribute to exhaustiveness coverage.
- Enum variant shorthand (`.Space`, `.Some(x)`) works anywhere the expected enum type is known.

### 3.7 Single Error Channel (`Result<T, E>` & `?`)
Slime has **exactly one error channel**: `Result<T, E>` (plus `Option<T>` for absence). There is **no `fails` effect syntax** and **no exceptions**.

- The postfix `?` operator unwraps `Ok(v)` / `Some(v)` and returns early with `Err(e)` / `None` from the enclosing function (or fails the enclosing `test` block with diagnostic context).
- Inside `fn foo() -> Result<T, E>`, `expr?` accepts `Result<U, E>` (or any `Err(e2)` convertible via `From<E2>`).
- Inside `fn bar() -> Option<T>`, `expr?` accepts `Option<U>`.
- `test "name" { ... }` provides an implicit error-propagation context so `let run = replay("x.tape")?` fails the test cleanly on `Err`.

### 3.8 Lightweight Refinements (`where` + `.check`)
- Struct fields and function parameters may declare simple predicates using `where`:
  ```slime
  @copy
  struct Particle {
      pos: vec2,
      life: f32 where self >= 0.0,
  }
  ```
- During MIR verification, range/interval analysis attempts to prove `where` predicates statically (and eliminate redundant checks).
- When a predicate cannot be proved statically, the compiler inserts a deterministic check at construction/mutation boundaries—**lack of a proof never erases a required check**.
- Untrusted/external data enters refined types via `T.check(value) -> Result<T, CheckError>`.

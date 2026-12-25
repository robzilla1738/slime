# Slime Specification — 01 · Grammar and Type System (v0.4)

---

## 1. Lexical Structure

Source files are UTF-8 `.slime` modules.

### 1.1 Comments & Whitespace
- Horizontal whitespace (`' '`, `'\t'`, `'\r'`) separates tokens. Newlines (`'\n'`) terminate statements per §1.6.
- Line comments: `// ...`; doc comments: `/// ...` (item) and `//! ...` (module).
- Block comments: `/* ... */`, supporting arbitrary nesting.

### 1.2 Identifiers & Keywords
Identifiers match ASCII `[A-Za-z_][A-Za-z0-9_]*` excluding reserved keywords. `_` is a wildcard pattern, not a readable binding.

Unchanged since v0.2, Slime has **34 reserved keywords**:

```text
assert      break       capability  const       continue    else
enum        extern      false       fn          for         if
impl        in          let         loop        match       mod
mut         needs       provide     pub         return      self
Self        struct      take        test        trait       true
type        use         where       while
```

There is no `fails`, `null`, `nil`, `unsafe`, `try`, `catch`, `throw`, `class`, `extends`, or `as` keyword. Built-in type constructors (`table`, `columns`, `gpu_buf`, `gpu_columns`), console output functions (`print`, `println`), and `@`-attributes (`@world`, `@copy`, `@linear`, `@gpu`, `@no_alloc`, `@workgroup_var`, `@workgroup_size`, `@export`, `@budget`, `@step`, `@render`, `@params`) are not keywords.

### 1.3 Literals
- **Integer (`INT_LIT`):** decimal, `0x` hex, `0o` octal, `0b` binary, with `_` separators and optional suffix (`i8 i16 i32 i64 isize u8 u16 u32 u64 usize`). Unsuffixed literals infer from context and default to `i32`. Out-of-range literals (including directly negated forms such as `-128i8` vs `128i8`) fail with `E0319`. `isize`/`usize` bounds match pointer width (32-bit on `wasm32`, 64-bit on native). Fixed array lengths must fit in `u32` (`E0320`). Digits before `..` or `.IDENT` do not lex as floats.
- **Float (`FLOAT_LIT`):** `[0-9_]+ '.' [0-9_]+ ([eE][+-]?[0-9_]+)? ('f32'|'f64')?` or scientific notation without dot. Trailing-dot floats (`1.`) are illegal. Unsuffixed floats default to `f32`.
- **String / Raw / Char / Bool:** `"..."` (escapes `\n \r \t \\ \" \' \0 \xHH \u{H+}`), `r"..."` / `r#"..."#`, `'c'` (Unicode scalar `char`), `true`, `false`.

### 1.4 Punctuation & Precedence
```text
Delimiters:   (  )  {  }  [  ]  ,  :  ;  .  @  ?
Arrows/Range: ->   =>   ..   ..=
Operators:    + - * / %   ~ & | ^ << >>   ! && ||   == != < <= > >=
Assign:       =  +=  -=  *=  /=  %=  &=  |=  ^=  <<=  >>=
```
- **No `::` separator** (`E0008`). Use `.` for module paths, associated functions, and enum variants (`Option.None`, `columns.<Particle>.new()`).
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

ModDecl       = 'mod' IDENT ';'? ;
UseDecl       = 'use' Path ('.' '{' UseTree (',' UseTree)* ','? '}' | '.*')? ';'? ;
UseTree       = IDENT ('.' UseTree)? ;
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
                ('->' Attr* Type)? ('needs' '{' Path (',' Path)* ','? '}')? WhereClause? ;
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
              | ProvideExpr | 'return' Expr? | 'break' Expr? | 'continue' ;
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
ProvideExpr   = 'provide' '{' (Expr (',' Expr)* ','?)? '}' Block ;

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
- Embedded standard-library modules resolve via standalone `use std.<mod>.*` or `use std.<mod>.{...}` across CLI, package, and `slime-wasm` builds (embedded `test` blocks are stripped). Unresolved `use` declarations fail with `E0211`.

---

## 3. Core Type System

### 3.1 Scalars & Math Types
| Type | Representation / Notes |
| :--- | :--- |
| `bool`, `char`, `()` | 1-byte logical, Unicode scalar, zero-sized unit |
| `i8..i64`, `isize`, `u8..u64`, `usize` | Two's complement; `isize`/`usize` are pointer-width (`wasm32`: 32-bit, native: 64-bit) |
| `f32`, `f64` | IEEE-754 binary32 / binary64 (`f32` default) |
| `str` / `String` | Borrowed UTF-8 view / owned heap UTF-8 buffer (move-only, RAII drop) |
| `vec2/3/4[i\|u]` | `@copy` CPU/GPU math vectors; `vec2` align 8, `vec3`/`vec4` align 16 (`vec3` padded to 16 in arrays/`std140`) |
| `mat2`, `mat3`, `mat4` | Column-major `@copy` matrices (`mat2`: `std430` 16 B / `std140` 32 B; `mat3`: 48 B; `mat4`: 64 B) |

Vector/matrix math supports component-wise `+ - * /` with scalar broadcast, matrix multiply, swizzles (`.xy`, `.rgb`; duplicate swizzles like `p.xx` are read-only, `E0306`), and built-ins `dot cross len len_sq normalize lerp clamp min max abs floor ceil round sqrt sin cos tan atan2 pow exp log log2 mix smoothstep step`. Scalar float functions require matching precision; signed integer `abs` traps on minimum value.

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
- No implicit widening/narrowing. `.to_i32()`, `.to_u32()`, `.to_i64()`, `.to_u64()`, `.to_usize()` trap with `OVERFLOW` if out of range; `T.try_from(x)` returns `Option<T>`. `.to_bits()` exposes IEEE-754 bits (`u32` for `f32`, `u64` for `f64`), and `f32.from_bits(u32)` / `f64.from_bits(u64)` bitcast back losslessly (preserving `-0.0`, subnormals, infinities, and NaN payloads). Bit helpers: `.count_ones()`, `.leading_zeros()`, `.trailing_zeros()`, `.rotate_left(n)`, `.rotate_right(n)`.
- `+ - * / %`, unary `-`, and compound assignments **trap on overflow/div-zero in debug and release**. Shifts `<<`/`>>` trap if shift `>= bit_width`.
- Explicit alternatives: `.wrapping_add/sub/mul/neg/shl/shr`, `.saturating_add/sub/mul`, `.checked_add/sub/mul/div/rem -> Option<T>`.
- Indexing `a[i]` traps with `BOUNDS` if out of range unless LLVM `ScalarEvolution` proves safety; `.get(i)` returns `Option<T>`.

### 3.4 Generics, Const Generics & Trait Methods
- Functions, structs, enums, traits, and `impl` blocks monomorphize statically (no `dyn Trait` in v0.4). Unused generic specializations are reclaimed by reference-counted MIR GC during incremental edits.
- **Generic trait method calls:** Inside bounded generic functions, structs, and `impl` blocks (`fn f<T: Trait>(x: T)`, multi-bounds `T: A + B`, `where T: A + B`, and supertraits `trait Sub: Base`), instance calls `x.method(...)` (`self`, `mut self`, `take self`) and associated calls `T.assoc(...)` type-check with `Self -> T` substitution and propagate across chained generic calls. Unsatisfied bounds fail with `E0318` (naming the concrete type and missing trait), ambiguous methods across active bounds fail with `E0317`, and methods absent from active bounds fail with `E0310`.
- **Const integer generic parameters (`const N: usize`):** parameterize fixed array lengths `[T; N]` across structs and functions. Only integer literals and forwarded `const N` parameters are permitted in v0.4 (no arbitrary type-level arithmetic expressions). Concrete `@export` signatures must use concrete non-generic types (`E0611`).
- Built-in marker traits: `Copy`, `Eq`, `Ord`, `Hash`, `Default`, `Display`, `Debug`.

### 3.5 Built-In Console Output (`print` / `println`)
- Built-in functions `print(val)`, `println(val)`, and zero-arg `println()` write UTF-8 text to stdout (native POSIX `write(1, ...)` with stack formatting; `env.__slime_print_str(ptr, len)` on `wasm32`; captured in `Vm::stdout()` / `slime run --json` `"stdout"`).
- Supported argument types: `str`, `String` (borrowed, non-consuming), `bool` (`true`/`false`), all signed/unsigned integers (`i8..i64`, `isize`, `u8..u64`, `usize`), `f32`, and `f64`. Unsupported types fail with `E0302`; invalid arity or named labels fail with `E0309`.
- Rejected statically inside `@no_alloc` (`E_ALLOC_IN_NO_ALLOC`) and `@gpu` (direct or transitive, including via method calls, `E_GPU_EFFECT`). Unused `print`/`println` emits zero runtime helpers or imports.

### 3.6 Exhaustive `match`, Single Error Channel & Refinements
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

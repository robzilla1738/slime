//! Typed whole-program generator and independent per-program oracles.

use crate::model::{render_program, Program, Section, SectionKind};
use crate::num::build_numeric_probe;
use crate::rng::Rng;

const ASCII_WORDS: &[&str] = &[
    "alpha", "bravo", "cedar", "delta", "ember", "flint", "grove", "harbor", "iris", "jade",
    "kelp", "lumen", "maple", "north", "onyx", "pearl", "quill", "ridge", "sage", "topaz",
];

fn ascii_word(rng: &mut Rng) -> String {
    (*rng.pick(ASCII_WORDS)).to_owned()
}

pub(crate) fn fill(template: &str, pairs: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (key, value) in pairs {
        out = out.replace(key, value);
    }
    out
}

pub(crate) fn value_section(
    name: &str,
    features: &[&'static str],
    items: String,
    function: &str,
    value: i64,
) -> Section {
    Section {
        name: name.to_owned(),
        features: features.to_vec(),
        items,
        kind: SectionKind::Value {
            function: function.to_owned(),
            value,
        },
    }
}

// ---------------------------------------------------------------------------
// Ownership, moves, copy, clone, linear resources
// ---------------------------------------------------------------------------

fn ownership_section(rng: &mut Rng) -> Section {
    let a = rng.range_i32(-40, 40);
    let b = rng.range_i32(-40, 40);
    let word = ascii_word(rng);
    let suffix = ascii_word(rng);
    let label = ascii_word(rng);
    let x = rng.range_i32(-100, 100);
    let y = rng.range_i32(-100, 100);
    let thing_text = ascii_word(rng);
    let n = rng.range_i32(1, 50);
    let delta = rng.range_i32(1, 20);
    let token_id = rng.range_i64(-500, 500);

    let items = fill(
        r#"@copy
struct OwnCPair { a: i32, b: i32 }

@derive(Clone, PartialEq)
struct OwnBundle { label: String, vals: Vec<i32> }

struct OwnThing { text: String, n: i32 }

@linear
struct OwnToken { id: i64 }

impl OwnToken {
    fn consume(take self) -> i64 {
        let OwnToken { id } = self
        id * 2i64 + 1i64
    }
}

fn own_take_text(take s: String) -> i32 { s.len().to_i32() }

fn own_bump(mut t: OwnThing) -> i32 {
    t.n += %DELTA%
    t.n
}

fn own_make_text(p: i32, q: i32) -> String {
    let mut s = String.from("%WORD%")
    s.push_str("%SUFFIX%")
    s.push_str(p.to_string())
    s.push_str(q.to_string())
    s
}

fn own_probe() -> i64 {
    let p = OwnCPair { a: %A%, b: %B% }
    let q = p
    let copy_score = (q.a + q.b + p.a * 3 + p.b).to_i64()
    let raw = String.from("%WORD%")
    let moved = raw
    let moved_len = moved.len().to_i32()
    let taken = own_take_text(take moved)
    let built = own_make_text(%A%, %B%)
    let view = built.as_str()
    let view_len = view.len().to_i32()
    let mut owned = built
    owned.clear()
    let after_clear = owned.len().to_i32()
    let mut bundle = OwnBundle { label: String.from("%LABEL%"), vals: Vec.new() }
    bundle.vals.push(%X%)
    bundle.vals.push(%Y%)
    let mut cloned = bundle.clone()
    let same = if bundle == cloned { 1i32 } else { 0i32 }
    cloned.label.push_str("!")
    let diff = if bundle == cloned { 0i32 } else { 1i32 }
    let thing = OwnThing { text: String.from("%THING%"), n: %N% }
    let mut thing = thing
    let bumped = own_bump(mut thing)
    let thing_score = thing.n + thing.text.len().to_i32()
    let tok = OwnToken { id: %TOKEN%i64 }
    let tok_out = tok.consume()
    let mut total = copy_score
    total = total + (moved_len + taken + view_len + after_clear + same + diff + thing_score).to_i64()
    total = total + bumped.to_i64() + tok_out
    let _ = view_len
    total
}
"#,
        &[
            ("%A%", &format!("{a}i32")),
            ("%B%", &format!("{b}i32")),
            ("%WORD%", &word),
            ("%SUFFIX%", &suffix),
            ("%LABEL%", &label),
            ("%X%", &format!("{x}i32")),
            ("%Y%", &format!("{y}i32")),
            ("%THING%", &thing_text),
            ("%N%", &format!("{n}i32")),
            ("%DELTA%", &format!("{delta}i32")),
            ("%TOKEN%", &token_id.to_string()),
        ],
    );
    let copy_score = i64::from(
        a.wrapping_add(b)
            .wrapping_add(a.wrapping_mul(3))
            .wrapping_add(b),
    );
    let built = format!("{word}{suffix}{a}{b}");
    // copy_score + (moved_len+taken+view_len+after_clear+same+diff+thing_score) + bumped + tok_out
    let value = copy_score
        + i64::from(
            word.len() as i32
                + word.len() as i32
                + built.len() as i32
                + 1
                + 1
                + (n + delta)
                + thing_text.len() as i32,
        )
        + i64::from(n + delta)
        + (token_id * 2 + 1);
    value_section(
        "own",
        &[
            "own.copy_struct",
            "own.move_string",
            "own.take_param",
            "own.return_owned",
            "own.clone_derive",
            "own.mut_inout",
            "own.linear_consume",
            "own.last_use",
        ],
        items,
        "own_probe",
        value,
    )
}

// ---------------------------------------------------------------------------
// Views, slices, spans, Owned, Vec place indexing
// ---------------------------------------------------------------------------

fn views_section(rng: &mut Rng) -> Section {
    let d0 = rng.range_i32(-30, 30);
    let d1 = rng.range_i32(-30, 30);
    let d2 = rng.range_i32(-30, 30);
    let d3 = rng.range_i32(-30, 30);
    let q0 = rng.range_i32(1, 20);
    let q1 = rng.range_i32(1, 10);
    let extra = rng.range_i32(1, 15);
    let first = ascii_word(rng);
    let second = ascii_word(rng);
    let header = ascii_word(rng);
    let body = ascii_word(rng);
    let vq0 = rng.range_i32(-50, 50);
    let vq1 = rng.range_i32(-50, 50);
    let vq2 = rng.range_i32(-50, 50);

    let items = fill(
        r#"view struct ViewPair { first: str, second: str }

view struct ViewTok { kind: i32, text: str, span: StrSpan }

struct ViewProduct { name: String, qty: i32 }
struct ViewStock { product: ViewProduct, extra: i32 }
struct ViewItem { name: String, qty: i32 }

fn view_label(s: String) -> str from s { s.as_str() }

fn view_read(s: String) -> str from s { s.as_str() }

fn view_split(src: str) -> ViewPair {
    match src.split_once(":") {
        .Some(pair) => ViewPair { first: pair.0, second: pair.1 },
        .None => ViewPair { first: src, second: "" },
    }
}

fn view_make_tok(src: str) -> ViewTok {
    ViewTok { kind: 2i32, text: src, span: src.span_of(src) }
}

fn views_probe() -> i64 {
    let text = String.from("%FIRST%:%SECOND%")
    let label = view_label(text)
    let label_len = label.len().to_i32()

    let mut data = [%D0%, %D1%, %D2%, %D3%]
    let slice = data.as_slice()
    let shared_sum = slice[0usize] + slice[1usize] + slice[2usize] + slice[3usize]
    let mut window = data.as_mut_slice()
    window[1usize] = %D1% + 5i32
    let window_value = window[1usize]
    let mut_slice_score = window_value + data[1usize]

    let mut stock = ViewStock {
        product: ViewProduct { name: String.from("tea"), qty: %Q0% },
        extra: %EXTRA%,
    }
    let name = view_read(stock.product.name)
    stock.product.qty += %Q1%
    let name_len = name.len().to_i32()
    stock.extra += 2i32
    let field_score = stock.product.qty + stock.extra + name_len

    let raw = String.from("%HEADER%:%BODY%")
    let owned = Owned.parse(raw, |src| view_split(src))
    let pair = owned.view()
    let raw_s = owned.raw_str()
    let h_span = raw_s.span_of(pair.first)
    let h_slice = raw_s.slice(h_span)
    let span_score = pair.first.len().to_i32() + pair.second.len().to_i32()
        + h_span.len.to_i32() + h_slice.len().to_i32() + h_span.start.to_i32()
    let tok_raw = String.from("%BODY%")
    let tok = view_make_tok(tok_raw.as_str())
    let tok_score = tok.kind + tok.span.len.to_i32() + tok.span.start.to_i32()

    let mut items: Vec<ViewItem> = Vec.new()
    items.push(ViewItem { name: String.from("%FIRST%"), qty: %VQ0% })
    items.push(ViewItem { name: String.from("%SECOND%"), qty: %VQ1% })
    let got0 = match items.get(0usize) { .Some(it) => it.qty, .None => -1000i32 }
    match items.get_mut(1usize) {
        .Some(mut it) => { it.qty += 2i32 },
        .None => {},
    }
    items[0usize].qty += 3i32
    match items.first_mut() {
        .Some(mut it) => { it.name.push_str("!") },
        .None => {},
    }
    let place_score = items[0usize].qty + items[1usize].qty
        + items[0usize].name.len().to_i32() + got0
    items.push(ViewItem { name: String.from("%FIRST%"), qty: %VQ2% })
    let final_len = items.len().to_i32()

    (label_len + shared_sum + mut_slice_score + field_score + span_score + tok_score
        + place_score + final_len).to_i64()
}
"#,
        &[
            ("%FIRST%", &first),
            ("%SECOND%", &second),
            ("%D0%", &format!("{d0}i32")),
            ("%D1%", &format!("{d1}i32")),
            ("%D2%", &format!("{d2}i32")),
            ("%D3%", &format!("{d3}i32")),
            ("%Q0%", &format!("{q0}i32")),
            ("%Q1%", &format!("{q1}i32")),
            ("%EXTRA%", &format!("{extra}i32")),
            ("%HEADER%", &header),
            ("%BODY%", &body),
            ("%VQ0%", &format!("{vq0}i32")),
            ("%VQ1%", &format!("{vq1}i32")),
            ("%VQ2%", &format!("{vq2}i32")),
        ],
    );
    let label = format!("{first}:{second}");
    let label_len = label.len() as i32;
    let shared_sum = d0.wrapping_add(d1).wrapping_add(d2).wrapping_add(d3);
    let new_d1 = d1 + 5;
    let mut_slice_score = new_d1 + new_d1;
    let field_score = (q0 + q1) + (extra + 2) + 3;
    let raw = format!("{header}:{body}");
    let span_score =
        header.len() as i32 + body.len() as i32 + header.len() as i32 + header.len() as i32;
    let tok_score = 2 + body.len() as i32;
    let place_score = (vq0 + 3) + (vq1 + 2) + (first.len() as i32 + 1) + vq0;
    let value = i64::from(
        label_len
            + shared_sum
            + mut_slice_score
            + field_score
            + span_score
            + tok_score
            + place_score
            + 3,
    );
    let _ = raw;
    value_section(
        "views",
        &[
            "view.str_return",
            "view.slice",
            "view.mut_slice",
            "view.field_loan",
            "view.struct_span",
            "view.owned_parse",
            "view.vec_place",
        ],
        items,
        "views_probe",
        value,
    )
}

// ---------------------------------------------------------------------------
// Closures
// ---------------------------------------------------------------------------

fn closures_section(rng: &mut Rng) -> Section {
    let v = rng.range_i32(2, 20);
    let offset = rng.range_i32(5, 30);
    let v1 = rng.range_i32(1, 15);
    let v2 = rng.range_i32(1, 15);
    let hits = rng.range_i32(1, 10);
    let base = rng.range_i32(20, 60);
    let v3 = rng.range_i32(1, 12);
    let p0 = rng.range_i32(-100, 100);
    let p1 = rng.range_i32(-100, 100);
    let p2 = rng.range_i32(-100, 100);
    let k = rng.range_i32(1, 20);
    let v4 = rng.range_i32(1, 25);
    let start = rng.range_i32(10, 50);

    let items = fill(
        r#"fn clos_apply(f: fn(i32) -> i32, x: i32) -> i32 { f(x) }

fn clos_make_adder(k: i32) -> Fn(i32) -> i32 { |x| x + k }

fn clos_make_counter(start: i32) -> FnMut(i32) -> i32 {
    let mut acc = start
    |delta| {
        acc = acc + delta
        acc
    }
}

fn clos_probe() -> i64 {
    let double = |x: i32| -> i32 { x * 2i32 }
    let double2 = double
    let r1 = double(21i32)
    let r2 = double2(%V%)
    let r3 = clos_apply(double, %V1%)

    let mut offset: i32 = %OFFSET%
    let add = |x: i32| x + offset
    offset = offset + 100i32
    let r5 = add(%V2%)

    let tag = String.from("hi")
    let tag_add = |x: i32| x + tag.len().to_i32()
    let r6 = tag_add(%V2%)

    let mut hits: i32 = %HITS%
    let bump = |d: i32| { hits += d; hits }
    let a1 = bump(3i32)
    let a2 = bump(4i32)
    let after_hits = hits

    let base: i32 = %BASE%
    let outer = |x: i32| {
        let inner = |y: i32| y + x + base
        inner(3i32)
    }
    let r9 = outer(%V3%)

    let mut nums: Vec<i32> = Vec.new()
    nums.push(%P0%)
    nums.push(%P1%)
    nums.push(%P2%)
    let mut comps = 0i32
    let cmp = |x: i32, y: i32| {
        comps += 1i32
        x < y
    }
    nums.sort_by(cmp)
    let sorted_first = nums[0usize]

    let adder = clos_make_adder(%K%)
    let r8 = adder(%V4%)
    let mut counter = clos_make_counter(%START%)
    let c1 = counter(3i32)
    let c2 = counter(4i32)

    (r1 + r2 + r3 + r5 + r6 + a1 + a2 + after_hits + r9 + sorted_first + r8 + c1 + c2).to_i64()
}
"#,
        &[
            ("%V%", &format!("{v}i32")),
            ("%V1%", &format!("{v1}i32")),
            ("%V2%", &format!("{v2}i32")),
            ("%V3%", &format!("{v3}i32")),
            ("%V4%", &format!("{v4}i32")),
            ("%OFFSET%", &format!("{offset}i32")),
            ("%HITS%", &format!("{hits}i32")),
            ("%BASE%", &format!("{base}i32")),
            ("%P0%", &format!("{p0}i32")),
            ("%P1%", &format!("{p1}i32")),
            ("%P2%", &format!("{p2}i32")),
            ("%K%", &format!("{k}i32")),
            ("%START%", &format!("{start}i32")),
        ],
    );
    let r1 = 42i32;
    let r2 = v.wrapping_mul(2);
    let r3 = v1.wrapping_mul(2);
    let r5 = v2.wrapping_add(offset);
    let r6 = v2.wrapping_add(2);
    let a1 = hits + 3;
    let a2 = a1 + 4;
    let after_hits = a2;
    let r9 = 3 + v3 + base;
    let sorted_first = [p0, p1, p2].into_iter().min().unwrap_or(0);
    let r8 = v4.wrapping_add(k);
    let c1 = start + 3;
    let c2 = c1 + 4;
    let value =
        i64::from(r1 + r2 + r3 + r5 + r6 + a1 + a2 + after_hits + r9 + sorted_first + r8 + c1 + c2);
    value_section(
        "closures",
        &[
            "closure.non_capture",
            "closure.imm_capture",
            "closure.mut_capture",
            "closure.nested",
            "closure.hof",
            "closure.stored_fn",
        ],
        items,
        "clos_probe",
        value,
    )
}

// ---------------------------------------------------------------------------
// Generics and traits
// ---------------------------------------------------------------------------

fn generics_section(rng: &mut Rng) -> Section {
    let v1 = rng.range_i32(-500, 500);
    let v2 = rng.range_i64(-9000, 9000);
    let v3 = rng.range_i32(-50, 50);
    let v4 = rng.range_i32(-50, 50);
    let v5 = rng.range_i32(-100, 100);
    let v6 = rng.range_i32(-1000, 1000);
    let v7 = rng.range_i32(-20, 20);
    let v8 = rng.range_i32(-200, 200);
    let flag = rng.chance(1, 2);
    let v9 = rng.range_i32(1, 9);

    let items = fill(
        r#"@copy
struct GenPair<T> { left: T, right: T }

@copy
struct GenBlock<const N: usize> { buf: [i32; N], head: usize }

fn gen_identity<T>(x: T) -> T { x }

fn gen_pick<T: Copy>(a: T, b: T, first: bool) -> T {
    if first { a } else { b }
}

fn gen_first<T: Copy>(pair: GenPair<T>) -> T { pair.left }

fn gen_safe_div(a: i32, b: i32) -> Result<i32, i32> {
    if b == 0i32 { Err(-7i32) } else { Ok(a / b) }
}

fn gen_use_q(a: i32, b: i32) -> Result<i32, i32> {
    let q = gen_safe_div(a, b)?
    Ok(q + 3i32)
}

fn gen_some(x: i32) -> Option<i32> { Some(x) }

fn gen_none() -> Option<i32> { None }

fn generic_probe() -> i64 {
    let a = gen_identity(%V1%)
    let b = gen_identity(%V2%)
    let c = gen_pick(%V3%, %V4%, %FLAG%)
    let p1 = GenPair { left: %V3%, right: %V4% }
    let p2 = GenPair { left: %V1%, right: %V5% }
    let f1 = gen_first(p1)
    let f2 = gen_first(p2)
    let mut block = GenBlock { buf: [1i32, 2i32, 3i32, 4i32], head: 0usize }
    block.buf[1usize] = %V5%
    block.head += 2usize
    let block_score = block.buf[1usize] + block.head.to_i32()
    let opt = gen_some(%V7%)
    let opt_value = match opt { .Some(x) => x, .None => -999i32 }
    let none_value = match gen_none() { .Some(x) => x, .None => 77i32 }
    let q_ok = match gen_use_q(%V6%, %V9%) { .Ok(x) => x, .Err(e) => e }
    let q_err = match gen_use_q(%V8%, 0i32) { .Ok(x) => x, .Err(e) => e }
    (a.to_i64() + b + f1.to_i64() + f2.to_i64() + block_score.to_i64()
        + opt_value.to_i64() + none_value.to_i64() + q_ok.to_i64() + q_err.to_i64() + (c * 2).to_i64())
}
"#,
        &[
            ("%V1%", &format!("{v1}i32")),
            ("%V2%", &format!("{v2}i64")),
            ("%V3%", &format!("{v3}i32")),
            ("%V4%", &format!("{v4}i32")),
            ("%V5%", &format!("{v5}i32")),
            ("%V6%", &format!("{v6}i32")),
            ("%V7%", &format!("{v7}i32")),
            ("%V8%", &format!("{v8}i32")),
            ("%V9%", &format!("{v9}i32")),
            ("%FLAG%", if flag { "true" } else { "false" }),
        ],
    );
    let a = v1;
    let b = v2;
    let c = if flag { v3 } else { v4 };
    let f1 = v3;
    let f2 = v1;
    let block_score = v5 + 2;
    let opt_value = v7;
    let none_value = 77i32;
    let q_ok = v6 / v9 + 3;
    let q_err = -7i32;
    let value = i64::from(a)
        + b
        + i64::from(f1)
        + i64::from(f2)
        + i64::from(block_score)
        + i64::from(opt_value)
        + i64::from(none_value)
        + i64::from(q_ok)
        + i64::from(q_err)
        + i64::from(c.wrapping_mul(2));
    value_section(
        "generics",
        &[
            "generic.fn",
            "generic.struct",
            "generic.enum",
            "generic.const",
        ],
        items,
        "generic_probe",
        value,
    )
}

fn traits_section(rng: &mut Rng) -> Section {
    let unit = rng.range_i32(1, 20);
    let qty = rng.range_i32(1, 12);
    let big_unit = rng.range_i32(1, 30);
    let big_qty = rng.range_i32(1, 9);
    let x = rng.range_i32(1, 40);
    let y = rng.range_i32(1, 40);

    let items = fill(
        r#"trait Price {
    fn cents(self) -> i32
}

trait Bonus {
    fn bonus(self) -> i32
}

trait Add {
    fn add(self, rhs: Self) -> Self
}

trait TrSpecial: Price {
    fn extra(self) -> i32
}

@copy
struct TrItem { unit: i32, qty: i32 }

@copy
struct TrBig { unit: i32, qty: i32 }

impl Price for TrItem {
    fn cents(self) -> i32 { self.unit * self.qty }
}

impl Bonus for TrItem {
    fn bonus(self) -> i32 { 5i32 }
}

impl Price for TrBig {
    fn cents(self) -> i32 { self.unit * self.qty + 1i32 }
}

impl Add for TrItem {
    fn add(self, rhs: TrItem) -> TrItem {
        TrItem { unit: self.unit + rhs.unit, qty: self.qty + rhs.qty }
    }
}

impl TrSpecial for TrItem {
    fn extra(self) -> i32 { 7i32 }
}

fn tr_apply<T: Price>(x: T) -> i32 { x.cents() }

fn tr_multi<T: Price + Bonus>(x: T) -> i32 { x.cents() + x.bonus() }

fn tr_special_call<T: TrSpecial>(x: T) -> i32 { x.cents() + x.extra() }

fn tr_borrowed(x: dyn Price) -> i32 { x.cents() }

fn traits_probe() -> i64 {
    let item = TrItem { unit: %UNIT%, qty: %QTY% }
    let direct = item.cents()
    let generic = tr_apply(item)
    let multi = tr_multi(item)
    let special = tr_special_call(item)
    let borrowed = tr_borrowed(item)
    let big = TrBig { unit: %BUNIT%, qty: %BQTY% }
    let big_generic = tr_apply(big)
    let boxed: Box<dyn Price> = Box.new(item)
    let boxed_val = boxed.cents()
    let left = TrItem { unit: %X%, qty: 1i32 }
    let right = TrItem { unit: %Y%, qty: 2i32 }
    let added = left + right
    let add_score = added.unit + added.qty * 10i32
    (direct + generic + multi + special + borrowed + big_generic + boxed_val + add_score).to_i64()
}
"#,
        &[
            ("%UNIT%", &format!("{unit}i32")),
            ("%QTY%", &format!("{qty}i32")),
            ("%BUNIT%", &format!("{big_unit}i32")),
            ("%BQTY%", &format!("{big_qty}i32")),
            ("%X%", &format!("{x}i32")),
            ("%Y%", &format!("{y}i32")),
        ],
    );
    let cents = unit.wrapping_mul(qty);
    let multi = cents + 5;
    let special = cents + 7;
    let big = big_unit.wrapping_mul(big_qty) + 1;
    let added_unit = x + y;
    let added_qty = 3;
    let value = i64::from(
        cents + cents + multi + special + cents + big + cents + added_unit + added_qty * 10,
    );
    value_section(
        "traits",
        &[
            "trait.method",
            "trait.generic_bound",
            "trait.dyn",
            "trait.box_dyn",
        ],
        items,
        "traits_probe",
        value,
    )
}

fn shared_section(rng: &mut Rng) -> Section {
    let a = rng.range_i32(-200, 200);
    let b = rng.range_i32(-200, 200);
    let items = fill(
        r#"@copy
struct ShConfig { bias: i32, scale: i32 }

fn shared_probe() -> i64 {
    let base = ShConfig { bias: %A%, scale: %B% }
    let s1 = Shared.new(base)
    let s2 = s1.clone()
    let rc = s1.ref_count().to_i64()
    let v = s2.get()
    (v.bias.to_i64() * 100i64 + v.scale.to_i64()) * rc
}
"#,
        &[("%A%", &format!("{a}i32")), ("%B%", &format!("{b}i32"))],
    );
    let expected = (i64::from(a) * 100 + i64::from(b)) * 2;
    value_section("shared", &["shared.clone"], items, "shared_probe", expected)
}

// ---------------------------------------------------------------------------
// Collections
// ---------------------------------------------------------------------------

fn coll_vec_section(rng: &mut Rng) -> Section {
    let a = rng.range_i32(-20, 20);
    let b = rng.range_i32(21, 40);
    let c = rng.range_i32(-40, -21);
    let d = rng.range_i32(41, 60);
    let e = rng.range_i32(-60, -41);
    let f = rng.range_i32(61, 80);

    let items = fill(
        r#"fn coll_vec_probe() -> i64 {
    let mut v: Vec<i32> = Vec.new()
    v.push(%A%)
    v.push(%B%)
    v.push(%C%)
    v.push(%D%)
    let len1 = v.len().to_i32()
    let popped = match v.pop() { .Some(x) => x, .None => 0i32 }
    v.swap(0usize, 1usize)
    let removed = match v.remove(1usize) { .Some(x) => x, .None => 0i32 }
    let swapped = match v.swap_remove(0usize) { .Some(x) => x, .None => 0i32 }
    v.push(%E%)
    v.push(%F%)
    v.sort_by(|x, y| x < y)
    let sorted_sig = v[0usize] * 10000i32 + v[1usize] * 100i32 + v[2usize]
    let mut dropped = 0i32
    v.retain_mut(|mut x| {
        if x > 0i32 { true } else { dropped += 1i32; false }
    })
    let kept_sum = if v.len() >= 1usize { v[0usize] } else { 0i32 }
    let first_val = match v.first() { .Some(x) => x, .None => 0i32 }
    let last_val = match v.last() { .Some(x) => x, .None => 0i32 }
    let shared_split = match v.split_at(v.len() / 2usize) {
        .Some(pair) => pair.0.len().to_i32() + pair.1.len().to_i32(),
        .None => 0i32,
    }
    let found = match v.find(|x| x == %F%) { .Some(x) => x, .None => -1i32 }
    let missing = match v.get(99usize) { .Some(x) => x, .None => 13i32 }
    let mut split_sum = 0i32
    let empty_flag = if v.is_empty() { 1i32 } else { 0i32 }
    if v.len() >= 2usize {
        let mid = v.len() / 2usize
        match v.split_at_mut(mid) {
            .Some(pair) => { split_sum = pair.0[mid - 1usize] + pair.1[0usize] },
            .None => {},
        }
    }
    (len1 * 10i32 + popped + removed + swapped
        + sorted_sig + dropped * 3i32 + kept_sum + found + missing + split_sum + empty_flag
        + first_val + last_val + shared_split).to_i64()
}
"#,
        &[
            ("%A%", &format!("{a}i32")),
            ("%B%", &format!("{b}i32")),
            ("%C%", &format!("{c}i32")),
            ("%D%", &format!("{d}i32")),
            ("%E%", &format!("{e}i32")),
            ("%F%", &format!("{f}i32")),
        ],
    );
    // Rust reference model of the exact sequence above.
    let mut v = vec![a, b, c, d];
    let len1 = v.len() as i32;
    let popped = v.pop().unwrap_or(0);
    v.swap(0, 1);
    let removed = if v.len() > 1 { v.remove(1) } else { 0 };
    let swapped = if v.is_empty() { 0 } else { v.swap_remove(0) };
    v.push(e);
    v.push(f);
    v.sort();
    let sorted_sig = v[0].wrapping_mul(10_000) + v[1].wrapping_mul(100) + v[2];
    let mut dropped = 0i32;
    v.retain_mut(|x| {
        if *x > 0 {
            true
        } else {
            dropped += 1;
            false
        }
    });
    let kept_sum = if !v.is_empty() { v[0] } else { 0 };
    let first_val = v.first().copied().unwrap_or(0);
    let last_val = v.last().copied().unwrap_or(0);
    let shared_split = {
        let mid = v.len() / 2;
        (mid as i32) + ((v.len() - mid) as i32)
    };
    let found = if v.contains(&f) { f } else { -1 };
    let missing = 13;
    let empty_flag = i32::from(v.is_empty());
    let split_sum = if v.len() >= 2 {
        let mid = v.len() / 2;
        v[mid - 1].wrapping_add(v[mid])
    } else {
        0
    };
    let value = i64::from(
        len1.wrapping_mul(10)
            .wrapping_add(popped)
            .wrapping_add(removed)
            .wrapping_add(swapped)
            .wrapping_add(sorted_sig)
            .wrapping_add(dropped.wrapping_mul(3))
            .wrapping_add(kept_sum)
            .wrapping_add(found)
            .wrapping_add(missing)
            .wrapping_add(split_sum)
            .wrapping_add(empty_flag)
            .wrapping_add(first_val)
            .wrapping_add(last_val)
            .wrapping_add(shared_split),
    );
    value_section(
        "coll_vec",
        &["coll.vec", "coll.vec_view"],
        items,
        "coll_vec_probe",
        value,
    )
}

fn coll_map_set_section(rng: &mut Rng) -> Section {
    let k0 = format!("m0_{}", ascii_word(rng));
    let k1 = format!("m1_{}", ascii_word(rng));
    let k2 = format!("m2_{}", ascii_word(rng));
    let k3 = format!("m3_{}", ascii_word(rng));
    let a = rng.range_i32(-100, 100);
    let b = rng.range_i32(-100, 100);
    let c = rng.range_i32(-100, 100);
    let d = rng.range_i32(-100, 100);
    let s1 = rng.range_i32(1, 20);
    let s2 = rng.range_i32(21, 40);
    let s3 = rng.range_i32(41, 60);

    let items = fill(
        r#"fn coll_map_probe() -> i64 {
    let mut m: Map<String, i32> = Map.new()
    m.insert(String.from("%K0%"), %A%)
    m.insert(String.from("%K1%"), %B%)
    m.insert(String.from("%K0%"), %C%)
    m.insert(String.from("%K2%"), %D%)
    let has0 = m.contains_key("%K0%")
    let v0 = match m.get("%K0%") { .Some(x) => x, .None => -1i32 }
    match m.get_mut("%K1%") { .Some(mut slot) => { slot += 5i32 }, .None => {} }
    let removed = match m.remove("%K2%") { .Some(x) => x, .None => -2i32 }
    {
        let entry_val = m.entry("%K3%").or_insert(%A%)
        entry_val += 2i32
    }
    let entry_score = match m.get("%K3%") { .Some(x) => x, .None => 0i32 }
    let mut counts: Map<i32, i32> = Map.new()
    counts.insert(1i32, %B%)
    counts[1i32] += 3i32
    let mut hash = 17i32
    for _, value in m {
        hash = hash.wrapping_mul(31i32).wrapping_add(value)
    }
    let count_val = counts[1i32]
    let len_m = m.len().to_i32()
    let flag = if has0 { 1i32 } else { 0i32 }
    (hash.wrapping_add(v0).wrapping_add(removed).wrapping_add(len_m)
        .wrapping_add(count_val).wrapping_add(flag).wrapping_add(entry_score)).to_i64()
}

fn coll_set_probe() -> i64 {
    let mut st: Set<i32> = Set.new()
    let i1 = st.insert(%S1%)
    let i2 = st.insert(%S2%)
    let i3 = st.insert(%S1%)
    let r1 = st.remove(%S2%)
    let i4 = st.insert(%S3%)
    let has3 = st.contains(%S3%)
    let mut s_hash = 5i32
    for key in st {
        s_hash = s_hash.wrapping_mul(13i32).wrapping_add(key)
    }
    let b = (if i1 { 1i32 } else { 0i32 }) + (if i2 { 2i32 } else { 0i32 })
        + (if i3 { 4i32 } else { 0i32 }) + (if r1 { 8i32 } else { 0i32 })
        + (if i4 { 16i32 } else { 0i32 }) + (if has3 { 32i32 } else { 0i32 })
    (s_hash.wrapping_add(b).wrapping_add(st.len().to_i32())).to_i64()
}
"#,
        &[
            ("%K0%", &k0),
            ("%K1%", &k1),
            ("%K2%", &k2),
            ("%K3%", &k3),
            ("%A%", &format!("{a}i32")),
            ("%B%", &format!("{b}i32")),
            ("%C%", &format!("{c}i32")),
            ("%D%", &format!("{d}i32")),
            ("%S1%", &format!("{s1}i32")),
            ("%S2%", &format!("{s2}i32")),
            ("%S3%", &format!("{s3}i32")),
        ],
    );

    // Reference model: insertion-ordered map.
    let mut m: Vec<(String, i32)> = Vec::new();
    let insert = |m: &mut Vec<(String, i32)>, k: &str, v: i32| {
        if let Some(slot) = m.iter_mut().find(|(key, _)| key == k) {
            slot.1 = v;
        } else {
            m.push((k.to_owned(), v));
        }
    };
    insert(&mut m, &k0, a);
    insert(&mut m, &k1, b);
    insert(&mut m, &k0, c);
    insert(&mut m, &k2, d);
    let has0 = m.iter().any(|(k, _)| k == &k0);
    let v0 = m
        .iter()
        .find(|(k, _)| k == &k0)
        .map(|(_, v)| *v)
        .unwrap_or(-1);
    if let Some(slot) = m.iter_mut().find(|(k, _)| k == &k1) {
        slot.1 = slot.1.wrapping_add(5);
    }
    let mut removed = -2;
    if let Some(pos) = m.iter().position(|(k, _)| k == &k2) {
        removed = m.remove(pos).1;
    }
    if let Some(slot) = m.iter_mut().find(|(k, _)| k == &k3) {
        slot.1 = a;
    } else {
        m.push((k3.clone(), a));
    }
    if let Some(slot) = m.iter_mut().find(|(k, _)| k == &k3) {
        slot.1 = slot.1.wrapping_add(2);
    }
    let entry_val = m
        .iter()
        .find(|(k, _)| k == &k3)
        .map(|(_, v)| *v)
        .unwrap_or(0);
    let count_val = b.wrapping_add(3);
    let mut hash = 17i32;
    for (_, value) in &m {
        hash = hash.wrapping_mul(31).wrapping_add(*value);
    }
    let len_m = m.len() as i32;
    let flag = if has0 { 1 } else { 0 };
    let map_value = i64::from(
        hash.wrapping_add(v0)
            .wrapping_add(removed)
            .wrapping_add(len_m)
            .wrapping_add(count_val)
            .wrapping_add(flag)
            .wrapping_add(entry_val),
    );

    // Set model: insertion-ordered, duplicates do not reorder.
    let mut st: Vec<i32> = Vec::new();
    let insert_set = |st: &mut Vec<i32>, value: i32| -> bool {
        if st.contains(&value) {
            false
        } else {
            st.push(value);
            true
        }
    };
    let i1 = insert_set(&mut st, s1);
    let i2 = insert_set(&mut st, s2);
    let i3 = insert_set(&mut st, s1);
    let r1 = if let Some(pos) = st.iter().position(|v| *v == s2) {
        st.remove(pos);
        true
    } else {
        false
    };
    let i4 = insert_set(&mut st, s3);
    let mut s_hash = 5i32;
    for key in &st {
        s_hash = s_hash.wrapping_mul(13).wrapping_add(*key);
    }
    let bflags = i32::from(i1)
        + i32::from(i2) * 2
        + i32::from(i3) * 4
        + i32::from(r1) * 8
        + i32::from(i4) * 16
        + 32;
    let set_value = i64::from(s_hash + bflags + st.len() as i32);
    // Use one combined probe returning both values so the section oracle covers
    // the map and set probes together.
    let items = items.replace(
        "fn coll_set_probe() -> i64 {",
        "fn coll_set_helper() -> i64 {",
    )
        + "\nfn coll_map_set_probe() -> i64 {\n    coll_map_probe() + coll_set_helper()\n}\n";
    value_section(
        "coll_map_set",
        &["coll.map", "coll.map_text", "coll.set"],
        items,
        "coll_map_set_probe",
        map_value.wrapping_add(set_value),
    )
}

fn coll_table_section(rng: &mut Rng) -> Section {
    let a = rng.range_i32(1, 20);
    let b = rng.range_i32(21, 40);
    let c = rng.range_i32(41, 60);
    let s0 = rng.range_i32(1, 10);
    let s1 = rng.range_i32(1, 10);
    let s2 = rng.range_i32(1, 10);

    let items = fill(
        r#"@copy
struct TblRow { id: i32, score: i32, keep: bool }

fn coll_table_probe() -> i64 {
    let mut rows = table.<TblRow>.with_capacity(4u32)
    let h0 = rows.insert(TblRow { id: %A%, score: %S0%, keep: true })
    let h1 = rows.insert(TblRow { id: %B%, score: %S1%, keep: false })
    let h2 = rows.insert(TblRow { id: %C%, score: %S2%, keep: true })
    let row_score = match rows.get(h1) { .Some(r) => r.id * 10i32 + r.score, .None => -1i32 }
    rows.retain_mut(|mut r| {
        if r.id == %B% { r.keep = true }
        r.score += 1i32
        r.keep
    })
    let mut iter_sig = 0i32
    for _, r in rows {
        iter_sig = iter_sig * 100i32 + r.id + r.score
    }
    rows.remove(h0)
    let after_remove = match rows.get(h0) { .Some(r) => r.id, .None => 7i32 }
    let after_h2 = match rows.get(h2) { .Some(r) => r.score, .None => -3i32 }
    (row_score + iter_sig + after_remove + after_h2 + rows.len().to_i32()).to_i64()
}
"#,
        &[
            ("%A%", &format!("{a}i32")),
            ("%B%", &format!("{b}i32")),
            ("%C%", &format!("{c}i32")),
            ("%S0%", &format!("{s0}i32")),
            ("%S1%", &format!("{s1}i32")),
            ("%S2%", &format!("{s2}i32")),
        ],
    );
    let row_score = b.wrapping_mul(10).wrapping_add(s1);
    let mut iter_sig = 0i32;
    for (id, score) in [(a, s0 + 1), (b, s1 + 1), (c, s2 + 1)] {
        iter_sig = iter_sig.wrapping_mul(100).wrapping_add(id + score);
    }
    // rows.remove(h0) removes row 0; remaining row h1 and h2.
    let after_remove = 7;
    let after_h2 = s2 + 1;
    let value = i64::from(
        row_score
            .wrapping_add(iter_sig)
            .wrapping_add(after_remove)
            .wrapping_add(after_h2)
            .wrapping_add(2),
    );
    value_section(
        "coll_table",
        &["coll.table"],
        items,
        "coll_table_probe",
        value,
    )
}

fn coll_columns_section(rng: &mut Rng) -> Section {
    let x0 = rng.range_i32(-20, 20);
    let y0 = rng.range_i32(-20, 20);
    let x1 = rng.range_i32(-20, 20);
    let y1 = rng.range_i32(-20, 20);
    let x2 = rng.range_i32(-20, 20);
    let y2 = rng.range_i32(-20, 20);
    let limit = rng.range_i32(-15, 15);

    let items = fill(
        r#"@copy
struct ColRow { x: i32, y: i32, keep: bool }

fn col_adjust(mut vx: columns<ColRow, x>, vy: columns<ColRow, y>) {
    let n = vx.len()
    for i in 0usize..n {
        vx.x[i] = vx.x[i] + vy.y[i]
    }
}

fn coll_columns_probe() -> i64 {
    let mut cols = columns.<ColRow>.with_capacity(4u32)
    cols.push(ColRow { x: %X0%, y: %Y0%, keep: true })
    cols.push(ColRow { x: %X1%, y: %Y1%, keep: false })
    cols.push(ColRow { x: %X2%, y: %Y2%, keep: true })
    col_adjust(mut cols.project(x), cols.project(y))
    cols.retain_mut(|mut r| {
        r.keep = r.x > %LIMIT%
        r.keep
    })
    let mut sig = cols.len().to_i32()
    let tbl = cols.into_table()
    for _, r in tbl {
        sig = sig * 100i32 + r.x
    }
    sig.to_i64()
}
"#,
        &[
            ("%X0%", &format!("{x0}i32")),
            ("%Y0%", &format!("{y0}i32")),
            ("%X1%", &format!("{x1}i32")),
            ("%Y1%", &format!("{y1}i32")),
            ("%X2%", &format!("{x2}i32")),
            ("%Y2%", &format!("{y2}i32")),
            ("%LIMIT%", &format!("{limit}i32")),
        ],
    );
    let rows = [x0 + y0, x1 + y1, x2 + y2];
    let kept: Vec<i32> = rows.into_iter().filter(|v| *v > limit).collect();
    let mut sig = kept.len() as i32;
    for v in kept {
        sig = sig.wrapping_mul(100).wrapping_add(v);
    }
    value_section(
        "coll_columns",
        &["coll.columns"],
        items,
        "coll_columns_probe",
        i64::from(sig),
    )
}

fn coll_misc_section(rng: &mut Rng) -> Section {
    let a = rng.range_i32(-30, 30);
    let b = rng.range_i32(-30, 30);
    let c = rng.range_i32(-30, 30);
    let d = rng.range_i32(-30, 30);
    let e = rng.range_i32(-30, 30);
    let fillv = rng.range_i32(-30, 30);

    let items = fill(
        r#"const CM_A: i32 = 7i32 + 4i32
const CM_B: i32 = 9i32 - 2i32
const CM_C: i32 = 3i32 * 5i32
const CM_D: i32 = 20i32 / 4i32
const CM_E: i32 = 17i32 % 5i32
const CM_F: i32 = 12i32 & 10i32
const CM_G: i32 = 12i32 | 10i32
const CM_H: i32 = 12i32 ^ 10i32
const CM_I: i32 = 3i32 << 2u32
const CM_J: i32 = 32i32 >> 2u32

fn coll_misc_probe() -> i64 {
    let mut arr = [%A%, %B%, %C%, %D%]
    arr[1usize] = %E%
    let mut dst = [0i32; 4]
    dst.fill(%F%)
    let arr_sum = arr[0usize] + arr[1usize] + arr[2usize] + arr[3usize] + dst[3usize]
    let mut r1 = 0i32
    for i in (0i32..=4i32).rev() {
        r1 = r1 * 3i32 + i
    }
    let mut r2 = 0i32
    for i in (0i32..10i32).step_by(2i32) {
        r2 = r2 * 5i32 + i
    }
    let mut r3 = 0i64
    for i in 0i64..6i64 {
        r3 = r3.wrapping_mul(7i64).wrapping_add(i)
    }
    let cm = CM_A + CM_B + CM_C + CM_D + CM_E + CM_F + CM_G + CM_H + CM_I + CM_J
    (arr_sum + r1 + r2 + cm).to_i64() + r3
}
"#,
        &[
            ("%A%", &format!("{a}i32")),
            ("%B%", &format!("{b}i32")),
            ("%C%", &format!("{c}i32")),
            ("%D%", &format!("{d}i32")),
            ("%E%", &format!("{e}i32")),
            ("%F%", &format!("{fillv}i32")),
        ],
    );
    let arr_sum = a
        .wrapping_add(e)
        .wrapping_add(c)
        .wrapping_add(d)
        .wrapping_add(fillv);
    let mut r1 = 0i32;
    for i in (0..=4i32).rev() {
        r1 = r1.wrapping_mul(3).wrapping_add(i);
    }
    let mut r2 = 0i32;
    for i in (0..10i32).step_by(2) {
        r2 = r2.wrapping_mul(5).wrapping_add(i);
    }
    let mut r3 = 0i64;
    for i in 0i64..6 {
        r3 = r3.wrapping_mul(7).wrapping_add(i);
    }
    // 11 + 7 + 15 + 5 + 2 + 8 + 14 + 6 + 12 + 8
    let cm = 11 + 7 + 15 + 5 + 2 + 8 + 14 + 6 + 12 + 8;
    let value = i64::from(arr_sum.wrapping_add(r1).wrapping_add(r2).wrapping_add(cm)) + r3;
    value_section(
        "coll_misc",
        &["coll.array", "coll.range", "const.arithmetic"],
        items,
        "coll_misc_probe",
        value,
    )
}

fn operators_section(rng: &mut Rng) -> Section {
    let a = rng.range_i32(-30, 30);
    let b = rng.range_i32(-30, 30);
    let p = rng.range_i32(2, 7);
    let s = rng.range_i32(1, 8);
    let sh = rng.range_i32(0, 3);
    let items = fill(
        r#"fn operators_probe() -> i64 {
    let a: i32 = %A%
    let b: i32 = %B%
    let p: i32 = %P%
    let add = a + b
    let sub = a - b
    let mul = a * b
    let div = a / p
    let rem = a % p
    let band = a & b
    let bor = a | b
    let bxor = a ^ b
    let shl = %S% << %SH%u32
    let shr = %S% >> %SH%u32
    let eq = if a == b { 1i32 } else { 0i32 }
    let ne = if a != b { 1i32 } else { 0i32 }
    let lt = if a < b { 1i32 } else { 0i32 }
    let le = if a <= b { 1i32 } else { 0i32 }
    let gt = if a > b { 1i32 } else { 0i32 }
    let ge = if a >= b { 1i32 } else { 0i32 }
    let land = if true && false { 1i32 } else { 0i32 }
    let lor = if true || false { 1i32 } else { 0i32 }
    let mixed_mul = 2i32 + 3i32 * 4i32
    let mixed_shift = 24i32 >> 1u32 + 2u32
    let mixed_band = 6i32 & 5i32 << 1u32
    let mixed_bxor = 5i32 ^ 6i32 & 3i32
    let mixed_bor = 9i32 | 2i32 ^ 3i32
    let mixed_land = if true || false && false { 1i32 } else { 0i32 }
    let mixed_cmp = if 1i32 | 2i32 == 3i32 { 1i32 } else { 0i32 }
    let mixed_range = if (0i32..=2i32) == (0i32..=2i32) { 1i32 } else { 0i32 }
    let fd: f64 = 1.5f64
    let fs: f32 = 2.5f32
    let core_sum = add + sub + mul + div + rem + band + bor + bxor + shl + shr
        + eq + ne + lt + le + gt + ge + land + lor + mixed_mul + mixed_shift
        + mixed_band + mixed_bxor + mixed_bor + mixed_land + mixed_cmp + mixed_range
    let sum = core_sum.to_i64() + fd.to_bits().wrapping_to_i64() + fs.to_bits().to_i64()
    -(sum) - 17i64
}
"#,
        &[
            ("%A%", &format!("{a}i32")),
            ("%B%", &format!("{b}i32")),
            ("%P%", &format!("{p}i32")),
            ("%S%", &format!("{s}i32")),
            ("%SH%", &sh.to_string()),
        ],
    );
    let add = a.wrapping_add(b);
    let sub = a.wrapping_sub(b);
    let mul = a.wrapping_mul(b);
    let div = a.wrapping_div(p);
    let rem = a.wrapping_rem(p);
    let band = a & b;
    let bor = a | b;
    let bxor = a ^ b;
    let shl = s.wrapping_shl(sh as u32);
    let shr = s.wrapping_shr(sh as u32);
    let eq = i32::from(a == b);
    let ne = i32::from(a != b);
    let lt = i32::from(a < b);
    let le = i32::from(a <= b);
    let gt = i32::from(a > b);
    let ge = i32::from(a >= b);
    let land = 0i32;
    let lor = 1i32;
    let mixed_mul = 2 + 3 * 4;
    let mixed_shift = 24 >> (1 + 2);
    let mixed_band = 6 & (5 << 1);
    let mixed_bxor = 5 ^ (6 & 3);
    let mixed_bor = 9 | (2 ^ 3);
    let mixed_land = 1i32;
    let mixed_cmp = 1i32;
    let mixed_range = 1i32;
    let sum = add
        .wrapping_add(sub)
        .wrapping_add(mul)
        .wrapping_add(div)
        .wrapping_add(rem)
        .wrapping_add(band)
        .wrapping_add(bor)
        .wrapping_add(bxor)
        .wrapping_add(shl)
        .wrapping_add(shr)
        .wrapping_add(eq)
        .wrapping_add(ne)
        .wrapping_add(lt)
        .wrapping_add(le)
        .wrapping_add(gt)
        .wrapping_add(ge)
        .wrapping_add(land)
        .wrapping_add(lor)
        .wrapping_add(mixed_mul)
        .wrapping_add(mixed_shift)
        .wrapping_add(mixed_band)
        .wrapping_add(mixed_bxor)
        .wrapping_add(mixed_bor)
        .wrapping_add(mixed_land)
        .wrapping_add(mixed_cmp)
        .wrapping_add(mixed_range);
    let value = -(i64::from(sum) + 4_609_434_218_613_702_656i64 + 1_075_838_976i64) - 17;
    value_section(
        "operators",
        &["ops.binary", "ops.precedence"],
        items,
        "operators_probe",
        value,
    )
}

// ---------------------------------------------------------------------------
// Text
// ---------------------------------------------------------------------------

fn text_section(rng: &mut Rng) -> Section {
    let w1 = ascii_word(rng);
    let w2 = ascii_word(rng);
    let w3 = ascii_word(rng);
    let number = rng.range_i32(10, 10_000);
    let parsed_num = rng.range_i32(100, 9999);

    let items = fill(
        r#"fn text_probe() -> i64 {
    let mut s = String.from("%W1%")
    s.push_str("-")
    s.push_str("%W2%")
    s.push('!')
    let len1 = s.len().to_i32()
    let n: i32 = %NUM%
    let formatted = "{n:x}:{n:X}:{n:b}"
    let fmt_len = formatted.len().to_i32()
    let fmt_ok = if formatted == "%FORMATTED%" { 1i32 } else { 0i32 }
    let fv: f64 = 78.125f64
    let ffmt = "{fv:.2}"
    let ffmt_ok = if ffmt == "78.12" { 1i32 } else { 0i32 }
    let escaped = "a\tb\nc\x41\u{e9}\\"
    let esc_len = escaped.len().to_i32()
    let raw_text = r"raw\ntext"
    let raw_len = raw_text.len().to_i32()
    let mut esc_sum = 0i32
    for b in escaped.as_bytes() {
        esc_sum = esc_sum.wrapping_mul(31i32).wrapping_add(b.to_i32())
    }
    let parts = s.as_str().split("-")
    let parts_len = parts.len().to_i32()
    let second_part = if parts.len() >= 2usize { parts[1usize].len().to_i32() } else { 0i32 }
    let pair_len = match s.split_once("-") {
        .Some(pair) => pair.0.len().to_i32() + pair.1.len().to_i32(),
        .None => 0i32,
    }
    let raw = "  alpha beta gamma  "
    let trimmed = raw.trim()
    let trim_len = trimmed.len().to_i32()
    let starts = if trimmed.starts_with("alpha") { 1i32 } else { 0i32 }
    let ends = if s.ends_with("!") { 1i32 } else { 0i32 }
    let to_s = "a".to_string()
    let to_s_len = to_s.len().to_i32()
    let contains = if trimmed.contains("beta") { 1i32 } else { 0i32 }
    let find_pos = match trimmed.find("beta") { .Some(pos) => pos.to_i32(), .None => -1i32 }
    let replaced = trimmed.replace("beta", "Z")
    let rep_len = replaced.len().to_i32()
    let lines = "one\ntwo\nthree".lines()
    let lines_len = lines.len().to_i32()
    let utf8 = "aé中😀"
    let cs_len = utf8.chars().len().to_i32()
    let bytes_len = utf8.bytes().len().to_i32()
    let u = String.from("héllo 世界")
    let s1 = u.as_str()[1usize..3usize]
    let s2 = u.as_str()[7usize..10usize]
    let utf8_len = u.len().to_i32() + s1.len().to_i32() + s2.len().to_i32()
    let parsed = match "%PARSED%".parse.<i32>() { .Ok(v) => v, .Err(_) => -1i32 }
    let bad = match "xyz".parse.<i32>() { .Ok(v) => 1i32, .Err(_) => 0i32 }
    (len1 + fmt_len + fmt_ok + ffmt_ok + esc_len + raw_len + esc_sum + parts_len + second_part + pair_len
        + trim_len + starts + ends + to_s_len + contains + find_pos + rep_len + lines_len + cs_len + bytes_len
        + utf8_len + parsed + bad).to_i64()
}
"#,
        &[
            ("%W1%", &w1),
            ("%W2%", &w2),
            ("%W3%", &w3),
            ("%NUM%", &format!("{number}i32")),
            ("%PARSED%", &parsed_num.to_string()),
            ("%FORMATTED%", &format!("{number:x}:{number:X}:{number:b}")),
        ],
    );
    let s = format!("{w1}-{w2}!");
    let len1 = s.len() as i32;
    let formatted = format!("{number:x}:{number:X}:{number:b}");
    let fmt_len = formatted.len() as i32;
    let fmt_ok = 1i32;
    let ffmt_ok = 1i32;
    let esc_len = "a\tb\ncAé\\".len() as i32;
    let raw_len = r"raw\ntext".len() as i32;
    let mut esc_sum = 0i32;
    for b in "a\tb\ncAé\\".bytes() {
        esc_sum = esc_sum.wrapping_mul(31).wrapping_add(i32::from(b));
    }
    let parts_len = s.split('-').count() as i32;
    let second_part = s.split('-').nth(1).map(|p| p.len() as i32).unwrap_or(0);
    let pair_len = match s.split_once('-') {
        Some((a, b)) => a.len() as i32 + b.len() as i32,
        None => 0,
    };
    let raw = "  alpha beta gamma  ";
    let trimmed = raw.trim();
    let trim_len = trimmed.len() as i32;
    let starts = i32::from(trimmed.starts_with("alpha"));
    let ends = i32::from(s.ends_with('!'));
    let to_s_len = "a".len() as i32;
    let contains = i32::from(trimmed.contains("beta"));
    let find_pos = trimmed.find("beta").map(|p| p as i32).unwrap_or(-1);
    let replaced = trimmed.replace("beta", "Z");
    let rep_len = replaced.len() as i32;
    let lines_len = 3i32;
    let cs_len = "aé中😀".chars().count() as i32;
    let bytes_len = "aé中😀".len() as i32;
    let utf8_len = "héllo 世界".len() as i32 + "é".len() as i32 + "世".len() as i32;
    let parsed = parsed_num;
    let bad = 0i32;
    let value = i64::from(
        len1 + fmt_len
            + fmt_ok
            + ffmt_ok
            + esc_len
            + raw_len
            + esc_sum
            + parts_len
            + second_part
            + pair_len
            + trim_len
            + starts
            + ends
            + to_s_len
            + contains
            + find_pos
            + rep_len
            + lines_len
            + cs_len
            + bytes_len
            + utf8_len
            + parsed
            + bad,
    );
    value_section(
        "text",
        &[
            "text.from_push",
            "text.interp",
            "text.split_chars",
            "text.trim_replace",
            "text.utf8",
            "text.parse",
            "text.escape_raw",
        ],
        items,
        "text_probe",
        value,
    )
}

// ---------------------------------------------------------------------------
// Tasks and channels
// ---------------------------------------------------------------------------

fn tasks_section(rng: &mut Rng) -> Section {
    let a = rng.range_u32(1, 50);
    let b = rng.range_u32(51, 100);
    let c = rng.range_u32(101, 150);
    let d = rng.range_u32(151, 200);
    let n = rng.range_u32(20, 80);
    let lock_start = rng.range_i64(1, 30);
    let lock_delta = rng.range_i64(1, 20);

    let items = fill(
        r#"fn tasks_probe() -> i64 {
    let counter = AtomicU64.new(0u64)
    tasks {
        spawn { let _ = counter.fetch_add(%A%u64) }
        spawn { let _ = counter.fetch_add(%B%u64) }
    }
    let spawned = counter.load().to_i64()

    let ch: Chan<u64> = Chan.bounded(4usize)
    let _s1 = ch.send(%A%u64)
    let _s2 = ch.send(%C%u64)
    let v1 = match ch.recv() { .Some(x) => x, .None => 0u64 }
    let v2 = match ch.recv() { .Some(x) => x, .None => 0u64 }
    let empty_rc = ch.try_recv()
    ch.close()

    let ch2: Chan<u64> = Chan.bounded(2usize)
    tasks {
        spawn { let _s = ch2.send(%B%u64) }
        spawn { let _s = ch2.send(%D%u64) }
    }
    let c1 = match ch2.recv() { .Some(x) => x, .None => 0u64 }
    let c2 = match ch2.recv() { .Some(x) => x, .None => 0u64 }

    let par_sum = par for i in 0u64..%N%u64 {
        i * 3u64 + 1u64
    }
    let par_side_counter = AtomicU64.new(0u64)
    par for i in 0u64..4u64 {
        let _ = par_side_counter.fetch_add(1u64)
    }
    let par_side = par_side_counter.load().to_i64()
    let arr = [1i32, 2i32, 3i32, 4i32]
    let par_arr = par for x in arr { x * x }

    let lk = Lock.new(%LOCK_START%i64)
    let lk_out = lk.with(|mut x| {
        x = x + %LOCK_DELTA%i64
        x
    })
    let flag = AtomicBool.new(false)
    let was = flag.swap(true)
    let now = flag.load()
    flag.store(false)
    let after = flag.load()
    let bool_score = (if was { 1i32 } else { 0i32 }) + (if now { 2i32 } else { 0i32 })
        + (if after { 4i32 } else { 0i32 })

    spawned + empty_rc.to_i64() + (v1 + v2).to_i64() + (c1 + c2).to_i64()
        + par_sum.to_i64() + par_side + par_arr.to_i64() + lk_out + bool_score.to_i64()
}
"#,
        &[
            ("%A%", &a.to_string()),
            ("%B%", &b.to_string()),
            ("%C%", &c.to_string()),
            ("%D%", &d.to_string()),
            ("%N%", &n.to_string()),
            ("%LOCK_START%", &lock_start.to_string()),
            ("%LOCK_DELTA%", &lock_delta.to_string()),
        ],
    );
    let spawned = i64::from(a) + i64::from(b);
    let par_sum: u64 = (0..u64::from(n)).map(|i| i * 3 + 1).sum();
    let par_arr: i32 = (1..=4i32).map(|x| x * x).sum();
    let value = spawned
        + i64::from(a)
        + i64::from(c)
        + i64::from(b)
        + i64::from(d)
        + par_sum as i64
        + 4
        + i64::from(par_arr)
        + (lock_start + lock_delta)
        + 2;
    value_section(
        "tasks",
        &[
            "task.spawn_atomic",
            "task.channel",
            "task.par_for",
            "task.lock",
        ],
        items,
        "tasks_probe",
        value,
    )
}

// ---------------------------------------------------------------------------
// Effects (fixed clock scopes)
// ---------------------------------------------------------------------------

fn effects_section(rng: &mut Rng) -> Section {
    let outer_bits = match rng.below(4) {
        0 => 0.5f32.to_bits(),
        1 => 0.25f32.to_bits(),
        2 => 0.125f32.to_bits(),
        _ => 0.75f32.to_bits(),
    };
    let inner_bits = match rng.below(4) {
        0 => 0.25f32.to_bits(),
        1 => 0.5f32.to_bits(),
        2 => 0.0625f32.to_bits(),
        _ => 0.375f32.to_bits(),
    };
    let outer = f32::from_bits(outer_bits);
    let inner = f32::from_bits(inner_bits);

    let items = fill(
        r#"fn fx_delta() -> f32 { Clock.delta_secs() }
fn fx_frame<T>(x: T) -> f32 {
    let _ = x
    Clock.delta_secs()
}
fn fx_invoke<T>(callback: fn(T) -> f32 uses { Clock }, value: T) -> f32 {
    callback(value)
}
fn fx_sample() -> f32 {
    let call = fx_invoke
    call(fx_frame, 7i32)
}

fn effects_probe() -> i64 {
    let a = with { Clock.Fixed(f32.from_bits(%OUTER_BITS%u32)) } { fx_delta() }
    let via_cb = with { Clock.Fixed(f32.from_bits(%OUTER_BITS%u32)) } { fx_sample() }
    let nested = with { Clock.Fixed(f32.from_bits(%OUTER_BITS%u32)) } {
        let before = fx_delta()
        let inside = with { Clock.Fixed(f32.from_bits(%INNER_BITS%u32)) } { fx_delta() }
        let after = fx_delta()
        before + inside + after
    }
    (a.to_bits().to_i64() * 1000000007i64 + nested.to_bits().to_i64()
        + via_cb.to_bits().to_i64()).wrapping_add(3i64)
}
"#,
        &[
            ("%OUTER_BITS%", &outer_bits.to_string()),
            ("%INNER_BITS%", &inner_bits.to_string()),
        ],
    );
    let a = outer;
    let via_cb = outer;
    let nested = outer + inner + outer;
    let value = (i64::from(a.to_bits()) * 1_000_000_007i64
        + i64::from(nested.to_bits())
        + i64::from(via_cb.to_bits()))
    .wrapping_add(3);
    value_section(
        "effects",
        &["effect.clock", "effect.nested"],
        items,
        "effects_probe",
        value,
    )
}

// ---------------------------------------------------------------------------
// Numbers (typed expression generator) and vector math
// ---------------------------------------------------------------------------

fn rust_min_f32(a: f32, b: f32) -> f32 {
    if a == b {
        f32::from_bits(a.to_bits() | b.to_bits())
    } else if a.is_nan() || b.is_nan() {
        if a.is_nan() {
            b
        } else {
            a
        }
    } else {
        a.min(b)
    }
}

fn rust_max_f32(a: f32, b: f32) -> f32 {
    if a == b {
        f32::from_bits(a.to_bits() & b.to_bits())
    } else if a.is_nan() || b.is_nan() {
        if a.is_nan() {
            b
        } else {
            a
        }
    } else {
        a.max(b)
    }
}

fn typed_ops_section(rng: &mut Rng) -> Section {
    let ai = rng.range_i32(-20, 20);
    let bi = rng.range_i32(-20, 20);
    let li = rng.range_i64(-10_000, 10_000);
    let lj = rng.range_i64(-10_000, 10_000);
    let ui = rng.range_u32(1, 10_000);
    let uj = rng.range_u32(1, 10_000);
    let ul = rng.below(1_000_000) + 1;
    let um = rng.below(1_000_000) + 1;
    let idivisor = rng.range_i32(2, 7);
    let fab_bits = 0x3f00_0000u32 + rng.below(0x0080_0000) as u32;
    let fbb_bits = 0x3f00_0000u32 + rng.below(0x0080_0000) as u32;
    let dab_bits = 0x3fe0_0000_0000_0000u64 + rng.below(0x0010_0000_0000_0000);
    let dbb_bits = 0x3fe0_0000_0000_0000u64 + rng.below(0x0010_0000_0000_0000);
    let vx = rng.range_i32(-6, 6) as f32;
    let vy = rng.range_i32(-6, 6) as f32;
    let vz = rng.range_i32(-6, 6) as f32;
    let wx = rng.range_i32(-6, 6) as f32;
    let wy = rng.range_i32(-6, 6) as f32;
    let wz = rng.range_i32(-6, 6) as f32;

    let wa = ai.wrapping_add(bi);
    let ws = ai.wrapping_sub(bi);
    let wm = ai.wrapping_mul(bi);
    let sa = ai.saturating_add(bi);
    let ss = ai.saturating_sub(bi);
    let sm = ai.saturating_mul(bi);
    let ba = ai & bi;
    let bo = ai | bi;
    let bx = ai ^ bi;
    let lwa = li.wrapping_add(lj);
    let lws = li.wrapping_sub(lj);
    let lwm = li.wrapping_mul(lj);
    let lb = li & lj;
    let lo = li | lj;
    let lx = li ^ lj;
    let uwa = ui.wrapping_add(uj);
    let uws = ui.wrapping_sub(uj);
    let uwm = ui.wrapping_mul(uj);
    let ub = ui & uj;
    let uo = ui | uj;
    let ux = ui ^ uj;
    let ulwa = ul.wrapping_add(um);
    let ulws = ul.wrapping_sub(um);
    let ulwm = ul.wrapping_mul(um);
    let ulb = ul & um;
    let ulo = ul | um;
    let ulx = ul ^ um;
    let idiv = ai / idivisor;
    let irem = ai % idivisor;
    let udiv = ui / uj;
    let urem = ui % uj;
    let fa = f32::from_bits(fab_bits);
    let fb = f32::from_bits(fbb_bits);
    let fadd = fa + fb;
    let fsub = fa - fb;
    let fmul = fa * fb;
    let fdiv = fa / fb;
    let fmin = rust_min_f32(fa, fb);
    let fmax = rust_max_f32(fa, fb);
    let zmin = rust_min_f32(0.0f32, -0.0f32);
    let zmax = rust_max_f32(0.0f32, -0.0f32);
    let da = f64::from_bits(dab_bits);
    let db = f64::from_bits(dbb_bits);
    let dadd = da + db;
    let dsub = da - db;
    let dmul = da * db;
    let ddiv = da / db;
    let ci32 = i32::from(ai < bi)
        + i32::from(ai <= bi)
        + i32::from(ai > bi)
        + i32::from(ai >= bi)
        + i32::from(ai == bi)
        + i32::from(ai != bi);
    let cf32 = i32::from(fa < fb)
        + i32::from(fa <= fb)
        + i32::from(fa > fb)
        + i32::from(fa >= fb)
        + i32::from(fa == fb)
        + i32::from(fa != fb);
    let logic = i32::from(true && false) + i32::from(true || false);
    let vadd = [vx + wx, vy + wy, vz + wz];
    let vsub = [vx - wx, vy - wy, vz - wz];
    let vmul = [vx * wx, vy * wy, vz * wz];
    let vscale = [vx * 2.0f32, vy * 2.0f32, vz * 2.0f32];
    let vdot = vx * wx + vy * wy + vz * wz;
    let vcross = [vy * wz - vz * wy, vz * wx - vx * wz, vx * wy - vy * wx];

    let mut code = format!(
        r#"fn typed_ops_probe() -> i64 {{
    let ai: i32 = {ai}i32
    let bi: i32 = {bi}i32
    let wa = ai.wrapping_add(bi)
    let ws = ai.wrapping_sub(bi)
    let wm = ai.wrapping_mul(bi)
    let sa = ai.saturating_add(bi)
    let ss = ai.saturating_sub(bi)
    let sm = ai.saturating_mul(bi)
    let ba = ai & bi
    let bo = ai | bi
    let bx = ai ^ bi
    let icheck_add = ai + bi
    let icheck_sub = ai - bi
    let icheck_mul = ai * bi
    let li: i64 = {li}i64
    let lj: i64 = {lj}i64
    let lwa = li.wrapping_add(lj)
    let lws = li.wrapping_sub(lj)
    let lwm = li.wrapping_mul(lj)
    let lb = li & lj
    let lo = li | lj
    let lx = li ^ lj
    let ui: u32 = {ui}u32
    let uj: u32 = {uj}u32
    let uwa = ui.wrapping_add(uj)
    let uws = ui.wrapping_sub(uj)
    let uwm = ui.wrapping_mul(uj)
    let ub = ui & uj
    let uo = ui | uj
    let ux = ui ^ uj
    let ul: u64 = {ul}u64
    let um: u64 = {um}u64
    let ulwa = ul.wrapping_add(um)
    let ulws = ul.wrapping_sub(um)
    let ulwm = ul.wrapping_mul(um)
    let ulb = ul & um
    let ulo = ul | um
    let ulx = ul ^ um
    let idiv = ai / {idivisor}i32
    let irem = ai % {idivisor}i32
    let udiv = ui / uj
    let urem = ui % uj
    let fa: f32 = f32.from_bits({fab_bits}u32)
    let fb: f32 = f32.from_bits({fbb_bits}u32)
    let fadd = fa + fb
    let fsub = fa - fb
    let fmul = fa * fb
    let fdiv = div_rn(fa, fb)
    let fsrc_div = fa / fb
    let fsrc_rem = 5.0f32 % 2.0f32
    let fmin = fa.min(fb)
    let fmax = fa.max(fb)
    let z1 = f32.from_bits(0u32)
    let z2 = f32.from_bits(0x80000000u32)
    let zmin = z1.min(z2)
    let zmax = z1.max(z2)
    let da: f64 = f64.from_bits({dab_bits}u64)
    let db: f64 = f64.from_bits({dbb_bits}u64)
    let dadd = da + db
    let dsub = da - db
    let dmul = da * db
    let ddiv = div_rn(da, db)
    let ci32 = (if ai < bi {{ 1i32 }} else {{ 0i32 }}) + (if ai <= bi {{ 1i32 }} else {{ 0i32 }})
        + (if ai > bi {{ 1i32 }} else {{ 0i32 }}) + (if ai >= bi {{ 1i32 }} else {{ 0i32 }})
        + (if ai == bi {{ 1i32 }} else {{ 0i32 }}) + (if ai != bi {{ 1i32 }} else {{ 0i32 }})
    let cf32 = (if fa < fb {{ 1i32 }} else {{ 0i32 }}) + (if fa <= fb {{ 1i32 }} else {{ 0i32 }})
        + (if fa > fb {{ 1i32 }} else {{ 0i32 }}) + (if fa >= fb {{ 1i32 }} else {{ 0i32 }})
        + (if fa == fb {{ 1i32 }} else {{ 0i32 }}) + (if fa != fb {{ 1i32 }} else {{ 0i32 }})
    let logic = (if true && false {{ 1i32 }} else {{ 0i32 }}) + (if true || false {{ 1i32 }} else {{ 0i32 }})
    let p = vec3({vx:?}f32, {vy:?}f32, {vz:?}f32)
    let q = vec3({wx:?}f32, {wy:?}f32, {wz:?}f32)
    let vadd = p + q
    let vsub = p - q
    let vmul = p * q
    let vscale = p * 2.0f32
    let vdot = p.dot(q)
    let vcross = cross(p, q)
    let vdiv = vec3(8.0f32, -6.0f32, 9.0f32) / vec3(2.0f32, -3.0f32, 3.0f32)
    let chk_add = match ai.checked_add(bi) {{ .Some(v) => v, .None => 0i32 }}
    let chk_sub = match ai.checked_sub(bi) {{ .Some(v) => v, .None => 0i32 }}
    let chk_mul = match ai.checked_mul(bi) {{ .Some(v) => v, .None => 0i32 }}
    let chk_div = match ai.checked_div({idivisor}i32) {{ .Some(v) => v, .None => 0i32 }}
    let chk_rem = match ai.checked_rem({idivisor}i32) {{ .Some(v) => v, .None => 0i32 }}
    let bits_ones = ui.count_ones()
    let bits_lead = ui.leading_zeros()
    let bits_trail = ui.trailing_zeros()
    let bits_rotl = ui.rotate_left(3u32)
    let bits_rotr = ui.rotate_right(5u32)
    let bits_shl = ui.wrapping_shl(2u32)
    let bits_shr = ui.wrapping_shr(1u32)
    let w8 = 300u32.wrapping_to_u8()
    let s8 = 300u32.saturating_to_u8()
    let tr_ok = match i16.try_from(300i32) {{ .Some(v) => v.to_i32(), .None => -1i32 }}
    let tr_bad = match i16.try_from(40000i32) {{ .Some(v) => v.to_i32(), .None => -1i32 }}
    let tr_uok = match u8.try_from(255u32) {{ .Some(v) => v.to_i32(), .None => -1i32 }}
    let tr_ubad = match u8.try_from(300u32) {{ .Some(v) => v.to_i32(), .None => -1i32 }}
    let fro = (5.25f32).round()
    let ffr = (5.75f32).fract()
    let fcl = (5.75f32).clamp(1.0f32, 3.5f32)
    let fsqrt = sqrt(9.0f32)
    let fabs = abs(-3.0f32)
    let ffloor = floor(1.9f32)
    let fceil = ceil(1.1f32)
    let fpow = pow(2.0f32, 3.0f32)
    let fexp2 = exp2(3.0f32)
    let flog2 = log2(8.0f32)
    let fsign = sign(-2.0f32)
    let fsin = sin(0.0f32)
    let fcos = cos(0.0f32)
    let ftan = tan(0.0f32)
    let fasin = asin(0.0f32)
    let facos = acos(1.0f32)
    let fatan = atan(0.0f32)
    let fatan2 = atan2(0.0f32, 1.0f32)
    let fmin2 = min(2.0f32, 3.0f32)
    let fmax2 = max(2.0f32, 3.0f32)
    let fhyp = hypot(f32.from_bits(0x7f800000u32), f32.from_bits(0x7fc00000u32))
    let flerp = lerp(1.0f32, 5.0f32, 0.5f32)
    let fdist = distance(vec2(0.0f32, 0.0f32), vec2(3.0f32, 4.0f32))
    let fnorm = normalize(vec2(1.0f32, 0.0f32))
    let fexp = exp(0.0f32)
    let flog = log(1.0f32)
    let v2 = vec2(3.0f32, 4.0f32)
    let v2len = v2.len()
    let v2dot = v2.dot(v2)
    let wvec = vec3(1.0f32, 2.0f32, 3.0f32)
    let wsw = wvec.zy
    let mat = mat4.identity()
    let mv = mat * vec4(v2, 0.0f32, 1.0f32)
    let usz: usize = 7usize
    let isz: isize = -3isize
    let usz64 = usz.to_u64()
    let isz32 = isz.to_i32()
"#
    );
    let mut acc: i64 = 0;
    let term = |code: &mut String, acc: &mut i64, expr: &str, value: i64| {
        code.push_str(&format!("    acc = acc.wrapping_add({expr})\n"));
        *acc = acc.wrapping_add(value);
    };
    code.push_str("    let mut acc: i64 = 0i64\n");
    for (name, value) in [
        ("wa", i64::from(wa)),
        ("ws", i64::from(ws)),
        ("wm", i64::from(wm)),
        ("sa", i64::from(sa)),
        ("ss", i64::from(ss)),
        ("sm", i64::from(sm)),
        ("ba", i64::from(ba)),
        ("bo", i64::from(bo)),
        ("bx", i64::from(bx)),
        ("icheck_add", i64::from(ai.wrapping_add(bi))),
        ("icheck_sub", i64::from(ai.wrapping_sub(bi))),
        ("icheck_mul", i64::from(ai.wrapping_mul(bi))),
    ] {
        term(&mut code, &mut acc, &format!("{name}.to_i64()"), value);
    }
    for (name, value) in [
        ("lwa", lwa),
        ("lws", lws),
        ("lwm", lwm),
        ("lb", lb),
        ("lo", lo),
        ("lx", lx),
    ] {
        term(&mut code, &mut acc, name, value);
    }
    for (name, value) in [("idiv", i64::from(idiv)), ("irem", i64::from(irem))] {
        term(&mut code, &mut acc, &format!("{name}.to_i64()"), value);
    }
    for (name, value) in [
        ("uwa", i64::from(uwa)),
        ("uws", i64::from(uws)),
        ("uwm", i64::from(uwm)),
        ("ub", i64::from(ub)),
        ("uo", i64::from(uo)),
        ("ux", i64::from(ux)),
        ("udiv", i64::from(udiv)),
        ("urem", i64::from(urem)),
    ] {
        term(&mut code, &mut acc, &format!("{name}.to_i64()"), value);
    }
    for (name, value) in [
        ("ulwa", ulwa as i64),
        ("ulws", ulws as i64),
        ("ulwm", ulwm as i64),
        ("ulb", ulb as i64),
        ("ulo", ulo as i64),
        ("ulx", ulx as i64),
    ] {
        term(
            &mut code,
            &mut acc,
            &format!("{name}.wrapping_to_i64()"),
            value,
        );
    }
    for (name, expr, value) in [
        ("fadd", "fadd.to_bits().to_i64()", i64::from(fadd.to_bits())),
        ("fsub", "fsub.to_bits().to_i64()", i64::from(fsub.to_bits())),
        ("fmul", "fmul.to_bits().to_i64()", i64::from(fmul.to_bits())),
        ("fdiv", "fdiv.to_bits().to_i64()", i64::from(fdiv.to_bits())),
        (
            "dadd",
            "dadd.to_bits().wrapping_to_i64()",
            dadd.to_bits() as i64,
        ),
        (
            "dsub",
            "dsub.to_bits().wrapping_to_i64()",
            dsub.to_bits() as i64,
        ),
        (
            "dmul",
            "dmul.to_bits().wrapping_to_i64()",
            dmul.to_bits() as i64,
        ),
        (
            "ddiv",
            "ddiv.to_bits().wrapping_to_i64()",
            ddiv.to_bits() as i64,
        ),
        (
            "fsrc_div",
            "fsrc_div.to_bits().to_i64()",
            i64::from((fa / fb).to_bits()),
        ),
        (
            "fsrc_rem",
            "fsrc_rem.to_bits().to_i64()",
            i64::from((5.0f32 % 2.0f32).to_bits()),
        ),
        ("fmin", "fmin.to_bits().to_i64()", i64::from(fmin.to_bits())),
        ("fmax", "fmax.to_bits().to_i64()", i64::from(fmax.to_bits())),
        ("zmin", "zmin.to_bits().to_i64()", i64::from(zmin.to_bits())),
        ("zmax", "zmax.to_bits().to_i64()", i64::from(zmax.to_bits())),
    ] {
        let _ = name;
        term(&mut code, &mut acc, expr, value);
    }
    for (name, value) in [
        ("ci32", i64::from(ci32)),
        ("cf32", i64::from(cf32)),
        ("logic", i64::from(logic)),
    ] {
        term(&mut code, &mut acc, &format!("{name}.to_i64()"), value);
    }
    for (expr, value) in [
        ("vadd.x.to_bits().to_i64()", i64::from(vadd[0].to_bits())),
        ("vadd.y.to_bits().to_i64()", i64::from(vadd[1].to_bits())),
        ("vadd.z.to_bits().to_i64()", i64::from(vadd[2].to_bits())),
        ("vsub.x.to_bits().to_i64()", i64::from(vsub[0].to_bits())),
        ("vsub.y.to_bits().to_i64()", i64::from(vsub[1].to_bits())),
        ("vsub.z.to_bits().to_i64()", i64::from(vsub[2].to_bits())),
        ("vmul.x.to_bits().to_i64()", i64::from(vmul[0].to_bits())),
        ("vmul.y.to_bits().to_i64()", i64::from(vmul[1].to_bits())),
        ("vmul.z.to_bits().to_i64()", i64::from(vmul[2].to_bits())),
        (
            "vscale.x.to_bits().to_i64()",
            i64::from(vscale[0].to_bits()),
        ),
        (
            "vscale.y.to_bits().to_i64()",
            i64::from(vscale[1].to_bits()),
        ),
        (
            "vscale.z.to_bits().to_i64()",
            i64::from(vscale[2].to_bits()),
        ),
        ("vdot.to_bits().to_i64()", i64::from(vdot.to_bits())),
        (
            "vcross.x.to_bits().to_i64()",
            i64::from(vcross[0].to_bits()),
        ),
        (
            "vcross.y.to_bits().to_i64()",
            i64::from(vcross[1].to_bits()),
        ),
        (
            "vcross.z.to_bits().to_i64()",
            i64::from(vcross[2].to_bits()),
        ),
        ("vdiv.x.to_bits().to_i64()", i64::from(4.0f32.to_bits())),
        ("vdiv.y.to_bits().to_i64()", i64::from(2.0f32.to_bits())),
        ("vdiv.z.to_bits().to_i64()", i64::from(3.0f32.to_bits())),
    ] {
        term(&mut code, &mut acc, expr, value);
    }
    for (name, value) in [
        ("chk_add", i64::from(ai.checked_add(bi).unwrap_or(0))),
        ("chk_sub", i64::from(ai.checked_sub(bi).unwrap_or(0))),
        ("chk_mul", i64::from(ai.checked_mul(bi).unwrap_or(0))),
        ("chk_div", i64::from(ai.checked_div(idivisor).unwrap_or(0))),
        ("chk_rem", i64::from(ai.checked_rem(idivisor).unwrap_or(0))),
        ("bits_ones", i64::from(ui.count_ones())),
        ("bits_lead", i64::from(ui.leading_zeros())),
        ("bits_trail", i64::from(ui.trailing_zeros())),
        ("bits_rotl", i64::from(ui.rotate_left(3))),
        ("bits_rotr", i64::from(ui.rotate_right(5))),
        ("bits_shl", i64::from(ui.wrapping_shl(2))),
        ("bits_shr", i64::from(ui.wrapping_shr(1))),
        ("w8", i64::from(300u32 as u8)),
        ("s8", i64::from(255u8)),
        (
            "tr_ok",
            i64::from(i16::try_from(300i32).map(i32::from).unwrap_or(-1)),
        ),
        (
            "tr_bad",
            i64::from(i16::try_from(40000i32).map(i32::from).unwrap_or(-1)),
        ),
        (
            "tr_uok",
            i64::from(u8::try_from(255u32).map(i32::from).unwrap_or(-1)),
        ),
        (
            "tr_ubad",
            i64::from(u8::try_from(300u32).map(i32::from).unwrap_or(-1)),
        ),
    ] {
        term(&mut code, &mut acc, &format!("{name}.to_i64()"), value);
    }
    for (name, value) in [
        ("fro", 5.25f32.round().to_bits()),
        ("ffr", (5.75f32 - 5.75f32.floor()).to_bits()),
        ("fcl", 3.5f32.to_bits()),
        ("fsqrt", 3.0f32.to_bits()),
        ("fabs", 3.0f32.to_bits()),
        ("ffloor", 1.0f32.to_bits()),
        ("fceil", 2.0f32.to_bits()),
        ("fpow", 8.0f32.to_bits()),
        ("fexp2", 8.0f32.to_bits()),
        ("flog2", 3.0f32.to_bits()),
        ("fsign", (-1.0f32).to_bits()),
        ("fsin", 0.0f32.to_bits()),
        ("fcos", 1.0f32.to_bits()),
        ("ftan", 0.0f32.to_bits()),
        ("fasin", 0.0f32.to_bits()),
        ("facos", 0.0f32.to_bits()),
        ("fatan", 0.0f32.to_bits()),
        ("fatan2", 0.0f32.to_bits()),
        ("fmin2", 2.0f32.to_bits()),
        ("fmax2", 3.0f32.to_bits()),
        ("fhyp", 0x7f80_0000u32),
        ("flerp", 3.0f32.to_bits()),
        ("fdist", 5.0f32.to_bits()),
        ("fnorm.x", 1.0f32.to_bits()),
        ("fexp", 1.0f32.to_bits()),
        ("flog", 0.0f32.to_bits()),
    ] {
        term(
            &mut code,
            &mut acc,
            &format!("{name}.to_bits().to_i64()"),
            i64::from(value),
        );
    }
    for (name, value) in [
        ("v2len", 5.0f32.to_bits()),
        ("v2dot", 25.0f32.to_bits()),
        ("wsw.x", 3.0f32.to_bits()),
        ("wsw.y", 2.0f32.to_bits()),
        ("mv.x", 3.0f32.to_bits()),
        ("mv.y", 4.0f32.to_bits()),
    ] {
        term(
            &mut code,
            &mut acc,
            &format!("{name}.to_bits().to_i64()"),
            i64::from(value),
        );
    }
    term(&mut code, &mut acc, "usz64.wrapping_to_i64()", 7);
    term(&mut code, &mut acc, "isz32.to_i64()", -3);
    code.push_str("    acc ^ 0x5a5a5a5ai64\n}\n");
    let value = acc ^ 0x5a5a_5a5a_i64;
    value_section(
        "typed_ops",
        &["num.ints", "num.vector_ops", "num.typed_ops"],
        code,
        "typed_ops_probe",
        value,
    )
}

fn numbers_section(rng: &mut Rng) -> Section {
    let probe = build_numeric_probe(rng);
    let items = format!("fn numeric_probe() -> i64 {{\n{}}}\n", probe.body);
    value_section(
        "numbers",
        &[
            "num.ints",
            "num.wrap_sat",
            "num.checked",
            "num.bits",
            "num.convert",
            "num.float_bits",
            "num.float_round",
        ],
        items,
        "numeric_probe",
        probe.value,
    )
}

fn vectors_section(rng: &mut Rng) -> Section {
    let ax = rng.range_i32(-8, 8) as f32;
    let ay = rng.range_i32(-8, 8) as f32;
    let az = rng.range_i32(-8, 8) as f32;
    let bx = rng.range_i32(-8, 8) as f32;
    let by = rng.range_i32(-8, 8) as f32;
    let bz = rng.range_i32(-8, 8) as f32;

    let items = fill(
        r#"fn vectors_probe() -> i64 {
    let a = vec3(%AX%f32, %AY%f32, %AZ%f32)
    let b = vec3(%BX%f32, %BY%f32, %BZ%f32)
    let dot_v = a.dot(b)
    let cross_v = cross(a, b)
    let len_sq = a.len_sq()
    let sw = a.xy
    let sum_v = a + b
    let scaled = a * 2.0f32
    let v2 = vec2(%AX%f32, %BY%f32)
    let v_score = vec2(dot_v, len_sq)
    (dot_v.to_bits().to_i64() + cross_v.x.to_bits().to_i64() + cross_v.y.to_bits().to_i64()
        + cross_v.z.to_bits().to_i64() + sw.x.to_bits().to_i64() + sw.y.to_bits().to_i64()
        + sum_v.x.to_bits().to_i64() + scaled.y.to_bits().to_i64() + v2.y.to_bits().to_i64()
        + v_score.y.to_bits().to_i64()).wrapping_add(11i64)
}
"#,
        &[
            ("%AX%", &format!("{ax:?}")),
            ("%AY%", &format!("{ay:?}")),
            ("%AZ%", &format!("{az:?}")),
            ("%BX%", &format!("{bx:?}")),
            ("%BY%", &format!("{by:?}")),
            ("%BZ%", &format!("{bz:?}")),
        ],
    );
    let dot = ax * bx + ay * by + az * bz;
    let cx = ay * bz - az * by;
    let cy = az * bx - ax * bz;
    let cz = ax * by - ay * bx;
    let len_sq = ax * ax + ay * ay + az * az;
    let value = i64::from(dot.to_bits())
        + i64::from(cx.to_bits())
        + i64::from(cy.to_bits())
        + i64::from(cz.to_bits())
        + i64::from(ax.to_bits())
        + i64::from(ay.to_bits())
        + i64::from((ax + bx).to_bits())
        + i64::from((ay * 2.0f32).to_bits())
        + i64::from(by.to_bits())
        + i64::from(len_sq.to_bits())
        + 11;
    value_section("vectors", &["num.vectors"], items, "vectors_probe", value)
}

// ---------------------------------------------------------------------------
// GPU kernels
// ---------------------------------------------------------------------------

fn gpu_section(rng: &mut Rng) -> Section {
    let x = rng.range_i32(-20, 20) as f32;
    let k = rng.range_i32(1, 12) as f32;
    let expected = (x * k) + 1.0f32;
    let expected_bits = expected.to_bits();

    let items = fill(
        r#"@cpu_gpu
fn gpu_map_scale(x: f32, @uniform k: f32) -> f32 {
    x * k + 1.0f32
}

@gpu(compute)
@workgroup_size(1)
fn gpu_compute_add(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) input: gpu_buf<u32>,
    @storage(read_write) output: gpu_buf<u32>,
) {
    let i = gid.x
    output[i] = input[i] + 3u32
}

test "gpu pointwise map expected bits" {
    let t = gpu_map_scale(%X%f32, %K%f32)
    assert t.to_bits() == %BITS%u32
}

fn gpu_probe() -> i64 {
    let t = gpu_map_scale(%X%f32, %K%f32)
    t.to_bits().to_i64() + 5i64
}
"#,
        &[
            ("%X%", &format!("{x:?}")),
            ("%K%", &format!("{k:?}")),
            ("%BITS%", &expected_bits.to_string()),
        ],
    );
    value_section(
        "gpu",
        &["gpu.pointwise", "gpu.compute"],
        items,
        "gpu_probe",
        i64::from(expected_bits) + 5,
    )
}

/// Builds every positive feature section in deterministic order.
pub fn positive_sections(seed: u64) -> Vec<Section> {
    let mut rng = Rng::new(seed);
    let mut sections = vec![
        ownership_section(&mut rng),
        views_section(&mut rng),
        closures_section(&mut rng),
        generics_section(&mut rng),
        traits_section(&mut rng),
        shared_section(&mut rng),
        coll_vec_section(&mut rng),
        coll_map_set_section(&mut rng),
        coll_table_section(&mut rng),
        coll_columns_section(&mut rng),
        coll_misc_section(&mut rng),
        operators_section(&mut rng),
        text_section(&mut rng),
        tasks_section(&mut rng),
        effects_section(&mut rng),
        numbers_section(&mut rng),
        typed_ops_section(&mut rng),
        vectors_section(&mut rng),
        gpu_section(&mut rng),
    ];
    sections.extend(crate::extra::extra_feature_sections(seed));
    sections
}

/// Builds one positive whole program with every generated feature family.
pub fn generate_positive(seed: u64, id: u64) -> Result<Program, String> {
    render_program(id, seed, positive_sections(seed))
}

/// Builds a compact generated whole program containing the deterministic typed
/// numeric/vector operator section, used by backend-specific fault runs.
pub fn generate_typed_ops_program(seed: u64, id: u64) -> Result<Program, String> {
    let mut rng = Rng::new(seed);
    let section = typed_ops_section(&mut rng);
    render_program(id, seed, vec![section])
}

// ---------------------------------------------------------------------------
// Second mode: plant exactly one ownership error and expect rejection
// ---------------------------------------------------------------------------

struct RejectTemplate {
    feature: &'static str,
    items: &'static str,
    diagnostics: &'static [(&'static str, &'static str)],
    check_run: bool,
}

const REJECT_TEMPLATES: &[RejectTemplate] = &[
    RejectTemplate {
        feature: "reject.move_after_move",
        items: r#"fn reject_move_after_move() -> usize {
    let s = String.from("green")
    let current = s
    s.len()
}
"#,
        diagnostics: &[("E0407", "s.len()")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.mutate_borrowed",
        items: r#"fn reject_mutate_borrowed(mut s: String) -> bool {
    let text = s.as_str()
    s.clear()
    text == "green"
}
"#,
        diagnostics: &[("E0404", "s.clear()"), ("E0409", "text == \"green\"")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.missing_mut",
        items: r#"fn reject_missing_mut() -> i32 {
    let x = 1i32
    x = 2i32
    x
}
"#,
        diagnostics: &[("E0405", "x = 2i32")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.view_escape",
        items: r#"fn reject_view_escape() -> str {
    let s = String.from("local")
    s.as_str()
}
"#,
        diagnostics: &[("E0409", "s.as_str()")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.mutate_in_loop",
        items: r#"fn reject_mutate_in_loop() -> i32 {
    let mut v: Vec<i32> = Vec.new()
    v.push(1i32)
    let mut total = 0i32
    for x in v {
        total += x
        v.push(x)
    }
    total
}
"#,
        diagnostics: &[("E0403", "v.push(x)")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.task_borrow",
        items: r#"fn reject_task_borrow() -> i32 {
    let mut data = [1i32, 2i32]
    let window = data.as_slice()
    tasks {
        spawn { let n = window[0] }
        data.fill(0)
    }
    0i32
}
"#,
        diagnostics: &[("E0421", "data.fill(0)")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.linear_drop",
        items: r#"@linear
struct RejectLinear { id: i64 }

fn reject_linear_drop() -> i64 {
    let h = RejectLinear { id: 1i64 }
    0i64
}
"#,
        diagnostics: &[("E_LINEAR_UNCONSUMED", "fn reject_linear_drop()")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.duplicate_mut",
        items: r#"fn reject_both(mut a: i32, mut b: i32) -> i32 { a + b }

fn reject_duplicate_mut() -> i32 {
    let mut a = 5i32
    reject_both(mut a, mut a)
}
"#,
        diagnostics: &[
            ("E0404", "reject_both(mut a, mut a)"),
            ("E0404", "reject_both(mut a, mut a)"),
        ],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.borrow_parent",
        items: r#"struct RejProduct { name: String, qty: i32 }
struct RejStock { product: RejProduct }
fn reject_borrow_parent() {
    let mut stock = RejStock { product: RejProduct { name: String.from("tea"), qty: 2 } }
    let label = stock.product.name.as_str()
    stock.product = RejProduct { name: String.from("coffee"), qty: 3 }
    let _ = label
}
"#,
        diagnostics: &[
            ("E0404", "stock.product = RejProduct"),
            ("E0409", "let _ = label"),
        ],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.mutate_owner_view",
        items: r#"fn reject_mutate_owner_view() {
    let mut s = String.from("x")
    let t = s.as_str()
    s = String.from("y")
    println(t)
}
"#,
        diagnostics: &[("E0404", "s = String.from(\"y\")"), ("E0409", "println(t)")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.no_alloc_heap",
        items: r#"@no_alloc
fn reject_no_alloc() -> usize {
    let tmp: Vec<f32> = Vec.new()
    tmp.len()
}
"#,
        diagnostics: &[("E_ALLOC_IN_NO_ALLOC", "let tmp: Vec<f32> = Vec.new()")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.gpu_divergent_barrier",
        items: r#"@gpu(compute)
@workgroup_size(64)
fn reject_bad_barrier(
    @builtin(local_invocation_id) lid: vec3u,
    @storage(read_write) out: gpu_buf<f32>,
) {
    @workgroup_var var tile: [f32; 64]
    let li = lid.x
    if li < 32u32 {
        tile[li] = 1.0f32
        Gpu.workgroup_barrier()
    }
    out[li] = tile[li]
}
"#,
        diagnostics: &[("E_GPU_DIVERGENT_BARRIER", "Gpu.workgroup_barrier()")],
        check_run: false,
    },
    RejectTemplate {
        feature: "reject.gpu_binding_alias",
        items: r#"@gpu(compute)
@workgroup_size(64)
fn reject_copy_buf(
    @builtin(global_invocation_id) gid: vec3u,
    @storage(read) src: gpu_buf<f32>,
    @storage(read_write) dst: gpu_buf<f32>,
) {
    let i = gid.x
    dst[i] = src[i]
}
fn reject_bad_dispatch(buf: gpu_buf<f32>) uses { Gpu } {
    Gpu.dispatch(reject_copy_buf, [1u32, 1u32, 1u32], buf, buf)
}
"#,
        diagnostics: &[("E_GPU_BINDING_ALIAS", "Gpu.dispatch(reject_copy_buf")],
        check_run: false,
    },
    RejectTemplate {
        feature: "reject.unknown_net_op",
        items: r#"pub fn reject_resolve_name() uses { Net } {
    let _ = Net.dns_resolve("localhost")
}
"#,
        diagnostics: &[("E0310", "Net.dns_resolve")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.private_effect",
        items: r#"fn reject_frame() -> f32 { Clock.delta_secs() }
fn reject_sample() -> f32 {
    let read = reject_frame
    read()
}
pub fn reject_tick() -> f32 { reject_sample() }
"#,
        diagnostics: &[("E0315", "pub fn reject_tick")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.clock_precision",
        items: r#"fn reject_wrong_precision() -> f32 {
    with { Clock.Fixed(dt: 0.125f64) } { Clock.delta_secs() }
}
"#,
        diagnostics: &[("E0301", "with { Clock.Fixed(dt: 0.125f64)")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.str_in_task",
        items: r#"fn reject_forward(label: str) -> str from label {
    tasks { spawn { return label } }
    label
}
"#,
        diagnostics: &[("E0409", "spawn { return label }")],
        check_run: true,
    },
    RejectTemplate {
        feature: "reject.literal_width",
        items: r#"fn reject_identity<T>(value: T) -> T { value }
fn reject_narrow() -> u8 {
    let start = reject_identity(256)
    reject_identity(start + 0)
}
"#,
        diagnostics: &[("E0319", "let start = reject_identity(256)")],
        check_run: true,
    },
];

/// Number of distinct refusal templates the generator can emit.
pub fn reject_template_count() -> usize {
    REJECT_TEMPLATES.len()
}

/// Choose exactly one ownership error. The broader refusal corpus also
/// contains GPU, type, allocation and capability controls.
pub fn generate_ownership_refusal(seed:u64,id:u64,kind:usize)->Result<Program,String> {
    let indices:Vec<_>=REJECT_TEMPLATES.iter().enumerate().filter_map(|(index,template)| {
        template.diagnostics.iter().all(|(code,_)| code.starts_with("E04") || *code=="E_LINEAR_UNCONSUMED").then_some(index)
    }).collect();
    if indices.is_empty(){return Err("missing ownership templates".into())}
    generate_reject(seed,id,indices[kind%indices.len()])
}

/// Builds a program with one planted error and its expected diagnostic.
pub fn generate_reject(seed: u64, id: u64, kind: usize) -> Result<Program, String> {
    let template = &REJECT_TEMPLATES[kind % REJECT_TEMPLATES.len()];
    let mut expected = Vec::new();
    for &(code, marker) in template.diagnostics {
        let line_in_items = template
            .items
            .lines()
            .position(|line| line.contains(marker))
            .map(|i| i as u32 + 1)
            .ok_or_else(|| format!("reject marker `{marker}` missing from template"))?;
        expected.push(crate::model::RejectExpectation {
            code,
            line_in_items,
            marker,
        });
    }
    let mut sections = vec![Section {
        name: "reject".to_owned(),
        features: vec![template.feature],
        items: template.items.to_owned(),
        kind: SectionKind::Reject {
            expected,
            check_run: template.check_run,
        },
    }];
    // Add one valid positive probe so the module is a real whole program and
    // the error is isolated rather than a syntax-only stub.
    let mut extra = positive_sections(seed)[6].clone();
    extra.name = "reject_context".to_owned();
    // Keep deterministic order: bad section first (line numbers stable) then context.
    sections.push(extra);
    render_program(id, seed, sections)
}

// ---------------------------------------------------------------------------
// Planned traps
// ---------------------------------------------------------------------------

/// Builds a valid program whose only runtime failure is one planned BOUNDS trap.
pub fn generate_trap(seed: u64, id: u64) -> Result<Program, String> {
    let mut rng = Rng::new(seed ^ 0x7a9);
    let index = rng.range_usize(3, 9);
    let items = format!(
        "fn planned_bounds_probe() -> i64 {{\n    let arr = [11i32, 22i32, 33i32]\n    let idx = {index}usize\n    arr[idx].to_i64()\n}}\n"
    );
    let sections = vec![Section {
        name: "trap_bounds".to_owned(),
        features: vec!["trap.planned_bounds"],
        items,
        kind: SectionKind::Trap {
            function: "planned_bounds_probe".to_owned(),
            code: "OutOfBounds",
        },
    }];
    render_program(id, seed, sections)
}

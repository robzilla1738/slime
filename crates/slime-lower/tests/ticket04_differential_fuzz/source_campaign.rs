//! Distinct source bodies, independently evaluated before compilation.
//! Every shard has its own seed so a failed case can be reproduced alone.
use super::{compare, compile_to_mir, next, oracle, OPS};
use std::collections::HashSet;
use std::fmt::Write;

const SHARDS: usize = 80;
const WIDTH: usize = 125;
const SEED: u32 = 0x2606_1a57;
const TYPES: &str = "struct Pair { a: i32, b: i32 }\nenum Side { Left(i32), Right(i32) }\n";

struct Step {
    shape: u32,
    op: usize,
    arg: i32,
    count: u32,
}

impl Step {
    fn draw(seed: &mut u32) -> Self {
        Self {
            shape: next(seed) % 4,
            op: next(seed) as usize % OPS.len(),
            arg: (next(seed) >> 1) as i32,
            count: next(seed) % 5 + 1,
        }
    }

    fn apply(&self, x: i32, y: i32) -> i32 {
        let update = |value| oracle(&[(self.op, self.arg)], value);
        match self.shape {
            0 if y < 0 => update(x),
            0 => update(y),
            1 => (0..self.count).fold(y, |v, _| update(v).wrapping_add(x)),
            2 => update(y).wrapping_sub(x),
            3 if x < 0 => update(y),
            3 => x.saturating_sub(y),
            _ => unreachable!(),
        }
    }

    fn emit(&self, body: &mut String, i: usize) {
        let op = OPS[self.op].0;
        let arg = self.arg;
        let count = self.count;
        let old = format!("v{i}");
        let expr = match self.shape {
            0 => format!("if {old} < 0 {{ x.{op}({arg}) }} else {{ {old}.{op}({arg}) }}"),
            1 => {
                writeln!(body, "let mut t{i} = {old}").expect("write generated source");
                writeln!(
                    body,
                    "for j{i} in 0u32..{count}u32 {{ t{i} = t{i}.{op}({arg}).wrapping_add(x) }}"
                )
                .expect("write generated source");
                format!("t{i}")
            }
            2 => {
                writeln!(body, "let r{i} = Pair {{ a: {old}, b: x }}")
                    .expect("write generated source");
                format!("r{i}.a.{op}({arg}).wrapping_sub(r{i}.b)")
            }
            3 => {
                writeln!(
                    body,
                    "let s{i} = if x < 0 {{ Side.Left({old}) }} else {{ Side.Right({old}) }}"
                )
                .expect("write generated source");
                format!("match s{i} {{ Side.Left(a) => a.{op}({arg}), Side.Right(b) => x.saturating_sub(b) }}")
            }
            _ => unreachable!(),
        };
        writeln!(body, "let v{} = {expr}", i + 1).expect("write generated source");
    }
}

#[test]
fn mixed_source_programs() {
    // Ordinary CI exercises the first shard. The full run is explicit and always
    // includes that shard. No candidate is discarded or regenerated.
    let shards = match std::env::var("SLIME_SOURCE_CAMPAIGN").as_deref() {
        Ok("full") => SHARDS,
        Ok("smoke") | Err(std::env::VarError::NotPresent) => 1,
        _ => panic!("SLIME_SOURCE_CAMPAIGN must be full, smoke or unset"),
    };
    let workers = if shards > 1 {
        std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(1)
            .min(shards)
    } else {
        1
    };
    let chunk = shards.div_ceil(workers);
    let results: Vec<_> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|w| {
                let start = w * chunk;
                let end = (start + chunk).min(shards);
                scope.spawn(move || {
                    let mut bodies = HashSet::new();
                    let mut shapes = [0usize; 4];
                    let mut ops = [0usize; OPS.len()];
                    let mut total = 0usize;
                    for shard in start..end {
                        let mut seed = SEED + shard as u32;
                        let mut source = String::from(TYPES);
                        let mut names = Vec::new();
                        let mut cases = Vec::new();
                        for idx in 0..WIDTH {
                            let name = format!("p{idx}");
                            let n = 2 + next(&mut seed) as usize % 5;
                            let steps: Vec<_> = (0..n).map(|_| Step::draw(&mut seed)).collect();
                            let mut body = String::from("let v0 = x\n");
                            for (i, step) in steps.iter().enumerate() {
                                shapes[step.shape as usize] += 1;
                                ops[step.op] += 1;
                                step.emit(&mut body, i);
                            }
                            writeln!(body, "v{n}").expect("write generated source");
                            assert!(bodies.insert(body.clone()), "duplicate body {shard}/{idx}");
                            writeln!(source, "pub fn {name}(x: i32) -> i32 {{\n{body}}}")
                                .expect("write generated source");
                            names.push(name);
                            for x in [i32::MIN, -1, 0, 1, i32::MAX, next(&mut seed) as i32] {
                                let expected = steps.iter().fold(x, |y, step| step.apply(x, y));
                                cases.push((idx, x, expected));
                            }
                        }
                        total += cases.len();
                        let label = format!("mixed-{shard}");
                        let mut module = compile_to_mir(&label, &source)
                            .unwrap_or_else(|err| panic!("shard {shard}: {err:?}"));
                        slime_mir::verify_all(&mut module)
                            .unwrap_or_else(|err| panic!("MIR verification in shard {shard}: {err:?}"));
                        if let Err(err) = compare(&label, module, names, cases, 0) {
                            panic!(
                                "shard {shard}: {err}\n{}",
                                source
                                    .split("pub fn ")
                                    .nth(err.program + 1)
                                    .expect("failed program")
                            );
                        }
                    }
                    (bodies, shapes, ops, total)
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("source campaign worker")).collect()
    });
    let mut bodies = HashSet::new();
    let mut shapes = [0usize; 4];
    let mut ops = [0usize; OPS.len()];
    let mut total = 0usize;
    for (part_bodies, part_shapes, part_ops, part_total) in results {
        for body in part_bodies {
            assert!(bodies.insert(body), "duplicate body across workers");
        }
        for (dst, src) in shapes.iter_mut().zip(part_shapes) {
            *dst += src;
        }
        for (dst, src) in ops.iter_mut().zip(part_ops) {
            *dst += src;
        }
        total += part_total;
    }
    assert_eq!(bodies.len(), WIDTH * shards);
    assert_eq!(total, 6 * bodies.len());
    eprintln!(
        "seed={SEED} shards={shards} bodies={} cases={total} shapes={shapes:?} ops={ops:?}",
        bodies.len()
    );
}

#[test]
fn sibling_writes_preserve_borrowed_fields() {
    let mut source = String::from(
        r#"struct Product { label: String, qty: i32, updates: Vec<i32> }
struct Stock { product: Product, other: String, history: Vec<i32> }
fn read(label: String) -> str from label { label.as_str() }
fn bump(mut qty: i32) { qty += 1 }
"#,
    );
    let mut names = Vec::new();
    let mut cases = Vec::new();
    for (borrow, negative) in [
        ("stock.product.label.as_str()", 7),
        ("read(stock.product.label)", 7),
        (
            "if x < 0 { stock.other.as_str() } else { stock.product.label.as_str() }",
            13,
        ),
    ] {
        for write in ["stock.product.qty += 1", "bump(mut stock.product.qty)"] {
            let i = names.len();
            names.push(format!("p{i}"));
            writeln!(
                source,
                r#"pub fn p{i}(x: i32) -> i32 {{
    let updates: Vec<i32> = Vec.new()
    let history: Vec<i32> = Vec.new()
    let mut stock = Stock {{
        product: Product {{ label: String.from("tea"), qty: x, updates: updates }},
        other: String.from("coffee"), history: history
    }}
    let label = {borrow}
    stock.history.push(stock.product.qty)
    {write}
    stock.product.updates.push(stock.product.qty)
    let bonus = if label == "tea" {{ 7 }} else if label == "coffee" {{ 13 }} else {{ 0 }}
    if stock.history[0usize] == x {{
        stock.product.updates[0usize].wrapping_add(bonus)
    }} else {{ 0 }}
}}"#
            )
            .expect("source");
            for x in [i32::MIN, -1, 0, 1, i32::MAX - 1] {
                cases.push((i, x, (x + 1).wrapping_add(if x < 0 { negative } else { 7 })));
            }
        }
    }
    let mut module = compile_to_mir("siblings", &source).expect("disjoint fields");
    slime_mir::verify_all(&mut module).expect("verify sibling field loans and insert drops");
    // Each call owns two strings and two vectors, all lowered to tables.
    compare("siblings", module, names, cases, 4).expect("sibling writes");
}

#[test]
fn rebinding_a_view_releases_only_the_previous_loan() {
    let mut source = String::from(
        r#"fn read(s: String) -> str from s { s.as_str() }
fn replace(a: String, b: String, flag: bool) -> str from b {
    let mut v = a.as_str()
    if flag { v = b.as_str() } else { v = read(b) }
    v
}
fn pick(a: String, b: String, flag: bool) -> str from a, b {
    let mut v = a.as_str()
    if flag { v = b.as_str() }
    v
}
"#,
    );
    let mut names = Vec::new();
    let mut cases = Vec::new();
    // Each pair gives the expected label on the negative and nonnegative paths.
    // Updating an old owner must not change which string the view observes.
    for (body, expected) in [
        ("label = replace(a, b, negative)\na.clear()", [2, 2]),
        ("label = pick(a, b, negative)", [2, 1]),
        ("label = b.as_str()\na.clear()", [2, 2]),
        ("a.clear()\nlabel = read(b)", [2, 2]),
        ("b.clear()\nlabel = b.as_str()", [0, 0]),
        ("label = \"fixed\"\na.clear()", [4, 4]),
        ("if negative { label = b.as_str()\na.clear() } else { b.clear() }", [2, 1]),
        ("if negative { label = b.as_str() } else { label = read(c) }\na.clear()", [2, 3]),
        ("match negative { true => { label = b.as_str() }, false => { label = c.as_str() } }\na.clear()", [2, 3]),
        ("if negative { return 7 } else { label = b.as_str() }\na.clear()", [7, 2]),
        ("if negative { label = b.as_str() } else { return 8 }\na.clear()", [2, 8]),
        ("if negative { label = read(b) }\nlabel = c.as_str()\na.clear()\nb.clear()", [3, 3]),
        ("if negative { if x == -1 { label = read(b) } else { label = b.as_str() } } else { label = c.as_str() }\na.clear()", [2, 3]),
        ("let saved = label\nlabel = b.as_str()\nif saved != \"a\" { return 9 }\na.clear()", [2, 2]),
    ] {
        let i = names.len();
        names.push(format!("p{i}"));
        writeln!(source, r#"pub fn p{i}(x: i32) -> i32 {{
    let negative = x < 0
    let mut a = String.from("a")
    let mut b = String.from("bb")
    let c = String.from("ccc")
    let mut label = a.as_str()
    {body}
    if label == "a" {{ 1 }} else if label == "bb" {{ 2 }} else if label == "ccc" {{ 3 }}
    else if label == "fixed" {{ 4 }} else if label == "" {{ 0 }} else {{ -1 }}
}}"#).expect("source");
        for x in [i32::MIN, -1, 0, 1, i32::MAX] {
            cases.push((i, x, expected[usize::from(x >= 0)]));
        }
    }
    let mut module = compile_to_mir("rebind", &source).expect("valid loan transitions");
    slime_mir::verify_all(&mut module).expect("verify loan transitions and insert cleanup");
    compare("rebind", module, names, cases, 3).expect("loan transitions");
}

#[test]
fn rebinding_shared_slices_preserves_offsets_and_owners() {
    for (label, setup, first, second, retire, drops) in [
        ("full", "let mut a = [11, 12]\nlet b = [21, 22]", "a.as_slice()", "b.as_slice()", "a[0] = 99", 0),
        ("array", "let mut a = [1, 11, 12]\nlet b = [21, 22, 23]", "a[1..3]", "b[0..2]", "a[1] = 99", 0),
        ("vec", "let mut a: Vec<i32> = Vec.new()\na.push(11)\na.push(12)\nlet mut b: Vec<i32> = Vec.new()\nb.push(21)\nb.push(22)",
            "a.as_slice()", "b.as_slice()", "a.clear()", 2),
    ] {
        let mut source = String::new();
        let mut names = Vec::new();
        let mut cases = Vec::new();
        for (i, (body, expected)) in [
            ("v = SECOND\nRETIRE", [21, 21]),
            ("RETIRE\nv = SECOND", [21, 21]),
            ("if x < 0 { v = SECOND\nRETIRE }", [21, 11]),
            ("if x < 0 { v = SECOND } else { v = SECOND\nv = v[1..2] }\nRETIRE", [21, 22]),
            ("let saved = v\nv = SECOND\nif saved[1] != 12 { return 99 }\nRETIRE", [21, 21]),
            ("if x < 0 { return v[1] } else { v = SECOND }\nRETIRE", [12, 21]),
        ].into_iter().enumerate() {
            let body = body.replace("SECOND", second).replace("RETIRE", retire);
            names.push(format!("p{i}"));
            writeln!(source, "pub fn p{i}(x: i32) -> i32 {{
                {setup}
                let mut v = {first}
                {body}
                v[0]
            }}").expect("write slice test");
            for x in [i32::MIN, -1, 0, 1, i32::MAX] {
                cases.push((i, x, expected[usize::from(x >= 0)]));
            }
        }
        let mut module = compile_to_mir(label, &source).expect("shared slice assignments");
        slime_mir::verify_all(&mut module).expect("verify slices and cleanup");
        compare(label, module, names, cases, drops).expect("shared slice values");
    }
}

#[test]
fn full_buffer_reborrows_keep_the_original_storage() {
    let source = r#"pub fn p0(x: i32) -> i32 {
        let mut a = [1, 2, 3]
        let mut v = a.as_mut_slice()
        v[1] = x
        let s = v.as_slice()
        if s[1] != x { return 99 }
        let mut child = v.as_mut_slice()
        child[2] = x
        a[2]
    }"#;
    let mut module = compile_to_mir("reborrow", source).expect("borrow array and slice");
    slime_mir::verify_all(&mut module).expect("verify reborrow");
    let cases = [i32::MIN, -1, 0, 1, i32::MAX].map(|x| (0, x, x));
    compare("reborrow", module, vec!["p0".into()], cases.into(), 0).expect("write through slice");
}

#[test]
fn slice_assignment_coerces_before_joining_different_lengths() {
    let source = r#"pub fn p0(x: i32) -> i32 {
        let mut a = [1, 2]
        let b = [3]
        let c = [4, 5, 6]
        let mut v = a.as_slice()
        v = if x < 0 { b } else { c }
        a[0] = 99
        v[v.len() - 1usize]
    }"#;
    let mut module = compile_to_mir("coerce", source).expect("coerce array assignments");
    slime_mir::verify_all(&mut module).expect("verify array assignment");
    let cases = [i32::MIN, -1, 0, 1, i32::MAX].map(|x| (0, x, if x < 0 { 3 } else { 6 }));
    compare("coerce", module, vec!["p0".into()], cases.into(), 0).expect("selected last element");
}

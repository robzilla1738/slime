//! Compact, independently scored programs for pass-specific fault campaigns.
//! Each scalar is observable on its own so a checksum collision cannot hide it.

use crate::generate::value_section;
use crate::model::{render_program, Program};
use crate::rng::Rng;

pub(crate) fn literals(seed: u64) -> Result<Program, String> {
    let mut rng = Rng::new(seed);
    let n = rng.range_i64(1024, 8192);
    let real = (n as f32) / 8.0;
    let double = n as f64 / 16.0;
    let values = [
        ("i32", format!("{n}i32"), "x.to_i64()", n),
        ("u32", format!("{n}u32"), "x.to_i64()", n),
        ("i64", format!("{n}i64"), "x", n),
        ("u64", format!("{n}u64"), "x.wrapping_to_i64()", n),
        (
            "f32",
            format!("{real:?}f32"),
            "x.to_bits().to_i64()",
            i64::from(real.to_bits()),
        ),
        (
            "f64",
            format!("{double:?}f64"),
            "x.to_bits().wrapping_to_i64()",
            double.to_bits() as i64,
        ),
    ];
    let sections = values
        .into_iter()
        .map(|(ty, value, read, expected)| {
            let name = format!("scalar_{ty}");
            let body = format!("fn {name}() -> i64 {{\n    let x = {value}\n    {read}\n}}\n");
            value_section(ty, &[], body, &name, expected)
        })
        .collect();
    render_program(901, seed, sections)
}

pub(crate) fn operators(seed: u64) -> Result<Program, String> {
    let mut sections = Vec::new();
    let mut rng = Rng::new(seed);
    let high = rng.range_u32(19, 30);
    for (a, b) in [(high, 3u32), (2, 2), (1, 7)] {
        let values = [
            ("+", a + b),
            ("-", a.wrapping_sub(b)),
            ("*", a * b),
            ("/", a / b),
            ("%", a % b),
            ("|", a | b),
            ("^", a ^ b),
            ("&", a & b),
            ("<<", a << b),
            (">>", a >> b),
        ];
        for (op, value) in values {
            if op == "-" && a < b {
                continue;
            }
            let name = format!("op_{}", sections.len());
            let body = format!("fn {name}() -> i64 {{ ({a}u32 {op} {b}u32).to_i64() }}\n");
            sections.push(value_section(&name, &[], body, &name, i64::from(value)));
        }
        for (op, expected) in [
            ("<", a < b),
            ("<=", a <= b),
            (">", a > b),
            (">=", a >= b),
            ("==", a == b),
            ("!=", a != b),
        ] {
            let name = format!("op_{}", sections.len());
            let body = format!(
                "fn {name}() -> i64 {{ if {a}u32 {op} {b}u32 {{ 1i64 }} else {{ 0i64 }} }}\n"
            );
            sections.push(value_section(&name, &[], body, &name, i64::from(expected)));
        }
    }
    // A single true/false pair cannot distinguish, for instance, logical
    // OR from inequality. Cover all four inputs and observe RHS evaluation.
    for a in [true, false] {
        for b in [true, false] {
            for (op, result, runs_rhs) in [("&&", a && b, a), ("||", a || b, !a)] {
                let name = format!("op_{}", sections.len());
                let expected = i64::from(result) + 2 * i64::from(runs_rhs);
                let body = format!(
                    r#"fn {name}_rhs(mut calls: i64) -> bool {{
    calls += 1i64
    {b}
}}
fn {name}() -> i64 {{
    let mut calls = 0i64
    let answer = if {a} {op} {name}_rhs(mut calls) {{ 1i64 }} else {{ 0i64 }}
    answer + calls * 2i64
}}
"#
                );
                sections.push(value_section(&name, &[], body, &name, expected));
            }
        }
    }
    render_program(902, seed, sections)
}

pub(crate) fn builtin_types(seed: u64) -> Result<Program, String> {
    let mut body = String::new();
    let mut calls = String::from("    let text = String.from(\"view\")\n");
    for (ty, value) in [
        ("i8", "1i8"),
        ("i16", "2i16"),
        ("i32", "3i32"),
        ("i64", "4i64"),
        ("u8", "5u8"),
        ("u16", "6u16"),
        ("u32", "7u32"),
        ("u64", "8u64"),
        ("isize", "9isize"),
        ("usize", "10usize"),
        ("bool", "true"),
        ("f32", "1.25f32"),
        ("f64", "2.25f64"),
        ("char", "'a'"),
        ("String", "String.from(\"test\")"),
        ("str", "text.as_str()"),
    ] {
        body.push_str(&format!("fn receive_{ty}(x: {ty}) {{ let _ = x }}\n"));
        calls.push_str(&format!("    receive_{ty}({value})\n"));
    }
    body.push_str(&format!("fn checked() -> i64 {{\n{calls}    1i64\n}}\n"));
    render_program(
        903,
        seed,
        vec![value_section("types", &[], body, "checked", 1)],
    )
}

pub(crate) fn shader(seed: u64) -> String {
    let mut rng = Rng::new(seed);
    let shift = rng.range_u32(1, 5);
    let mut body = String::from(
        r#"@gpu(compute)
@workgroup_size(1)
fn mix(@builtin(global_invocation_id) gid: vec3u,
       @storage(read) input: gpu_buf<u32>,
       @storage(read_write) output: gpu_buf<u32>) {
    let x = input[gid.x]
    let y = (x >> 3u32) | 1u32
    let mut acc = x
"#,
    );
    for op in ["+", "-", "*", "/", "%", "|", "^", "&", "<<", ">>"] {
        let right = if op.contains(['<', '>']) {
            format!("{shift}u32")
        } else {
            String::from("y")
        };
        body.push_str(&format!("    acc = (acc * 31u32) + (x {op} {right})\n"));
    }
    for (index, op) in ["==", "!=", "<", "<=", ">", ">="].iter().enumerate() {
        body.push_str(&format!(
            "    if x {op} acc {{ acc = acc ^ {}u32 }}\n",
            1 << index
        ));
    }
    body.push_str("    output[gid.x] = acc\n}\n");
    body
}

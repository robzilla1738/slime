//! A step must not observe changes left by another copy.
fn errors(body: &str) -> Vec<String> {
    let src = format!(
        r#"
@copy
struct World {{ score: u64 }}
impl World {{
    fn bump(mut self) {{ self.score += 1u64 }}
}}
fn tick(mut v: u64) {{ v += 1u64 }}
fn simulate(mut outside: World) {{
    let mut count = 0u64
    let atom = AtomicU64.new(0u64)
    let mut buffer = [0u64; 4usize]
    let mut total = 0u64
    let mut update: FnMut(u64) -> u64 = |delta| {{ total += delta; total }}
    let runs = forks(World {{ score: 3u64 }}, 4u64) |mut world, i| {{
        {body}
    }}
}}
"#
    );
    let parsed = slime_syntax::parse_with_edition(
        slime_diagnostics::FileId(0),
        &src,
        slime_syntax::Edition::V05,
    );
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = slime_hir::lower_module(slime_hir::ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    slime_check::check_module(&hir)
        .diagnostics
        .into_vec()
        .into_iter()
        .filter(|d| d.is_error())
        .map(|d| d.message)
        .collect()
}

#[test]
fn local_writes_and_readonly_inputs_are_legal() {
    for src in [
        "let mut fresh = count + i; tick(mut fresh); world.score += fresh + outside.score",
        "let mut count = i; count += 1u64; world.score = count; world.bump()",
        "let copies = forks(world, 2u64) |mut copy, j| { copy.score += i + j }; world.score = copies[0usize].score",
    ] {
        assert_eq!(errors(src), Vec::<String>::new(), "{src}");
    }
}

#[test]
fn writes_to_enclosing_storage_are_rejected() {
    for src in [
        "count += 1u64; world.score = count",
        "outside.score += i",
        "outside.bump()",
        "buffer[0usize] = i",
        "world.score = atom.load()",
        "world.score = update(i)",
        "tick(mut count)",
        "let copies = forks(world, 2u64) |mut copy, j| { world.score += j }",
    ] {
        let got = errors(src);
        assert!(
            got.iter()
                .any(|m| m.contains("forks") && m.contains("capture")),
            "{src}: {got:?}"
        );
    }
}

#[test]
fn steps_cannot_escape_the_enclosing_function() {
    let got = errors("if i == 3u64 { return }; world.score = i");
    assert!(
        got.iter().any(|m| m.contains("escape a `forks`")),
        "{got:?}"
    );
}

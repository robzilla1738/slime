//! Recognize edits that repair known calls after a signature gained parameters.
//! Any uncertainty returns control to normal compilation.
use slime_check::{FloatTy, IntTy};
use slime_diagnostics::{Diagnostic, FileId, LabelStyle, Span};
use slime_pkg::Edition;
use slime_syntax::ast::{Param, ParamMode, TypeKind};
use slime_syntax::token::{Token, TokenKind};
use std::collections::BTreeMap;
use std::fmt::Write;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Repair {
    pub index: usize,
    pub bytes: u32,
    pub inserted_args: Span,
    pub missing: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

struct Call {
    needs_comma: bool,
    has_label: bool,
}

fn scalar(param: &Param) -> Option<&str> {
    if param.mode != ParamMode::Read
        || param.is_self
        || !param.attrs.is_empty()
        || param.from_clause.is_some()
        || param.refinement.is_some()
        || param.default.is_some()
    {
        return None;
    }
    let TypeKind::Path(path) = &param.ty.as_ref()?.kind else {
        return None;
    };
    let name = path.as_ident()?.name.as_str();
    (name == "bool" || IntTy::from_suffix(name).is_some() || FloatTy::from_suffix(name).is_some())
        .then_some(name)
}

// Check token boundaries from the start of the file. A call slice could
// also spell a valid call inside a comment or interpolated string.
fn call_shape(tokens: &[Token], site: Span) -> Option<Call> {
    let start = tokens
        .binary_search_by_key(&site.start, |t| t.span.start)
        .ok()?;
    let end = tokens
        .binary_search_by_key(&site.end.checked_sub(1)?, |t| t.span.start)
        .ok()?;
    let call = tokens.get(start..end)?;
    if tokens[end].kind != TokenKind::RParen || !matches!(call.first()?.kind, TokenKind::Ident(_)) {
        return None;
    }
    let open = call.iter().position(|t| t.kind == TokenKind::LParen)?;
    let mut depth = 0usize;
    let mut has_label = false;
    for token in &call[open..] {
        match token.kind {
            TokenKind::LParen => depth += 1,
            TokenKind::RParen if depth <= 1 => return None,
            TokenKind::RParen => depth -= 1,
            TokenKind::Colon if depth == 1 => has_label = true,
            _ => {}
        }
    }
    (depth == 1).then_some(Call {
        needs_comma: !matches!(call.last()?.kind, TokenKind::LParen | TokenKind::Comma),
        has_label,
    })
}

struct Arguments {
    all_named: bool,
    // Each literal tuple needs checking once, even across many calls.
    destinations: Vec<usize>,
}

fn literals(file: FileId, edition: Edition, text: &str) -> Option<Arguments> {
    let lexed = slime_syntax::lex_with_edition(file, text, edition);
    if lexed.diagnostics.has_errors()
        || lexed
            .tokens
            .iter()
            .any(|t| t.leading_trivia.iter().any(|v| v.is_comment()))
    {
        return None;
    }
    let mut tokens = lexed.tokens.iter().map(|t| &t.kind).peekable();
    let mut all_named = true;
    loop {
        if matches!(tokens.peek(), Some(TokenKind::Ident(_))) {
            tokens.next();
            if *tokens.next()? != TokenKind::Colon {
                return None;
            }
        } else {
            all_named = false;
        }
        match tokens.next()? {
            TokenKind::Int { .. }
            | TokenKind::Float { .. }
            | TokenKind::True
            | TokenKind::False => {}
            _ => return None,
        }
        match tokens.next()? {
            TokenKind::Eof => break,
            TokenKind::Comma => {}
            _ => return None,
        }
    }
    Some(Arguments {
        all_named,
        destinations: Vec::new(),
    })
}

pub(super) fn validate(
    file: FileId,
    edition: Edition,
    before: &str,
    after: &str,
    sites: &[(usize, Span)],
    suffix: &[Param],
) -> Option<Vec<Repair>> {
    if before == after {
        return Some(Vec::new());
    }
    if suffix.is_empty() || after.len() <= before.len() {
        return None;
    }
    // A verified call ends in a single ')' token. Keep all preceding lexical
    // context, including strings and comments. The unchanged suffix after
    // that delimiter cannot affect its tokenization and is compared below.
    let end = sites.last()?.1.end as usize;
    let prefix = before.get(..end)?;
    if !prefix.ends_with(')') {
        return None;
    }
    let lexed = slime_syntax::lex_with_edition(file, prefix, edition);
    if lexed.diagnostics.has_errors() {
        return None;
    }
    let mut repaired = Vec::new();
    let mut additions = BTreeMap::new();
    let mut cursor = 0;
    let mut remaining = after;
    for &(index, span) in sites {
        if span.file != file || span.start >= span.end || span.end as usize <= cursor {
            return None;
        }
        let close = span.end.checked_sub(1)? as usize;
        remaining = remaining.strip_prefix(before.get(cursor..close)?)?;
        let (inserted, tail) = remaining.split_once(')')?;
        if before.as_bytes().get(close) != Some(&b')') {
            return None;
        }
        if !inserted.is_empty() {
            if !inserted.is_ascii() {
                return None;
            }
            let call = call_shape(&lexed.tokens, span)?;
            let args = if call.needs_comma {
                inserted
                    .trim_start_matches([' ', '\t', '\r', '\n'])
                    .strip_prefix(',')?
            } else {
                inserted
            };
            let tuple = match additions.entry(args) {
                std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::btree_map::Entry::Vacant(e) => {
                    e.insert(literals(file, edition, args)?)
                }
            };
            // Slime numbers positional arguments independently of labels. An
            // old named binding leaves a positional slot before the suffix.
            if call.has_label && !tuple.all_named {
                return None;
            }
            let end = after.len() - tail.len() - 1;
            let start = end - args.len();
            tuple.destinations.push(repaired.len());
            repaired.push(Repair {
                index,
                bytes: u32::try_from(inserted.len()).ok()?,
                inserted_args: Span::new(file, start.try_into().ok()?, end.try_into().ok()?),
                missing: Vec::new(),
                diagnostics: Vec::new(),
            });
        }
        remaining = tail;
        cursor = close + 1;
    }
    if remaining != before.get(cursor..)? || repaired.is_empty() {
        return None;
    }

    check_arguments(edition, suffix, additions, &mut repaired)?;
    Some(repaired)
}

// Check only the added arguments. The original caller may still contain
// missing arguments at other sites or depend on imports from another file.
fn check_arguments(
    edition: Edition,
    suffix: &[Param],
    additions: BTreeMap<&str, Arguments>,
    repairs: &mut [Repair],
) -> Option<()> {
    let mut probe = String::from("fn receive(");
    for (i, param) in suffix.iter().enumerate() {
        if i > 0 {
            probe.push(',');
        }
        write!(probe, "{}: {}", param.name.name, scalar(param)?).ok()?;
    }
    probe.push_str(") {}\nfn check_calls() {\n");
    let mut ranges = Vec::with_capacity(additions.len());
    for (args, tuple) in additions {
        let start = u32::try_from(probe.len()).ok()?;
        probe.push_str("receive(");
        let args_start = u32::try_from(probe.len()).ok()?;
        probe.push_str(args);
        probe.push(')');
        let call = Span::new(FileId(0), start, probe.len().try_into().ok()?);
        ranges.push((call, args_start, tuple.destinations));
        probe.push('\n');
    }
    probe.push('}');
    // This watcher checks native packages (64-bit pointers).
    let Err(errors) = slime_lower::compile_source_with_edition(&probe, edition) else {
        return Some(());
    };
    for error in errors {
        let span = error.primary_span()?;
        let i = ranges
            .partition_point(|(call, ..)| call.start <= span.start)
            .checked_sub(1)?;
        let (call, args_start, destinations) = &ranges[i];
        match error.code?.as_str() {
            "E0301" => {
                for &slot in destinations {
                    let repair = &mut repairs[slot];
                    repair.diagnostics.push(relocate(
                        error.clone(),
                        *args_start,
                        repair.inserted_args,
                    )?);
                }
            }
            "E0309" => {
                // Unknown and duplicate labels also use E0309. Only an exact
                // missing-parameter diagnostic can be replayed at the caller.
                let param = suffix.iter().find(|p| {
                    slime_check::missing_argument("receive", &p.name.name, *call) == error
                })?;
                for &slot in destinations {
                    repairs[slot].missing.push(param.name.name.clone());
                }
            }
            _ => return None,
        }
    }
    Some(())
}

fn relocate(mut error: Diagnostic, origin: u32, target: Span) -> Option<Diagnostic> {
    let [label] = error.labels.as_mut_slice() else {
        return None;
    };
    if !error.suggestions.is_empty()
        || label.style != LabelStyle::Primary
        || label.span.file != FileId(0)
    {
        return None;
    }
    let map = |at: u32| target.start.checked_add(at.checked_sub(origin)?);
    let start = map(label.span.start)?;
    let end = map(label.span.end)?;
    if end > target.end || start >= end {
        return None;
    }
    label.span = Span::new(target.file, start, end);
    Some(error)
}

// Undoing the signature first makes every previously verified addition
// unexpected. The checker includes the actual spelling in this diagnostic.
pub(super) fn unexpected(
    span: Span,
    source: &str,
    edition: Edition,
    name: &str,
) -> Option<Vec<Diagnostic>> {
    let args = source.get(span.start as usize..span.end as usize)?;
    literals(span.file, edition, args)?;
    let spelling = slime_syntax::lex_with_edition(span.file, name, edition);
    let [ident, _] = spelling.tokens.as_slice() else {
        return None;
    };
    if !matches!(&ident.kind, TokenKind::Ident(text) if text == name) {
        return None;
    }
    let mut probe = format!("fn {name}() {{}}\nfn check_calls() {{ {name}(");
    let origin = probe.len().try_into().ok()?;
    probe.push_str(args);
    probe.push_str(") }");
    slime_lower::compile_source_with_edition(&probe, edition)
        .err()?
        .into_iter()
        .map(|error| {
            if error.code?.as_str() != "E0309" {
                return None;
            }
            relocate(error, origin, span)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use slime_syntax::ast::ItemKind;

    const FILE: FileId = FileId(3);
    const EDITION: Edition = Edition::V05;

    fn params(text: &str) -> Vec<Param> {
        let parsed = slime_syntax::parse_with_edition(FILE, &format!("fn f({text}) {{}}"), EDITION);
        assert!(!parsed.diagnostics.has_errors(), "{text}");
        let ItemKind::Fn(f) = &parsed.module.items[0].kind else {
            unreachable!()
        };
        f.params.clone()
    }

    fn span(text: &str, call: &str) -> Span {
        let start = text.find(call).expect("original call");
        Span::from_usize(FILE, start, start + call.len())
    }

    #[test]
    fn subset_in_source_order_retains_checker_ids_and_exact_inserted_bytes() {
        let before = "// café 🍵\nfn caller() { f(7)\nother(3)\ng(8)\nf(9) }";
        let sites = [
            (8, span(before, "f(7)")),
            (3, span(before, "g(8)")),
            (5, span(before, "f(9)")),
        ];
        let suffix = params("x: u8, flag: bool");
        let check = |new: &str| {
            validate(FILE, EDITION, before, new, &sites, &suffix).map(|repairs| {
                repairs
                    .into_iter()
                    .map(|r| {
                        assert!(r.diagnostics.is_empty());
                        (r.index, r.bytes)
                    })
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(check(before), Some(vec![]));
        let one = before.replace("g(8)", "g(8, 0, true)");
        assert_eq!(check(&one), Some(vec![(3, 9)]));
        let all = one
            .replace("f(7)", "f(7,1,false)")
            .replace("f(9)", "f(9, 255u8, true)");
        assert_eq!(check(&all), Some(vec![(8, 8), (3, 9), (5, 13)]));
        for bad in [
            one.replace("other(3)", "other(4)"),
            one.replace("f(7)", "f(7, 256, true)"),
            one.replace("café", "cafe"),
            format!("{one} "),
        ] {
            assert_eq!(check(&bad), None, "{bad}");
        }
    }

    #[test]
    fn only_plain_literals_are_eligible() {
        let before = "fn caller() { f(1) }";
        let sites = [(0, span(before, "f(1)"))];
        let check = |param: &str, insert: &str| {
            validate(
                FILE,
                EDITION,
                before,
                &before.replace("1)", &format!("1{insert})")),
                &sites,
                &params(param),
            )
        };
        for append in [", 0", ", 255u8", "\n,\n0", ", x: 0"] {
            assert!(check("x: u8", append).is_some(), "{append}");
        }
        for append in [
            ", 256",
            ", unknown: 0",
            ", mut x",
            ", take x",
            ", side()",
            ", 1 + 2",
            ", /* why */0",
            ",0,1",
            "0",
            "\u{a0},0",
            ",0)\nside(",
        ] {
            assert_eq!(check("x: u8", append), None, "{append}");
        }
        for param in ["mut x: i32", "take x: i32", "x: i32 = 1", "x: String"] {
            assert_eq!(check(param, ", 0"), None, "{param}");
        }
    }

    #[test]
    fn named_and_positional_mismatches_match_a_clean_check_after_each_insertion() {
        let before = "// 🍵\nfn f(old: i32, x: i32, flag: bool) {}\nfn caller() {\n    f(old: 7)\n    f(2)\n    f(3)\n    f(old: 8)\n    f(4)\n}";
        let sites = ["f(old: 7)", "f(2)", "f(3)", "f(old: 8)", "f(4)"]
            .map(|call| (span(before, call).start as usize, span(before, call)));
        let suffix = params("x: i32, flag: bool");
        let after = before
            .replace("old: 7)", "old: 7, flag: false, x: 0)")
            .replace("f(2)", "f(2, 0, flag: false)")
            .replace("f(3)", "f(3, true, 1i32)")
            .replace("f(old: 8)", "f(old: 8,\n flag: 42, x: 1.5)")
            .replace("f(4)", "f(4, true, 1i32)");
        let repairs =
            validate(FILE, EDITION, before, &after, &sites, &suffix).expect("verified insertions");
        assert_eq!(repairs.len(), 5);
        assert_eq!(
            repairs
                .iter()
                .map(|r| r.diagnostics.len())
                .collect::<Vec<_>>(),
            [0, 0, 2, 2, 2]
        );
        let clean = errors(&after);
        let replayed = repairs
            .into_iter()
            .flat_map(|r| r.diagnostics)
            .collect::<Vec<_>>();
        assert_eq!(replayed, clean);
    }

    #[test]
    fn labels_must_not_rebind_a_parameter() {
        let suffix = params("x: i32, flag: bool");
        let before = "f(old: 1)";
        let sites = [(1, span(before, before))];
        for after in [
            "f(old: 1, 0, false)",
            "f(old: 1, flag: false, 0)",
            "f(old: 1, old: 0, flag: false)",
            "f(old: 1, x: 0, x: 0)",
            "f(old: 1, flag: true, x: side())",
        ] {
            assert_eq!(
                validate(FILE, EDITION, before, after, &sites, &suffix),
                None,
                "{after}"
            );
        }
        // Reusing a checked tuple at a named call must not bypass the positional guard.
        let before = "f(1)\nf(old: 1)";
        let sites = [(0, span(before, "f(1)")), (1, span(before, "f(old: 1)"))];
        let after = before.replace("1)", "1, 0, false)");
        assert_eq!(
            validate(FILE, EDITION, before, &after, &sites, &suffix),
            None
        );
    }

    #[test]
    fn partial_arguments_replay_only_unsatisfied_parameters_in_declaration_order() {
        let before =
            "fn alt(old: i32, x: i32, flag: bool, y: u32) {}\nfn caller() { alt(old: 1)\nalt(2) }";
        let sites = [
            (9, span(before, "alt(old: 1)")),
            (0, span(before, "alt(2)")),
        ];
        let suffix = params("x: i32, flag: bool, y: u32");
        let after = before
            .replace("old: 1)", "old: 1, flag: 7)")
            .replace("alt(2)", "alt(2, 0, y: 42)");
        let repairs =
            validate(FILE, EDITION, before, &after, &sites, &suffix).expect("partial repair");
        assert_eq!(repairs[0].missing, ["x", "y"]);
        assert_eq!(repairs[1].missing, ["flag"]);
        let mut replayed = Vec::new();
        for (r, call) in repairs
            .iter()
            .zip(["alt(old: 1, flag: 7)", "alt(2, 0, y: 42)"])
        {
            replayed.extend(r.diagnostics.iter().cloned());
            for name in &r.missing {
                replayed.push(slime_check::missing_argument(
                    "alt",
                    name,
                    span(&after, call),
                ));
            }
        }
        assert_eq!(replayed, errors(&after));
    }

    #[test]
    fn undoing_the_signature_preserves_alias_spelling_and_final_literal_coordinates() {
        let before = "// 🍵\nfn renamed(old: i32) {}\nfn caller() { renamed(1)\nrenamed(old: 2) }";
        let sites = [
            (5, span(before, "renamed(1)")),
            (2, span(before, "renamed(old: 2)")),
        ];
        let suffix = params("x: i32, flag: bool");
        let after = before
            .replace("renamed(1)", "renamed(1, 42, true)")
            .replace("old: 2)", "old: 2,\n flag: true, x: 0 )");
        let repairs =
            validate(FILE, EDITION, before, &after, &sites, &suffix).expect("verified additions");
        let mut replayed = Vec::new();
        for (r, args) in repairs.iter().zip([" 42, true", "\n flag: true, x: 0 "]) {
            assert_eq!(r.inserted_args, span(&after, args));
            replayed.extend(
                unexpected(r.inserted_args, &after, EDITION, "renamed")
                    .expect("unexpected arguments"),
            );
        }
        assert_eq!(replayed, errors(&after));
        assert!(unexpected(repairs[0].inserted_args, &after, EDITION, "pkg.renamed").is_none());
        for bad in ["side()", "true, mut x", "99999999999999999999999999999"] {
            assert!(
                unexpected(span(bad, bad), bad, EDITION, "renamed").is_none(),
                "{bad}"
            );
        }
    }

    fn errors(source: &str) -> Vec<Diagnostic> {
        let mut clean = slime_lower::compile_source_with_edition(source, EDITION)
            .expect_err("clean check should reject the call");
        for diagnostic in &mut clean {
            for label in &mut diagnostic.labels {
                label.span.file = FILE;
            }
        }
        clean
    }

    #[test]
    fn lexical_boundaries_and_ordered_closing_delimiters_are_required() {
        let suffix = params("x: i32");
        for (before, call, new, accepted) in [
            ("f()", "f()", "f(0)", true),
            ("f(1,)", "f(1,)", "f(1, 0)", true),
            ("f(x: 1)", "f(x: 1)", "f(x: 1, 0)", false),
            ("f(g(2))", "f(g(2))", "f(g(2), 0)", true),
            ("// f(1)", "f(1)", "// f(1, 0)", false),
            ("/* f(1) */", "f(1)", "/* f(1, 0) */", false),
            ("f(1)//🍵", "f(1)", "f(1, 0)//🍵", true),
            ("f(1)//🍵", "f(1)", "f(1, 0)//☕", false),
            ("\"{f(1)}\"", "f(1)", "\"{f(1, 0)}\"", false),
            ("f(1) + g(2)", "f(1) + g(2)", "f(1) + g(2, 0)", false),
        ] {
            let sites = [(1, span(before, call))];
            assert_eq!(
                validate(FILE, EDITION, before, new, &sites, &suffix).is_some(),
                accepted,
                "{new}"
            );
        }
        let before = "f(f(1))";
        let sites = [(0, span(before, before)), (1, span(before, "f(1)"))];
        assert_eq!(
            validate(FILE, EDITION, before, "f(f(1, 0), 0)", &sites, &suffix),
            None
        );
        let ordered = [sites[1], sites[0]];
        let after = "f(f(1, 0), 2)";
        let repairs = validate(FILE, EDITION, before, after, &ordered, &suffix)
            .expect("inner and outer arguments in closing order");
        assert_eq!(repairs.len(), 2);
        assert_eq!(repairs[0].inserted_args, span(after, " 0"));
        assert_eq!(repairs[1].inserted_args, span(after, " 2"));
    }

    #[test]
    fn edition_05_treats_unescaped_brace_as_interpolation_and_double_brace_as_literal() {
        let suffix = params("x: i32");
        let v05_interp = "\"{f(1)}\"";
        let v05_escaped = "\"{{f(1)}}\"";
        let sites_i = [(1, span(v05_interp, "f(1)"))];
        let sites_e = [(1, span(v05_escaped, "f(1)"))];
        assert!(validate(FILE, Edition::V05, v05_interp, "\"{f(1, 0)}\"", &sites_i, &suffix).is_none());
        assert!(validate(FILE, Edition::V05, v05_escaped, "\"{{f(1, 0)}}\"", &sites_e, &suffix).is_none());
    }
}

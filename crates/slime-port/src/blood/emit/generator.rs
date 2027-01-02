//! Run each property trial in its own frame with Blood's deterministic draw stream.
use super::{Attr, BloodCtx, Expr};
use crate::{blood::ast::TestDecl, common::safe_ident};

fn number(attr: &Attr) -> Option<u64> {
    let [raw] = attr.args.as_slice() else {
        return None;
    };
    let normalized = raw.trim_end_matches("u64").replace('_', "");
    if let Some(hex) = normalized.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()
    } else {
        normalized.parse().ok()
    }
}

fn first_seed(namespace: &[String], name: &str) -> u64 {
    let label = if namespace.is_empty() {
        name.to_string()
    } else {
        format!("{}.{name}", namespace.join("."))
    };
    label
        .bytes()
        .fold(0xcbf29ce484222325u64, |hash, b| {
            (hash ^ u64::from(b)).wrapping_mul(0x100000001b3)
        })
        .max(1)
}

impl BloodCtx<'_> {
    pub(super) fn emit_campaign(&mut self, test: &TestDecl, attrs: &[Attr], uses: &str) {
        let mut seed = first_seed(self.namespace, &test.name);
        let mut trials = 100;
        for attr in attrs {
            match (attr.name.as_str(), number(attr)) {
                ("trials", Some(count @ 1..=1_000_000)) => trials = count,
                ("seed", Some(value)) => seed = value,
                _ => self.em.diag(
                    "M_BLOOD_PROPERTY",
                    test.line,
                    format!("check property attribute @{}", attr.name),
                ),
            }
        }
        let limit = (trials * 10).max(100);
        let name = format!("_blood_campaign_{}", self.em.fn_records.len());
        self.em.writeln("let mut accepted = 0u64");
        self.em
            .writeln(&format!("for attempt in 0u64..{limit}u64 {{"));
        self.em.indent += 1;
        self.em.writeln(&format!("let state = if attempt == 0u64 {{ 0u64 }} else {{ {seed}u64.wrapping_add(attempt - 1u64) }}"));
        self.em
            .writeln("let mut tape = _blood_fresh(state, attempt == 0u64, true)");
        self.em.writeln(&format!("{name}(mut tape)"));
        self.em.writeln("if tape.rejected { continue }");
        self.em.writeln("accepted += 1u64");
        self.em
            .writeln(&format!("if accepted == {trials}u64 {{ break }}"));
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em.writeln(&format!("assert accepted == {trials}u64"));
        self.em.indent -= 1;
        self.em.writeln("}");
        self.em
            .writeln(&format!("fn {name}(mut _blood_tape: _BloodTape){uses} {{"));
        self.em.indent += 1;
        self.bind_local("_blood_tape", "_BloodTape".into());
        if let Some(input) = &test.seed {
            let id = safe_ident(input);
            self.em.writeln(&format!(
                "let {id} = _blood_uint_span(mut _blood_tape, 0u64, 18446744073709551615u64)"
            ));
            self.bind_local(&id, "u64".into());
        }
    }

    pub(super) fn render_draw(
        &mut self,
        method: &str,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        if self.lookup_type("_blood_tape").as_deref() != Some("_BloodTape") {
            return None;
        }
        self.draw_from("_blood_tape", method, args)
    }

    pub(super) fn draw_from(
        &mut self,
        tape: &str,
        method: &str,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        Some(match (method, args) {
            ("below" | "pick", [width]) => format!(
                "_blood_pick(mut {tape}, {})",
                self.render_expr(&width.2, Some("u64"))
            ),
            ("range" | "uint_span", [lo, hi]) => format!(
                "_blood_uint_span(mut {tape}, {}, {})",
                self.render_expr(&lo.2, Some("u64")),
                self.render_expr(&hi.2, Some("u64"))
            ),
            ("bool", []) => format!("(_blood_pick(mut {tape}, 2u64) != 0u64)"),
            ("cursor", []) => format!("{tape}.at"),
            ("reject", []) => format!("{{ {tape}.rejected = true }}"),
            ("is_rejected", []) => format!("{tape}.rejected"),
            _ => return None,
        })
    }
}

impl BloodCtx<'_> {
    pub(super) fn declare_proof(&mut self) {
        self.declare_type("_BloodTape");
        self.declare("decimal_digits", include_str!("decimal_digits.slime"));
        self.declare("verify", include_str!("verify.slime"));
    }

    // The driver implements fresh scalar tape trials. Replay/regression options,
    // custom failure classes and other verify algorithms require their own ABI.
    pub(super) fn verify_call(
        &mut self,
        callee: &Expr,
        args: &[(bool, bool, Expr)],
    ) -> Option<String> {
        let Expr::Field(owner, method, _) = callee else {
            return None;
        };
        if method == "try_linearizable" {
            if let [calls, (_, _, Expr::StructLit { path, fields, base: None, .. })] = args {
                if path.is_empty() && fields.len() == 1 && fields[0].0 == "name" {
                    let recv = self.render_expr(owner, None);
                    let calls_s = self.render_expr(&calls.2, None);
                    let name_s = self.render_expr(&fields[0].1, Some("str"));
                    return Some(format!("{recv}.try_linearizable(take {calls_s}, {name_s})"));
                }
            }
        }
        if !matches!(owner.as_ref(), Expr::Ident(n,_) if n=="verify") {
            return None;
        }
        self.declare_proof();
        match (method.as_str(), args) {
            (
                "check" | "property",
                [(
                    _,
                    _,
                    Expr::StructLit {
                        fields, base: None, ..
                    },
                ), (_, _, body)],
            ) => {
                let mut options = vec![];
                for (key, value) in fields {
                    let ty = match key.as_str() {
                        "name" => "str",
                        "seed" | "trials" | "shrink_replays" => "u64",
                        _ => return None,
                    };
                    options.push(format!("{key}: {}", self.render_expr(value, Some(ty))));
                }
                for (key, default) in [
                    ("name", "\"\""),
                    ("seed", "0u64"),
                    ("trials", "100u64"),
                    ("shrink_replays", "256u64"),
                ] {
                    if !fields.iter().any(|(k, _)| k == key) {
                        options.push(format!("{key}: {default}"));
                    }
                }
                let closure = self.render_expr(body, Some("fn(mut _BloodTape) -> bool"));
                let check = if method == "property" {
                    ".assert_ok()"
                } else {
                    ""
                };
                Some(format!(
                    "_blood_verify(_BloodTrials {{ {} }}, {closure}){check}",
                    options.join(", ")
                ))
            }
            (
                "breaks",
                [label, proof, (
                    _,
                    _,
                    Expr::StructLit {
                        fields, base: None, ..
                    },
                )],
            ) => {
                let mut op = "None".to_owned();
                let mut kind = "None".to_owned();
                for (key, value) in fields {
                    match key.as_str() {
                        "op" => op = self.render_expr(value, Some("Option<str>")),
                        "kind" => {
                            let Expr::DotVariant { name, args, .. } = value else {
                                return None;
                            };
                            if name == "None" {
                                continue;
                            }
                            let [Expr::DotVariant {
                                name: tag,
                                args: Some(data),
                                ..
                            }] = args.as_deref()?
                            else {
                                return None;
                            };
                            let [value] = data.as_slice() else {
                                return None;
                            };
                            if name != "Some" || tag != "Custom" {
                                return None;
                            }
                            kind = format!("Some({})", self.render_expr(value, Some("str")));
                        }
                        _ => return None,
                    }
                }
                Some(format!(
                    "_blood_breaks({}, {}, {op}, {kind})",
                    self.render_expr(&label.2, Some("str")),
                    self.render_expr(&proof.2, Some("_BloodProof"))
                ))
            }
            ("assert_all_break", [v]) => Some(format!(
                "_blood_all_break({})",
                self.render_expr(&v.2, Some("Vec<_BloodBreak>"))
            )),
            _ => None,
        }
    }
}

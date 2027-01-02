//! Derived Show preserves source field and variant declaration order.
use super::{escape_slime_string, safe_ident, BloodCtx};
use crate::blood::ast::{Attr, FieldDecl, VariantDecl};

#[derive(Clone)]
pub(super) enum Fields {
    Struct(Vec<FieldDecl>),
    Enum(Vec<VariantDecl>),
}

pub(super) fn derives_show(attrs: &[Attr]) -> bool {
    attrs.iter().any(|a| {
        a.name == "derive"
            && a.args
                .iter()
                .any(|s| matches!(s.as_str(), "Show" | "std.Show"))
    })
}

fn literal(s: &str) -> String {
    format!("output.push_str({})", escape_slime_string(s))
}

impl BloodCtx<'_> {
    fn show_field(&mut self, var: &str, ty: &str) -> String {
        if let Some(name) = self.display_helper(ty) {
            return format!("output.push_str({name}({var}).as_str())");
        }
        if self.display_types.contains(ty) {
            return format!("{var}.show(mut output)");
        }
        format!("output.push_str(\"{{{var}}}\".as_str())")
    }
    fn record(&mut self, name: &str, fields: &[FieldDecl], prefix: &str) -> String {
        if fields.is_empty() {
            return literal(name);
        }
        let mut lines = vec![literal(&format!("{name} {{ "))];
        for (i, field) in fields.iter().enumerate() {
            let sep = if i == 0 { "" } else { ", " };
            lines.push(literal(&format!("{sep}{}: ", field.name)));
            let id = if prefix.is_empty() {
                format!("_v{i}")
            } else {
                format!("{prefix}{}", safe_ident(&field.name))
            };
            lines.push(self.show_field(&id, &self.fmt_type(&field.ty)));
        }
        lines.push(literal(" }"));
        lines.join("\n")
    }
    pub(super) fn display_helper(&mut self, ty: &str) -> Option<String> {
        let option = ty.strip_prefix("Option<").and_then(|s| s.strip_suffix('>'));
        self.generate_show(ty, option)
    }

    fn generate_show(&mut self, ty: &str, option: Option<&str>) -> Option<String> {
        let name = format!("_blood_show_{}", safe_ident(ty));
        if self.helpers.contains_key(&name) || self.cloning.contains(&name) {
            return Some(name);
        }
        let fields = self.derived_show.get(ty).cloned();
        if fields.is_none() && !option.is_some_and(|t| self.derived_show.contains_key(t)) {
            return None;
        }
        self.cloning.insert(name.clone());
        let body = if let Some(inner) = option {
            format!(
                "match input {{ .None => {}, .Some(v) => {{ {}\n{}\n{} }} }}",
                literal("Option.None"),
                literal("Option.Some { value: "),
                self.show_field("v", inner),
                literal(" }")
            )
        } else {
            match fields? {
                Fields::Struct(fields) => self.record(ty, &fields, "input."),
                Fields::Enum(variants) => {
                    let mut arms = vec![];
                    for v in variants {
                        if !v.tuple_fields.is_empty() {
                            self.cloning.remove(&name);
                            return None;
                        }
                        let mut head = format!(".{}", safe_ident(&v.name));
                        if !v.struct_fields.is_empty() {
                            let bindings = v
                                .struct_fields
                                .iter()
                                .enumerate()
                                .map(|(i, f)| format!("{}: _v{i}", safe_ident(&f.name)))
                                .collect::<Vec<_>>()
                                .join(", ");
                            head.push_str(&format!(" {{ {bindings} }}"));
                        }
                        let body = self.record(&format!("{ty}.{}", v.name), &v.struct_fields, "");
                        arms.push(format!("{head} => {{ {body} }}"));
                    }
                    format!("match input {{ {} }}", arms.join(",\n"))
                }
            }
        };
        let text = if self.compact_text {
            "_BloodText"
        } else {
            "String"
        };
        self.declare(
            &name,
            &format!(
                "fn {name}(input:{ty})->{text} {{\nlet mut output={text}.new()\n{body}\noutput\n}}"
            ),
        );
        self.cloning.remove(&name);
        Some(name)
    }
}

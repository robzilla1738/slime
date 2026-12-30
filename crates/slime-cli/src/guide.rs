//! Embedded Slime Agent Guide (`slime guide`), backed directly by `skills/slime/SKILL.md`.

use std::sync::OnceLock;

use crate::commands::json_escape;
use crate::runtime_helper::{embeds, gunzip_str};

/// Full contents of `skills/slime/SKILL.md`, gzipped in `.rodata` and inflated on demand.
fn skill_md() -> &'static str {
    static CACHE: OnceLock<String> = OnceLock::new();
    CACHE.get_or_init(|| gunzip_str(embeds::SKILL_MD_GZ)).as_str()
}

/// Conservative token estimate (`ceil(bytes / 3.5)`).
pub(crate) fn estimate_tokens(text: &str) -> usize {
    (text.len() * 2).div_ceil(7)
}

/// Parsed CLI options for `slime guide`.
#[derive(Clone, Debug)]
pub(crate) struct GuideArgs {
    pub section: Option<String>,
    pub list: bool,
    pub json: bool,
}

struct OwnedSection {
    slug: String,
    title: String,
    body: String,
}

impl GuideArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut section = None;
        let mut list = false;
        let mut json = false;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--list" => list = true,
                "--json" => json = true,
                "--section" => {
                    i += 1;
                    let raw = args
                        .get(i)
                        .ok_or_else(|| "missing topic after `--section`".to_owned())?;
                    section = Some(raw.clone());
                }
                flag if flag.starts_with('-') => {
                    return Err(format!("unknown option `{flag}` for `slime guide`"));
                }
                pos => {
                    if section.is_some() {
                        return Err(format!("unexpected extra argument `{pos}` for `slime guide`"));
                    }
                    section = Some(pos.to_owned());
                }
            }
            i += 1;
        }
        if list && section.is_some() {
            return Err("`slime guide --list` does not take a `--section` argument".to_owned());
        }
        Ok(Self {
            section,
            list,
            json,
        })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        let out = render_guide(self.section.as_deref(), self.list, self.json)?;
        print!("{out}");
        if !out.ends_with('\n') {
            println!();
        }
        Ok(0)
    }
}

fn slugify(title: &str) -> String {
    // Strip leading section numbering like "1. " or "10. ".
    let stripped = title
        .find(". ")
        .filter(|&i| title[..i].bytes().all(|b| b.is_ascii_digit()))
        .map_or(title, |i| &title[i + 2..]);
    let mut out = String::with_capacity(stripped.len());
    let mut prev_dash = false;
    for ch in stripped.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn parse_sections(md: &str) -> Vec<OwnedSection> {
    // Strip YAML frontmatter when rendering sections.
    let body = if let Some(rest) = md.strip_prefix("---\n") {
        rest.find("\n---\n").map_or(md, |end| &rest[end + 5..])
    } else {
        md
    };
    let mut sections = Vec::new();
    let mut cur_title: Option<&str> = None;
    let mut cur_body = String::new();
    let mut in_fence = false;
    for line in body.lines() {
        if line.starts_with("```") {
            in_fence = !in_fence;
        }
        if !in_fence {
            if let Some(heading) = line.strip_prefix("## ") {
                if let Some(t) = cur_title.take() {
                    sections.push(OwnedSection {
                        slug: slugify(t),
                        title: t.to_owned(),
                        body: cur_body.trim_end().to_owned(),
                    });
                    cur_body.clear();
                }
                cur_title = Some(heading.trim());
                cur_body.push_str(line);
                cur_body.push('\n');
                continue;
            }
        }
        if cur_title.is_some() {
            cur_body.push_str(line);
            cur_body.push('\n');
        }
    }
    if let Some(t) = cur_title {
        sections.push(OwnedSection {
            slug: slugify(t),
            title: t.to_owned(),
            body: cur_body.trim_end().to_owned(),
        });
    }
    sections
}

/// Renders the embedded Slime Agent Guide as human text or RFC 8259 JSON.
pub(crate) fn render_guide(
    section: Option<&str>,
    list: bool,
    json: bool,
) -> Result<String, String> {
    let skill = skill_md();
    let sections = parse_sections(skill);
    let total_tokens = estimate_tokens(skill);

    if list {
        if json {
            let items: Vec<String> = sections
                .iter()
                .map(|s| {
                    format!(
                        r#"{{"slug":"{}","title":"{}","tokens":{}}}"#,
                        json_escape(&s.slug),
                        json_escape(&s.title),
                        estimate_tokens(&s.body)
                    )
                })
                .collect();
            return Ok(format!(
                r#"{{"schema_version":1,"total_tokens":{total_tokens},"sections":[{}]}}"#,
                items.join(",")
            ));
        }
        let mut out = format!("Slime Agent Guide ({total_tokens} est. tokens):\n");
        for s in &sections {
            out.push_str(&format!(
                "  {:<28} {} ({} tok)\n",
                s.slug,
                s.title,
                estimate_tokens(&s.body)
            ));
        }
        return Ok(out);
    }

    if let Some(query) = section {
        let q = query.trim().to_ascii_lowercase().replace('_', "-");
        let matched = sections
            .iter()
            .find(|s| s.slug == q)
            .or_else(|| {
                sections
                    .iter()
                    .find(|s| s.slug.contains(&q) || s.title.to_ascii_lowercase().contains(&q))
            })
            .ok_or_else(|| {
                format!("unknown guide section `{query}` (run `slime guide --list`)")
            })?;
        if json {
            return Ok(format!(
                r#"{{"schema_version":1,"slug":"{}","title":"{}","tokens":{},"content":"{}"}}"#,
                json_escape(&matched.slug),
                json_escape(&matched.title),
                estimate_tokens(&matched.body),
                json_escape(&matched.body)
            ));
        }
        return Ok(format!("{}\n", matched.body));
    }

    if json {
        return Ok(format!(
            r#"{{"schema_version":1,"tokens":{total_tokens},"content":"{}"}}"#,
            json_escape(skill)
        ));
    }
    Ok(skill.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_md_stays_strictly_under_6000_tokens_and_sections_lookup() {
        let skill = skill_md();
        let est = estimate_tokens(skill);
        assert!(
            est < 6000,
            "skills/slime/SKILL.md is {est} estimated tokens ({} bytes); must be < 6000",
            skill.len()
        );
        let sections = parse_sections(skill);
        assert!(sections.len() >= 8, "expected >= 8 sections, got {}", sections.len());
        let list_out = render_guide(None, true, true).expect("list json");
        assert!(list_out.contains("\"sections\":["), "{list_out}");
        let pick = render_guide(Some("exclusivity"), false, false).expect("section lookup");
        assert!(pick.contains("E0404"), "{pick}");
        assert!(render_guide(Some("nonexistent_xyz_topic"), false, false).is_err());
    }
}

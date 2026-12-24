//! Read-only package upgrade checks for local and vendored consumers.

use crate::commands::json_escape;
use slime_pkg::{compare_upgrade_with_repin, UpgradeReport};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub(crate) struct UpgradeArgs {
    old: PathBuf,
    new: PathBuf,
    consumers: Vec<PathBuf>,
    repin: bool,
    json: bool,
}

impl UpgradeArgs {
    pub(crate) fn parse(args: &[String]) -> Result<Self, String> {
        let mut args = args.iter();
        let mut paths = Vec::new();
        let mut consumers = Vec::new();
        let mut repin = false;
        let mut json = false;
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--repin" => repin = true,
                "--json" => json = true,
                "--consumer" => {
                    let path = args
                        .next()
                        .filter(|path| !path.starts_with('-'))
                        .ok_or("expected a package directory after --consumer")?;
                    consumers.push(PathBuf::from(path));
                }
                option if option.starts_with('-') => {
                    return Err(format!("unknown upgrade-diff option `{option}`"))
                }
                path => paths.push(PathBuf::from(path)),
            }
        }
        let [old, new] = paths
            .try_into()
            .map_err(|_| "expected upgrade-diff OLD NEW [--consumer DIR]... [--repin] [--json]")?;
        Ok(Self {
            old,
            new,
            consumers,
            repin,
            json,
        })
    }

    pub(crate) fn run(self) -> Result<i32, String> {
        let report = compare_upgrade_with_repin(&self.old, &self.new, &self.consumers, self.repin)?;
        if self.json {
            println!("{}", as_json(&report));
        } else {
            println!("{} {} → {}", report.name, report.from, report.to);
            if report.changes.is_empty() {
                println!("No public contract changes.");
            }
            for change in &report.changes {
                println!(
                    "  [{}] {} {} {}  {} → {}",
                    change.target.as_str(),
                    if change.breaking {
                        "breaking"
                    } else {
                        "compatible"
                    },
                    change.item,
                    change.aspect,
                    change.before.as_deref().unwrap_or("absent"),
                    change.after.as_deref().unwrap_or("absent")
                );
            }
            for consumer in &report.consumers {
                println!(
                    "  [{}] consumer {} {}",
                    consumer.target.as_str(),
                    consumer.name,
                    if consumer.errors.is_empty() {
                        "builds"
                    } else {
                        "failed"
                    }
                );
                for error in &consumer.errors {
                    println!("    {error}");
                }
            }
        }
        Ok(if report.breaking() { 3 } else { 0 })
    }
}

fn quote(value: &str) -> String {
    format!("\"{}\"", json_escape(value))
}

fn as_json(report: &UpgradeReport) -> String {
    let optional = |s: &Option<String>| s.as_deref().map(quote).unwrap_or_else(|| "null".into());
    let changes = report
        .changes
        .iter()
        .map(|c| {
            format!(
                r#"{{"target":"{}","item":{},"aspect":{},"before":{},"after":{},"breaking":{}}}"#,
                c.target.as_str(),
                quote(&c.item),
                quote(c.aspect),
                optional(&c.before),
                optional(&c.after),
                c.breaking
            )
        })
        .collect::<Vec<_>>();
    let consumers = report
        .consumers
        .iter()
        .map(|c| {
            let errors = c
                .errors
                .iter()
                .map(|error| quote(error))
                .collect::<Vec<_>>();
            format!(
                r#"{{"target":"{}","name":{},"errors":[{}]}}"#,
                c.target.as_str(),
                quote(&c.name),
                errors.join(",")
            )
        })
        .collect::<Vec<_>>();
    format!(
        r#"{{"schema_version":1,"name":{},"from":{},"to":{},"breaking":{},"changes":[{}],"consumers":[{}]}}"#,
        quote(&report.name),
        quote(&report.from),
        quote(&report.to),
        report.breaking(),
        changes.join(","),
        consumers.join(",")
    )
}

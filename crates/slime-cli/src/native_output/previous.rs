//! Guard the uninstalled tail of an interrupted library publication.
//! The public receipt stays byte-identical. Its temporary name distinguishes
//! guarded transactions from legacy journals even if the guard is missing.
use super::{binary::fingerprint, library_file, regular, Publication};
use slime_pkg::sha256_hex;
use std::fs;
use std::io;
use std::path::Path;

pub(super) const RECEIPT: &str = "receipt-v1";
pub(super) const SUFFIX: &str = ".before-v1";

fn invalid() -> io::Error {
    io::Error::other("invalid native library publication guard")
}

impl Publication<'_> {
    fn guard_path(&self) -> std::path::PathBuf {
        self.pending.join(format!("{}{SUFFIX}", self.receipt))
    }

    // Bind each fingerprint by position in the sealed receipt's installation
    // order. Keep a slot for a potentially retired generated C header even
    // after a crash partway through retiring it.
    fn destinations(&self) -> impl Iterator<Item = &str> {
        [&self.receipt, &self.archive, &self.object]
            .into_iter()
            .chain(&self.auxiliary)
            .map(String::as_str)
    }

    pub(super) fn guard(&self, receipt: &str) -> io::Result<()> {
        let mut body = sha256_hex(receipt.as_bytes());
        for name in self.destinations() {
            body.push('\n');
            body.push_str(&fingerprint(&self.root.join(name))?);
        }
        body.push('\n');
        body.push_str(&match &self.retire {
            Some(name) => fingerprint(&self.root.join(name))?,
            None => "-".into(),
        });
        let seal = sha256_hex(body.as_bytes());
        fs::write(self.guard_path(), format!("{seal}\n{body}"))
    }

    pub(super) fn validate_guard(&self, receipt: &str) -> io::Result<()> {
        let path = self.guard_path();
        if !regular(&path)? {
            return Err(invalid());
        }
        let text = fs::read_to_string(path)?;
        let (seal, body) = text.split_once('\n').ok_or_else(invalid)?;
        let mut lines = body.lines();
        if sha256_hex(body.as_bytes()) != seal
            || lines.next() != Some(sha256_hex(receipt.as_bytes()).as_str())
        {
            return Err(invalid());
        }
        for name in self.destinations() {
            let expected = lines.next().ok_or_else(invalid)?;
            let source = if name == self.receipt { RECEIPT } else { name };
            if !library_file(&self.pending, source)? {
                // Already installed. verified_files checked these bytes.
                continue;
            }
            let withdraw = name == self.receipt || name == self.archive || name == self.object;
            check(&self.root.join(name), expected, withdraw)?;
        }
        let retired = lines.next().ok_or_else(invalid)?;
        if let Some(name) = &self.retire {
            check(&self.root.join(name), retired, true)?;
        }
        if lines.next().is_some() {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn clear_guard(&self) -> io::Result<()> {
        fs::remove_file(self.guard_path())
    }
}

fn check(path: &Path, expected: &str, withdraw: bool) -> io::Result<()> {
    let actual = fingerprint(path)?;
    if actual != expected && !(withdraw && actual == "-") {
        return Err(io::Error::other(format!(
            "native output changed during interrupted publication: {}; restore the preceding file or use a different output directory",
            path.display()
        )));
    }
    Ok(())
}

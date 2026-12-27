//! Optional progress observations. Candidate text must never enter a proof report.
use std::io::Read;
use std::os::{fd::OwnedFd, unix::net::UnixStream};
use std::process::Command;

pub(super) fn observe(cmd: &mut Command) -> std::io::Result<Option<UnixStream>> {
    if std::env::var_os("SLIME_TRACE_STARTUP").as_deref() != Some("1".as_ref()) {
        return Ok(None);
    }
    // Neither a verbose child nor a descendant holding stderr open may
    // suspend the deadline. Keep the receiver alive for the child's lifetime.
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    writer.set_nonblocking(true)?;
    cmd.env("SLIME_TRACE_STARTUP", "1")
        .stderr(OwnedFd::from(writer));
    Ok(Some(reader))
}

pub(super) fn progress(reader: &UnixStream) -> String {
    const STEPS: [&str; 7] = [
        "main",
        "worker",
        "db_open",
        "db_ready",
        "writer_ready",
        "listen",
        "listening",
    ];
    let mut buffer = [0u8; 4096];
    let mut bytes = 0;
    let mut stream = reader;
    while bytes < buffer.len() {
        match stream.read(&mut buffer[bytes..]) {
            Ok(0) | Err(_) => break,
            Ok(n) => bytes += n,
        }
    }
    let mut seen = Vec::new();
    for line in buffer[..bytes].split_inclusive(|b| *b == b'\n') {
        let Some(step) = line
            .strip_prefix(b"slime-startup ")
            .and_then(|v| v.strip_suffix(b"\n"))
        else {
            continue;
        };
        let Some(name) = STEPS.iter().find(|name| name.as_bytes() == step) else {
            continue;
        };
        if !seen.contains(name) {
            seen.push(*name);
        }
    }
    if seen.is_empty() {
        "none observed".into()
    } else {
        seen.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn only_complete_known_steps_survive() -> std::io::Result<()> {
        let (reader, mut writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        assert_eq!(progress(&reader), "none observed");
        writer.write_all(b"private\nslime-startup main\nslime-startup main\nslime-startup db_open\nslime-startup secret\nslime-startup listen")?;
        assert_eq!(progress(&reader), "main,db_open");
        Ok(())
    }
}

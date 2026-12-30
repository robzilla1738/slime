//! Deterministic token-soup parser fuzz driver for H12's billion-parse proof.
//!
//! Usage: `parser_fuzz --iterations N --threads T --seed S`.
//! Each thread owns a disjoint deterministic shard and records the last
//! iteration index so a crash can be reduced from its seed and shard.

#![allow(clippy::unwrap_used, missing_docs, clippy::print_stdout)]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;

use slime_diagnostics::FileId;
use slime_syntax::{parse, parse_with_edition, Edition};

const TOKENS: &[&str] = &[
    "fn", "struct", "enum", "trait", "impl", "capability", "mod", "use", "pub", "let", "mut",
    "take", "const", "type", "extern", "test", "if", "else", "match", "for", "in", "while",
    "loop", "break", "continue", "return", "assert", "where", "uses", "with", "self", "Self",
    "true", "false", "x", "Foo", "_", "(", ")", "{", "}", "[", "]", "<", ">", "<<", ">>", "<=",
    ">=", "==", "!=", "=", "+=", "-=", "*=", "/=", ".", "..", "..=", ",", ";", ":", "::", "->",
    "=>", "@", "@!", "?", "+", "-", "*", "/", "%", "!", "~", "&", "&&", "|", "||", "^", "0", "1.5f32",
    "0xff", "\"s\"", "r#\"raw\"#", "'a'", "\n", "// c\n", "/* c */", "\"\\u{1F600}\"", "café",
    "\"unterminated", "/* nested /*", "r###\"", "\\", "\u{0000}", "\u{7f}",
];

const RAW_CHARS: &[char] = &[
    'f', 'n', 's', 't', 'r', 'u', 'c', 'e', 'x', '0', '1', '9', '"', '\'', '{', '}', '(', ')',
    '[', ']', '<', '>', '=', '!', '+', '-', '*', '/', '%', '.', ',', ';', ':', '@', '?', '&', '|',
    '^', '~', '\\', ' ', '\n', '\t', '#', '_', '\u{00e9}', '\u{1f600}',
];

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn soup(rng: &mut Rng, src: &mut String) {
    src.clear();
    let mode = rng.next() & 15;
    if mode == 0 {
        let len = rng.below(40);
        for _ in 0..len {
            let ch = RAW_CHARS[rng.below(RAW_CHARS.len())];
            src.push(ch);
        }
        return;
    }
    let len = rng.below(28);
    for _ in 0..len {
        let tok = TOKENS[rng.below(TOKENS.len())];
        src.push_str(tok);
        if !tok.ends_with('\n') {
            src.push(' ');
        }
    }
}

fn thread_seed(seed: u64, index: u64) -> u64 {
    let mut x = seed ^ index.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 33;
    if x == 0 {
        0x51a3_e001_c0de_cafe
    } else {
        x
    }
}

fn parse_slice(edition: bool, src: &str) -> u64 {
    let res = if edition {
        parse_with_edition(FileId(0), src, Edition::V05)
    } else {
        parse(FileId(0), src)
    };
    (res.tokens.len() as u64)
        .wrapping_add(res.diagnostics.as_slice().len() as u64)
        .wrapping_add(res.module.items.len() as u64)
}

fn main() {
    let mut iterations: u64 = 1_000_000;
    let mut threads: u64 = thread::available_parallelism()
        .map(|n| n.get() as u64)
        .unwrap_or(1);
    let mut seed: u64 = 0x51a3_e001_c0de_cafe;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args.next().unwrap_or_else(|| {
            eprintln!("missing value for {arg}");
            std::process::exit(2);
        });
        let parsed: u64 = value.parse().unwrap_or_else(|_| {
            eprintln!("invalid number for {arg}: {value}");
            std::process::exit(2);
        });
        match arg.as_str() {
            "--iterations" => iterations = parsed,
            "--threads" => threads = parsed.max(1),
            "--seed" => seed = parsed,
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }

    let started = std::time::Instant::now();
    let per_thread = iterations / threads;
    let remainder = iterations % threads;
    let done = Arc::new(AtomicU64::new(0));
    let failed = Arc::new(AtomicU64::new(0));
    let mut handles = Vec::new();
    for tid in 0..threads {
        let count = per_thread + u64::from(tid < remainder);
        let tseed = thread_seed(seed, tid);
        let done = Arc::clone(&done);
        let failed = Arc::clone(&failed);
        handles.push(thread::spawn(move || {
            let mut rng = Rng(tseed);
            let mut src = String::with_capacity(256);
            let mut checksum = 0u64;
            for i in 0..count {
                soup(&mut rng, &mut src);
                let edition = rng.next() & 1 == 0;
                checksum = checksum.wrapping_add(parse_slice(edition, &src));
                done.fetch_add(1, Ordering::Relaxed);
                if i & 0x3ff == 0 {
                    failed.store(tid << 32 | (i & 0xffff_ffff), Ordering::Relaxed);
                }
            }
            (tid, checksum)
        }));
    }
    let mut checksum = 0u64;
    for handle in handles {
        match handle.join() {
            Ok((_, thread_checksum)) => checksum = checksum.wrapping_add(thread_checksum),
            Err(payload) => {
                let info = failed.load(Ordering::Relaxed);
                eprintln!(
                    "parser_fuzz panic: thread={} near_iteration={} seed={seed}",
                    info >> 32,
                    info & 0xffff_ffff
                );
                let msg = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "<non-string panic>".to_string());
                eprintln!("panic message: {msg}");
                std::process::exit(1);
            }
        }
    }
    println!(
        "parser_fuzz iterations={} threads={} seed={seed} checksum={checksum:016x} seconds={:.3}",
        done.load(Ordering::Relaxed),
        threads,
        started.elapsed().as_secs_f64()
    );
}

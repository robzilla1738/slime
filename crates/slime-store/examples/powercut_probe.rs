//! Ready-to-run real physical power-cut probe for S06 external hardware verification.
//!
//! Run on a host attached to a switched outlet / PDU capable of 1,000 hard power cuts:
//!   cargo run --release -p slime-store --example powercut_probe -- write  --dir /mnt/dut/store --receipts /mnt/control/receipts.log --count 100
//!   (cut power externally while `write` runs; restore power)
//!   cargo run --release -p slime-store --example powercut_probe -- verify --dir /mnt/dut/store --receipts /mnt/control/receipts.log
//!
//! A receipt is appended and fsynced to `--receipts` ONLY after `Store` finishes `tx.commit()`
//! (WAL append + fsync). `verify` cross-checks every acknowledged receipt against BOTH
//! `Store::open` and independent `inspect_dir` + `verify_index_invariants`.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;

use slime_store::{inspect_dir, verify_index_invariants, OsStoreFs, Store};

fn arg_val(args: &[String], flag: &str) -> String {
    let idx = args.iter().position(|a| a == flag).unwrap_or_else(|| {
        panic!("missing required flag {flag}");
    });
    args.get(idx + 1).cloned().unwrap_or_else(|| {
        panic!("missing value for {flag}");
    })
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mode = args.get(1).map(String::as_str).unwrap_or("help");
    match mode {
        "write" => {
            let dir = PathBuf::from(arg_val(&args, "--dir"));
            let receipts_path = PathBuf::from(arg_val(&args, "--receipts"));
            let count: u64 = arg_val(&args, "--count").parse().expect("u64 count");
            let mut store = Store::open(OsStoreFs::open(&dir).expect("open fs")).expect("open store");
            if store.list_indexes("tx").expect("list idx").is_empty() {
                let mut tx = store.begin_tx();
                tx.create_index("tx", "bucket").expect("create idx");
                tx.commit().expect("init idx");
            }
            let mut rfile = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&receipts_path)
                .expect("open receipts");
            let start_seq = store.stats().durable_seq;
            for i in 1..=count {
                let seq_tag = start_seq + i;
                let pk = seq_tag.to_be_bytes().to_vec();
                let bucket = format!("b{}", seq_tag % 8).into_bytes();
                let mut tx = store.begin_tx();
                tx.put_indexed("tx", pk, seq_tag.to_le_bytes().to_vec(), &[("bucket", &bucket)])
                    .expect("put_indexed");
                let durable_seq = tx.commit().expect("commit");
                writeln!(rfile, "{durable_seq}:{seq_tag}").expect("write receipt");
                rfile.sync_all().expect("sync receipt");
                if i % 32 == 0 {
                    store.checkpoint().expect("checkpoint");
                }
            }
            println!("WROTE {count} acknowledged durable commits (last_seq={})", store.stats().durable_seq);
        }
        "verify" => {
            let dir = PathBuf::from(arg_val(&args, "--dir"));
            let receipts_path = PathBuf::from(arg_val(&args, "--receipts"));
            let insp = inspect_dir(&dir).expect("inspect_dir");
            verify_index_invariants(&insp).expect("verify_index_invariants");
            let store = Store::open(OsStoreFs::open(&dir).expect("open fs")).expect("open store");
            store.verify_indexes().expect("store verify_indexes");
            assert_eq!(store.stats().durable_seq, insp.durable_seq, "durable_seq mismatch vs inspector");

            let f = File::open(&receipts_path).expect("open receipts");
            let mut checked = 0u64;
            for line in BufReader::new(f).lines() {
                let line = line.expect("read line");
                if line.trim().is_empty() {
                    continue;
                }
                let (dseq_s, tag_s) = line.split_once(':').expect("receipt format seq:tag");
                let dseq: u64 = dseq_s.parse().expect("dseq");
                let tag: u64 = tag_s.parse().expect("tag");
                let pk = tag.to_be_bytes().to_vec();
                let expected_val = tag.to_le_bytes().to_vec();
                assert!(
                    store.stats().durable_seq >= dseq,
                    "LOST COMMIT: store durable_seq={} < acknowledged={dseq}",
                    store.stats().durable_seq
                );
                assert_eq!(
                    store.get("tx", &pk).expect("get"),
                    Some(expected_val.clone()),
                    "MISSING ROW for acknowledged tag={tag}"
                );
                assert_eq!(
                    insp.entries.get(&("tx".to_owned(), pk)),
                    Some(&expected_val),
                    "INSPECTOR MISMATCH for tag={tag}"
                );
                checked += 1;
            }
            println!(
                "VERIFIED {checked} acknowledged receipts (durable_seq={}, checkpoint_seq={}, discarded_tail={})",
                store.stats().durable_seq,
                store.stats().checkpoint_seq,
                insp.discarded_tail_bytes
            );
        }
        _ => {
            eprintln!("usage: powercut_probe <write|verify> --dir <store_dir> --receipts <log> [--count N]");
            std::process::exit(2);
        }
    }
}

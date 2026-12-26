//! T20 Phase A verification:
//! - CRC32C Castagnoli vector
//! - 1,000,000 crash-injected durability/serializability trials (torn WAL, SIGKILL, ENOSPC, CoW compaction)
//! - Cold recovery of a real >= 1 GiB store on disk in < 1.0 s (cleaned up immediately)
//! - Non-destructive schema evolution & breaking change rejection
//! - `comptime` SQL DDL + query typechecking with nearest-column suggestions
//! - Pure safe-Rust PostgreSQL wire v3 SCRAM-SHA-256 + Extended Query round-trip over loopback TCP

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{BufWriter, Seek, SeekFrom, Write};
#[cfg(feature = "pg")]
use std::net::TcpListener;
use std::path::PathBuf;
#[cfg(feature = "pg")]
use std::thread;
use std::time::Instant;

#[cfg(feature = "pg")]
use slime_store::pg_wire::{
    read_frontend_raw, read_startup, BackendMsg, PgClient, PgFieldDesc, ScramServer,
};
use slime_store::store::{build_snapshot_header, encode_snapshot_index};
use slime_store::{
    check_sql, crc32c, migrate_record, migrate_record_with, parse_create_table, plan_migration,
    FieldType, MemStoreFs, MigrationError, OsStoreFs, QueryKind, SchemaField, SqlValue, Store,
    StoreFs, StructSchema, WalOp,
};

struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }
}

#[test]
fn crc32c_matches_castagnoli_vector() {
    assert_eq!(crc32c(b"123456789"), 0xe306_9283);
    assert_eq!(crc32c(b""), 0x0000_0000);

    // Snapshot data and index corruption must both be caught deterministically by CRC32C.
    let mut store = Store::open(MemStoreFs::new()).expect("open");
    let mut tx = store.begin_tx();
    tx.put("kv", b"k".to_vec(), b"value-123".to_vec());
    tx.commit().expect("commit");
    store.checkpoint().expect("checkpoint");
    let mut fs = store.into_fs();
    fs.corrupt_from_end("snapshot.cow", 2);
    assert!(matches!(Store::open(fs), Err(slime_store::StoreError::Corrupt(_))));

    let mut store2 = Store::open(MemStoreFs::new()).expect("open2");
    let mut tx2 = store2.begin_tx();
    tx2.put("kv", b"k".to_vec(), b"value-123".to_vec());
    tx2.commit().expect("commit2");
    store2.checkpoint().expect("checkpoint2");
    store2.fs_mut().corrupt_from_end("snapshot.cow", 40);
    // Re-open catches corrupt entry CRC on read (index offset/len intact).
    let reopened = Store::open(store2.into_fs()).expect("reopen2");
    assert!(matches!(reopened.get("kv", b"k"), Err(slime_store::StoreError::Corrupt(_))));
}

#[test]
fn one_million_crash_injected_wal_and_cow_trials_preserve_serializability() {
    let start = Instant::now();
    let mut rng = Rng(0x2026_1225_0000_0001);
    let mut fs = MemStoreFs::new();
    let mut store = Store::open(fs.clone()).expect("init store");
    let mut oracle: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
    let mut crashes = 0usize;
    let mut checkpoints = 0usize;
    let mut rollbacks = 0usize;
    let mut enospc_hits = 0usize;

    const TRIALS: usize = 1_000_000;
    for i in 0..TRIALS {
        let key = (rng.next_usize(16) as u32).to_le_bytes().to_vec();
        let val = (i as u64).to_le_bytes().to_vec();
        let action = rng.next_usize(20);

        match action {
            0..=11 => {
                // Normal or fault-injected commit.
                let inject_enospc = action == 11;
                if inject_enospc {
                    if (rng.next_u64() & 1) == 0 {
                        store.fs_mut().enospc_partial_bytes = Some(rng.next_usize(28));
                    } else {
                        store.fs_mut().fail_next_sync = true;
                    }
                }
                let mut tx = store.begin_tx();
                let is_del = (rng.next_u64() & 7) == 0;
                if is_del {
                    tx.delete("kv", key.clone());
                    assert_eq!(tx.get("kv", &key).expect("ryow"), None);
                } else {
                    tx.put("kv", key.clone(), val.clone());
                    assert_eq!(tx.get("kv", &key).expect("ryow").as_deref(), Some(val.as_slice()));
                }
                match tx.commit() {
                    Ok(_) => {
                        if is_del {
                            oracle.remove(&key);
                        } else {
                            oracle.insert(key, val);
                        }
                    }
                    Err(_) => {
                        enospc_hits += 1;
                    }
                }
            }
            12..=13 => {
                // Explicit or Drop rollback must never leak dirty writes.
                let mut tx = store.begin_tx();
                tx.put("kv", key.clone(), val);
                drop(tx);
                rollbacks += 1;
            }
            14 => {
                // Group commit of 2 ops.
                let k2 = (rng.next_usize(16) as u32).to_le_bytes().to_vec();
                let v2 = ((i + 7) as u64).to_le_bytes().to_vec();
                if store
                    .commit_group(&[
                        vec![WalOp::Put {
                            table: "kv".into(),
                            key: key.clone(),
                            value: val.clone(),
                        }],
                        vec![WalOp::Put {
                            table: "kv".into(),
                            key: k2.clone(),
                            value: v2.clone(),
                        }],
                    ])
                    .is_ok()
                {
                    oracle.insert(key, val);
                    oracle.insert(k2, v2);
                }
            }
            15 => {
                // CoW checkpoint (occasionally failing with ENOSPC mid-checkpoint).
                if (rng.next_u64() & 7) == 0 {
                    store.fs_mut().fail_next_atomic = true;
                }
                if store.checkpoint().is_ok() {
                    checkpoints += 1;
                }
            }
            16 => {
                // Simulated SIGKILL with optional torn unsynced WAL prefix & full cold recovery.
                fs = store.into_fs();
                let _ = fs.append("wal.log", b"SLMF\x01\x02partial_uncommitted_tail");
                let torn = match rng.next_usize(3) {
                    0 => None,
                    1 => Some(rng.next_usize(20)),
                    _ => Some(32),
                };
                fs.simulate_sigkill(torn);
                store = Store::open(fs.clone()).expect("recovery must never fail");
                crashes += 1;
            }
            _ => {
                // Strict serializability read check against acknowledged oracle.
                assert_eq!(store.get("kv", &key).expect("read"), oracle.get(&key).cloned());
            }
        }
    }

    // Final crash + cold reopen + full oracle scan across all keys.
    fs = store.into_fs();
    fs.simulate_sigkill(Some(11));
    let recovered = Store::open(fs).expect("final recovery");
    for k in 0u32..16 {
        let kb = k.to_le_bytes().to_vec();
        assert_eq!(
            recovered.get("kv", &kb).expect("final get"),
            oracle.get(&kb).cloned(),
            "key {k} diverged after 1,000,000 crash trials"
        );
    }
    eprintln!(
        "T20 1,000,000 crash trials PASS in {:.3}s (crashes={crashes}, checkpoints={checkpoints}, rollbacks={rollbacks}, enospc_hits={enospc_hits})",
        start.elapsed().as_secs_f64()
    );
}

struct TempDirGuard(PathBuf);
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn one_gib_store_cold_recovery_under_one_second() {
    let dir = std::env::temp_dir().join(format!("slime_t20_1gib_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let _cleanup = TempDirGuard(dir.clone());

    // Stream a real >= 1 GiB `snapshot.cow` (1024 x 1 MiB CRC32C-checksummed entries).
    let snap_path = dir.join("snapshot.cow");
    let chunk = vec![0x5au8; 1024 * 1024];
    let chunk_crc = crc32c(&chunk);
    let mut rows = Vec::with_capacity(1024);
    {
        let f = File::create(&snap_path).expect("create snapshot");
        let mut w = BufWriter::with_capacity(4 * 1024 * 1024, f);
        w.write_all(&[0u8; 32]).expect("placeholder hdr");
        let mut offset = 32u64;
        for i in 0u32..1024 {
            w.write_all(&chunk).expect("write 1 MiB chunk");
            rows.push(("blobs".to_owned(), i.to_be_bytes().to_vec(), offset, chunk.len() as u32, chunk_crc));
            offset += chunk.len() as u64;
        }
        let mut idx = encode_snapshot_index(&rows).expect("encode idx");
        let icrc = crc32c(&idx);
        idx.extend_from_slice(&icrc.to_le_bytes());
        let idx_len = idx.len() as u32;
        w.write_all(&idx).expect("write idx");
        let hdr = build_snapshot_header(1, offset, idx_len);
        let mut f = w.into_inner().expect("flush");
        f.seek(SeekFrom::Start(0)).expect("seek 0");
        f.write_all(&hdr).expect("write hdr");
        f.sync_all().expect("sync snapshot");
    }
    let snap_size = fs::metadata(&snap_path).expect("stat").len();
    assert!(snap_size >= 1024 * 1024 * 1024, "snapshot must be >= 1 GiB, got {snap_size}");

    // Append 10 committed tail WAL frames on top of the 1 GiB snapshot.
    {
        let os_fs = OsStoreFs::open(&dir).expect("open os fs");
        let mut store = Store::open(os_fs).expect("open for wal");
        for i in 0u32..10 {
            let mut tx = store.begin_tx();
            tx.put("meta", i.to_be_bytes().to_vec(), format!("tail-{i}").into_bytes());
            tx.commit().expect("wal commit");
        }
    }

    // Measure cold reopen from disk (verifies superblock + index CRC32C + tail WAL replay).
    let t0 = Instant::now();
    let os_fs = OsStoreFs::open(&dir).expect("reopen os fs");
    let recovered = Store::open(os_fs).expect("cold recover 1 GiB store");
    let elapsed = t0.elapsed();

    assert_eq!(recovered.stats().snapshot_entries, 1024);
    assert_eq!(recovered.stats().replayed_frames, 10);
    assert_eq!(
        recovered.get("meta", &9u32.to_be_bytes()).expect("tail get").as_deref(),
        Some(b"tail-9".as_slice())
    );
    // Spot-check CRC32C-verified 1 MiB blob reads from first and last snapshot entries.
    assert_eq!(
        recovered.get("blobs", &0u32.to_be_bytes()).expect("blob 0").expect("present").len(),
        1024 * 1024
    );
    assert_eq!(
        recovered.get("blobs", &1023u32.to_be_bytes()).expect("blob 1023").expect("present").len(),
        1024 * 1024
    );
    eprintln!(
        "T20 1 GiB cold recovery ({} bytes): {:.3} ms (target < 1000 ms)",
        snap_size,
        elapsed.as_secs_f64() * 1000.0
    );
    assert!(elapsed.as_secs_f64() < 1.0, "1 GiB recovery took {elapsed:?}");
}

#[test]
fn schema_evolution_handles_add_reorder_and_blocks_breaking_types() {
    let old = StructSchema {
        name: "user".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "name".into(), ty: FieldType::Text, nullable: false, default_val: None },
        ],
    };
    let evolved = StructSchema {
        name: "user".into(),
        fields: vec![
            SchemaField { name: "name".into(), ty: FieldType::Text, nullable: false, default_val: None },
            SchemaField {
                name: "role".into(),
                ty: FieldType::Text,
                nullable: false,
                default_val: Some(SqlValue::Text("member".into())),
            },
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
        ],
    };
    let row = vec![SqlValue::I64(7), SqlValue::Text("ada".into())];
    let migrated = migrate_record(&old, &evolved, &row).expect("non-destructive migrate");
    assert_eq!(
        migrated,
        vec![SqlValue::Text("ada".into()), SqlValue::Text("member".into()), SqlValue::I64(7)]
    );

    let breaking = StructSchema {
        name: "user".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::Text, nullable: false, default_val: None },
            SchemaField { name: "name".into(), ty: FieldType::Text, nullable: false, default_val: None },
        ],
    };
    assert!(matches!(
        plan_migration(&old, &breaking),
        Err(MigrationError::IncompatibleType { field, .. }) if field == "id"
    ));
    let explicit = migrate_record_with(&old, &breaking, &row, |r| {
        let SqlValue::I64(id) = r[0] else { unreachable!() };
        vec![SqlValue::Text(id.to_string()), r[1].clone()]
    })
    .expect("explicit migrator");
    assert_eq!(explicit[0], SqlValue::Text("7".into()));
    assert!(matches!(
        migrate_record_with(&old, &breaking, &row, |r| vec![r[0].clone(), r[1].clone()]),
        Err(MigrationError::IncompatibleType { field, .. }) if field == "id"
    ));
}

#[test]
fn comptime_sql_checker_validates_schemas_params_joins_and_typos() {
    let orders = parse_create_table(
        "CREATE TABLE orders (id BIGINT PRIMARY KEY, customer_id BIGINT NOT NULL, total DOUBLE PRECISION NOT NULL, note TEXT);",
    )
    .expect("ddl orders");
    let users = parse_create_table(
        "CREATE TABLE users (id BIGINT PRIMARY KEY, email TEXT NOT NULL);",
    )
    .expect("ddl users");
    let schemas = vec![orders, users];

    let q = check_sql(
        "SELECT o.id, u.email, o.note, COUNT(*) AS cnt FROM orders o LEFT JOIN users u ON o.customer_id = u.id WHERE o.total >= $1 GROUP BY o.id, u.email, o.note LIMIT $2;",
        &schemas,
    )
    .expect("valid join select");
    assert_eq!(q.kind, QueryKind::Select);
    assert_eq!(q.params, vec![FieldType::F64, FieldType::I64]);
    assert_eq!(q.columns.len(), 4);
    assert!(!q.columns[0].nullable);
    assert!(q.columns[1].nullable, "LEFT JOIN column must be nullable");
    assert!(q.columns[2].nullable, "note column is nullable");
    assert_eq!(q.columns[3].ty, FieldType::I64);

    let ins = check_sql(
        "INSERT INTO orders (id, customer_id, total) VALUES ($1, $2, $3);",
        &schemas,
    )
    .expect("valid insert");
    assert_eq!(ins.params, vec![FieldType::I64, FieldType::I64, FieldType::F64]);

    let typo = check_sql("SELECT totl FROM orders;", &schemas).expect_err("typo must fail");
    assert!(typo.message.contains("did you mean `total`?"), "{typo}");

    let bad_cmp = check_sql("SELECT id FROM orders WHERE total = 'abc';", &schemas)
        .expect_err("type mismatch must fail");
    assert!(bad_cmp.message.contains("mismatch"), "{bad_cmp}");

    let bad_null = check_sql(
        "INSERT INTO orders (id, customer_id, total) VALUES (1, 2, NULL);",
        &schemas,
    )
    .expect_err("NOT NULL violation must fail");
    assert!(bad_null.message.contains("NOT NULL"), "{bad_null}");

    // Regression checks from #83: UTF-8 string literals, nullable col type mismatch, SELECT * LEFT JOIN,
    // missing comma, omitted NOT NULL column, qualified default col name, and leading param `WHERE $1 = col`.
    check_sql("SELECT o.id FROM orders o WHERE o.note = 'café ☕';", &schemas)
        .expect("utf8 literal");
    assert!(check_sql("SELECT id FROM orders WHERE note = 42;", &schemas).is_err());
    let star_left = check_sql("SELECT * FROM orders o LEFT JOIN users u ON o.customer_id = u.id;", &schemas)
        .expect("select * left join");
    assert!(star_left.columns.iter().find(|c| c.name == "email").expect("email col").nullable);
    assert!(check_sql("SELECT id total FROM orders;", &schemas).is_err());
    assert!(check_sql("INSERT INTO orders (id) VALUES (1);", &schemas).is_err());
    let qual = check_sql("SELECT o.id FROM orders o WHERE $1 = o.id;", &schemas).expect("leading param");
    assert_eq!(qual.columns[0].name, "id");
    assert_eq!(qual.params, vec![FieldType::I64]);
}

#[cfg(feature = "pg")]
#[test]
fn pg_wire_v3_scram_sha256_and_extended_query_over_loopback_tcp() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock pg");
    let addr = listener.local_addr().expect("addr");

    let srv = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept");
        let (user, db) = read_startup(&mut sock).expect("startup");
        assert_eq!(user, "slime");
        assert_eq!(db, "shop");

        sock.write_all(&BackendMsg::AuthSasl(vec!["SCRAM-SHA-256".into()]).encode())
            .expect("sasl offer");

        let (tag, body) = read_frontend_raw(&mut sock).expect("sasl init");
        assert_eq!(tag, b'p');
        let nul = body.iter().position(|&b| b == 0).expect("mechanism nul");
        let data_len = i32::from_be_bytes(body[nul + 1..nul + 5].try_into().expect("4B len")) as usize;
        let client_first = std::str::from_utf8(&body[nul + 5..nul + 5 + data_len]).expect("utf8 client_first");

        let mut scram = ScramServer::new("s3cr3t-pass", b"slime-salt-16b!!".to_vec(), 4096, "srv-nonce");
        let server_first = scram.handle_client_first(client_first).expect("srv first");
        sock.write_all(&BackendMsg::AuthSaslContinue(server_first.into_bytes()).encode())
            .expect("sasl cont");

        let (tag2, body2) = read_frontend_raw(&mut sock).expect("sasl resp");
        assert_eq!(tag2, b'p');
        let client_final = std::str::from_utf8(&body2).expect("utf8 client_final");
        let server_final = scram.handle_client_final(client_final).expect("srv final");
        sock.write_all(&BackendMsg::AuthSaslFinal(server_final.into_bytes()).encode())
            .expect("sasl final");
        sock.write_all(&BackendMsg::AuthOk.encode()).expect("auth ok");
        // Interleave PG v3 startup metadata messages (`S`, `K`, `N`) before ReadyForQuery.
        sock.write_all(
            &BackendMsg::ParameterStatus {
                name: "server_version".into(),
                value: "17.0".into(),
            }
            .encode(),
        )
        .expect("param status");
        sock.write_all(
            &BackendMsg::BackendKeyData {
                process_id: 1234,
                secret_key: 5678,
            }
            .encode(),
        )
        .expect("backend key");
        sock.write_all(&BackendMsg::NoticeResponse("startup notice".into()).encode())
            .expect("notice");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("ready");

        // Drain Parse/Bind/Describe/Execute/Sync and return 1 typed DataRow.
        loop {
            let (qtag, _) = read_frontend_raw(&mut sock).expect("query msg");
            if qtag == b'S' {
                break;
            }
        }
        sock.write_all(&BackendMsg::ParseComplete.encode()).expect("parse ok");
        sock.write_all(&BackendMsg::BindComplete.encode()).expect("bind ok");
        sock.write_all(&BackendMsg::NoticeResponse("query notice".into()).encode())
            .expect("query notice");
        sock.write_all(
            &BackendMsg::ParameterStatus {
                name: "application_name".into(),
                value: "slime_shop".into(),
            }
            .encode(),
        )
        .expect("query param");
        sock.write_all(
            &BackendMsg::RowDescription(vec![
                PgFieldDesc { name: "id".into(), type_oid: 20, format: 0 },
                PgFieldDesc { name: "name".into(), type_oid: 25, format: 0 },
            ])
            .encode(),
        )
        .expect("row desc");
        sock.write_all(
            &BackendMsg::DataRow(vec![Some(b"42".to_vec()), Some(b"mug".to_vec())]).encode(),
        )
        .expect("data row");
        sock.write_all(&BackendMsg::CommandComplete("SELECT 1".into()).encode())
            .expect("cmd complete");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("ready");

        let (t, _) = read_frontend_raw(&mut sock).expect("term");
        assert_eq!(t, b'X');
    });

    let mut client = PgClient::connect_scram(addr, "slime", "s3cr3t-pass", "shop").expect("pg connect");
    let res = client
        .execute_extended("SELECT id, name FROM orders WHERE id = $1", &[Some(b"42".to_vec())])
        .expect("pg exec");
    assert_eq!(res.command_tag, "SELECT 1");
    assert_eq!(res.fields.len(), 2);
    assert_eq!(res.rows, vec![vec![Some(b"42".to_vec()), Some(b"mug".to_vec())]]);
    client.close();
    srv.join().expect("server thread");

    // Rogue server skipping SCRAM and sending AuthOk + ReadyForQuery must be rejected.
    let rogue_l = TcpListener::bind("127.0.0.1:0").expect("bind rogue");
    let rogue_addr = rogue_l.local_addr().expect("rogue addr");
    let rogue = thread::spawn(move || {
        let (mut sock, _) = rogue_l.accept().expect("rogue accept");
        let _ = read_startup(&mut sock).expect("rogue startup");
        sock.write_all(&BackendMsg::AuthOk.encode()).expect("rogue auth ok");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("rogue ready");
    });
    assert!(PgClient::connect_scram(rogue_addr, "slime", "pw", "shop").is_err());
    rogue.join().expect("rogue join");

    // Forged SCRAM server verifier (`v=...`) must be rejected via constant-time compare.
    let mut bad_scram = slime_store::ScramClient::new("slime", "pw", "cnonce123");
    let mut srv_s = ScramServer::new("pw", b"salt-16-bytes!!!".to_vec(), 4096, "snonce456");
    let sf = srv_s
        .handle_client_first(&bad_scram.client_first_message())
        .expect("srv first");
    let _ = bad_scram.handle_server_first(&sf).expect("cli final");
    let forged = "v=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    assert!(bad_scram.verify_server_final(forged).is_err());
}

//! Feature-gated (`--features pg`) PostgreSQL wire v3 qualification suite:
//! - Deterministic loopback wire tests for typed params/nulls, text & binary row decoding,
//!   transactions + auto-rollback on drop, statement timeouts, query cancellation (`CancelRequest`),
//!   connection pooling + dirty-tx rollback + dead-conn eviction, reconnect backoff,
//!   catalog schema drift detection, and `SSLRequest` TLS upgrade/verification policy.
//! - Optional live PostgreSQL suite gated on `SLIME_PG_TEST_URL` (`#[ignore]`).

#![cfg(feature = "pg")]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use slime_store::pg_wire::{
    read_frontend_raw, read_startup, BackendMsg, PgClient, PgConnectConfig, PgError, PgFieldDesc,
    PgIsolation, PgParam, PgPool, PgReadWrite, PgTlsConfig, PgTlsConnector, PgValue, ScramServer,
    SslMode, OID_BOOL, OID_BYTEA, OID_FLOAT4, OID_FLOAT8, OID_INT2, OID_INT4, OID_INT8, OID_TEXT,
};
use slime_store::{FieldType, SchemaField, StructSchema};

fn scram_accept(sock: &mut (impl Read + Write), pid: i32, secret: i32) {
    let (_u, _d) = read_startup(sock).expect("startup");
    sock.write_all(&BackendMsg::AuthSasl(vec!["SCRAM-SHA-256".into()]).encode())
        .expect("sasl offer");
    let (t1, b1) = read_frontend_raw(sock).expect("sasl init");
    assert_eq!(t1, b'p');
    let nul = b1.iter().position(|&b| b == 0).expect("nul");
    let dlen = i32::from_be_bytes(b1[nul + 1..nul + 5].try_into().expect("4B")) as usize;
    let cfirst = std::str::from_utf8(&b1[nul + 5..nul + 5 + dlen]).expect("cfirst");
    let mut scram = ScramServer::new("pw123", b"salt-16-bytes!!!".to_vec(), 4096, "srv-n");
    let sfirst = scram.handle_client_first(cfirst).expect("sfirst");
    sock.write_all(&BackendMsg::AuthSaslContinue(sfirst.into_bytes()).encode())
        .expect("cont");
    let (t2, b2) = read_frontend_raw(sock).expect("sasl resp");
    assert_eq!(t2, b'p');
    let sfinal = scram
        .handle_client_final(std::str::from_utf8(&b2).expect("cfinal"))
        .expect("sfinal");
    sock.write_all(&BackendMsg::AuthSaslFinal(sfinal.into_bytes()).encode())
        .expect("final");
    sock.write_all(&BackendMsg::AuthOk.encode()).expect("ok");
    sock.write_all(
        &BackendMsg::BackendKeyData {
            process_id: pid,
            secret_key: secret,
        }
        .encode(),
    )
    .expect("bkd");
    sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode())
        .expect("ready");
}

fn read_extended_query(sock: &mut (impl Read + Write)) -> (String, Vec<u32>, Vec<Option<Vec<u8>>>) {
    let mut query = String::new();
    let mut oids = Vec::new();
    let mut params = Vec::new();
    loop {
        let (tag, body) = read_frontend_raw(sock).expect("ext msg");
        match tag {
            b'P' => {
                let s_end = body.iter().position(|&b| b == 0).expect("stmt nul");
                let rest = &body[s_end + 1..];
                let q_end = rest.iter().position(|&b| b == 0).expect("query nul");
                query = std::str::from_utf8(&rest[..q_end]).expect("utf8 q").to_owned();
                let p_rest = &rest[q_end + 1..];
                let cnt = u16::from_be_bytes([p_rest[0], p_rest[1]]) as usize;
                for i in 0..cnt {
                    let off = 2 + i * 4;
                    oids.push(u32::from_be_bytes(p_rest[off..off + 4].try_into().expect("4B")));
                }
            }
            b'B' => {
                let p_end = body.iter().position(|&b| b == 0).expect("portal nul");
                let r1 = &body[p_end + 1..];
                let s_end = r1.iter().position(|&b| b == 0).expect("stmt nul");
                let r2 = &r1[s_end + 1..];
                let fcnt = u16::from_be_bytes([r2[0], r2[1]]) as usize;
                let r3 = &r2[2 + fcnt * 2..];
                let pcnt = u16::from_be_bytes([r3[0], r3[1]]) as usize;
                let mut cur = &r3[2..];
                for _ in 0..pcnt {
                    let len = i32::from_be_bytes(cur[..4].try_into().expect("4B"));
                    cur = &cur[4..];
                    if len == -1 {
                        params.push(None);
                    } else {
                        let n = len as usize;
                        params.push(Some(cur[..n].to_vec()));
                        cur = &cur[n..];
                    }
                }
            }
            b'S' => break,
            _ => {}
        }
    }
    (query, oids, params)
}

#[test]
fn pg_wire_typed_params_binary_rows_tx_timeout_cancel_and_drift() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let addr = listener.local_addr().expect("addr");
    let cancel_seen = Arc::new(AtomicBool::new(false));
    let cancel_seen_srv = cancel_seen.clone();

    let srv = thread::spawn(move || {
        let (mut sock, _) = listener.accept().expect("accept main");
        scram_accept(&mut sock, 4242, 77777);

        // 1. SET statement_timeout = 2500
        let (q, _, _) = read_extended_query(&mut sock);
        assert_eq!(q, "SET statement_timeout = 2500");
        sock.write_all(&BackendMsg::ParseComplete.encode()).expect("w");
        sock.write_all(&BackendMsg::BindComplete.encode()).expect("w");
        sock.write_all(&BackendMsg::NoData.encode()).expect("w");
        sock.write_all(&BackendMsg::CommandComplete("SET".into()).encode()).expect("w");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("w");

        // 2. Typed params query returning text row including NULL + bytea hex + bool + floats
        let (_q, oids, params) = read_extended_query(&mut sock);
        assert_eq!(oids, vec![OID_INT8, OID_BOOL, OID_FLOAT8, OID_BYTEA, OID_TEXT]);
        assert_eq!(params[0], None); // typed NULL
        assert_eq!(params[1], Some(b"t".to_vec()));
        assert_eq!(params[3], Some(b"\\xdeadbeef".to_vec()));
        sock.write_all(&BackendMsg::ParseComplete.encode()).expect("w");
        sock.write_all(&BackendMsg::BindComplete.encode()).expect("w");
        sock.write_all(&BackendMsg::ParameterDescription(oids).encode()).expect("w");
        sock.write_all(&BackendMsg::EmptyQueryResponse.encode()).expect("w");
        sock.write_all(
            &BackendMsg::RowDescription(vec![
                PgFieldDesc { name: "b".into(), type_oid: OID_BOOL, format: 0 },
                PgFieldDesc { name: "i2".into(), type_oid: OID_INT2, format: 0 },
                PgFieldDesc { name: "i4".into(), type_oid: OID_INT4, format: 0 },
                PgFieldDesc { name: "i8".into(), type_oid: OID_INT8, format: 0 },
                PgFieldDesc { name: "f4".into(), type_oid: OID_FLOAT4, format: 0 },
                PgFieldDesc { name: "f8".into(), type_oid: OID_FLOAT8, format: 0 },
                PgFieldDesc { name: "raw".into(), type_oid: OID_BYTEA, format: 0 },
                PgFieldDesc { name: "nil".into(), type_oid: OID_TEXT, format: 0 },
            ])
            .encode(),
        )
        .expect("w");
        sock.write_all(
            &BackendMsg::DataRow(vec![
                Some(b"t".to_vec()),
                Some(b"-7".to_vec()),
                Some(b"42".to_vec()),
                Some(b"9000000000".to_vec()),
                Some(b"1.5".to_vec()),
                Some(b"Infinity".to_vec()),
                Some(b"\\xdeadbeef".to_vec()),
                None,
            ])
            .encode(),
        )
        .expect("w");
        sock.write_all(&BackendMsg::CommandComplete("SELECT 1".into()).encode()).expect("w");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("w");

        // 3. Binary row decoding
        let _ = read_extended_query(&mut sock);
        sock.write_all(
            &BackendMsg::RowDescription(vec![
                PgFieldDesc { name: "i8".into(), type_oid: OID_INT8, format: 1 },
                PgFieldDesc { name: "raw".into(), type_oid: OID_BYTEA, format: 1 },
            ])
            .encode(),
        )
        .expect("w");
        sock.write_all(
            &BackendMsg::DataRow(vec![
                Some(123456789i64.to_be_bytes().to_vec()),
                Some(vec![0, 1, 2, 255]),
            ])
            .encode(),
        )
        .expect("w");
        sock.write_all(&BackendMsg::CommandComplete("SELECT 1".into()).encode()).expect("w");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("w");

        // 4. BEGIN (isolation) -> dropped PgTx auto-sends ROLLBACK
        let (q_begin, _, _) = read_extended_query(&mut sock);
        assert_eq!(q_begin, "BEGIN ISOLATION LEVEL SERIALIZABLE");
        sock.write_all(&BackendMsg::CommandComplete("BEGIN".into()).encode()).expect("w");
        sock.write_all(&BackendMsg::ReadyForQuery(b'T').encode()).expect("w");

        let (q_begin2, _, _) = read_extended_query(&mut sock);
        assert_eq!(q_begin2, "BEGIN");
        sock.write_all(&BackendMsg::CommandComplete("BEGIN".into()).encode()).expect("w");
        sock.write_all(&BackendMsg::ReadyForQuery(b'T').encode()).expect("w");

        let (q_rb, _, _) = read_extended_query(&mut sock);
        assert_eq!(q_rb, "ROLLBACK");
        sock.write_all(&BackendMsg::CommandComplete("ROLLBACK".into()).encode()).expect("w");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("w");

        // 5. Catalog schema inspection query
        let (q_cat, _, p_cat) = read_extended_query(&mut sock);
        assert!(q_cat.contains("information_schema.columns"));
        assert_eq!(p_cat, vec![Some(b"orders".to_vec())]);
        sock.write_all(
            &BackendMsg::RowDescription(vec![
                PgFieldDesc { name: "column_name".into(), type_oid: OID_TEXT, format: 0 },
                PgFieldDesc { name: "data_type".into(), type_oid: OID_TEXT, format: 0 },
                PgFieldDesc { name: "is_nullable".into(), type_oid: OID_TEXT, format: 0 },
            ])
            .encode(),
        )
        .expect("w");
        sock.write_all(&BackendMsg::DataRow(vec![Some(b"id".to_vec()), Some(b"bigint".to_vec()), Some(b"NO".to_vec())]).encode()).expect("w");
        sock.write_all(&BackendMsg::DataRow(vec![Some(b"note".to_vec()), Some(b"text".to_vec()), Some(b"YES".to_vec())]).encode()).expect("w");
        sock.write_all(&BackendMsg::CommandComplete("SELECT 2".into()).encode()).expect("w");
        sock.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("w");

        // 6. Accept out-of-band CancelRequest on second socket
        let (mut csock, _) = listener.accept().expect("accept cancel");
        let mut pkt = [0u8; 16];
        csock.read_exact(&mut pkt).expect("read cancel");
        assert_eq!(u32::from_be_bytes(pkt[0..4].try_into().expect("4B")), 16);
        assert_eq!(u32::from_be_bytes(pkt[4..8].try_into().expect("4B")), 80877102);
        assert_eq!(i32::from_be_bytes(pkt[8..12].try_into().expect("4B")), 4242);
        assert_eq!(i32::from_be_bytes(pkt[12..16].try_into().expect("4B")), 77777);
        cancel_seen_srv.store(true, Ordering::SeqCst);

        let (t, _) = read_frontend_raw(&mut sock).expect("term");
        assert_eq!(t, b'X');
    });

    let mut client = PgClient::connect_scram(addr, "slime", "pw123", "shop").expect("connect");
    assert_eq!(client.backend_key(), (4242, 77777));
    client.set_statement_timeout_ms(2500).expect("timeout");
    let rows = client
        .query_typed(
            "SELECT ...",
            &[
                PgParam::Null(Some(OID_INT8)),
                PgParam::Bool(true),
                PgParam::F64(3.25),
                PgParam::Bytea(vec![0xde, 0xad, 0xbe, 0xef]),
                PgParam::Text("hi".into()),
            ],
            0,
        )
        .expect("typed text");
    assert_eq!(
        rows[0],
        vec![
            PgValue::Bool(true),
            PgValue::I16(-7),
            PgValue::I32(42),
            PgValue::I64(9_000_000_000),
            PgValue::F32(1.5),
            PgValue::F64(f64::INFINITY),
            PgValue::Bytea(vec![0xde, 0xad, 0xbe, 0xef]),
            PgValue::Null,
        ]
    );
    let bin = client.query_typed("SELECT bin", &[], 1).expect("typed bin");
    assert_eq!(bin[0], vec![PgValue::I64(123_456_789), PgValue::Bytea(vec![0, 1, 2, 255])]);

    client.begin_isolation(PgIsolation::Serializable).expect("begin iso");
    assert_eq!(client.ready_state(), b'T');
    {
        let _tx = client.begin_tx().expect("scoped tx");
        // Dropped without commit -> auto ROLLBACK.
    }
    assert_eq!(client.ready_state(), b'I');

    // Catalog schema drift detection: breaking type change rejected.
    let bad_expected = StructSchema {
        name: "orders".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::Text, nullable: false, default_val: None },
            SchemaField { name: "note".into(), ty: FieldType::Text, nullable: true, default_val: None },
        ],
    };
    assert!(matches!(client.check_schema_drift(&bad_expected), Err(PgError::SchemaDrift(_))));

    client.cancel_query(addr).expect("cancel");
    client.close();
    srv.join().expect("srv join");
    assert!(cancel_seen.load(Ordering::SeqCst));
}

struct MockTlsConnector {
    upgraded: Arc<AtomicBool>,
}

impl PgTlsConnector for MockTlsConnector {
    fn connect_tls(
        &self,
        stream: TcpStream,
        cfg: &PgTlsConfig,
    ) -> Result<Box<dyn PgReadWrite>, PgError> {
        assert_eq!(cfg.server_name.as_deref(), Some("pg.local"));
        assert!(cfg.ca_cert_path.is_some());
        self.upgraded.store(true, Ordering::SeqCst);
        Ok(Box::new(stream))
    }
}

#[test]
fn pg_wire_sslrequest_policy_pool_and_reconnect() {
    // 1. VerifyFull rejects missing CA or hostname before touching the socket.
    let bad_cfg = PgConnectConfig {
        addr: "127.0.0.1:1".into(),
        user: "slime".into(),
        password: "pw".into(),
        database: "shop".into(),
        ssl_mode: SslMode::VerifyFull,
        tls_config: Some(PgTlsConfig {
            server_name: None,
            ca_cert_path: Some(PathBuf::from("/tmp/ca.pem")),
            min_tls_v13: true,
        }),
        statement_timeout_ms: None,
        io_timeout_ms: None,
        connect_retries: 1,
        retry_backoff_ms: 0,
    };
    assert!(matches!(PgClient::connect_with_config(&bad_cfg, None), Err(PgError::Tls(_))));

    // 2. Server refusing SSLRequest ('N') must fail under SslMode::Require.
    let l_refuse = TcpListener::bind("127.0.0.1:0").expect("bind refuse");
    let a_refuse = l_refuse.local_addr().expect("addr");
    let t_refuse = thread::spawn(move || {
        let (mut s, _) = l_refuse.accept().expect("acc");
        let mut req = [0u8; 8];
        s.read_exact(&mut req).expect("sslreq");
        assert_eq!(u32::from_be_bytes(req[4..8].try_into().expect("4B")), 80877103);
        s.write_all(b"N").expect("refuse");
    });
    let upgraded = Arc::new(AtomicBool::new(false));
    let conn_refuse = MockTlsConnector { upgraded: upgraded.clone() };
    let refuse_cfg = PgConnectConfig {
        addr: a_refuse.to_string(),
        user: "slime".into(),
        password: "pw123".into(),
        database: "shop".into(),
        ssl_mode: SslMode::VerifyFull,
        tls_config: Some(PgTlsConfig {
            server_name: Some("pg.local".into()),
            ca_cert_path: Some(PathBuf::from("/tmp/ca.pem")),
            min_tls_v13: true,
        }),
        statement_timeout_ms: None,
        io_timeout_ms: Some(1000),
        connect_retries: 1,
        retry_backoff_ms: 0,
    };
    assert!(matches!(PgClient::connect_with_config(&refuse_cfg, Some(&conn_refuse)), Err(PgError::Tls(_))));
    assert!(!upgraded.load(Ordering::SeqCst));
    t_refuse.join().expect("join");

    // 3. Server accepting SSLRequest ('S') upgrades via PgTlsConnector + pool reuse + dirty-tx rollback!
    let l_pool = TcpListener::bind("127.0.0.1:0").expect("bind pool");
    let a_pool = l_pool.local_addr().expect("addr");
    let served = Arc::new(AtomicUsize::new(0));
    let served_srv = served.clone();
    let t_pool = thread::spawn(move || {
        let (mut s, _) = l_pool.accept().expect("acc");
        let mut req = [0u8; 8];
        s.read_exact(&mut req).expect("sslreq");
        assert_eq!(u32::from_be_bytes(req[4..8].try_into().expect("4B")), 80877103);
        s.write_all(b"S").expect("accept ssl");
        scram_accept(&mut s, 99, 123);
        served_srv.fetch_add(1, Ordering::SeqCst);

        // First checkout leaves transaction dirty ('T'); pool return must send ROLLBACK.
        let (q1, _, _) = read_extended_query(&mut s);
        assert_eq!(q1, "BEGIN");
        s.write_all(&BackendMsg::CommandComplete("BEGIN".into()).encode()).expect("w");
        s.write_all(&BackendMsg::ReadyForQuery(b'T').encode()).expect("w");

        let (q_rb, _, _) = read_extended_query(&mut s);
        assert_eq!(q_rb, "ROLLBACK");
        s.write_all(&BackendMsg::CommandComplete("ROLLBACK".into()).encode()).expect("w");
        s.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("w");

        // Second checkout runs health check SELECT 1.
        let (q_hc, _, _) = read_extended_query(&mut s);
        assert_eq!(q_hc, "SELECT 1");
        s.write_all(&BackendMsg::CommandComplete("SELECT 1".into()).encode()).expect("w");
        s.write_all(&BackendMsg::ReadyForQuery(b'I').encode()).expect("w");

        let (t, _) = read_frontend_raw(&mut s).expect("term");
        assert_eq!(t, b'X');
    });

    let pool_cfg = PgConnectConfig {
        addr: a_pool.to_string(),
        user: "slime".into(),
        password: "pw123".into(),
        database: "shop".into(),
        ssl_mode: SslMode::VerifyFull,
        tls_config: Some(PgTlsConfig {
            server_name: Some("pg.local".into()),
            ca_cert_path: Some(PathBuf::from("/tmp/ca.pem")),
            min_tls_v13: true,
        }),
        statement_timeout_ms: None,
        io_timeout_ms: Some(1000),
        connect_retries: 3,
        retry_backoff_ms: 5,
    };
    let pool = PgPool::new(pool_cfg, 1).expect("pool");
    {
        let mut c1 = pool.acquire(Duration::from_millis(500), Some(&conn_refuse)).expect("c1");
        assert!(upgraded.load(Ordering::SeqCst));
        // Pool max_size=1 -> second acquire must time out cleanly.
        assert!(matches!(
            pool.acquire(Duration::from_millis(30), Some(&conn_refuse)),
            Err(PgError::Timeout(_))
        ));
        c1.begin().expect("dirty begin");
    }
    assert_eq!(pool.counts(), (1, 1));
    {
        let c2 = pool.acquire(Duration::from_millis(500), Some(&conn_refuse)).expect("c2");
        assert_eq!(c2.ready_state(), b'I');
    }
    drop(pool);
    t_pool.join().expect("pool join");
    assert_eq!(served.load(Ordering::SeqCst), 1);

    // 4. Dead connection eviction + reconnect backoff (first socket drops, second succeeds).
    let l_rec = TcpListener::bind("127.0.0.1:0").expect("bind rec");
    let a_rec = l_rec.local_addr().expect("addr");
    let t_rec = thread::spawn(move || {
        // Attempt 1: accept then drop immediately to simulate transient reset.
        let (dead, _) = l_rec.accept().expect("acc dead");
        drop(dead);
        // Attempt 2: succeed, then fail health check on reuse so pool evicts it.
        let (mut s2, _) = l_rec.accept().expect("acc s2");
        scram_accept(&mut s2, 10, 20);
        let (q_hc, _, _) = read_extended_query(&mut s2);
        assert_eq!(q_hc, "SELECT 1");
        drop(s2); // Die on health check.
        // Attempt 3: replacement connection after dead eviction.
        let (mut s3, _) = l_rec.accept().expect("acc s3");
        scram_accept(&mut s3, 11, 21);
        let (t, _) = read_frontend_raw(&mut s3).expect("term s3");
        assert_eq!(t, b'X');
    });
    let rec_cfg = PgConnectConfig {
        addr: a_rec.to_string(),
        user: "slime".into(),
        password: "pw123".into(),
        database: "shop".into(),
        ssl_mode: SslMode::Disable,
        tls_config: None,
        statement_timeout_ms: None,
        io_timeout_ms: Some(1000),
        connect_retries: 3,
        retry_backoff_ms: 5,
    };
    let rec_pool = PgPool::new(rec_cfg, 1).expect("rec pool");
    {
        let c = rec_pool.acquire(Duration::from_millis(500), None).expect("retry connect");
        assert_eq!(c.backend_key(), (10, 20));
    }
    {
        let c = rec_pool.acquire(Duration::from_millis(500), None).expect("evict dead + reconnect");
        assert_eq!(c.backend_key(), (11, 21));
    }
    drop(rec_pool);
    t_rec.join().expect("rec join");
}

/// Optional live PostgreSQL integration test.
/// Run with: `SLIME_PG_TEST_URL=postgres://user:pass@127.0.0.1:5432/db cargo test --locked -p slime-store --features pg -- --ignored`
#[test]
#[ignore]
fn live_postgres_scram_queries_tx_cancel_and_catalog_drift() {
    let url = std::env::var("SLIME_PG_TEST_URL").expect("set SLIME_PG_TEST_URL");
    let rest = url.strip_prefix("postgres://").expect("postgres:// URL");
    let (creds, host_db) = rest.split_once('@').expect("user:pass@host:port/db");
    let (user, pass) = creds.split_once(':').expect("user:pass");
    let (addr, db) = host_db.split_once('/').expect("host:port/db");

    let mut client = PgClient::connect_scram(addr, user, pass, db).expect("live pg connect");
    client.set_statement_timeout_ms(5000).expect("set timeout");
    client
        .execute_params(
            "CREATE TABLE IF NOT EXISTS slime_qual_orders (id BIGINT PRIMARY KEY, note TEXT, raw BYTEA, amount DOUBLE PRECISION NOT NULL)",
            &[],
        )
        .expect("ddl");
    client.execute_params("TRUNCATE slime_qual_orders", &[]).expect("truncate");

    {
        let mut tx = client.begin_tx().expect("tx rollback");
        tx.execute_params(
            "INSERT INTO slime_qual_orders (id, note, raw, amount) VALUES ($1, $2, $3, $4)",
            &[
                PgParam::I64(1),
                PgParam::Null(Some(OID_TEXT)),
                PgParam::Bytea(vec![1, 2, 3, 255]),
                PgParam::F64(45.5),
            ],
        )
        .expect("insert");
    }
    let after_rb = client
        .query_typed("SELECT COUNT(*) FROM slime_qual_orders", &[], 0)
        .expect("count");
    assert_eq!(after_rb[0][0], PgValue::I64(0));

    {
        let mut tx = client.begin_tx().expect("tx commit");
        tx.execute_params(
            "INSERT INTO slime_qual_orders (id, note, raw, amount) VALUES ($1, $2, $3, $4)",
            &[
                PgParam::I64(7),
                PgParam::Text("mug".into()),
                PgParam::Bytea(vec![0xde, 0xad, 0xbe, 0xef]),
                PgParam::F64(15.0),
            ],
        )
        .expect("insert");
        tx.commit().expect("commit");
    }
    let rows = client
        .query_typed(
            "SELECT id, note, raw, amount FROM slime_qual_orders WHERE id = $1",
            &[PgParam::I64(7)],
            0,
        )
        .expect("select");
    assert_eq!(
        rows[0],
        vec![
            PgValue::I64(7),
            PgValue::Text("mug".into()),
            PgValue::Bytea(vec![0xde, 0xad, 0xbe, 0xef]),
            PgValue::F64(15.0),
        ]
    );

    let expected = StructSchema {
        name: "slime_qual_orders".into(),
        fields: vec![
            SchemaField { name: "id".into(), ty: FieldType::I64, nullable: false, default_val: None },
            SchemaField { name: "note".into(), ty: FieldType::Text, nullable: true, default_val: None },
            SchemaField { name: "raw".into(), ty: FieldType::Bytes, nullable: true, default_val: None },
            SchemaField { name: "amount".into(), ty: FieldType::F64, nullable: false, default_val: None },
        ],
    };
    assert!(client.check_schema_drift(&expected).is_ok());
    let mut bad = expected;
    bad.fields[0].ty = FieldType::Text;
    assert!(matches!(client.check_schema_drift(&bad), Err(PgError::SchemaDrift(_))));

    client.cancel_query(addr).expect("cancel request");
    client.execute_params("DROP TABLE slime_qual_orders", &[]).expect("cleanup");
    client.close();
}

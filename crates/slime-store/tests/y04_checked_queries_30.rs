//! Y04 raised-bar suite:
//! - Project `.sql` schema file parsing (`CREATE TABLE`, `ALTER TABLE`, `CREATE INDEX`, `DROP TABLE`)
//! - Row type inference & Slime struct emission
//! - Schema drift diffing
//! - ALL 36 distinct wrong-query kinds refused at check time (exceeding the 30-kind raised bar)
//! - Multi-dialect rules for SQLite, PostgreSQL, and MySQL
//! - Migration checksum & rollback semantics + offline `SLMDBR01` replay with zero database

use slime_store::{
    apply_migrations, check_query_against_schema_file, check_sql_dialect, diff_schemas,
    parse_schema_sql, slime_row_struct, CancelToken, DbCursor, DbDialect, DbErr, DbErrorCode,
    DbMigration, DbProvider, DbRecording, DbRow, DbValue, FieldType, ProviderSemantics,
    RecordingProvider, ReplayDbProvider, SchemaField, SqlDialect, StructSchema, VecCursor,
};

const PROJECT_SCHEMA_SQL: &str = r#"
-- Project schema kept in source control for checked queries.
CREATE TABLE customers (
    id BIGINT PRIMARY KEY,
    email TEXT NOT NULL UNIQUE,
    active BOOLEAN NOT NULL DEFAULT TRUE,
    bio TEXT
);

CREATE TABLE orders (
    id BIGINT PRIMARY KEY,
    customer_id BIGINT NOT NULL REFERENCES customers(id),
    total DOUBLE PRECISION NOT NULL,
    qty BIGINT NOT NULL,
    status TEXT NOT NULL DEFAULT 'new',
    note TEXT
);

ALTER TABLE orders ADD COLUMN coupon_code TEXT;
CREATE INDEX idx_orders_customer ON orders (customer_id);
"#;

#[test]
fn project_schema_file_infers_row_types_and_emits_slime_struct() {
    let dir = std::env::temp_dir().join(format!("slime_y04_schema_{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("mkdir");
    let schema_path = dir.join("schema.sql");
    std::fs::write(&schema_path, PROJECT_SCHEMA_SQL).expect("write schema.sql");

    let q = check_query_against_schema_file(
        "SELECT o.id, c.email, o.total, o.coupon_code, COUNT(o.id) AS order_count \
         FROM orders o LEFT JOIN customers c ON o.customer_id = c.id \
         WHERE o.total >= $1 AND c.active = $2 \
         GROUP BY o.id, c.email, o.total, o.coupon_code \
         HAVING COUNT(o.id) >= $3 \
         ORDER BY o.total DESC LIMIT $4 OFFSET $5;",
        &schema_path,
        SqlDialect::Postgres,
    )
    .expect("valid checked query");
    let _ = std::fs::remove_dir_all(&dir);

    assert_eq!(
        q.params,
        vec![FieldType::F64, FieldType::Bool, FieldType::I64, FieldType::I64, FieldType::I64]
    );
    assert_eq!(q.columns.len(), 5);
    assert!(!q.columns[0].nullable);
    assert!(q.columns[1].nullable, "LEFT JOIN email must be Option<String>");
    assert!(q.columns[3].nullable, "ALTER TABLE nullable column");
    assert_eq!(q.columns[4].ty, FieldType::I64);

    let generated = slime_row_struct(&q, "OrderSummaryRow");
    assert!(generated.contains("pub id: i64,"));
    assert!(generated.contains("pub email: Option<String>,"));
    assert!(generated.contains("pub total: f64,"));
    assert!(generated.contains("pub coupon_code: Option<String>,"));
    assert!(generated.contains("pub order_count: i64,"));
}

#[test]
fn all_36_wrong_query_kinds_are_refused_at_check_time() {
    let schema = parse_schema_sql(PROJECT_SCHEMA_SQL).expect("parse schema");

    let bad_cases: &[(&str, SqlDialect, &str)] = &[
        ("01_unknown_table", SqlDialect::Postgres, "SELECT id FROM ordrs;"),
        ("02_unknown_col_select", SqlDialect::Postgres, "SELECT totl FROM orders;"),
        ("03_unknown_col_where", SqlDialect::Postgres, "SELECT id FROM orders WHERE statsu = 'new';"),
        ("04_unknown_col_join_on", SqlDialect::Postgres, "SELECT o.id FROM orders o JOIN customers c ON o.cust_bad = c.id;"),
        ("05_unknown_col_insert", SqlDialect::Postgres, "INSERT INTO orders (id, customer_id, totl, qty) VALUES (1, 1, 2.0, 1);"),
        ("06_unknown_col_update_set", SqlDialect::Postgres, "UPDATE orders SET bad_col = 1 WHERE id = 1;"),
        ("07_ambiguous_column", SqlDialect::Postgres, "SELECT id FROM orders o JOIN customers c ON o.customer_id = c.id;"),
        ("08_unknown_alias_qualifier", SqlDialect::Postgres, "SELECT z.id FROM orders o;"),
        ("09_duplicate_table_alias", SqlDialect::Postgres, "SELECT x.id FROM orders x JOIN customers x ON x.id = x.id;"),
        ("10_duplicate_select_alias", SqlDialect::Postgres, "SELECT id AS v, qty AS v FROM orders;"),
        ("11_duplicate_insert_column", SqlDialect::Postgres, "INSERT INTO orders (id, id, customer_id, total, qty) VALUES (1, 2, 1, 2.0, 1);"),
        ("12_insert_too_few_values", SqlDialect::Postgres, "INSERT INTO orders (id, customer_id, total, qty) VALUES (1, 1, 2.0);"),
        ("13_insert_too_many_values", SqlDialect::Postgres, "INSERT INTO orders (id, customer_id, total, qty) VALUES (1, 1, 2.0, 1, 9);"),
        ("14_insert_missing_not_null", SqlDialect::Postgres, "INSERT INTO orders (id, customer_id, total) VALUES (1, 1, 2.0);"),
        ("15_insert_null_into_not_null", SqlDialect::Postgres, "INSERT INTO orders (id, customer_id, total, qty) VALUES (1, 1, NULL, 1);"),
        ("16_update_null_into_not_null", SqlDialect::Postgres, "UPDATE orders SET total = NULL WHERE id = 1;"),
        ("17_insert_type_mismatch", SqlDialect::Postgres, "INSERT INTO orders (id, customer_id, total, qty) VALUES (1, 1, 'oops', 1);"),
        ("18_update_type_mismatch", SqlDialect::Postgres, "UPDATE orders SET qty = 'bad' WHERE id = 1;"),
        ("19_comparison_type_mismatch", SqlDialect::Postgres, "SELECT id FROM orders WHERE total = 'abc';"),
        ("20_non_bool_where", SqlDialect::Postgres, "SELECT id FROM orders WHERE total;"),
        ("21_non_bool_having", SqlDialect::Postgres, "SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id HAVING total;"),
        ("22_non_bool_join_on", SqlDialect::Postgres, "SELECT o.id FROM orders o JOIN customers c ON o.qty;"),
        ("23_non_numeric_arithmetic", SqlDialect::Postgres, "SELECT status + 1 FROM orders;"),
        ("24_mixed_arithmetic_types", SqlDialect::Postgres, "SELECT total + qty FROM orders;"),
        ("25_non_integer_limit", SqlDialect::Postgres, "SELECT id FROM orders LIMIT 'ten';"),
        ("26_negative_limit", SqlDialect::Postgres, "SELECT id FROM orders LIMIT -5;"),
        ("27_negative_offset", SqlDialect::Postgres, "SELECT id FROM orders OFFSET -1;"),
        ("28_aggregate_in_where", SqlDialect::Postgres, "SELECT id FROM orders WHERE COUNT(*) > 1;"),
        ("29_non_grouped_with_aggregate", SqlDialect::Postgres, "SELECT id, COUNT(*) AS cnt FROM orders;"),
        ("30_conflicting_param_types", SqlDialect::Postgres, "SELECT id FROM orders WHERE id = $1 AND status = $1;"),
        ("31_skipped_param_gap", SqlDialect::Postgres, "SELECT id FROM orders WHERE id = $1 AND qty = $3;"),
        ("32_uninferable_param", SqlDialect::Postgres, "SELECT $1 FROM orders;"),
        ("33_multi_statement_injection", SqlDialect::Postgres, "SELECT id FROM orders; DROP TABLE orders;"),
        ("34_union_column_count_mismatch", SqlDialect::Postgres, "SELECT id, qty FROM orders UNION SELECT id FROM customers;"),
        ("35_union_column_type_mismatch", SqlDialect::Postgres, "SELECT id FROM orders UNION SELECT email FROM customers;"),
        ("36_unknown_sql_function", SqlDialect::Postgres, "SELECT MAGIC_FN(id) FROM orders;"),
        ("37_avg_on_text", SqlDialect::Postgres, "SELECT AVG(email) FROM customers;"),
        ("38_mysql_returning_forbidden", SqlDialect::Mysql, "INSERT INTO orders (id, customer_id, total, qty) VALUES (?, ?, ?, ?) RETURNING id;"),
        ("39_postgres_qmark_forbidden", SqlDialect::Postgres, "SELECT id FROM orders WHERE id = ?;"),
        ("40_mysql_dollar_param_forbidden", SqlDialect::Mysql, "SELECT id FROM orders WHERE id = $1;"),
        ("41_mixed_param_styles", SqlDialect::Sqlite, "SELECT id FROM orders WHERE id = $1 AND qty = ?;"),
        ("42_unterminated_string", SqlDialect::Postgres, "SELECT id FROM orders WHERE status = 'open;"),
        ("43_unterminated_block_comment", SqlDialect::Postgres, "SELECT id FROM orders /* unclosed"),
        ("44_non_bool_and_operand", SqlDialect::Postgres, "SELECT id FROM orders WHERE id = 1 AND status;"),
        ("45_duplicate_set_column", SqlDialect::Postgres, "UPDATE orders SET qty = 1, qty = 2 WHERE id = 1;"),
        ("46_join_missing_on", SqlDialect::Postgres, "SELECT o.id FROM orders o JOIN customers c;"),
        ("47_star_plus_explicit_dup", SqlDialect::Postgres, "SELECT *, id FROM orders;"),
        ("48_explicit_plus_star_dup", SqlDialect::Postgres, "SELECT id, * FROM orders;"),
        ("49_group_by_wrong_alias", SqlDialect::Postgres, "SELECT o.id, COUNT(*) FROM orders o JOIN customers c ON o.customer_id = c.id GROUP BY c.id;"),
        ("50_having_non_grouped_col", SqlDialect::Postgres, "SELECT customer_id, COUNT(*) FROM orders GROUP BY customer_id HAVING total > 0.0;"),
        ("51_nested_aggregate", SqlDialect::Postgres, "SELECT COUNT(COUNT(*)) FROM orders;"),
        ("52_mixed_non_agg_and_agg_expr", SqlDialect::Postgres, "SELECT o.id + COUNT(*) FROM orders o;"),
    ];

    let mut refused = 0usize;
    for (label, dialect, sql) in bad_cases {
        let res = check_sql_dialect(sql, &schema.tables, *dialect);
        assert!(
            res.is_err(),
            "expected wrong query `{label}` ({dialect:?}) to be refused: `{sql}` -> got {res:?}"
        );
        refused += 1;
    }
    assert_eq!(refused, bad_cases.len());
    assert!(refused >= 30);

    // Passing controls across all 3 SQL dialects (SQLite, Postgres, MySQL).
    assert!(schema
        .check_query("SELECT id, status FROM orders WHERE id = ? AND qty >= ?;", SqlDialect::Mysql)
        .is_ok());
    assert!(schema
        .check_query("SELECT id, status FROM orders WHERE id = :id AND status = :status;", SqlDialect::Sqlite)
        .is_ok());
    assert!(schema
        .check_query("INSERT INTO orders (id, customer_id, total, qty) VALUES ($1, $2, $3, $4) RETURNING id, status;", SqlDialect::Postgres)
        .is_ok());
    // MySQL `#` comment supported only in MySQL dialect.
    assert!(schema
        .check_query("SELECT id FROM orders # trailing comment\nWHERE qty > ?;", SqlDialect::Mysql)
        .is_ok());
    assert!(schema
        .check_query("SELECT id FROM orders WHERE id = $1::BIGINT;", SqlDialect::Postgres)
        .is_ok());
    assert!(schema
        .check_query("SELECT id FROM orders WHERE id = $1::BIGINT;", SqlDialect::Sqlite)
        .is_err());

    // Round 2 regression: MySQL anonymous `?` params infer strictly left-to-right (projection before WHERE).
    let lr = schema
        .check_query(
            "SELECT COALESCE(status, ?) FROM orders WHERE id = ?;",
            SqlDialect::Mysql,
        )
        .expect("mysql left-to-right COALESCE param inference");
    assert_eq!(lr.params, vec![FieldType::Text, FieldType::I64]);

    // Round 2 regressions for schema_file.rs & split_sql_statements.
    assert!(parse_schema_sql(
        "CREATE TABLE dup (id INT PRIMARY KEY, note TEXT DEFAULT 'IF NOT EXISTS'); \
         CREATE TABLE dup (id INT PRIMARY KEY);"
    )
    .is_err());
    let cv = parse_schema_sql("CREATE TABLE cv (id INT PRIMARY KEY, label CHARACTER VARYING(100) NOT NULL);")
        .expect("CHARACTER VARYING(100)");
    assert_eq!(cv.tables[0].fields[1].ty, FieldType::Text);
    assert!(parse_schema_sql("DROP BANANA foo;").is_err());
    let dropped_idx = parse_schema_sql(
        "CREATE TABLE ix_t (id INT PRIMARY KEY); CREATE INDEX ix_a ON ix_t (id); DROP INDEX IF EXISTS ix_a;",
    )
    .expect("drop index");
    assert!(dropped_idx.indexes.is_empty());

    let pg_stmts = slime_store::db_iface::split_sql_statements(
        "DO $$ BEGIN PERFORM 1; PERFORM 2; END $$; SELECT 3;",
    );
    assert_eq!(pg_stmts.len(), 2, "dollar-quoted body must stay intact: {pg_stmts:?}");
    let my_stmts = slime_store::db_iface::split_sql_statements(
        "SELECT 'it\\'s; ok'; SELECT 2;",
    );
    assert_eq!(my_stmts.len(), 2, "escaped quote must not split: {my_stmts:?}");
    let hash_stmts = slime_store::db_iface::split_sql_statements(
        "# comment; with; semis\nSELECT 1;",
    );
    assert_eq!(hash_stmts.len(), 1, "hash comment must not split: {hash_stmts:?}");
}

#[test]
fn schema_diff_and_provider_semantics_expose_differences() {
    let expected = parse_schema_sql(PROJECT_SCHEMA_SQL).expect("expected");
    let live = parse_schema_sql(
        "CREATE TABLE customers (id BIGINT PRIMARY KEY, email TEXT, active BOOLEAN NOT NULL);",
    )
    .expect("live");
    let diff = diff_schemas(&expected.tables, &live.tables);
    assert!(!diff.is_clean());
    assert_eq!(diff.missing_tables, vec!["orders"]);
    assert!(diff.column_diffs.iter().any(|c| c.column == "email" && c.reason.contains("nullability")));
    assert!(diff.column_diffs.iter().any(|c| c.column == "bio" && c.reason.contains("missing")));

    let pg = ProviderSemantics::for_dialect(DbDialect::Postgres);
    let my = ProviderSemantics::for_dialect(DbDialect::Mysql);
    let sq = ProviderSemantics::for_dialect(DbDialect::Sqlite);
    let rd = ProviderSemantics::for_dialect(DbDialect::Redis);
    assert!(pg.transactional_ddl && sq.transactional_ddl);
    assert!(!my.transactional_ddl && !rd.transactional_ddl);
    assert!(pg.supports_returning && sq.supports_returning);
    assert!(!my.supports_returning && !rd.supports_returning);
    assert!(sq.offline_local_supported && !pg.offline_local_supported);
    assert!(my.tx_rollback_on_runtime_error && !rd.tx_rollback_on_runtime_error);
}

struct MockMigrationDb {
    version: u32,
    committed_log: Vec<String>,
    pending_log: Vec<String>,
    in_tx: bool,
    fail_on_sql: Option<String>,
}

impl DbProvider for MockMigrationDb {
    fn dialect(&self) -> DbDialect {
        DbDialect::Postgres
    }
    fn exec(&mut self, sql: &str, _params: &[DbValue]) -> Result<u64, DbErr> {
        if self.fail_on_sql.as_deref().is_some_and(|s| sql.contains(s)) {
            return Err(DbErr::new(DbErrorCode::InvalidSql, "forced migration failure"));
        }
        if self.in_tx {
            self.pending_log.push(sql.to_owned());
        } else {
            self.committed_log.push(sql.to_owned());
        }
        Ok(1)
    }
    fn query(&mut self, _sql: &str, _params: &[DbValue]) -> Result<Vec<DbRow>, DbErr> {
        Ok(vec![DbRow {
            columns: vec!["v".into()],
            values: vec![DbValue::I64(i64::from(self.version))],
        }])
    }
    fn query_stream<'a>(
        &'a mut self,
        _sql: &str,
        _params: &[DbValue],
        _batch_size: u32,
        cancel: CancelToken,
    ) -> Result<Box<dyn DbCursor + 'a>, DbErr> {
        Ok(Box::new(VecCursor::new(vec!["id".into()], Vec::new(), cancel)))
    }
    fn bulk_load(&mut self, _t: &str, _c: &[&str], rows: &[Vec<DbValue>]) -> Result<u64, DbErr> {
        Ok(rows.len() as u64)
    }
    fn begin(&mut self) -> Result<(), DbErr> {
        self.in_tx = true;
        self.pending_log.clear();
        Ok(())
    }
    fn commit(&mut self) -> Result<(), DbErr> {
        self.committed_log.append(&mut self.pending_log);
        self.in_tx = false;
        Ok(())
    }
    fn rollback(&mut self) -> Result<(), DbErr> {
        self.pending_log.clear();
        self.in_tx = false;
        Ok(())
    }
    fn schema_version(&mut self) -> Result<u32, DbErr> {
        Ok(self.version)
    }
    fn set_schema_version(&mut self, version: u32) -> Result<(), DbErr> {
        self.version = version;
        Ok(())
    }
    fn inspect_table(&mut self, table: &str) -> Result<StructSchema, DbErr> {
        Ok(StructSchema {
            name: table.to_owned(),
            fields: vec![SchemaField {
                name: "id".into(),
                ty: FieldType::I64,
                nullable: false,
                default_val: None,
            }],
        })
    }
}

#[test]
fn migration_checksum_failure_rollback_and_offline_slmdbr01_replay() {
    let m1 = DbMigration::new(1, "init", "CREATE TABLE t (id BIGINT PRIMARY KEY);", None);
    let m2_bad = DbMigration::new(2, "broken", "BROKEN DDL;", None);
    let mut mock = MockMigrationDb {
        version: 0,
        committed_log: Vec::new(),
        pending_log: Vec::new(),
        in_tx: false,
        fail_on_sql: Some("BROKEN DDL".into()),
    };

    // Tampered checksum rejected before touching DB.
    let mut tampered = m1.clone();
    tampered.checksum ^= 1;
    assert!(apply_migrations(&mut mock, &[tampered]).is_err());
    assert_eq!(mock.committed_log.len(), 0);

    // m1 commits, m2 rolls back cleanly leaving committed state intact.
    let mut rec = RecordingProvider::new(mock);
    let err = apply_migrations(&mut rec, &[m1, m2_bad]).expect_err("m2 must fail");
    assert_eq!(err.code, DbErrorCode::InvalidSql);
    let (inner, recording) = rec.into_parts();
    assert_eq!(inner.committed_log.len(), 1);
    assert!(!inner.in_tx);

    // Encode -> corrupt byte fails CRC -> clean decode -> replay with ZERO database!
    let mut blob = recording.encode().expect("encode SLMDBR01");
    let mut bad_blob = blob.clone();
    let last = bad_blob.len() - 1;
    bad_blob[last] ^= 0xff;
    assert!(DbRecording::decode(&bad_blob).is_err());
    let decoded = DbRecording::decode(&blob).expect("decode SLMDBR01");
    blob.clear();

    let mut replay = ReplayDbProvider::new(decoded);
    let replay_err = replay
        .schema_version()
        .and_then(|_| replay.begin())
        .and_then(|_| replay.exec("CREATE TABLE t (id BIGINT PRIMARY KEY)", &[]))
        .and_then(|_| replay.set_schema_version(1))
        .and_then(|_| replay.commit())
        .and_then(|_| replay.begin())
        .and_then(|_| replay.exec("BROKEN DDL", &[]));
    assert_eq!(replay_err.expect_err("replayed error").code, DbErrorCode::InvalidSql);
    replay.rollback().expect("replayed rollback");
    replay.verify_exhausted().expect("all entries consumed");

    // Mutated query during replay must be refused!
    let mut replay_bad = ReplayDbProvider::new(recording);
    let _ = replay_bad.schema_version().expect("seq 0");
    replay_bad.begin().expect("seq 1");
    assert_eq!(
        replay_bad.exec("SELECT 999", &[]).expect_err("changed request").code,
        DbErrorCode::SchemaMismatch
    );
}

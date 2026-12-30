//! Proof-first baseline regression tests for Y04:
//! Capture real gaps in the pre-Y04 `sql_check` before expanding it to full
//! multi-dialect schema-file checking and refusing all 30+ wrong-query kinds.

use slime_store::{check_sql, parse_create_table};

fn sample_schemas() -> Vec<slime_store::StructSchema> {
    vec![
        parse_create_table(
            "CREATE TABLE orders (id BIGINT PRIMARY KEY, customer_id BIGINT NOT NULL, total DOUBLE PRECISION NOT NULL, status TEXT NOT NULL, note TEXT);",
        )
        .expect("orders ddl"),
        parse_create_table(
            "CREATE TABLE customers (id BIGINT PRIMARY KEY, email TEXT NOT NULL, active BOOLEAN NOT NULL);",
        )
        .expect("customers ddl"),
    ]
}

#[test]
fn control_valid_select_with_join_and_params_passes() {
    let schemas = sample_schemas();
    let q = check_sql(
        "SELECT o.id, c.email FROM orders o LEFT JOIN customers c ON o.customer_id = c.id WHERE o.total >= $1 LIMIT $2;",
        &schemas,
    )
    .expect("valid join query");
    assert_eq!(q.columns.len(), 2);
    assert!(!q.columns[0].nullable);
    assert!(q.columns[1].nullable);
}

#[test]
fn proof_duplicate_insert_column_must_be_rejected() {
    let schemas = sample_schemas();
    let res = check_sql(
        "INSERT INTO orders (id, id, customer_id, total, status) VALUES (1, 2, 3, 4.0, 'new');",
        &schemas,
    );
    assert!(res.is_err(), "duplicate INSERT column must be refused at check time");
}

#[test]
fn proof_aggregate_in_where_must_be_rejected() {
    let schemas = sample_schemas();
    let res = check_sql(
        "SELECT id FROM orders WHERE COUNT(*) > 1;",
        &schemas,
    );
    assert!(res.is_err(), "aggregate function in WHERE must be refused at check time");
}

#[test]
fn proof_non_grouped_column_with_aggregate_must_be_rejected() {
    let schemas = sample_schemas();
    let res = check_sql(
        "SELECT id, COUNT(*) AS cnt FROM orders;",
        &schemas,
    );
    assert!(res.is_err(), "non-grouped column mixed with aggregate must be refused");
}

#[test]
fn proof_duplicate_table_alias_must_be_rejected() {
    let schemas = sample_schemas();
    let res = check_sql(
        "SELECT x.id FROM orders x JOIN customers x ON x.id = x.id;",
        &schemas,
    );
    assert!(res.is_err(), "duplicate FROM/JOIN table alias must be refused");
}

#[test]
fn proof_duplicate_select_alias_must_be_rejected() {
    let schemas = sample_schemas();
    let res = check_sql(
        "SELECT id AS val, customer_id AS val FROM orders;",
        &schemas,
    );
    assert!(res.is_err(), "duplicate SELECT output alias must be refused");
}

#[test]
fn proof_negative_limit_must_be_rejected() {
    let schemas = sample_schemas();
    let res = check_sql("SELECT id FROM orders LIMIT -5;", &schemas);
    assert!(res.is_err(), "negative LIMIT must be refused at check time");
}

#[test]
fn proof_multi_statement_injection_tail_must_be_rejected() {
    let schemas = sample_schemas();
    let res = check_sql("SELECT id FROM orders; DROP TABLE orders;", &schemas);
    assert!(res.is_err(), "multi-statement SQL tail must be refused at check time");
}

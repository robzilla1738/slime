//! Native row history inside SLMRUN02. Retain references to the recorded
//! cells, with a transaction-local overlay until SQLite reports an outcome.
//! Opening a recording must not expand N inserts to N² copies of typed rows.
use crate::mini_json::Json;
use crate::request_run::{PrestateRow, RequestEvent, TablePrestate};
use crate::slimerun::RunEventKind;
use std::collections::BTreeMap;

type Key<'a> = (u64, &'a str);
type Rows<'a> = BTreeMap<i64, &'a Json>;

struct Table<'a> {
    base: &'a Json,
    rows: Rows<'a>,
}

impl Table<'_> {
    fn materialize(&self) -> Result<TablePrestate, String> {
        let mut table = TablePrestate::from_json(self.base)?;
        table.rows = self
            .rows
            .values()
            .map(|j| PrestateRow::from_json(j))
            .collect::<Result<_, _>>()?;
        Ok(table)
    }

    fn check_schema(&self, t: &Json) -> Result<(), String> {
        for name in ["columns", "pk_column", "schema_version"] {
            if t.get(name) != self.base.get(name) {
                return Err(format!("table delta changed {name}"));
            }
        }
        Ok(())
    }
}

#[derive(Default)]
struct Pending<'a> {
    intent: bool,
    fallback: Option<&'a Json>,
    writes: BTreeMap<i64, Option<&'a Json>>,
}

// Delta chains belong to connections, but rewind presents a single image
// per table name. Select that image in event order, never by handle value.
enum Image<'a> {
    Delta(u64),
    Full(&'a Json),
}

#[derive(Default)]
pub(crate) struct History<'a> {
    tables: BTreeMap<Key<'a>, Table<'a>>,
    transactions: BTreeMap<u64, BTreeMap<Key<'a>, Pending<'a>>>,
    visible: BTreeMap<&'a str, Image<'a>>,
}

fn rowid(row: &Json, table: &Json) -> Result<i64, String> {
    let parsed = PrestateRow::from_json(row)?;
    let cols = table
        .get("columns")
        .and_then(Json::as_arr)
        .ok_or("missing columns")?;
    if cols.is_empty()
        || cols.len() != parsed.cols.len()
        || !cols
            .iter()
            .all(|c| c.as_str().is_some_and(|s| parsed.cols.contains_key(s)))
    {
        return Err("delta row has mismatched columns".into());
    }
    row.get("rowid")
        .and_then(Json::as_i64)
        .ok_or_else(|| "missing signed rowid".into())
}

fn tx(event: &RequestEvent) -> Result<u64, String> {
    event
        .handle
        .map(|h| h.pack())
        .filter(|h| *h != 0)
        .ok_or_else(|| "missing transaction handle".into())
}

impl<'a> History<'a> {
    fn outcome(&mut self, ev: &RequestEvent) -> Result<(), String> {
        let Some(id) = ev.handle.map(|h| h.pack()) else {
            return Ok(());
        };
        let Some(pending) = self.transactions.remove(&id) else {
            return Ok(());
        };
        match ev.payload.get("outcome").and_then(Json::as_str) {
            Some("committed") => {}
            Some("rolled_back") => return Ok(()),
            // An old full-only recording has no delta chain to invalidate.
            // Preserve its last known prestate and let reconciliation report
            // the uncertain commit as inconclusive.
            Some("uncertain") if pending.keys().all(|key| key.0 == 0) => return Ok(()),
            _ => return Err("ambiguous native table outcome".into()),
        }
        for (key, changes) in pending {
            if !changes.intent {
                return Err("committed without table changes".into());
            }
            if let Some(snapshot) = changes.fallback {
                self.tables.remove(&key);
                self.visible.insert(key.1, Image::Full(snapshot));
                continue;
            }
            self.visible.insert(key.1, Image::Delta(key.0));
            let table = self.tables.get_mut(&key).ok_or("lost delta base")?;
            for (id, value) in changes.writes {
                if let Some(row) = value {
                    table.rows.insert(id, row);
                } else {
                    table.rows.remove(&id);
                }
            }
        }
        Ok(())
    }

    fn apply(&mut self, ev: &'a RequestEvent, t: &'a Json) -> Result<Option<&Table<'a>>, String> {
        let pre = ev.kind == RunEventKind::TxPrestate;
        let name = t
            .get("table")
            .and_then(Json::as_str)
            .ok_or("table missing name")?;
        if ["delta_version", "snapshot", "delta", "connection"]
            .iter()
            .all(|k| t.get(k).is_none())
        {
            // Handle-free prestates seed the portable recorder's write log.
            // Native full snapshots are exact replacements, including when
            // an empty image follows a DELETE on a table that never used v2.
            let Some(handle) = ev.handle else {
                return Ok(None);
            };
            if pre {
                // v1 carries no connection identity. Only a v2 prestate
                // on this transaction can invalidate an existing chain.
                self.visible.insert(name, Image::Full(t));
                return Ok(None);
            }
            let transaction = self.transactions.entry(handle.pack()).or_default();
            // An existing v2 prestate can fall back to a full intent after
            // a failed statement. A v1-only snapshot carries no connection.
            let key = transaction
                .keys()
                .find(|key| key.1 == name)
                .copied()
                .unwrap_or((0, name));
            let pending = transaction.entry(key).or_default();
            if pending.intent {
                return Err("duplicate fallback intent".into());
            }
            TablePrestate::from_json(t)?;
            pending.intent = true;
            pending.fallback = Some(t);
            return Ok(None);
        }
        if t.get("delta_version").and_then(Json::as_u64) != Some(1) {
            return Err("unsupported native table delta version".into());
        }
        let conn = t
            .get("connection")
            .and_then(Json::as_u64)
            .filter(|n| *n != 0)
            .ok_or("missing database connection")?;
        let key = (conn, name);
        let mode = t
            .get("snapshot")
            .and_then(Json::as_str)
            .ok_or("missing snapshot mode")?;
        let id = tx(ev)?;
        if pre {
            if self.transactions.values().any(|tx| tx.contains_key(&key)) {
                return Err("duplicate or overlapping table prestate".into());
            }
            match mode {
                "base" if t.get("delta").is_none() => {
                    let mut rows = Rows::new();
                    for row in t
                        .get("rows")
                        .and_then(Json::as_arr)
                        .ok_or("missing base rows")?
                    {
                        if row.get("op").is_some() || rows.insert(rowid(row, t)?, row).is_some() {
                            return Err("invalid baseline row".into());
                        }
                    }
                    self.tables.insert(key, Table { base: t, rows });
                }
                "ref"
                    if t.get("rows").is_none()
                        && t.get("delta").and_then(Json::as_arr) == Some(&[]) => {}
                _ => return Err("invalid table prestate".into()),
            }
            self.transactions
                .entry(id)
                .or_default()
                .insert(key, Pending::default());
            let table = self.tables.get(&key).ok_or("missing table baseline")?;
            table.check_schema(t)?;
            self.visible.insert(name, Image::Delta(conn));
            return Ok(Some(table));
        }
        let pending = self
            .transactions
            .get_mut(&id)
            .and_then(|tx| tx.get_mut(&key))
            .ok_or("unmatched table intent")?;
        if mode != "changes" || t.get("rows").is_some() || pending.intent {
            return Err("invalid table intent".into());
        }
        pending.intent = true;
        let table = self.tables.get(&key).ok_or("missing delta baseline")?;
        table.check_schema(t)?;
        for row in t
            .get("delta")
            .and_then(Json::as_arr)
            .ok_or("missing changes")?
        {
            let id = rowid(row, t)?;
            let old = pending
                .writes
                .get(&id)
                .copied()
                .unwrap_or_else(|| table.rows.get(&id).copied());
            let value = match (row.get("op").and_then(Json::as_str), old) {
                (Some("put"), None) => Some(row),
                (Some("remove"), Some(previous))
                    if ["pk", "version", "cols"]
                        .iter()
                        .all(|k| row.get(k) == previous.get(k)) =>
                {
                    None
                }
                _ => return Err(format!("invalid or stale row change in {name}")),
            };
            pending.writes.insert(id, value);
        }
        Ok(None)
    }

    pub(crate) fn read(
        events: &'a [RequestEvent],
        complete: bool,
        mut visit: impl FnMut(
            usize,
            &str,
            &dyn Fn() -> Result<TablePrestate, String>,
        ) -> Result<(), String>,
    ) -> Result<Self, String> {
        let mut history = Self::default();
        for (idx, ev) in events.iter().enumerate() {
            match ev.kind {
                RunEventKind::TxOutcome => history.outcome(ev)?,
                RunEventKind::TxPrestate | RunEventKind::TxCommitIntent => {
                    for t in ev
                        .payload
                        .get("tables")
                        .and_then(Json::as_arr)
                        .unwrap_or_default()
                    {
                        let table = history.apply(ev, t)?;
                        if ev.kind == RunEventKind::TxPrestate {
                            let name = t
                                .get("table")
                                .and_then(Json::as_str)
                                .ok_or("missing table")?;
                            visit(idx, name, &|| match table {
                                Some(state) => state.materialize(),
                                None => TablePrestate::from_json(t),
                            })?;
                        }
                    }
                }
                _ => {}
            }
        }
        // Legacy full snapshots can end at a commit intent. Reconciliation
        // already reports this as an ambiguous commit for old recordings.
        if complete
            && history
                .transactions
                .values()
                .any(|tx| tx.keys().any(|key| key.0 != 0))
        {
            return Err("missing delta outcome".into());
        }
        Ok(history)
    }

    pub(crate) fn restore(
        self,
        target: &mut BTreeMap<String, TablePrestate>,
    ) -> Result<(), String> {
        for (name, image) in self.visible {
            let snapshot = match image {
                Image::Delta(conn) => self
                    .tables
                    .get(&(conn, name))
                    .ok_or("lost visible delta base")?
                    .materialize()?,
                Image::Full(table) => TablePrestate::from_json(table)?,
            };
            target.insert(snapshot.table.clone(), snapshot);
        }
        Ok(())
    }
}

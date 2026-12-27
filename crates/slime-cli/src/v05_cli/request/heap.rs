//! Process-wide generated Slime heap activity in serial HTTP request windows.
//! Recorder, SQLite, driver and platform allocations lie outside this scope.
use super::{Json, ProofContract, RequestArchive, RunEventKind as Kind};

pub(super) struct Violation {
    pub id: String,
    pub name: &'static str,
    pub limit: u64,
    pub actual: u64,
}

#[derive(Default)]
pub(super) struct Assessment {
    rows: Vec<Json>,
    pub gap: Option<String>,
    pub violation: Option<Violation>,
}

impl Assessment {
    fn observe(&mut self, id: &str, raw: &Json, contract: &ProofContract) -> Result<(), String> {
        let read = |key| {
            raw.get(key)
                .and_then(Json::as_u64)
                .ok_or_else(|| format!("missing {key} for {id}"))
        };
        let count = read("allocations")?;
        let bytes = read("allocated_bytes")?;
        let peak = read("peak_live_bytes")?;
        let start = read("live_start_bytes")?;
        let end = read("live_end_bytes")?;
        if peak < start.max(end) || peak - start > bytes || (count == 0 && bytes != 0) {
            return Err(format!("inconsistent Slime heap measurement for {id}"));
        }
        for (name, actual, limit) in [
            ("allocations", count, contract.max_request_allocations),
            (
                "allocated_bytes",
                bytes,
                contract.max_request_allocated_bytes,
            ),
            (
                "peak_live_bytes",
                peak,
                contract.max_request_peak_live_bytes,
            ),
        ] {
            if let Some(limit) = limit.filter(|limit| actual > *limit) {
                self.violation.get_or_insert_with(|| Violation {
                    id: id.to_owned(),
                    name,
                    actual,
                    limit,
                });
            }
        }
        self.rows.push(Json::obj([
            ("request_id", Json::s(id)),
            ("allocations", Json::Uint(count)),
            ("allocated_bytes", Json::Uint(bytes)),
            ("peak_live_bytes", Json::Uint(peak)),
            ("live_start_bytes", Json::Uint(start)),
            ("live_end_bytes", Json::Uint(end)),
        ]));
        Ok(())
    }

    pub(super) fn inspect(
        archive: &RequestArchive,
        expected: &[&str],
        contract: &ProofContract,
    ) -> Self {
        let mut result = Self::default();
        let mut active = None;
        let mut completed = 0;
        for event in &archive.events {
            let id = event.request_id.as_str();
            match event.kind {
                Kind::RequestStart
                    if active.is_none()
                        && expected.get(completed) == Some(&id)
                        && event.handle.is_some() =>
                {
                    active = Some((id, event.handle))
                }
                Kind::ResponseSent if active == Some((id, event.handle)) => {
                    let raw = event.payload.get("slime_heap").unwrap_or(&Json::Null);
                    if let Err(reason) = result.observe(id, raw, contract) {
                        result.gap.get_or_insert(reason);
                    }
                    active = None;
                    completed += 1;
                }
                Kind::RequestStart | Kind::ResponseSent => {
                    result.gap = Some("unmatched or overlapping heap windows".into());
                    break;
                }
                _ => {}
            }
        }
        if completed != expected.len() || active.is_some() || expected.is_empty() {
            result
                .gap
                .get_or_insert("incomplete request windows".into());
        }
        result
    }

    pub(super) fn report(self) -> Json {
        Json::obj([
            (
                "scope",
                Json::s("native_process_slime_heap_request_start_through_response_sent"),
            ),
            ("complete", Json::Bool(self.gap.is_none())),
            ("gap", self.gap.map_or(Json::Null, Json::s)),
            ("requests", Json::Arr(self.rows)),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_boundary_and_missing_data() -> Result<(), String> {
        let zero = Json::obj([
            ("allocations", Json::Uint(1)),
            ("allocated_bytes", Json::Uint(0)),
            ("live_start_bytes", Json::Uint(0)),
            ("live_end_bytes", Json::Uint(0)),
            ("peak_live_bytes", Json::Uint(0)),
        ]);
        let mut c = ProofContract::default();
        let mut a = Assessment::default();
        let mut values = Json::obj([
            ("allocations", Json::Uint(1)),
            ("allocated_bytes", Json::Uint(8)),
            ("peak_live_bytes", Json::Uint(17)),
            ("live_start_bytes", Json::Uint(9)),
            ("live_end_bytes", Json::Uint(9)),
        ]);
        c.max_request_allocations = Some(1);
        c.max_request_allocated_bytes = Some(8);
        c.max_request_peak_live_bytes = Some(17);
        a.observe("zero", &zero, &c)?;
        a.observe("A", &values, &c)?;
        assert!(a.violation.is_none());
        c.max_request_allocations = Some(0);
        a.observe("B", &values, &c)?;
        assert_eq!(a.violation.as_ref().map(|v| v.id.as_str()), Some("B"));
        assert!(a.observe("C", &Json::Null, &c).is_err());
        if let Json::Obj(map) = &mut values {
            map.insert("peak_live_bytes".into(), Json::Uint(18));
        }
        assert!(a.observe("D", &values, &c).is_err());
        Ok(())
    }
}

//! Process-wide generated Slime heap activity and separate HTTP parser copy
//! counters in serial request windows. Copies measure bytes moved into owned
//! request fields, excluding scratch buffers and application-level copies.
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
    copies: Vec<Json>,
    pub gap: Option<String>,
    pub copy_gap: Option<String>,
    pub violation: Option<Violation>,
}

impl Assessment {
    fn observe_copies(&mut self, id: &str, raw: &Json, limit: Option<u64>) -> Result<(), String> {
        let Some(operations) = raw.get("operations").and_then(Json::as_u64) else {
            return Err(format!("missing HTTP copy count for {id}"));
        };
        let Some(bytes) = raw.get("bytes").and_then(Json::as_u64) else {
            return Err(format!("missing HTTP copy bytes for {id}"));
        };
        if operations > bytes || (operations == 0 && bytes != 0) {
            return Err(format!("inconsistent HTTP copy counters for {id}"));
        }
        if let Some(limit) = limit.filter(|limit| bytes > *limit) {
            self.violation.get_or_insert_with(|| Violation {
                id: id.to_owned(),
                name: "http_copy_bytes",
                actual: bytes,
                limit,
            });
        }
        self.copies.push(Json::obj([
            ("request_id", Json::s(id)),
            ("operations", Json::Uint(operations)),
            ("bytes", Json::Uint(bytes)),
        ]));
        Ok(())
    }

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
        // Pre-window objects may be released at any time. Track the new
        // cohort independently and keep older recordings usable without
        // treating unobserved bytes as zero.
        let (new_peak, new_end) = if raw.get("peak_new_live_bytes").is_some()
            || raw.get("new_live_end_bytes").is_some()
            || contract.max_request_peak_new_live_bytes.is_some()
            || contract.max_request_new_live_end_bytes.is_some()
        {
            let new_peak = read("peak_new_live_bytes")?;
            let new_end = read("new_live_end_bytes")?;
            if new_peak > bytes.min(peak)
                || new_end > new_peak.min(end)
                || peak - start > new_peak
                || end - new_end > start
                || end - new_end > peak - new_peak
                || (bytes > 0 && new_peak == 0)
            {
                return Err(format!("inconsistent new Slime heap lifetimes for {id}"));
            }
            (Some(new_peak), Some(new_end))
        } else {
            (None, None)
        };
        for (name, actual, limit) in [
            ("allocations", Some(count), contract.max_request_allocations),
            (
                "allocated_bytes",
                Some(bytes),
                contract.max_request_allocated_bytes,
            ),
            (
                "peak_live_bytes",
                Some(peak),
                contract.max_request_peak_live_bytes,
            ),
            (
                "peak_new_live_bytes",
                new_peak,
                contract.max_request_peak_new_live_bytes,
            ),
            (
                "new_live_end_bytes",
                new_end,
                contract.max_request_new_live_end_bytes,
            ),
        ] {
            let Some(actual) = actual else { continue };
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
            (
                "peak_new_live_bytes",
                new_peak.map_or(Json::Null, Json::Uint),
            ),
            ("new_live_end_bytes", new_end.map_or(Json::Null, Json::Uint)),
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
                    let copies = event.payload.get("http_copies").unwrap_or(&Json::Null);
                    if let Err(reason) =
                        result.observe_copies(id, copies, contract.max_request_http_copy_bytes)
                    {
                        result.copy_gap.get_or_insert(reason);
                    }
                    active = None;
                    completed += 1;
                }
                Kind::RequestStart | Kind::ResponseSent => {
                    result.gap = Some("unmatched or overlapping heap windows".into());
                    result.copy_gap = Some("unmatched or overlapping HTTP copy windows".into());
                    break;
                }
                _ => {}
            }
        }
        if completed != expected.len() || active.is_some() || expected.is_empty() {
            result
                .copy_gap
                .get_or_insert("incomplete request windows".into());
            result
                .gap
                .get_or_insert("incomplete request windows".into());
        }
        result
    }

    pub(super) fn reports(self) -> (Json, Json) {
        let heap = Json::obj([
            (
                "scope",
                Json::s("native_process_slime_heap_request_start_through_response_sent"),
            ),
            ("complete", Json::Bool(self.gap.is_none())),
            ("gap", self.gap.map_or(Json::Null, Json::s)),
            ("requests", Json::Arr(self.rows)),
        ]);
        let copies = Json::obj([
            (
                "scope",
                Json::s(
                    "native_process_http_parse_owned_fields_request_start_through_response_sent",
                ),
            ),
            ("complete", Json::Bool(self.copy_gap.is_none())),
            ("gap", self.copy_gap.map_or(Json::Null, Json::s)),
            ("requests", Json::Arr(self.copies)),
        ]);
        (heap, copies)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn copy_budget_requires_measured_nonempty_operations() -> Result<(), String> {
        let counters =
            |n, bytes| Json::obj([("operations", Json::Uint(n)), ("bytes", Json::Uint(bytes))]);
        let mut a = Assessment::default();
        a.observe_copies("none", &counters(0, 0), Some(0))?;
        a.observe_copies("exact", &counters(2, 10), Some(10))?;
        assert!(a.violation.is_none());
        a.observe_copies("extra", &counters(3, 11), Some(10))?;
        assert_eq!(a.violation.as_ref().map(|v| v.id.as_str()), Some("extra"));
        for malformed in [Json::Null, counters(0, 10), counters(2, 1)] {
            assert!(a.observe_copies("missing", &malformed, Some(10)).is_err());
        }
        Ok(())
    }

    #[test]
    fn new_live_limits_require_coherent_lifetimes() -> Result<(), String> {
        let sample = |peak, end| {
            Json::obj([
                ("allocations", Json::Uint(2)),
                ("allocated_bytes", Json::Uint(15)),
                ("live_start_bytes", Json::Uint(16)),
                ("live_end_bytes", Json::Uint(9)),
                ("peak_live_bytes", Json::Uint(20)),
                ("peak_new_live_bytes", Json::Uint(peak)),
                ("new_live_end_bytes", Json::Uint(end)),
            ])
        };
        let mut contract = ProofContract {
            max_request_peak_new_live_bytes: Some(12),
            max_request_new_live_end_bytes: Some(3),
            ..ProofContract::default()
        };
        let mut a = Assessment::default();
        a.observe("exact", &sample(12, 3), &contract)?;
        assert!(a.violation.is_none());
        for invalid in [sample(16, 3), sample(5, 6), sample(3, 2), sample(13, 1)] {
            assert!(a.observe("invalid", &invalid, &contract).is_err());
        }
        a.observe("burst", &sample(13, 3), &contract)?;
        assert_eq!(a.violation.map(|v| v.name), Some("peak_new_live_bytes"));
        let mut b = Assessment::default();
        contract.max_request_peak_new_live_bytes = None;
        b.observe("held", &sample(12, 4), &contract)?;
        assert_eq!(b.violation.map(|v| v.name), Some("new_live_end_bytes"));

        let mut legacy = sample(12, 3);
        if let Json::Obj(ref mut row) = legacy {
            row.remove("peak_new_live_bytes");
            row.remove("new_live_end_bytes");
        }
        let mut c = Assessment::default();
        assert!(c.observe("legacy", &legacy, &contract).is_err());
        c.observe("legacy", &legacy, &ProofContract::default())?;
        assert_eq!(c.rows[0].get("new_live_end_bytes"), Some(&Json::Null));
        Ok(())
    }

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

use super::{Json, RequestArchive, RunEventKind as Kind};

/// A later lost reply may leave the whole capture unreconciled. Use only
/// the closed prefix, with a matching client observation for each exchange.
/// A commit is before the response boundary of its own request.
pub(super) fn precedes_response(
    archive: &RequestArchive,
    id: &str,
    responses: &[(String, i64, String)],
    earlier: Option<&str>,
) -> bool {
    if archive.truncated_tail
        || !archive.header.complete
        || archive.header.excluded_requests != 0
        || archive.header.dropped_events != 0
        || archive.header.dropped_bytes != 0
    {
        return false;
    }
    let mut events = archive
        .events
        .iter()
        .filter(|event| matches!(event.kind, Kind::RequestStart | Kind::ResponseSent));
    for (rid, status, _) in responses {
        if earlier == Some(rid.as_str()) && rid != id {
            return false;
        }
        let (Some(start), Some(reply)) = (events.next(), events.next()) else {
            return false;
        };
        if start.kind != Kind::RequestStart
            || reply.kind != Kind::ResponseSent
            || start.request_id != *rid
            || reply.request_id != *rid
            || start.handle.is_none()
            || start.handle != reply.handle
            || reply.payload.get("status").and_then(Json::as_i64) != Some(*status)
        {
            return false;
        }
        if rid == id {
            return true;
        }
    }
    false
}

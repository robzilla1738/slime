//! A portable expectation for the creation count and ordered collection
//! releases of one completed test. Ordinals are local to a fresh execution.
use slime_vm::{value::CollectionId, vm::MAX_COLLECTIONS};
use std::fmt::Write;

#[derive(Debug, PartialEq, Eq)]
pub struct ReleaseGuard {
    created: u32,
    events: Vec<CollectionId>,
}

impl ReleaseGuard {
    /// Keep ordinary scalar fixtures unchanged when no collection was created.
    pub fn capture(created: u32, events: &[CollectionId]) -> Result<Option<Self>, String> {
        if created == 0 && events.is_empty() {
            return Ok(None);
        }
        let guard = Self {
            created,
            events: events.to_vec(),
        };
        guard.validate()?;
        Ok(Some(guard))
    }

    fn validate(&self) -> Result<(), String> {
        if self.created as usize > MAX_COLLECTIONS || self.events.len() > self.created as usize {
            return Err("invalid collection count in release guard".into());
        }
        let mut seen = vec![false; self.created as usize + 1];
        for &id in &self.events {
            let (CollectionId::Table(n) | CollectionId::Columns(n)) = id;
            if n == 0 || n > self.created || seen[n as usize] {
                return Err(format!(
                    "invalid or duplicate collection #{n} in release guard"
                ));
            }
            seen[n as usize] = true;
        }
        Ok(())
    }

    pub fn encode(&self) -> String {
        let mut out = format!("v1:{}:", self.created);
        for (index, id) in self.events.iter().enumerate() {
            if index != 0 {
                out.push(',');
            }
            let (kind, n) = match id {
                CollectionId::Table(n) => ('t', n),
                CollectionId::Columns(n) => ('c', n),
            };
            let _ = write!(out, "{kind}{n}");
        }
        out
    }

    pub fn decode(text: &str) -> Result<Self, String> {
        fn number(raw: &str) -> Result<u32, String> {
            if raw.len() > 5
                || !raw.bytes().all(|c| c.is_ascii_digit())
                || (raw.starts_with('0') && raw.len() != 1)
            {
                return Err("invalid release guard ordinal".into());
            }
            raw.parse()
                .map_err(|_| "missing release guard ordinal".into())
        }
        let (count, list) = text
            .strip_prefix("v1:")
            .and_then(|s| s.split_once(':'))
            .ok_or("expected release guard v1:count:events")?;
        let created = number(count)?;
        if created as usize > MAX_COLLECTIONS {
            return Err("release guard creation limit exceeded".into());
        }
        let mut events = Vec::new();
        if !list.is_empty() {
            for raw in list.split(',') {
                if events.len() >= created as usize {
                    return Err("more releases than creations in release guard".into());
                }
                events.push(if let Some(n) = raw.strip_prefix('t') {
                    CollectionId::Table(number(n)?)
                } else if let Some(n) = raw.strip_prefix('c') {
                    CollectionId::Columns(number(n)?)
                } else {
                    return Err("expected t or c in release guard".into());
                });
            }
        }
        let guard = Self { created, events };
        guard.validate()?;
        Ok(guard)
    }

    pub fn check(
        &self,
        actual: Result<(u32, impl AsRef<[CollectionId]>), &'static str>,
    ) -> Result<(), String> {
        let (created, events) = actual?;
        compare(
            (self.created, &self.events),
            (created, events.as_ref()),
            false,
        )
    }
}

/// Owners still live at a scalar failure can move on the repaired path.
/// Require the exact earlier history and a complete release of the same
/// owners. Only the order imposed by the failure exit can differ.
pub(super) fn compare_trap_cleanup(
    (created, prior): (u32, &[CollectionId]),
    (now_created, now): (u32, &[CollectionId]),
    start: usize,
) -> Result<(), String> {
    compare((created, &prior[..start]), (now_created, now), true)?;
    if created != now_created {
        return Err(format!("collection creations changed from {created} to {now_created}"));
    }
    if now.len() != created as usize {
        return Err(format!("expected {created} collection releases, observed {}", now.len()));
    }
    let mut owners = vec![None; created as usize + 1];
    for &event in now {
        let (CollectionId::Table(id) | CollectionId::Columns(id)) = event;
        if id == 0 || id > created || owners[id as usize].replace(event).is_some() {
            return Err(format!("invalid or duplicate collection #{id} in repair"));
        }
    }
    for &event in prior {
        let (CollectionId::Table(id) | CollectionId::Columns(id)) = event;
        if id > created || owners[id as usize].take() != Some(event) {
            return Err(format!("collection release changed for {event:?}"));
        }
    }
    Ok(())
}

pub(super) fn compare(
    (created, prior): (u32, &[CollectionId]),
    (now_created, now): (u32, &[CollectionId]),
    at_trap: bool,
) -> Result<(), String> {
    let prefix = at_trap && (prior.is_empty() || prior.len() < created as usize);
    let common = prior.len().min(now.len());
    let mismatch = prior.iter().zip(now).position(|(a, b)| a != b);
    if mismatch.is_some() || now.len() < prior.len() || (!prefix && prior.len() != now.len()) {
        let index = mismatch.unwrap_or(common);
        let describe = |id| match id {
            Some(CollectionId::Table(n)) => format!("table #{n}"),
            Some(CollectionId::Columns(n)) => format!("columns #{n}"),
            None => "end of trace".to_owned(),
        };
        return Err(format!(
            "collection release {} changed from {} to {}",
            index + 1,
            describe(prior.get(index).copied()),
            describe(now.get(index).copied())
        ));
    }
    if !prefix && created != now_created {
        return Err(format!(
            "collection creations changed from {created} to {now_created}"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use CollectionId::{Columns, Table};

    #[test]
    fn trap_cleanup_allows_only_a_permutation_after_the_observed_prefix() {
        let prior = (3, [Table(1), Columns(2), Table(3)].as_slice());
        let check = |created, events: &[CollectionId]| compare_trap_cleanup(prior, (created, events), 1);
        check(3, &[Table(1), Table(3), Columns(2)]).expect("live owners moved before return");
        assert!(check(3, &[Table(3), Table(1), Columns(2)]).is_err());
        assert!(check(3, &[Table(1), Columns(2)]).is_err());
        assert!(check(3, &[Table(1), Table(3), Table(3)]).is_err());
        assert!(check(3, &[Table(1), Table(3), Table(2)]).is_err());
        assert!(check(4, &[Table(1), Table(3), Columns(2), Table(4)]).is_err());
    }

    #[test]
    fn guards_cover_order_kind_count_and_unknown_history() {
        let events = [Table(2), Columns(3), Table(1)];
        let guard = ReleaseGuard::capture(3, &events)
            .expect("capture")
            .expect("guard");
        assert_eq!(guard.encode(), "v1:3:t2,c3,t1");
        assert_eq!(
            ReleaseGuard::decode(&guard.encode()).expect("decode"),
            guard
        );
        guard.check(Ok((3, events))).expect("same releases");
        assert!(guard
            .check(Ok((3, [Table(2), Table(3), Table(1)])))
            .is_err());
        assert!(guard.check(Ok((3, &events[..2]))).is_err());
        assert!(guard.check(Ok((4, events))).is_err());
        assert!(guard
            .check(Err::<(u32, Vec<CollectionId>), _>("incomplete"))
            .is_err());
        let live = ReleaseGuard::decode("v1:1:").expect("unreleased owner");
        assert_eq!(live.encode(), "v1:1:");
        assert!(ReleaseGuard::capture(0, &[]).expect("scalar").is_none());
        assert!(ReleaseGuard::decode("v1:0:")
            .expect("empty")
            .check(Ok((1, &[])))
            .is_err());
    }

    #[test]
    fn invalid_guards_cannot_be_silently_shortened() {
        for text in [
            "",
            "v2:1:t1",
            "v1:2:t1,c1",
            "v1:1:t0",
            "v1:02:t1",
            "v1:1:t2",
            "v1:1:τ1",
            "v1:2:c1,",
            "v1:2:t1,,c2",
            "v1:65537:",
            "v1:1:t+1",
        ] {
            assert!(ReleaseGuard::decode(text).is_err(), "{text}");
        }
    }
}

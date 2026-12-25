//! Durable order-import engine backed by `slime-store` CRC32C WAL + CoW snapshots
//! and pure-Slime decision/validation rules via `slime_ffi`.

use std::fmt::Write as _;
use std::time::Instant;

use slime_store::{Store, StoreError, StoreFs, StoreStats};

use crate::protocol::{ImportRequest, Problem};
use crate::slime_ffi::{self, ApplySummary, Idempotency};

const TABLE_ORDERS: &str = "orders";
const TABLE_REQUESTS: &str = "requests";
const TABLE_LEDGER: &str = "ledger";
const KEY_TOTAL: &[u8] = b"total";
const DIGEST_LEN: usize = 32;

/// Optional deterministic fault hooks used solely by integration tests.
pub type HookFn = Box<dyn Fn() + Send + Sync>;

pub struct OrderEngine<F: StoreFs> {
    store: Store<F>,
    epoch: Instant,
    before_commit: Option<HookFn>,
    after_commit: Option<HookFn>,
    checkpoint_every: u64,
    commits_since_checkpoint: u64,
}

impl<F: StoreFs> OrderEngine<F> {
    pub fn open(fs: F) -> Result<Self, StoreError> {
        let store = Store::open(fs)?;
        Ok(Self {
            store,
            epoch: Instant::now(),
            before_commit: None,
            after_commit: None,
            checkpoint_every: 0,
            commits_since_checkpoint: 0,
        })
    }

    pub fn with_checkpoint_every(mut self, every: u64) -> Self {
        self.checkpoint_every = every;
        self
    }

    pub fn set_hooks(&mut self, before_commit: Option<HookFn>, after_commit: Option<HookFn>) {
        self.before_commit = before_commit;
        self.after_commit = after_commit;
    }

    pub fn stats(&self) -> StoreStats {
        self.store.stats()
    }

    pub fn fs_mut(&mut self) -> &mut F {
        self.store.fs_mut()
    }

    pub fn into_fs(self) -> F {
        self.store.into_fs()
    }

    pub fn checkpoint(&mut self) -> Result<u64, StoreError> {
        let seq = self.store.checkpoint()?;
        self.commits_since_checkpoint = 0;
        Ok(seq)
    }

    fn check_deadline(&self, deadline: Instant) -> Result<(), Problem> {
        if !slime_ffi::within_deadline(
            elapsed_ms(self.epoch),
            deadline_offset_ms(self.epoch, deadline),
        ) || Instant::now() >= deadline
        {
            return Err(Problem::new(504, "deadline"));
        }
        Ok(())
    }

    pub fn get_order(&self, canonical_id: &str, deadline: Instant) -> Result<Vec<u8>, Problem> {
        self.check_deadline(deadline)?;
        let Some(raw) = self
            .store
            .get(TABLE_ORDERS, canonical_id.as_bytes())
            .map_err(|_| Problem::new(503, "storage_unavailable"))?
        else {
            return Err(Problem::new(404, "unknown_order"));
        };
        let cents = decode_i64(&raw).ok_or_else(|| Problem::new(503, "storage_unavailable"))?;
        Ok(format!("{{\"id\":\"{canonical_id}\",\"cents\":\"{cents}\"}}").into_bytes())
    }

    pub fn get_request(&self, req_id: &str, deadline: Instant) -> Result<Vec<u8>, Problem> {
        self.check_deadline(deadline)?;
        let Some(raw) = self
            .store
            .get(TABLE_REQUESTS, req_id.as_bytes())
            .map_err(|_| Problem::new(503, "storage_unavailable"))?
        else {
            return Err(Problem::new(404, "unknown_request"));
        };
        if raw.len() < DIGEST_LEN {
            return Err(Problem::new(503, "storage_unavailable"));
        }
        Ok(raw[DIGEST_LEN..].to_vec())
    }

    pub fn import(&mut self, req: &ImportRequest, deadline: Instant) -> Result<Vec<u8>, Problem> {
        self.check_deadline(deadline)?;
        let epoch = self.epoch;
        let now_ms = elapsed_ms(epoch);
        let deadline_ms = deadline_offset_ms(epoch, deadline);
        let mut tx = self.store.begin_tx();

        let prev = tx
            .get(TABLE_REQUESTS, req.req_id.as_bytes())
            .map_err(|_| Problem::new(503, "storage_unavailable"))?;
        let existing_digest = prev.as_deref().and_then(|b| b.get(..DIGEST_LEN));
        match slime_ffi::check_idempotency(existing_digest, &req.payload_hash) {
            Idempotency::Replay => {
                let stored = prev.ok_or_else(|| Problem::new(503, "storage_unavailable"))?;
                return Ok(stored[DIGEST_LEN..].to_vec());
            }
            Idempotency::Conflict => return Err(Problem::new(409, "payload_conflict")),
            Idempotency::Fresh => {}
        }

        let total_before = match tx
            .get(TABLE_LEDGER, KEY_TOTAL)
            .map_err(|_| Problem::new(503, "storage_unavailable"))?
        {
            Some(bytes) => {
                decode_i64(&bytes).ok_or_else(|| Problem::new(503, "storage_unavailable"))?
            }
            None => 0i64,
        };

        let mut summary = ApplySummary {
            total_cents: total_before,
            ..ApplySummary::default()
        };
        let mut decisions = String::with_capacity(req.rows.len() * 2);

        for (i, &(id, cents)) in req.rows.iter().enumerate() {
            if Instant::now() >= deadline {
                return Err(Problem::new(504, "deadline"));
            }
            let id_key = id.to_string();
            let existing = match tx
                .get(TABLE_ORDERS, id_key.as_bytes())
                .map_err(|_| Problem::new(503, "storage_unavailable"))?
            {
                Some(bytes) => {
                    Some(decode_i64(&bytes).ok_or_else(|| Problem::new(503, "storage_unavailable"))?)
                }
                None => None,
            };
            let code = slime_ffi::apply_row(&mut summary, id, cents, existing);
            if summary.total_overflowed != 0 {
                return Err(Problem::new(422, "total_overflow"));
            }
            if code == 1 {
                tx.put(TABLE_ORDERS, id_key.into_bytes(), cents.to_le_bytes().to_vec());
            }
            if i > 0 {
                decisions.push(',');
            }
            let _ = write!(decisions, "{code}");
        }

        let outcome = format!(
            "{{\"req_id\":\"{}\",\"decisions\":[{decisions}],\"total_cents\":\"{}\"}}",
            req.req_id, summary.total_cents
        );
        if summary.inserted > 0 {
            tx.put(
                TABLE_LEDGER,
                KEY_TOTAL.to_vec(),
                summary.total_cents.to_le_bytes().to_vec(),
            );
        }
        let mut receipt = Vec::with_capacity(DIGEST_LEN + outcome.len());
        receipt.extend_from_slice(&req.payload_hash);
        receipt.extend_from_slice(outcome.as_bytes());
        tx.put(TABLE_REQUESTS, req.req_id.as_bytes().to_vec(), receipt);

        if let Some(hook) = &self.before_commit {
            hook();
        }
        if Instant::now() >= deadline {
            return Err(Problem::new(504, "deadline"));
        }
        // Double-check linear Tx commit status rule directly via compiled Slime.
        let status = slime_ffi::tx_commit_status(
            0,
            0,
            now_ms.max(elapsed_ms(epoch)),
            deadline_ms,
            summary.total_cents,
        );
        if status == 504 {
            return Err(Problem::new(504, "deadline"));
        }
        tx.commit()
            .map_err(|_| Problem::new(503, "storage_unavailable"))?;

        if let Some(hook) = &self.after_commit {
            hook();
        }
        self.commits_since_checkpoint += 1;
        if self.checkpoint_every > 0 && self.commits_since_checkpoint >= self.checkpoint_every {
            let _ = self.checkpoint();
        }
        if Instant::now() >= deadline {
            return Err(Problem::new(504, "deadline"));
        }
        Ok(outcome.into_bytes())
    }
}

fn elapsed_ms(epoch: Instant) -> u64 {
    epoch.elapsed().as_millis().min(u64::MAX as u128) as u64
}

fn deadline_offset_ms(epoch: Instant, deadline: Instant) -> u64 {
    deadline
        .saturating_duration_since(epoch)
        .as_millis()
        .min(u64::MAX as u128) as u64
}

fn decode_i64(bytes: &[u8]) -> Option<i64> {
    let arr: [u8; 8] = bytes.try_into().ok()?;
    Some(i64::from_le_bytes(arr))
}

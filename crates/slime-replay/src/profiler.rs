//! Unified multi-view profiler, cause advisor, and before/after change verifier (`Y05` / `G10`).
//!
//! Combines five views from one deterministic report on recordings (`SLMRUN02` / `SLMRNG01`)
//! or structured live/replay [`ProfileTrace`] captures:
//! 1. Time (inclusive/exclusive ns, calls, p50/p95/p99, share %)
//! 2. Allocation (alloc count, bytes allocated/freed, peak live bytes, net retained bytes)
//! 3. Cache (hits, misses, miss rate, working-set bytes, estimated stall ns)
//! 4. Lock (acquires, contended acquires, contention %, wait ns, hold ns)
//! 5. GPU (invocations, memory/compute/texture/transfer ns, occupancy, bottleneck kind)
//!
//! Re-profiling the same recording yields byte-for-byte identical counts and JSON.
//! Views lacking real input data report `available: false` instead of fabricating counters.

use std::collections::BTreeMap;

use crate::mini_json::Json;
use crate::request_run::RequestArchive;
use crate::slimerun::RunEventKind;

/// View selector for CLI filtering and display.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileView {
    All,
    Time,
    Alloc,
    Cache,
    Lock,
    Gpu,
}

impl ProfileView {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "all" => Ok(Self::All),
            "time" => Ok(Self::Time),
            "alloc" | "allocation" | "memory" => Ok(Self::Alloc),
            "cache" => Ok(Self::Cache),
            "lock" | "locks" => Ok(Self::Lock),
            "gpu" => Ok(Self::Gpu),
            other => Err(format!(
                "invalid profile view `{other}` (expected all|time|alloc|cache|lock|gpu)"
            )),
        }
    }
}

/// Time entry for one function, route, or effect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TimeEntry {
    pub name: String,
    pub calls: u64,
    pub inclusive_ns: u64,
    pub exclusive_ns: u64,
    pub max_ns: u64,
}

/// Allocation entry for one function or allocation site.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AllocEntry {
    pub site: String,
    pub alloc_count: u64,
    pub bytes_allocated: u64,
    pub bytes_freed: u64,
    pub peak_live_bytes: u64,
}

impl AllocEntry {
    pub fn retained_bytes(&self) -> u64 {
        self.bytes_allocated.saturating_sub(self.bytes_freed)
    }
}

/// Cache entry for one loop, kernel, or data structure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheEntry {
    pub name: String,
    pub hits: u64,
    pub misses: u64,
    pub working_set_bytes: u64,
    pub stall_ns: u64,
}

impl CacheEntry {
    pub fn miss_rate(&self) -> f64 {
        let total = self.hits.saturating_add(self.misses);
        if total == 0 {
            0.0
        } else {
            self.misses as f64 / total as f64
        }
    }
}

/// Lock contention entry for one mutex, channel, or writer queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LockEntry {
    pub lock_name: String,
    pub acquires: u64,
    pub contended: u64,
    pub wait_ns: u64,
    pub hold_ns: u64,
    pub max_wait_ns: u64,
}

impl LockEntry {
    pub fn contention_rate(&self) -> f64 {
        if self.acquires == 0 {
            0.0
        } else {
            self.contended as f64 / self.acquires as f64
        }
    }
}

/// GPU pass entry matching `slime-gpu` cost categories without adding crate coupling.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuEntry {
    pub pass: String,
    pub stage: String,
    pub invocations: u64,
    pub memory_ns: u64,
    pub compute_ns: u64,
    pub texture_ns: u64,
    pub transfer_ns: u64,
    pub occupancy: f64,
    pub estimated: bool,
}

impl GpuEntry {
    pub fn total_ns(&self) -> u64 {
        self.memory_ns
            .saturating_add(self.compute_ns)
            .saturating_add(self.texture_ns)
            .saturating_add(self.transfer_ns)
    }

    pub fn dominant_cause(&self) -> CauseKind {
        let mut best = (CauseKind::GpuMemoryBound, self.memory_ns);
        if self.compute_ns > best.1 {
            best = (CauseKind::GpuComputeBound, self.compute_ns);
        }
        if self.texture_ns > best.1
            || (self.texture_ns == best.1
                && self.texture_ns > 0
                && best.0 == CauseKind::GpuMemoryBound)
        {
            best = (CauseKind::GpuTextureBound, self.texture_ns);
        }
        if self.transfer_ns > best.1 {
            best = (CauseKind::GpuTransferBound, self.transfer_ns);
        }
        best.0
    }
}

/// Structured multi-view profile input captured from a live run or deterministic replay.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProfileTrace {
    pub workload: String,
    pub source: String,
    pub total_wall_ns: u64,
    pub request_count: u64,
    pub queue_wait_ns: u64,
    pub storage_io_ns: u64,
    pub serialization_ns: u64,
    pub retry_count: u64,
    pub retry_wait_ns: u64,
    pub time: Vec<TimeEntry>,
    pub alloc: Vec<AllocEntry>,
    pub cache: Vec<CacheEntry>,
    pub locks: Vec<LockEntry>,
    pub gpu: Vec<GpuEntry>,
}

/// Quantitative cause classification ranked across all five profile views.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CauseKind {
    CpuHotspot,
    ExcessiveAllocation,
    RetentionLeak,
    CacheThrashing,
    LockContention,
    GpuMemoryBound,
    GpuComputeBound,
    GpuTextureBound,
    GpuTransferBound,
    SlowStorageIo,
    RedundantEffectCall,
    UnboundedRetry,
    SerializationOverhead,
    QueueSaturation,
}

impl CauseKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CpuHotspot => "cpu_hotspot",
            Self::ExcessiveAllocation => "excessive_allocation",
            Self::RetentionLeak => "retention_leak",
            Self::CacheThrashing => "cache_thrashing",
            Self::LockContention => "lock_contention",
            Self::GpuMemoryBound => "gpu_memory_bound",
            Self::GpuComputeBound => "gpu_compute_bound",
            Self::GpuTextureBound => "gpu_texture_bound",
            Self::GpuTransferBound => "gpu_transfer_bound",
            Self::SlowStorageIo => "slow_storage_io",
            Self::RedundantEffectCall => "redundant_effect_call",
            Self::UnboundedRetry => "unbounded_retry",
            Self::SerializationOverhead => "serialization_overhead",
            Self::QueueSaturation => "queue_saturation",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "cpu_hotspot" => Ok(Self::CpuHotspot),
            "excessive_allocation" => Ok(Self::ExcessiveAllocation),
            "retention_leak" => Ok(Self::RetentionLeak),
            "cache_thrashing" => Ok(Self::CacheThrashing),
            "lock_contention" => Ok(Self::LockContention),
            "gpu_memory_bound" => Ok(Self::GpuMemoryBound),
            "gpu_compute_bound" => Ok(Self::GpuComputeBound),
            "gpu_texture_bound" => Ok(Self::GpuTextureBound),
            "gpu_transfer_bound" => Ok(Self::GpuTransferBound),
            "slow_storage_io" => Ok(Self::SlowStorageIo),
            "redundant_effect_call" => Ok(Self::RedundantEffectCall),
            "unbounded_retry" => Ok(Self::UnboundedRetry),
            "serialization_overhead" => Ok(Self::SerializationOverhead),
            "queue_saturation" => Ok(Self::QueueSaturation),
            other => Err(format!("unknown cause kind `{other}`")),
        }
    }

    fn view_name(self) -> &'static str {
        match self {
            Self::CpuHotspot
            | Self::SlowStorageIo
            | Self::RedundantEffectCall
            | Self::UnboundedRetry
            | Self::SerializationOverhead
            | Self::QueueSaturation => "time",
            Self::ExcessiveAllocation | Self::RetentionLeak => "alloc",
            Self::CacheThrashing => "cache",
            Self::LockContention => "lock",
            Self::GpuMemoryBound
            | Self::GpuComputeBound
            | Self::GpuTextureBound
            | Self::GpuTransferBound => "gpu",
        }
    }

    fn recommended_change(self) -> &'static str {
        match self {
            Self::CpuHotspot => "optimize or hoist work out of the hottest loop/function, or specialize/vectorize",
            Self::ExcessiveAllocation => "reuse buffers, stack-allocate small values, or switch hot path to @no_alloc/arena",
            Self::RetentionLeak => "bound cache/map retention and drop or free request-scoped objects before returning",
            Self::CacheThrashing => "improve locality using SoA layout, contiguous buffers, or cache-blocked traversal",
            Self::LockContention => "shrink critical section, shard lock state, or replace shared mutex with message passing",
            Self::GpuMemoryBound => "reduce per-invocation memory traffic, pack/prune columns, or reuse tile memory",
            Self::GpuComputeBound => "lower ALU/transcendental work per invocation or split heavy branches",
            Self::GpuTextureBound => "reduce texture sample taps, enable mipmapping, or reuse fetched texels",
            Self::GpuTransferBound => "keep intermediate buffers resident on device and batch small uploads/downloads",
            Self::SlowStorageIo => "batch writes in one transaction, add indexes, or reduce fsync/lock stalls",
            Self::RedundantEffectCall => "deduplicate or memoize repeated capability/storage calls within the request",
            Self::UnboundedRetry => "cap retry attempts, add jittered backoff, and stop retrying non-idempotent failures",
            Self::SerializationOverhead => "stream/slice bytes directly or avoid repeated encode/decode passes",
            Self::QueueSaturation => "increase worker concurrency or add admission backpressure before latency snowballs",
        }
    }
}

/// Ranked evidence-backed cause suggestion.
#[derive(Clone, Debug, PartialEq)]
pub struct CauseSuggestion {
    pub cause: CauseKind,
    pub view: String,
    pub target: String,
    pub score: f64,
    pub primary_metric: f64,
    pub evidence: String,
    pub recommended_change: String,
}

impl CauseSuggestion {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("cause", Json::s(self.cause.as_str())),
            ("view", Json::s(&self.view)),
            ("target", Json::s(&self.target)),
            ("score", Json::Float(self.score)),
            ("primary_metric", Json::Float(self.primary_metric)),
            ("evidence", Json::s(&self.evidence)),
            ("recommended_change", Json::s(&self.recommended_change)),
        ])
    }
}

/// Full deterministic 5-view profile report.
#[derive(Clone, Debug, PartialEq)]
pub struct ProfileReport {
    pub workload: String,
    pub source: String,
    pub deterministic: bool,
    pub total_wall_ns: u64,
    pub request_count: u64,
    pub time_available: bool,
    pub alloc_available: bool,
    pub cache_available: bool,
    pub lock_available: bool,
    pub gpu_available: bool,
    pub trace: ProfileTrace,
    pub suggestions: Vec<CauseSuggestion>,
}

/// Result of comparing a before-fix and after-fix profile report.
#[derive(Clone, Debug, PartialEq)]
pub struct ChangeVerification {
    pub target_cause: CauseKind,
    pub verdict: String,
    pub before_metric: f64,
    pub after_metric: f64,
    pub reduction_pct: f64,
    pub wall_delta_pct: f64,
    pub regressed_views: Vec<String>,
}

impl ChangeVerification {
    pub fn to_json(&self) -> Json {
        Json::obj([
            ("target_cause", Json::s(self.target_cause.as_str())),
            ("verdict", Json::s(&self.verdict)),
            ("before_metric", Json::Float(self.before_metric)),
            ("after_metric", Json::Float(self.after_metric)),
            ("reduction_pct", Json::Float(self.reduction_pct)),
            ("wall_delta_pct", Json::Float(self.wall_delta_pct)),
            (
                "regressed_views",
                Json::Arr(self.regressed_views.iter().map(Json::s).collect()),
            ),
        ])
    }
}

fn u64_field(j: &Json, key: &str) -> u64 {
    j.get(key).and_then(Json::as_u64).unwrap_or(0)
}

fn f64_field(j: &Json, key: &str, default: f64) -> f64 {
    j.get(key).and_then(Json::as_f64).unwrap_or(default)
}

fn str_field(j: &Json, key: &str, default: &str) -> String {
    j.get(key)
        .and_then(Json::as_str)
        .unwrap_or(default)
        .to_owned()
}

impl ProfileTrace {
    /// Parse a structured `ProfileTrace` JSON document.
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let j = crate::mini_json::parse(raw)?;
        let mut trace = Self {
            workload: str_field(&j, "workload", "unnamed"),
            source: str_field(&j, "source", "trace"),
            total_wall_ns: u64_field(&j, "total_wall_ns"),
            request_count: u64_field(&j, "request_count").max(1),
            queue_wait_ns: u64_field(&j, "queue_wait_ns"),
            storage_io_ns: u64_field(&j, "storage_io_ns"),
            serialization_ns: u64_field(&j, "serialization_ns"),
            retry_count: u64_field(&j, "retry_count"),
            retry_wait_ns: u64_field(&j, "retry_wait_ns"),
            ..Self::default()
        };
        if let Some(arr) = j.get("time").and_then(Json::as_arr) {
            for item in arr {
                let name = str_field(item, "name", "");
                if name.is_empty() {
                    return Err("time entry missing `name`".to_owned());
                }
                trace.time.push(TimeEntry {
                    name,
                    calls: u64_field(item, "calls"),
                    inclusive_ns: u64_field(item, "inclusive_ns"),
                    exclusive_ns: u64_field(item, "exclusive_ns"),
                    max_ns: u64_field(item, "max_ns"),
                });
            }
        }
        if let Some(arr) = j.get("alloc").and_then(Json::as_arr) {
            for item in arr {
                let site = str_field(item, "site", "");
                if site.is_empty() {
                    return Err("alloc entry missing `site`".to_owned());
                }
                trace.alloc.push(AllocEntry {
                    site,
                    alloc_count: u64_field(item, "alloc_count"),
                    bytes_allocated: u64_field(item, "bytes_allocated"),
                    bytes_freed: u64_field(item, "bytes_freed"),
                    peak_live_bytes: u64_field(item, "peak_live_bytes"),
                });
            }
        }
        if let Some(arr) = j.get("cache").and_then(Json::as_arr) {
            for item in arr {
                let name = str_field(item, "name", "");
                if name.is_empty() {
                    return Err("cache entry missing `name`".to_owned());
                }
                trace.cache.push(CacheEntry {
                    name,
                    hits: u64_field(item, "hits"),
                    misses: u64_field(item, "misses"),
                    working_set_bytes: u64_field(item, "working_set_bytes"),
                    stall_ns: u64_field(item, "stall_ns"),
                });
            }
        }
        if let Some(arr) = j.get("locks").and_then(Json::as_arr) {
            for item in arr {
                let lock_name = str_field(item, "lock_name", "");
                if lock_name.is_empty() {
                    return Err("lock entry missing `lock_name`".to_owned());
                }
                trace.locks.push(LockEntry {
                    lock_name,
                    acquires: u64_field(item, "acquires"),
                    contended: u64_field(item, "contended"),
                    wait_ns: u64_field(item, "wait_ns"),
                    hold_ns: u64_field(item, "hold_ns"),
                    max_wait_ns: u64_field(item, "max_wait_ns"),
                });
            }
        }
        if let Some(arr) = j.get("gpu").and_then(Json::as_arr) {
            for item in arr {
                let pass = str_field(item, "pass", "");
                if pass.is_empty() {
                    return Err("gpu entry missing `pass`".to_owned());
                }
                trace.gpu.push(GpuEntry {
                    pass,
                    stage: str_field(item, "stage", "compute"),
                    invocations: u64_field(item, "invocations"),
                    memory_ns: u64_field(item, "memory_ns"),
                    compute_ns: u64_field(item, "compute_ns"),
                    texture_ns: u64_field(item, "texture_ns"),
                    transfer_ns: u64_field(item, "transfer_ns"),
                    occupancy: f64_field(item, "occupancy", 1.0),
                    estimated: item
                        .get("estimated")
                        .and_then(Json::as_bool)
                        .unwrap_or(false),
                });
            }
        }
        if trace.total_wall_ns == 0 {
            trace.total_wall_ns = trace.time.iter().map(|e| e.exclusive_ns).sum::<u64>()
                .max(trace.gpu.iter().map(GpuEntry::total_ns).sum::<u64>())
                .max(trace.locks.iter().map(|l| l.wait_ns).sum::<u64>())
                .max(trace.cache.iter().map(|c| c.stall_ns).sum::<u64>())
                .max(trace.storage_io_ns)
                .max(trace.queue_wait_ns)
                .max(trace.serialization_ns)
                .max(trace.retry_wait_ns);
        }
        Ok(trace)
    }
}

fn has_ident_token(name: &str, tokens: &[&str]) -> bool {
    let low = name.to_ascii_lowercase();
    low.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|part| tokens.contains(&part))
}

impl ProfileTrace {
    /// Derive deterministic exact-count profile views directly from a recorded `RequestArchive`.
    /// Views without recorded events (e.g. hardware cache or GPU passes absent from archive)
    /// remain empty so callers honestly report `available: false`.
    pub fn from_request_archive(archive: &RequestArchive, workload: &str) -> Self {
        let mut time_map: BTreeMap<String, TimeEntry> = BTreeMap::new();
        let mut lock_map: BTreeMap<String, LockEntry> = BTreeMap::new();
        let mut alloc_map: BTreeMap<String, AllocEntry> = BTreeMap::new();
        let mut requests = std::collections::BTreeSet::new();
        let mut storage_io_ns = 0u64;
        let mut queue_wait_ns = 0u64;
        let mut serialization_ns = 0u64;
        let mut retry_count = 0u64;
        let mut retry_wait_ns = 0u64;

        let mut min_ns = u64::MAX;
        let mut max_ns = 0u64;
        let mut max_single_dur = 0u64;

        // Track next event timestamp per (task_id, request_id) so interleaved requests keep exact durations.
        let mut next_ts_by_key: Vec<Option<u64>> = vec![None; archive.events.len()];
        let mut seen_next: BTreeMap<(u32, String), u64> = BTreeMap::new();
        for (i, ev) in archive.events.iter().enumerate().rev() {
            let key = (ev.task_id, ev.request_id.clone());
            next_ts_by_key[i] = seen_next.get(&key).copied();
            if let Some(ns) = ev.monotonic_ns {
                seen_next.insert(key, ns);
            }
        }

        for (i, ev) in archive.events.iter().enumerate() {
            if !ev.request_id.is_empty() {
                requests.insert(ev.request_id.clone());
            }
            let start = ev.monotonic_ns.unwrap_or(0);
            if start > 0 {
                min_ns = min_ns.min(start);
                max_ns = max_ns.max(start);
            }
            let dur_ns = ev
                .payload
                .get("duration_ns")
                .and_then(Json::as_u64)
                .or_else(|| {
                    ev.payload
                        .get("duration_ms")
                        .and_then(Json::as_u64)
                        .map(|m| m.saturating_mul(1_000_000))
                })
                .or_else(|| {
                    let ns = next_ts_by_key[i]?;
                    (ns >= start).then_some(ns - start)
                })
                .unwrap_or(0);
            max_single_dur = max_single_dur.max(dur_ns);
            let name = ev
                .payload
                .get("op")
                .or_else(|| ev.payload.get("effect"))
                .or_else(|| ev.payload.get("cap"))
                .and_then(Json::as_str)
                .unwrap_or_else(|| ev.kind.as_str())
                .to_owned();
            let entry = time_map.entry(name.clone()).or_insert_with(|| TimeEntry {
                name: name.clone(),
                calls: 0,
                inclusive_ns: 0,
                exclusive_ns: 0,
                max_ns: 0,
            });
            entry.calls = entry.calls.saturating_add(1);
            entry.inclusive_ns = entry.inclusive_ns.saturating_add(dur_ns);
            entry.exclusive_ns = entry.exclusive_ns.saturating_add(dur_ns);
            entry.max_ns = entry.max_ns.max(dur_ns);

            if matches!(
                ev.kind,
                RunEventKind::TxPrestate | RunEventKind::TxCommitIntent | RunEventKind::TxOutcome
            ) || has_ident_token(&name, &["db", "storage", "sqlite", "sql", "postgres", "mysql"])
            {
                storage_io_ns = storage_io_ns.saturating_add(dur_ns);
            }
            if has_ident_token(&name, &["queue"]) || ev.kind == RunEventKind::ChanWait {
                queue_wait_ns = queue_wait_ns.saturating_add(dur_ns);
            }
            if has_ident_token(&name, &["encode", "decode", "serialize", "deserialize", "json"]) {
                serialization_ns = serialization_ns.saturating_add(dur_ns);
            }
            if has_ident_token(&name, &["retry", "retries"]) {
                retry_count = retry_count.saturating_add(1);
                retry_wait_ns = retry_wait_ns.saturating_add(dur_ns);
            }
            if matches!(
                ev.kind,
                RunEventKind::LockAcquire | RunEventKind::LockRelease
            ) {
                let lname = ev
                    .payload
                    .get("lock")
                    .and_then(Json::as_str)
                    .unwrap_or("default_lock")
                    .to_owned();
                let wait = ev.payload.get("wait_ns").and_then(Json::as_u64).unwrap_or(0);
                let hold = ev.payload.get("hold_ns").and_then(Json::as_u64).unwrap_or(dur_ns);
                let le = lock_map.entry(lname.clone()).or_insert_with(|| LockEntry {
                    lock_name: lname,
                    acquires: 0,
                    contended: 0,
                    wait_ns: 0,
                    hold_ns: 0,
                    max_wait_ns: 0,
                });
                if ev.kind == RunEventKind::LockAcquire {
                    le.acquires = le.acquires.saturating_add(1);
                    if wait > 0 {
                        le.contended = le.contended.saturating_add(1);
                    }
                    le.wait_ns = le.wait_ns.saturating_add(wait);
                    le.max_wait_ns = le.max_wait_ns.max(wait);
                } else {
                    le.hold_ns = le.hold_ns.saturating_add(hold);
                }
            }
            if let Some(bytes) = ev.payload.get("alloc_bytes").and_then(Json::as_u64) {
                let freed = ev.payload.get("freed_bytes").and_then(Json::as_u64).unwrap_or(0);
                let ae = alloc_map.entry(name.clone()).or_insert_with(|| AllocEntry {
                    site: name,
                    alloc_count: 0,
                    bytes_allocated: 0,
                    bytes_freed: 0,
                    peak_live_bytes: 0,
                });
                ae.alloc_count = ae.alloc_count.saturating_add(1);
                ae.bytes_allocated = ae.bytes_allocated.saturating_add(bytes);
                ae.bytes_freed = ae.bytes_freed.saturating_add(freed);
                ae.peak_live_bytes = ae.peak_live_bytes.max(ae.retained_bytes());
            }
        }

        let total_wall_ns = if min_ns != u64::MAX {
            let ts_span = max_ns.saturating_sub(min_ns);
            if ts_span >= max_single_dur { ts_span } else { max_single_dur }
        } else {
            time_map.values().map(|e| e.exclusive_ns).sum::<u64>().max(max_single_dur)
        };

        Self {
            workload: workload.to_owned(),
            source: "recording".to_owned(),
            total_wall_ns,
            request_count: requests.len().max(1) as u64,
            queue_wait_ns,
            storage_io_ns,
            serialization_ns,
            retry_count,
            retry_wait_ns,
            time: time_map.into_values().collect(),
            alloc: alloc_map.into_values().collect(),
            cache: Vec::new(),
            locks: lock_map.into_values().collect(),
            gpu: Vec::new(),
        }
    }
}

/// Produce a deterministic multi-view report with quantitatively ranked cause suggestions.
pub fn profile_report(trace: &ProfileTrace) -> ProfileReport {
    let mut normalized = trace.clone();
    normalized.time.sort_by(|a, b| a.name.cmp(&b.name));
    normalized.alloc.sort_by(|a, b| a.site.cmp(&b.site));
    normalized.cache.sort_by(|a, b| a.name.cmp(&b.name));
    normalized.locks.sort_by(|a, b| a.lock_name.cmp(&b.lock_name));
    normalized.gpu.sort_by(|a, b| a.pass.cmp(&b.pass));

    let suggestions = suggest_causes(&normalized);
    ProfileReport {
        workload: normalized.workload.clone(),
        source: normalized.source.clone(),
        deterministic: true,
        total_wall_ns: normalized.total_wall_ns,
        request_count: normalized.request_count.max(1),
        time_available: !normalized.time.is_empty(),
        alloc_available: !normalized.alloc.is_empty(),
        cache_available: !normalized.cache.is_empty(),
        lock_available: !normalized.locks.is_empty(),
        gpu_available: !normalized.gpu.is_empty(),
        trace: normalized,
        suggestions,
    }
}

fn push_suggestion(
    out: &mut Vec<CauseSuggestion>,
    cause: CauseKind,
    target: impl Into<String>,
    score: f64,
    primary_metric: f64,
    evidence: String,
) {
    if score <= 0.0 || !score.is_finite() {
        return;
    }
    let rounded_score = (score * 10_000.0).round() / 10_000.0;
    out.push(CauseSuggestion {
        cause,
        view: cause.view_name().to_owned(),
        target: target.into(),
        score: rounded_score,
        primary_metric,
        evidence,
        recommended_change: cause.recommended_change().to_owned(),
    });
}

/// Score and rank root-cause hypotheses strictly from quantitative view metrics.
pub fn suggest_causes(trace: &ProfileTrace) -> Vec<CauseSuggestion> {
    let wall = trace.total_wall_ns.max(1) as f64;
    let reqs = trace.request_count.max(1) as f64;
    let mut out = Vec::new();

    // 1. Storage I/O latency share.
    if trace.storage_io_ns > 0 {
        let share = trace.storage_io_ns as f64 / wall;
        if share >= 0.35 {
            push_suggestion(
                &mut out,
                CauseKind::SlowStorageIo,
                "storage_io",
                share * 1.15,
                trace.storage_io_ns as f64,
                format!("storage_io={:.2}ms ({:.1}% of wall)", trace.storage_io_ns as f64 / 1e6, share * 100.0),
            );
        }
    }

    // 2. Queue saturation wait share.
    if trace.queue_wait_ns > 0 {
        let share = trace.queue_wait_ns as f64 / wall;
        if share >= 0.30 {
            push_suggestion(
                &mut out,
                CauseKind::QueueSaturation,
                "request_queue",
                share * 1.18,
                trace.queue_wait_ns as f64,
                format!("queue_wait={:.2}ms ({:.1}% of wall)", trace.queue_wait_ns as f64 / 1e6, share * 100.0),
            );
        }
    }

    // 3. Serialization overhead share.
    if trace.serialization_ns > 0 {
        let share = trace.serialization_ns as f64 / wall;
        if share >= 0.30 {
            push_suggestion(
                &mut out,
                CauseKind::SerializationOverhead,
                "serialization",
                share * 1.14,
                trace.serialization_ns as f64,
                format!("serialization={:.2}ms ({:.1}% of wall)", trace.serialization_ns as f64 / 1e6, share * 100.0),
            );
        }
    }

    // 4. Retry amplification.
    if trace.retry_count > 0 {
        let retries_per_req = trace.retry_count as f64 / reqs;
        let share = trace.retry_wait_ns as f64 / wall;
        if retries_per_req >= 2.0 || share >= 0.25 {
            let score = share.max((retries_per_req / 8.0).min(0.95)) * 1.2;
            push_suggestion(
                &mut out,
                CauseKind::UnboundedRetry,
                "retry_loop",
                score,
                trace.retry_wait_ns.max(trace.retry_count) as f64,
                format!("retries={} ({:.1}/req), wait={:.2}ms", trace.retry_count, retries_per_req, trace.retry_wait_ns as f64 / 1e6),
            );
        }
    }

    // 5. Lock contention.
    if let Some(top_lock) = trace.locks.iter().max_by_key(|l| l.wait_ns) {
        let wait_share = top_lock.wait_ns as f64 / wall;
        let rate = top_lock.contention_rate();
        if wait_share >= 0.20 || (rate >= 0.30 && top_lock.wait_ns > 0) {
            let score = wait_share * 1.16 + rate * 0.25;
            push_suggestion(
                &mut out,
                CauseKind::LockContention,
                &top_lock.lock_name,
                score,
                top_lock.wait_ns as f64,
                format!("lock={} wait={:.2}ms ({:.1}% wall), contended={:.1}%", top_lock.lock_name, top_lock.wait_ns as f64 / 1e6, wait_share * 100.0, rate * 100.0),
            );
        }
    }

    // 6. Cache thrashing.
    if let Some(top_cache) = trace.cache.iter().max_by_key(|c| c.stall_ns) {
        let stall_share = top_cache.stall_ns as f64 / wall;
        let miss_rate = top_cache.miss_rate();
        if stall_share >= 0.20 || (miss_rate >= 0.15 && top_cache.misses >= 100) {
            let score = stall_share * 1.18 + miss_rate * 0.35;
            push_suggestion(
                &mut out,
                CauseKind::CacheThrashing,
                &top_cache.name,
                score,
                top_cache.stall_ns.max(top_cache.misses) as f64,
                format!("cache={} misses={} ({:.1}% miss rate), stall={:.2}ms", top_cache.name, top_cache.misses, miss_rate * 100.0, top_cache.stall_ns as f64 / 1e6),
            );
        }
    }

    // 7. GPU pass bottlenecks.
    if let Some(top_gpu) = trace.gpu.iter().max_by_key(|g| g.total_ns()) {
        let total_gpu = top_gpu.total_ns();
        let share = total_gpu as f64 / wall;
        if share >= 0.35 {
            let cause = top_gpu.dominant_cause();
            push_suggestion(
                &mut out,
                cause,
                &top_gpu.pass,
                share * 1.22,
                total_gpu as f64,
                format!(
                    "gpu pass={} ({}) total={:.2}ms mem={:.2}ms compute={:.2}ms tex={:.2}ms xfer={:.2}ms occ={:.2}",
                    top_gpu.pass,
                    top_gpu.stage,
                    total_gpu as f64 / 1e6,
                    top_gpu.memory_ns as f64 / 1e6,
                    top_gpu.compute_ns as f64 / 1e6,
                    top_gpu.texture_ns as f64 / 1e6,
                    top_gpu.transfer_ns as f64 / 1e6,
                    top_gpu.occupancy
                ),
            );
        }
    }

    // 8. Allocation churn vs retention leak.
    for site in &trace.alloc {
        let retained = site.retained_bytes();
        if site.bytes_allocated >= 1024 * 1024 && retained as f64 / site.bytes_allocated as f64 >= 0.50 {
            let retain_ratio = retained as f64 / site.bytes_allocated as f64;
            let score = 0.85 + retain_ratio * 0.45 + (retained as f64 / (64.0 * 1024.0 * 1024.0)).min(0.4);
            push_suggestion(
                &mut out,
                CauseKind::RetentionLeak,
                &site.site,
                score,
                retained as f64,
                format!("site={} retained={} B of {} B ({:.1}% unreleased)", site.site, retained, site.bytes_allocated, retain_ratio * 100.0),
            );
        } else {
            let allocs_per_req = site.alloc_count as f64 / reqs;
            let bytes_per_req = site.bytes_allocated as f64 / reqs;
            if allocs_per_req >= 500.0 || bytes_per_req >= 1024.0 * 1024.0 {
                let score = 0.72
                    + (allocs_per_req / 5000.0).min(0.45)
                    + (bytes_per_req / (32.0 * 1024.0 * 1024.0)).min(0.35);
                push_suggestion(
                    &mut out,
                    CauseKind::ExcessiveAllocation,
                    &site.site,
                    score,
                    site.alloc_count as f64,
                    format!("site={} allocs={} ({:.0}/req), bytes={}", site.site, site.alloc_count, allocs_per_req, site.bytes_allocated),
                );
            }
        }
    }

    // 9. Redundant effect calls vs CPU hotspot.
    if let Some(top_time) = trace.time.iter().max_by_key(|t| t.exclusive_ns) {
        let share = top_time.exclusive_ns as f64 / wall;
        let calls_per_req = top_time.calls as f64 / reqs;
        if calls_per_req >= 16.0 && share >= 0.25 {
            push_suggestion(
                &mut out,
                CauseKind::RedundantEffectCall,
                &top_time.name,
                share * 1.12 + (calls_per_req / 100.0).min(0.30),
                top_time.calls as f64,
                format!("op={} calls={} ({:.1}/req) time={:.2}ms", top_time.name, top_time.calls, calls_per_req, top_time.exclusive_ns as f64 / 1e6),
            );
        }
        if share >= 0.35 {
            push_suggestion(
                &mut out,
                CauseKind::CpuHotspot,
                &top_time.name,
                share,
                top_time.exclusive_ns as f64,
                format!("fn={} exclusive={:.2}ms ({:.1}% of wall), calls={}", top_time.name, top_time.exclusive_ns as f64 / 1e6, share * 100.0, top_time.calls),
            );
        }
    }

    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.cause.as_str().cmp(b.cause.as_str()))
            .then_with(|| a.target.cmp(&b.target))
    });
    out
}

fn cause_metric_value(report: &ProfileReport, cause: CauseKind) -> f64 {
    let t = &report.trace;
    match cause {
        CauseKind::CpuHotspot => t.time.iter().map(|e| e.exclusive_ns).max().unwrap_or(0) as f64,
        CauseKind::ExcessiveAllocation => t.alloc.iter().map(|e| e.alloc_count).sum::<u64>() as f64,
        CauseKind::RetentionLeak => t.alloc.iter().map(AllocEntry::retained_bytes).sum::<u64>() as f64,
        CauseKind::CacheThrashing => t.cache.iter().map(|e| e.stall_ns.max(e.misses)).sum::<u64>() as f64,
        CauseKind::LockContention => t.locks.iter().map(|e| e.wait_ns).sum::<u64>() as f64,
        CauseKind::GpuMemoryBound => t.gpu.iter().map(|e| e.memory_ns).sum::<u64>() as f64,
        CauseKind::GpuComputeBound => t.gpu.iter().map(|e| e.compute_ns).sum::<u64>() as f64,
        CauseKind::GpuTextureBound => t.gpu.iter().map(|e| e.texture_ns).sum::<u64>() as f64,
        CauseKind::GpuTransferBound => t.gpu.iter().map(|e| e.transfer_ns).sum::<u64>() as f64,
        CauseKind::SlowStorageIo => t.storage_io_ns as f64,
        CauseKind::RedundantEffectCall => t.time.iter().map(|e| e.calls).max().unwrap_or(0) as f64,
        CauseKind::UnboundedRetry => t.retry_wait_ns.max(t.retry_count) as f64,
        CauseKind::SerializationOverhead => t.serialization_ns as f64,
        CauseKind::QueueSaturation => t.queue_wait_ns as f64,
    }
}

/// Compare two profiles to verify whether a proposed fix resolved `expected` without
/// introducing a >10% regression in another populated view.
pub fn verify_change(
    before: &ProfileReport,
    after: &ProfileReport,
    expected: CauseKind,
) -> ChangeVerification {
    let b = cause_metric_value(before, expected);
    let a = cause_metric_value(after, expected);
    let reduction_pct = if b > 0.0 { ((b - a) / b) * 100.0 } else { 0.0 };
    let wall_b = before.total_wall_ns.max(1) as f64;
    let wall_delta_pct = ((after.total_wall_ns as f64 - before.total_wall_ns as f64) / wall_b) * 100.0;

    let mut regressed_views = Vec::new();
    let sibling_checks = [
        ("time", CauseKind::CpuHotspot, before.trace.time.iter().map(|x| x.exclusive_ns).sum::<u64>(), after.trace.time.iter().map(|x| x.exclusive_ns).sum::<u64>()),
        ("calls", CauseKind::RedundantEffectCall, before.trace.time.iter().map(|x| x.calls).sum::<u64>(), after.trace.time.iter().map(|x| x.calls).sum::<u64>()),
        ("alloc_count", CauseKind::ExcessiveAllocation, before.trace.alloc.iter().map(|x| x.alloc_count).sum::<u64>(), after.trace.alloc.iter().map(|x| x.alloc_count).sum::<u64>()),
        ("bytes_allocated", CauseKind::ExcessiveAllocation, before.trace.alloc.iter().map(|x| x.bytes_allocated).sum::<u64>(), after.trace.alloc.iter().map(|x| x.bytes_allocated).sum::<u64>()),
        ("retained_bytes", CauseKind::RetentionLeak, before.trace.alloc.iter().map(AllocEntry::retained_bytes).sum::<u64>(), after.trace.alloc.iter().map(AllocEntry::retained_bytes).sum::<u64>()),
        ("cache_stall", CauseKind::CacheThrashing, before.trace.cache.iter().map(|x| x.stall_ns).sum::<u64>(), after.trace.cache.iter().map(|x| x.stall_ns).sum::<u64>()),
        ("lock_wait", CauseKind::LockContention, before.trace.locks.iter().map(|x| x.wait_ns).sum::<u64>(), after.trace.locks.iter().map(|x| x.wait_ns).sum::<u64>()),
        ("gpu_memory", CauseKind::GpuMemoryBound, before.trace.gpu.iter().map(|x| x.memory_ns).sum::<u64>(), after.trace.gpu.iter().map(|x| x.memory_ns).sum::<u64>()),
        ("gpu_compute", CauseKind::GpuComputeBound, before.trace.gpu.iter().map(|x| x.compute_ns).sum::<u64>(), after.trace.gpu.iter().map(|x| x.compute_ns).sum::<u64>()),
        ("gpu_texture", CauseKind::GpuTextureBound, before.trace.gpu.iter().map(|x| x.texture_ns).sum::<u64>(), after.trace.gpu.iter().map(|x| x.texture_ns).sum::<u64>()),
        ("gpu_transfer", CauseKind::GpuTransferBound, before.trace.gpu.iter().map(|x| x.transfer_ns).sum::<u64>(), after.trace.gpu.iter().map(|x| x.transfer_ns).sum::<u64>()),
        ("storage_io", CauseKind::SlowStorageIo, before.trace.storage_io_ns, after.trace.storage_io_ns),
        ("queue_wait", CauseKind::QueueSaturation, before.trace.queue_wait_ns, after.trace.queue_wait_ns),
        ("serialization", CauseKind::SerializationOverhead, before.trace.serialization_ns, after.trace.serialization_ns),
        ("retry_wait", CauseKind::UnboundedRetry, before.trace.retry_wait_ns, after.trace.retry_wait_ns),
    ];
    for (label, sibling_cause, bv, av) in sibling_checks {
        if sibling_cause != expected && bv > 0 && av as f64 > bv as f64 * 1.10 {
            regressed_views.push(label.to_owned());
        }
    }

    let verdict = if reduction_pct >= 20.0 && regressed_views.is_empty() {
        "improved"
    } else if reduction_pct < -5.0 || !regressed_views.is_empty() {
        "regressed"
    } else {
        "unchanged"
    };
    ChangeVerification {
        target_cause: expected,
        verdict: verdict.to_owned(),
        before_metric: b,
        after_metric: a,
        reduction_pct,
        wall_delta_pct,
        regressed_views,
    }
}

impl ProfileReport {
    /// Emit deterministic RFC 8259 JSON for one or all profile views.
    pub fn to_json(&self, view: ProfileView) -> Json {
        let show = |v: ProfileView| view == ProfileView::All || view == v;
        let mut views = Vec::new();
        if show(ProfileView::Time) {
            views.push((
                "time",
                Json::obj([
                    ("available", Json::Bool(self.time_available)),
                    (
                        "entries",
                        Json::Arr(
                            self.trace
                                .time
                                .iter()
                                .map(|e| {
                                    Json::obj([
                                        ("name", Json::s(&e.name)),
                                        ("calls", Json::Uint(e.calls)),
                                        ("inclusive_ns", Json::Uint(e.inclusive_ns)),
                                        ("exclusive_ns", Json::Uint(e.exclusive_ns)),
                                        ("max_ns", Json::Uint(e.max_ns)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ));
        }
        if show(ProfileView::Alloc) {
            views.push((
                "alloc",
                Json::obj([
                    ("available", Json::Bool(self.alloc_available)),
                    (
                        "entries",
                        Json::Arr(
                            self.trace
                                .alloc
                                .iter()
                                .map(|e| {
                                    Json::obj([
                                        ("site", Json::s(&e.site)),
                                        ("alloc_count", Json::Uint(e.alloc_count)),
                                        ("bytes_allocated", Json::Uint(e.bytes_allocated)),
                                        ("bytes_freed", Json::Uint(e.bytes_freed)),
                                        ("retained_bytes", Json::Uint(e.retained_bytes())),
                                        ("peak_live_bytes", Json::Uint(e.peak_live_bytes)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ));
        }
        if show(ProfileView::Cache) {
            views.push((
                "cache",
                Json::obj([
                    ("available", Json::Bool(self.cache_available)),
                    (
                        "entries",
                        Json::Arr(
                            self.trace
                                .cache
                                .iter()
                                .map(|e| {
                                    Json::obj([
                                        ("name", Json::s(&e.name)),
                                        ("hits", Json::Uint(e.hits)),
                                        ("misses", Json::Uint(e.misses)),
                                        ("miss_rate", Json::Float(e.miss_rate())),
                                        ("working_set_bytes", Json::Uint(e.working_set_bytes)),
                                        ("stall_ns", Json::Uint(e.stall_ns)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ));
        }
        if show(ProfileView::Lock) {
            views.push((
                "lock",
                Json::obj([
                    ("available", Json::Bool(self.lock_available)),
                    (
                        "entries",
                        Json::Arr(
                            self.trace
                                .locks
                                .iter()
                                .map(|e| {
                                    Json::obj([
                                        ("lock_name", Json::s(&e.lock_name)),
                                        ("acquires", Json::Uint(e.acquires)),
                                        ("contended", Json::Uint(e.contended)),
                                        ("contention_rate", Json::Float(e.contention_rate())),
                                        ("wait_ns", Json::Uint(e.wait_ns)),
                                        ("hold_ns", Json::Uint(e.hold_ns)),
                                        ("max_wait_ns", Json::Uint(e.max_wait_ns)),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ));
        }
        if show(ProfileView::Gpu) {
            views.push((
                "gpu",
                Json::obj([
                    ("available", Json::Bool(self.gpu_available)),
                    (
                        "entries",
                        Json::Arr(
                            self.trace
                                .gpu
                                .iter()
                                .map(|e| {
                                    Json::obj([
                                        ("pass", Json::s(&e.pass)),
                                        ("stage", Json::s(&e.stage)),
                                        ("invocations", Json::Uint(e.invocations)),
                                        ("memory_ns", Json::Uint(e.memory_ns)),
                                        ("compute_ns", Json::Uint(e.compute_ns)),
                                        ("texture_ns", Json::Uint(e.texture_ns)),
                                        ("transfer_ns", Json::Uint(e.transfer_ns)),
                                        ("total_ns", Json::Uint(e.total_ns())),
                                        ("occupancy", Json::Float(e.occupancy)),
                                        ("estimated", Json::Bool(e.estimated)),
                                        ("bottleneck", Json::s(e.dominant_cause().as_str())),
                                    ])
                                })
                                .collect(),
                        ),
                    ),
                ]),
            ));
        }

        Json::obj([
            ("workload", Json::s(&self.workload)),
            ("source", Json::s(&self.source)),
            ("deterministic", Json::Bool(self.deterministic)),
            ("total_wall_ns", Json::Uint(self.total_wall_ns)),
            ("request_count", Json::Uint(self.request_count)),
            ("views", Json::obj(views)),
            (
                "suggestions",
                Json::Arr(self.suggestions.iter().map(CauseSuggestion::to_json).collect()),
            ),
        ])
    }

    /// Render a compact human-readable table summarizing views and top cause suggestions.
    pub fn to_text(&self, view: ProfileView) -> String {
        use std::fmt::Write as _;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "profile workload={} source={} wall_ms={:.2} requests={} deterministic={}",
            self.workload,
            self.source,
            self.total_wall_ns as f64 / 1e6,
            self.request_count,
            self.deterministic
        );
        let show = |v: ProfileView| view == ProfileView::All || view == v;
        if show(ProfileView::Time) {
            let _ = writeln!(out, "[time] available={} entries={}", self.time_available, self.trace.time.len());
            for e in &self.trace.time {
                let _ = writeln!(out, "  {} calls={} excl_ms={:.2} max_ms={:.2}", e.name, e.calls, e.exclusive_ns as f64 / 1e6, e.max_ns as f64 / 1e6);
            }
        }
        if show(ProfileView::Alloc) {
            let _ = writeln!(out, "[alloc] available={} entries={}", self.alloc_available, self.trace.alloc.len());
            for e in &self.trace.alloc {
                let _ = writeln!(out, "  {} allocs={} bytes={} retained={}", e.site, e.alloc_count, e.bytes_allocated, e.retained_bytes());
            }
        }
        if show(ProfileView::Cache) {
            let _ = writeln!(out, "[cache] available={} entries={}", self.cache_available, self.trace.cache.len());
            for e in &self.trace.cache {
                let _ = writeln!(out, "  {} hits={} misses={} miss_rate={:.1}% stall_ms={:.2}", e.name, e.hits, e.misses, e.miss_rate() * 100.0, e.stall_ns as f64 / 1e6);
            }
        }
        if show(ProfileView::Lock) {
            let _ = writeln!(out, "[lock] available={} entries={}", self.lock_available, self.trace.locks.len());
            for e in &self.trace.locks {
                let _ = writeln!(out, "  {} acq={} contended={:.1}% wait_ms={:.2}", e.lock_name, e.acquires, e.contention_rate() * 100.0, e.wait_ns as f64 / 1e6);
            }
        }
        if show(ProfileView::Gpu) {
            let _ = writeln!(out, "[gpu] available={} entries={}", self.gpu_available, self.trace.gpu.len());
            for e in &self.trace.gpu {
                let _ = writeln!(out, "  {} ({}) total_ms={:.2} bound={}", e.pass, e.stage, e.total_ns() as f64 / 1e6, e.dominant_cause().as_str());
            }
        }
        if let Some(top) = self.suggestions.first() {
            let _ = writeln!(out, "[top_suggestion] {} target={} score={:.2}: {}", top.cause.as_str(), top.target, top.score, top.evidence);
            let _ = writeln!(out, "  fix: {}", top.recommended_change);
        }
        out
    }
}

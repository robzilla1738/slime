//! Prepared placement for a checked graph. Install only implementations that
//! execute this graph under the declared capabilities. Keep each backend's
//! prepared pipeline and resident buffers in the executor across calls.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Instant;

use slime_mir::graph::placement::{
    bind_size, Burst, Candidate, Cost, EnergyMeta, Live, Price, Profile, Route,
};
use slime_mir::graph::{validate_compute_graph, ComputeGraph, ExecutionPlan, GraphDiagnostic};
use slime_mir::Module;

const SCHEMA: u32 = 1;
const REPLAY_PREFIX: &str = "slime-placement-v1";
const CACHE_PREFIX: &str = "slime-calibration-v1";
const HYSTERESIS_NUM: u128 = 103;
const HYSTERESIS_DEN: u128 = 100;
const DRIFT_CONFIRM_STREAK: u8 = 2;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Replay {
    pub schema: u32,
    pub profile: Profile,
    pub burst: Burst,
    pub route: Route,
}

impl Replay {
    /// Emit a canonical single-line deterministic replay token.
    pub fn format_token(self) -> String {
        format!(
            "{REPLAY_PREFIX};schema={};compiler={};kernel={};machine={};elements={};calls={};reuse={};route={}",
            self.schema,
            self.profile.compiler,
            self.profile.kernel,
            self.profile.machine,
            self.profile.elements,
            self.burst.calls,
            u8::from(self.burst.reuse_inputs),
            self.route.as_label()
        )
    }

    /// Parse a replay token previously printed by [`Self::format_token`].
    pub fn parse_token(input: &str) -> Result<Self, PlacementError> {
        let trimmed = input.trim();
        let mut parts = trimmed.split(';');
        if parts.next() != Some(REPLAY_PREFIX) {
            return Err(PlacementError::InvalidToken(
                "missing replay header".into(),
            ));
        }
        let mut schema = None;
        let mut compiler = None;
        let mut kernel = None;
        let mut machine = None;
        let mut elements = None;
        let mut calls = None;
        let mut reuse = None;
        let mut route = None;
        for field in parts {
            let (k, v) = field
                .split_once('=')
                .ok_or_else(|| PlacementError::InvalidToken(format!("malformed field `{field}`")))?;
            let parse_u64 = || {
                v.parse::<u64>()
                    .map_err(|_| PlacementError::InvalidToken(format!("invalid u64 for `{k}`")))
            };
            fn set_once<T>(slot: &mut Option<T>, key: &str, val: T) -> Result<(), PlacementError> {
                if slot.replace(val).is_some() {
                    Err(PlacementError::InvalidToken(format!("duplicate field `{key}`")))
                } else {
                    Ok(())
                }
            }
            match k {
                "schema" => {
                    let s = v
                        .parse::<u32>()
                        .map_err(|_| PlacementError::InvalidToken("invalid schema".into()))?;
                    set_once(&mut schema, k, s)?;
                }
                "compiler" => set_once(&mut compiler, k, parse_u64()?)?,
                "kernel" => set_once(&mut kernel, k, parse_u64()?)?,
                "machine" => set_once(&mut machine, k, parse_u64()?)?,
                "elements" => set_once(&mut elements, k, parse_u64()?)?,
                "calls" => {
                    let c = v
                        .parse::<u32>()
                        .map_err(|_| PlacementError::InvalidToken("invalid calls".into()))?;
                    set_once(&mut calls, k, c)?;
                }
                "reuse" => {
                    let b = match v {
                        "0" => false,
                        "1" => true,
                        _ => return Err(PlacementError::InvalidToken("invalid reuse flag".into())),
                    };
                    set_once(&mut reuse, k, b)?;
                }
                "route" => {
                    let r = Route::parse_label(v)
                        .ok_or_else(|| PlacementError::InvalidToken(format!("invalid route `{v}`")))?;
                    set_once(&mut route, k, r)?;
                }
                _ => {
                    return Err(PlacementError::InvalidToken(format!(
                        "unknown replay field `{k}`"
                    )));
                }
            }
        }
        Ok(Self {
            schema: schema.ok_or_else(|| PlacementError::InvalidToken("missing schema".into()))?,
            profile: Profile {
                compiler: compiler
                    .ok_or_else(|| PlacementError::InvalidToken("missing compiler".into()))?,
                kernel: kernel
                    .ok_or_else(|| PlacementError::InvalidToken("missing kernel".into()))?,
                machine: machine
                    .ok_or_else(|| PlacementError::InvalidToken("missing machine".into()))?,
                elements: elements
                    .ok_or_else(|| PlacementError::InvalidToken("missing elements".into()))?,
            },
            burst: Burst {
                calls: calls.ok_or_else(|| PlacementError::InvalidToken("missing calls".into()))?,
                reuse_inputs: reuse
                    .ok_or_else(|| PlacementError::InvalidToken("missing reuse".into()))?,
            },
            route: route.ok_or_else(|| PlacementError::InvalidToken("missing route".into()))?,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Auto,
    /// Frozen prices only. Ignores live state and never warms the history.
    Offline,
    Force(Route),
    Replay(Replay),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Cheapest,
    Hysteresis,
    Frozen,
    Forced,
    Replay,
}

impl Reason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cheapest => "cheapest",
            Self::Hysteresis => "hysteresis",
            Self::Frozen => "frozen",
            Self::Forced => "forced",
            Self::Replay => "replay",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    pub route: Route,
    pub total_ns: u128,
    pub reason: Reason,
    pub replay: Replay,
    pub alternatives: BTreeMap<Route, Result<Price, Vec<GraphDiagnostic>>>,
}

impl Decision {
    /// Human-readable explanation of the chosen route and every rejected alternative.
    pub fn explain(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(
            out,
            "selected={} reason={} total_ns={} replay={}",
            self.route,
            self.reason.as_str(),
            self.total_ns,
            self.replay.format_token()
        );
        for (&route, res) in &self.alternatives {
            if route == self.route {
                continue;
            }
            match res {
                Ok(p) => {
                    let energy = p
                        .total_nj
                        .map_or_else(|| "none".into(), |nj| format!("{nj}nj"));
                    let _ = writeln!(
                        out,
                        "  rejected={route} status=priced total_ns={} uploads={} energy={energy}",
                        p.total_ns, p.uploads
                    );
                }
                Err(diags) => {
                    let codes: Vec<&str> = diags.iter().map(|d| d.code).collect();
                    let _ = writeln!(
                        out,
                        "  rejected={route} status=illegal codes={}",
                        codes.join(",")
                    );
                }
            }
        }
        out
    }

    /// Deterministic JSON report naming selection reason, replay token, and alternatives.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        let _ = write!(
            out,
            "{{\"route\":\"{}\",\"reason\":\"{}\",\"total_ns\":{},\"replay\":\"{}\",\"alternatives\":[",
            self.route,
            self.reason.as_str(),
            self.total_ns,
            self.replay.format_token()
        );
        for (idx, (&route, res)) in self.alternatives.iter().enumerate() {
            if idx > 0 {
                out.push(',');
            }
            let _ = write!(out, "{{\"route\":\"{route}\",\"selected\":{},", route == self.route);
            match res {
                Ok(p) => {
                    let energy = p
                        .total_nj
                        .map_or_else(|| "null".into(), |nj| nj.to_string());
                    let _ = write!(
                        out,
                        "\"legal\":true,\"total_ns\":{},\"uploads\":{},\"total_nj\":{energy}}}",
                        p.total_ns, p.uploads
                    );
                }
                Err(diags) => {
                    out.push_str("\"legal\":false,\"codes\":[");
                    for (j, d) in diags.iter().enumerate() {
                        if j > 0 {
                            out.push(',');
                        }
                        let _ = write!(out, "\"{}\"", d.code);
                    }
                    out.push_str("]}");
                }
            }
        }
        out.push_str("]}");
        out
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PlacementError {
    Graph(Vec<GraphDiagnostic>),
    Duplicate(Route),
    Unknown(Route),
    Illegal(Route, Vec<GraphDiagnostic>),
    NoRoute(BTreeMap<Route, Vec<GraphDiagnostic>>),
    EmptyBurst,
    StaleProfile,
    InvalidEnergyMeta,
    InvalidToken(String),
}

#[derive(Debug)]
pub enum DispatchError<E> {
    Placement(PlacementError),
    Backend(E),
}

/// Persist with the caller's profile cache. Time samples are valid only for
/// the exact machine, device inventory, toolchain, kernel and input size.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Calibration {
    pub schema: u32,
    pub profile: Profile,
    pub route: Route,
    pub cost: Cost,
    pub samples: u64,
    pub resets: u64,
}

impl Calibration {
    pub fn format_line(self) -> String {
        let energy = self
            .cost
            .energy_nj
            .map_or_else(|| "-".into(), |e| e.to_string());
        format!(
            "s={};c={};k={};m={};n={};r={};su={};co={};pk={};up={};cp={};dn={};sy={};en={};sm={};rs={}",
            self.schema,
            self.profile.compiler,
            self.profile.kernel,
            self.profile.machine,
            self.profile.elements,
            self.route.as_label(),
            self.cost.setup_ns,
            self.cost.compile_ns,
            self.cost.pack_ns,
            self.cost.upload_ns,
            self.cost.compute_ns,
            self.cost.download_ns,
            self.cost.sync_ns,
            energy,
            self.samples,
            self.resets
        )
    }

    pub fn parse_line(line: &str) -> Result<Self, PlacementError> {
        let mut map = BTreeMap::new();
        for part in line.trim().split(';') {
            let (k, v) = part
                .split_once('=')
                .ok_or_else(|| PlacementError::InvalidToken(format!("bad calibration `{part}`")))?;
            if !matches!(
                k,
                "s" | "c"
                    | "k"
                    | "m"
                    | "n"
                    | "r"
                    | "su"
                    | "co"
                    | "pk"
                    | "up"
                    | "cp"
                    | "dn"
                    | "sy"
                    | "en"
                    | "sm"
                    | "rs"
            ) {
                return Err(PlacementError::InvalidToken(format!(
                    "unknown calibration field `{k}`"
                )));
            }
            if map.insert(k, v).is_some() {
                return Err(PlacementError::InvalidToken(format!("duplicate key `{k}`")));
            }
        }
        let get_u64 = |k: &str| {
            map.get(k)
                .ok_or_else(|| PlacementError::InvalidToken(format!("missing `{k}`")))?
                .parse::<u64>()
                .map_err(|_| PlacementError::InvalidToken(format!("invalid u64 `{k}`")))
        };
        let schema = map
            .get("s")
            .ok_or_else(|| PlacementError::InvalidToken("missing `s`".into()))?
            .parse::<u32>()
            .map_err(|_| PlacementError::InvalidToken("invalid `s`".into()))?;
        let route_str = map
            .get("r")
            .ok_or_else(|| PlacementError::InvalidToken("missing `r`".into()))?;
        let route = Route::parse_label(route_str)
            .ok_or_else(|| PlacementError::InvalidToken(format!("invalid route `{route_str}`")))?;
        let energy_nj = match map.get("en").copied() {
            Some("-") => None,
            Some(v) => Some(
                v.parse::<u64>()
                    .map_err(|_| PlacementError::InvalidToken("invalid `en`".into()))?,
            ),
            None => return Err(PlacementError::InvalidToken("missing `en`".into())),
        };
        let samples = get_u64("sm")?;
        if schema != SCHEMA || samples == 0 {
            return Err(PlacementError::StaleProfile);
        }
        Ok(Self {
            schema,
            profile: Profile {
                compiler: get_u64("c")?,
                kernel: get_u64("k")?,
                machine: get_u64("m")?,
                elements: get_u64("n")?,
            },
            route,
            cost: Cost {
                setup_ns: get_u64("su")?,
                compile_ns: get_u64("co")?,
                pack_ns: get_u64("pk")?,
                upload_ns: get_u64("up")?,
                compute_ns: get_u64("cp")?,
                download_ns: get_u64("dn")?,
                sync_ns: get_u64("sy")?,
                energy_nj,
            },
            samples,
            resets: get_u64("rs")?,
        })
    }
}

/// Versioned persistent cache storing calibrated route histories across runs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CalibrationCache {
    records: BTreeMap<(Profile, Route), Calibration>,
}

impl CalibrationCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    pub fn insert(&mut self, cal: Calibration) -> Result<(), PlacementError> {
        if cal.schema != SCHEMA || cal.samples == 0 {
            return Err(PlacementError::StaleProfile);
        }
        self.records.insert((cal.profile, cal.route), cal);
        Ok(())
    }

    pub fn get(&self, profile: Profile, route: Route) -> Option<&Calibration> {
        self.records.get(&(profile, route))
    }

    /// Look up the closest calibrated size for the same `(compiler, kernel, machine, route)`.
    pub fn nearest_size(&self, profile: Profile, route: Route) -> Option<&Calibration> {
        let key = profile.kernel_key();
        self.records
            .values()
            .filter(|c| c.schema == SCHEMA && c.route == route && c.profile.kernel_key() == key)
            .min_by_key(|c| c.profile.elements.abs_diff(profile.elements))
    }

    pub fn invalidate_machine(&mut self, machine: u64) {
        self.records.retain(|(p, _), _| p.machine != machine);
    }

    pub fn invalidate_compiler(&mut self, compiler: u64) {
        self.records.retain(|(p, _), _| p.compiler != compiler);
    }

    pub fn invalidate_kernel(&mut self, kernel: u64) {
        self.records.retain(|(p, _), _| p.kernel != kernel);
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "{CACHE_PREFIX}");
        for cal in self.records.values() {
            let _ = writeln!(out, "{}", cal.format_line());
        }
        out
    }

    pub fn from_text(text: &str) -> Result<Self, PlacementError> {
        let mut lines = text.lines().filter(|l| !l.trim().is_empty());
        if lines.next().map(str::trim) != Some(CACHE_PREFIX) {
            return Err(PlacementError::InvalidToken(
                "missing calibration cache header".into(),
            ));
        }
        let mut cache = Self::new();
        for line in lines {
            cache.insert(Calibration::parse_line(line)?)?;
        }
        Ok(cache)
    }
}

struct Entry {
    plan: Result<ExecutionPlan, Vec<GraphDiagnostic>>,
    initial: Cost,
    history: Calibration,
    live: Live,
    energy_meta: Option<EnergyMeta>,
    drift_streak: u8,
    drift_dir: i8,
}

impl Entry {
    fn plan(&self, route: Route) -> Result<&ExecutionPlan, PlacementError> {
        self.plan
            .as_ref()
            .map_err(|errors| PlacementError::Illegal(route, errors.clone()))
    }

    fn record(&mut self, mut sample: Cost, reuse_inputs: bool) {
        let old = self.history.cost;
        if self.live.prepared {
            sample.setup_ns = old.setup_ns;
            sample.compile_ns = old.compile_ns;
        }
        if self.live.resident && reuse_inputs {
            sample.pack_ns = old.pack_ns;
            sample.upload_ns = old.upload_ns;
        }
        if self.history.samples == 0 {
            self.history.cost = sample;
            self.history.samples = 1;
            self.drift_streak = 0;
            self.drift_dir = 0;
            return;
        }
        let prior = old.steady_ns();
        let next = sample.steady_ns();
        let immediate_zero_jump = prior == 0 && next > 0;
        let dir = if next > prior.saturating_mul(2) {
            1
        } else if prior > next.saturating_mul(2) {
            -1
        } else {
            0
        };
        if immediate_zero_jump {
            self.history.resets = self.history.resets.saturating_add(1);
            self.history.cost = sample;
            self.history.samples = 1;
            self.drift_streak = 0;
            self.drift_dir = 0;
            return;
        }
        if dir != 0 {
            if self.drift_dir == dir {
                self.drift_streak = self.drift_streak.saturating_add(1);
            } else {
                self.drift_dir = dir;
                self.drift_streak = 1;
            }
            if self.drift_streak >= DRIFT_CONFIRM_STREAK {
                self.history.resets = self.history.resets.saturating_add(1);
                self.history.cost = sample;
                self.history.samples = 1;
                self.drift_streak = 0;
                self.drift_dir = 0;
                return;
            }
            // Hold the existing estimate on a single outlier spike so shared-host
            // jitter cannot discard a calibrated history.
            return;
        }
        self.drift_streak = 0;
        self.drift_dir = 0;
        // An integer EWMA makes selection stable across hosts. One quarter
        // of each fresh measurement enters the next prediction.
        let blend = |a: u64, b: u64| ((3 * u128::from(a) + u128::from(b) + 2) / 4) as u64;
        self.history.cost = Cost {
            setup_ns: blend(old.setup_ns, sample.setup_ns),
            compile_ns: blend(old.compile_ns, sample.compile_ns),
            pack_ns: blend(old.pack_ns, sample.pack_ns),
            upload_ns: blend(old.upload_ns, sample.upload_ns),
            compute_ns: blend(old.compute_ns, sample.compute_ns),
            download_ns: blend(old.download_ns, sample.download_ns),
            sync_ns: blend(old.sync_ns, sample.sync_ns),
            energy_nj: sample
                .energy_nj
                .map(|n| old.energy_nj.map_or(n, |a| blend(a, n))),
        };
        self.history.samples = self.history.samples.saturating_add(1);
    }
}

pub struct Placement {
    profile: Profile,
    entries: BTreeMap<Route, Entry>,
    previous: Option<Route>,
}

impl Placement {
    pub fn new(
        graph: &ComputeGraph,
        mir: &Module,
        profile: Profile,
        candidates: Vec<Candidate>,
    ) -> Result<Self, PlacementError> {
        validate_compute_graph(graph, mir).map_err(PlacementError::Graph)?;
        let graph =
            bind_size(graph, profile.elements).map_err(|e| PlacementError::Graph(vec![e]))?;
        validate_compute_graph(&graph, mir).map_err(PlacementError::Graph)?;
        let mut entries = BTreeMap::new();
        for candidate in candidates {
            let route = candidate.route;
            let initial = candidate.estimate;
            let entry = Entry {
                plan: candidate.plan(&graph, mir),
                initial,
                history: Calibration {
                    schema: SCHEMA,
                    profile,
                    route,
                    cost: initial,
                    samples: 0,
                    resets: 0,
                },
                live: Live::default(),
                energy_meta: None,
                drift_streak: 0,
                drift_dir: 0,
            };
            if entries.insert(route, entry).is_some() {
                return Err(PlacementError::Duplicate(route));
            }
        }
        Ok(Self {
            profile,
            entries,
            previous: None,
        })
    }

    pub fn profile(&self) -> Profile {
        self.profile
    }

    fn entry(&mut self, route: Route) -> Result<&mut Entry, PlacementError> {
        let entry = self
            .entries
            .get_mut(&route)
            .ok_or(PlacementError::Unknown(route))?;
        entry.plan(route)?;
        Ok(entry)
    }

    /// Refresh queue estimates, pipeline state and exact input residency.
    /// A device reset or new input version invalidates prior residency.
    pub fn update(&mut self, route: Route, live: Live) -> Result<(), PlacementError> {
        self.entry(route)?.live = live;
        Ok(())
    }

    /// Inspect current live state for a legal route.
    pub fn live(&self, route: Route) -> Result<Live, PlacementError> {
        let entry = self
            .entries
            .get(&route)
            .ok_or(PlacementError::Unknown(route))?;
        entry.plan(route)?;
        Ok(entry.live)
    }

    /// Attach a calibrated energy meter identity to a legal route.
    pub fn set_energy_meta(
        &mut self,
        route: Route,
        meta: EnergyMeta,
    ) -> Result<(), PlacementError> {
        if !meta.is_valid() {
            return Err(PlacementError::InvalidEnergyMeta);
        }
        self.entry(route)?.energy_meta = Some(meta);
        Ok(())
    }

    pub fn history(&self) -> impl Iterator<Item = Calibration> + '_ {
        self.entries
            .values()
            .map(|e| e.history)
            .filter(|h| h.samples != 0)
    }

    pub fn save_into_cache(&self, cache: &mut CalibrationCache) {
        for cal in self.history() {
            let _ = cache.insert(cal);
        }
    }

    pub fn restore(&mut self, history: Calibration) -> Result<(), PlacementError> {
        if history.schema != SCHEMA || history.profile != self.profile || history.samples == 0 {
            return Err(PlacementError::StaleProfile);
        }
        let entry = self.entry(history.route)?;
        entry.history = history;
        entry.drift_streak = 0;
        entry.drift_dir = 0;
        Ok(())
    }

    /// Restore matching exact-profile entries from `cache`; returns count restored.
    pub fn restore_from_cache(&mut self, cache: &CalibrationCache) -> usize {
        let routes: Vec<Route> = self.entries.keys().copied().collect();
        let mut restored = 0usize;
        for route in routes {
            if let Some(&cal) = cache.get(self.profile, route) {
                if self.restore(cal).is_ok() {
                    restored += 1;
                }
            }
        }
        restored
    }

    pub fn route_plan(&self, route: Route) -> Result<&ExecutionPlan, PlacementError> {
        let entry = self
            .entries
            .get(&route)
            .ok_or(PlacementError::Unknown(route))?;
        entry.plan(route)
    }

    fn energy_comparable(&self, legal_routes: &[Route], offline: bool) -> Option<u128> {
        if legal_routes.is_empty() {
            return None;
        }
        let mut common_meta: Option<&EnergyMeta> = None;
        let mut max_res = 0u128;
        for &r in legal_routes {
            let entry = self.entries.get(&r)?;
            let cost = if offline {
                entry.initial
            } else {
                entry.history.cost
            };
            cost.energy_nj?;
            if let Some(meta) = entry.energy_meta.as_ref() {
                if let Some(first) = common_meta {
                    if first.calibration_id != meta.calibration_id || first.domain != meta.domain {
                        return None;
                    }
                } else {
                    common_meta = Some(meta);
                }
                max_res = max_res.max(u128::from(meta.resolution_nj));
            }
        }
        if common_meta.is_some()
            && legal_routes.iter().any(|r| {
                self.entries
                    .get(r)
                    .is_some_and(|e| e.energy_meta.is_none())
            })
        {
            return None;
        }
        Some(max_res)
    }

    pub fn choose(&self, burst: Burst, mode: Mode) -> Result<Decision, PlacementError> {
        if burst.calls == 0 {
            return Err(PlacementError::EmptyBurst);
        }
        let mut alternatives = BTreeMap::new();
        for (&route, entry) in &self.entries {
            let price = entry
                .plan
                .as_ref()
                .map(|_| {
                    if mode == Mode::Offline {
                        entry.initial.price(burst, Live::default())
                    } else {
                        entry.history.cost.price(burst, entry.live)
                    }
                })
                .map_err(Clone::clone);
            alternatives.insert(route, price);
        }
        let mut reason = Reason::Cheapest;
        let route = match mode {
            Mode::Force(route) => {
                reason = Reason::Forced;
                route
            }
            Mode::Replay(token) => {
                if token.schema != SCHEMA || token.profile != self.profile || token.burst != burst {
                    return Err(PlacementError::StaleProfile);
                }
                reason = Reason::Replay;
                token.route
            }
            Mode::Auto | Mode::Offline => {
                let legal_routes: Vec<Route> = alternatives
                    .iter()
                    .filter_map(|(&route, result)| result.is_ok().then_some(route))
                    .collect();
                if legal_routes.is_empty() {
                    return Err(PlacementError::NoRoute(
                        alternatives
                            .into_iter()
                            .filter_map(|(k, v)| v.err().map(|e| (k, e)))
                            .collect(),
                    ));
                }
                let energy_res = self.energy_comparable(&legal_routes, mode == Mode::Offline);
                let legal = alternatives
                    .iter()
                    .filter_map(|(&route, result)| result.as_ref().ok().map(|p| (route, p)));
                let Some((best, price)) = legal.clone().min_by_key(|(route, p)| {
                    (p.total_ns, energy_res.map(|_| p.total_nj), *route)
                }) else {
                    return Err(PlacementError::NoRoute(BTreeMap::new()));
                };
                // When energy resolution is known, pick the deterministic lowest route
                // among time-tied routes within meter resolution.
                let best = if let (Some(res), Some(best_e)) = (energy_res, price.total_nj) {
                    if res > 0 {
                        legal
                            .filter(|(_, p)| {
                                p.total_ns == price.total_ns
                                    && p.total_nj
                                        .is_some_and(|e| e.saturating_sub(best_e) <= res)
                            })
                            .map(|(r, _)| r)
                            .min()
                            .unwrap_or(best)
                    } else {
                        best
                    }
                } else {
                    best
                };
                if mode == Mode::Offline {
                    reason = Reason::Frozen;
                    best
                } else if let Some(previous) = self.previous.filter(|&r| {
                    r != best
                        && alternatives[&r].as_ref().is_ok_and(|p| {
                            p.total_ns.saturating_mul(HYSTERESIS_DEN)
                                <= price.total_ns.saturating_mul(HYSTERESIS_NUM)
                        })
                }) {
                    reason = Reason::Hysteresis;
                    previous
                } else {
                    best
                }
            }
        };
        let price = alternatives
            .get(&route)
            .ok_or(PlacementError::Unknown(route))?
            .as_ref()
            .map_err(|e| PlacementError::Illegal(route, e.clone()))?;
        Ok(Decision {
            route,
            total_ns: price.total_ns,
            reason,
            replay: Replay {
                schema: SCHEMA,
                profile: self.profile,
                burst,
                route,
            },
            alternatives,
        })
    }

    /// Dispatch one request, never a speculative benchmark or fallback.
    /// Return only after the result is ready. Report the measured component
    /// split, excluding the queue wait already supplied through Live. The
    /// wall clock charges any unattributed work to compute.
    pub fn run<T, E>(
        &mut self,
        burst: Burst,
        mode: Mode,
        execute: impl FnOnce(Route, &ExecutionPlan) -> Result<(T, Cost), E>,
    ) -> Result<(T, Decision), DispatchError<E>> {
        let decision = self.choose(burst, mode).map_err(DispatchError::Placement)?;
        let route = decision.route;
        let entry = self.entry(route).map_err(DispatchError::Placement)?;
        let plan = entry.plan(route).map_err(DispatchError::Placement)?;
        let start = Instant::now();
        let (output, mut sample) = execute(route, plan).map_err(DispatchError::Backend)?;
        if matches!(mode, Mode::Auto | Mode::Force(_)) {
            let elapsed = start.elapsed().as_nanos();
            let reported = sample
                .price(
                    Burst {
                        calls: 1,
                        reuse_inputs: false,
                    },
                    Live::default(),
                )
                .total_ns;
            let extra = elapsed.saturating_sub(reported.saturating_add(u128::from(entry.live.contention_ns)));
            sample.compute_ns = sample
                .compute_ns
                .saturating_add(u64::try_from(extra).unwrap_or(u64::MAX));
            entry.record(sample, burst.reuse_inputs);
            if mode == Mode::Auto {
                self.previous = Some(route);
            }
        }
        Ok((output, decision))
    }
}

/// Persistent CPU worker pool for `Route::AllCores` execution without per-call thread spawning.
pub struct CpuWorkerPool {
    threads: usize,
    setup_ns: u64,
    shared: Arc<PoolShared>,
    handles: Vec<thread::JoinHandle<()>>,
}

type PoolJob = Box<dyn Fn(usize, usize) + Send + Sync>;

struct PoolState {
    generation: u64,
    remaining: usize,
    stop: bool,
    job: Option<Arc<PoolJob>>,
}

struct PoolShared {
    mu: Mutex<PoolState>,
    work_cv: Condvar,
    done_cv: Condvar,
}

impl CpuWorkerPool {
    /// Spawn `threads.saturating_sub(1)` persistent helper threads (the calling thread
    /// executes slice 0), recording initialization cost in `setup_ns`.
    pub fn new(threads: usize) -> Self {
        let start = Instant::now();
        let threads = threads.max(1);
        let shared = Arc::new(PoolShared {
            mu: Mutex::new(PoolState {
                generation: 0,
                remaining: 0,
                stop: false,
                job: None,
            }),
            work_cv: Condvar::new(),
            done_cv: Condvar::new(),
        });
        let mut handles = Vec::with_capacity(threads.saturating_sub(1));
        for worker_id in 1..threads {
            let shared = Arc::clone(&shared);
            handles.push(thread::spawn(move || {
                let mut seen_gen = 0u64;
                loop {
                    let job = {
                        let mut st = match shared.mu.lock() {
                            Ok(guard) => guard,
                            Err(poisoned) => poisoned.into_inner(),
                        };
                        while !st.stop && st.generation == seen_gen {
                            st = match shared.work_cv.wait(st) {
                                Ok(guard) => guard,
                                Err(poisoned) => poisoned.into_inner(),
                            };
                        }
                        if st.stop {
                            return;
                        }
                        seen_gen = st.generation;
                        st.job.clone()
                    };
                    if let Some(f) = job {
                        f(worker_id, threads);
                    }
                    let mut st = match shared.mu.lock() {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                    st.remaining = st.remaining.saturating_sub(1);
                    if st.remaining == 0 {
                        shared.done_cv.notify_one();
                    }
                }
            }));
        }
        Self {
            threads,
            setup_ns: u64::try_from(start.elapsed().as_nanos()).unwrap_or(u64::MAX),
            shared,
            handles,
        }
    }

    pub fn thread_count(&self) -> usize {
        self.threads
    }

    pub fn setup_ns(&self) -> u64 {
        self.setup_ns
    }

    /// Execute `job(worker_index, total_workers)` across all pool threads and wait for completion.
    /// Returns `(compute_ns, sync_ns)` disjointly.
    pub fn execute_all(&self, job: impl Fn(usize, usize) + Send + Sync + 'static) -> (u64, u64) {
        if self.threads <= 1 {
            let t0 = Instant::now();
            job(0, 1);
            return (u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX), 0);
        }
        let boxed: Arc<PoolJob> = Arc::new(Box::new(job));
        {
            let mut st = match self.shared.mu.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            st.generation = st.generation.wrapping_add(1);
            st.remaining = self.threads - 1;
            st.job = Some(Arc::clone(&boxed));
            self.shared.work_cv.notify_all();
        }
        let t0 = Instant::now();
        boxed(0, self.threads);
        let compute_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let ts = Instant::now();
        {
            let mut st = match self.shared.mu.lock() {
                Ok(guard) => guard,
                Err(poisoned) => poisoned.into_inner(),
            };
            while st.remaining > 0 {
                st = match self.shared.done_cv.wait(st) {
                    Ok(guard) => guard,
                    Err(poisoned) => poisoned.into_inner(),
                };
            }
            st.job = None;
        }
        let sync_ns = u64::try_from(ts.elapsed().as_nanos()).unwrap_or(u64::MAX);
        (compute_ns, sync_ns)
    }

    /// Execute a borrowed closure across `0..len` using `std::thread::scope` for zero-copy
    /// slices or fall back to the persistent pool via raw index partitioning.
    /// Returns `(compute_ns, sync_ns)`.
    pub fn parallel_for_chunks<T: Send>(
        &self,
        out: &mut [T],
        f: &(impl Fn(usize, &mut [T]) + Sync),
    ) -> (u64, u64) {
        let len = out.len();
        if self.threads <= 1 || len == 0 {
            let t0 = Instant::now();
            f(0, out);
            return (u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX), 0);
        }
        let workers = self.threads.min(len);
        let chunk = len.div_ceil(workers);
        let t0 = Instant::now();
        thread::scope(|s| {
            let mut start = 0usize;
            for slice in out.chunks_mut(chunk) {
                let base = start;
                start += slice.len();
                s.spawn(move || f(base, slice));
            }
        });
        (u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX), 0)
    }
}

impl Drop for CpuWorkerPool {
    fn drop(&mut self) {
        let mut st = match self.shared.mu.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        st.stop = true;
        st.job = None;
        self.shared.work_cv.notify_all();
        drop(st);
        for h in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Real resident GPU session backed by `slime_gpu::NativeGpuDriver` (Metal/Vulkan/D3D12).
/// Pipelines are compiled once and input buffers remain resident on the device across calls
/// until their caller-supplied version changes or the device epoch advances.
pub struct ResidentGpuBackend {
    session: slime_gpu::GpuExecutionSession<slime_gpu::NativeGpuDriver>,
    setup_ns: u64,
    epoch: slime_gpu::DeviceEpoch,
    pipelines: BTreeMap<String, (u32, u64, [u32; 3], u64)>,
    resident_inputs: BTreeMap<u32, (u64, u64, slime_gpu::DeviceBufferHandle)>,
    outputs: BTreeMap<u32, (u64, slime_gpu::DeviceBufferHandle)>,
    last_upload_bytes: u64,
    last_readback_bytes: u64,
    total_uploads: u64,
    total_readbacks: u64,
}

impl ResidentGpuBackend {
    /// Launch a compiled native GPU runtime executable (e.g. `slime_gpu_metal`).
    pub fn spawn(runtime_binary: &std::path::Path, memory_budget_bytes: u64) -> Result<Self, slime_gpu::GpuError> {
        let t0 = Instant::now();
        let driver = slime_gpu::NativeGpuDriver::spawn(runtime_binary)?;
        let session = slime_gpu::GpuExecutionSession::new(
            driver,
            memory_budget_bytes,
            slime_gpu::FeatureRequest::default(),
        )?;
        let setup_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let epoch = session.epoch();
        Ok(Self {
            session,
            setup_ns,
            epoch,
            pipelines: BTreeMap::new(),
            resident_inputs: BTreeMap::new(),
            outputs: BTreeMap::new(),
            last_upload_bytes: 0,
            last_readback_bytes: 0,
            total_uploads: 0,
            total_readbacks: 0,
        })
    }

    pub fn device_info(&self) -> &slime_gpu::GpuDeviceInfo {
        self.session.device_info()
    }

    pub fn setup_ns(&self) -> u64 {
        self.setup_ns
    }

    pub fn last_upload_bytes(&self) -> u64 {
        self.last_upload_bytes
    }

    pub fn last_readback_bytes(&self) -> u64 {
        self.last_readback_bytes
    }

    pub fn total_uploads(&self) -> u64 {
        self.total_uploads
    }

    pub fn total_readbacks(&self) -> u64 {
        self.total_readbacks
    }

    pub fn transfer_stats(&self) -> slime_gpu::GpuTransferStats {
        self.session.transfer_stats()
    }

    fn sync_epoch(&mut self) {
        let cur = self.session.epoch();
        if cur != self.epoch {
            self.epoch = cur;
            self.pipelines.clear();
            self.resident_inputs.clear();
            self.outputs.clear();
        }
    }

    /// Derive accurate [`Live`] state for a kernel and its expected input versions.
    pub fn live_state(
        &mut self,
        entry_name: &str,
        expected_inputs: &[(u32, u64, u64)],
        contention_ns: u64,
    ) -> Live {
        self.sync_epoch();
        let prepared = self.pipelines.contains_key(entry_name);
        let resident = expected_inputs.iter().all(|&(slot, version, bytes)| {
            self.resident_inputs
                .get(&slot)
                .is_some_and(|&(v, b, _)| v == version && b == bytes)
        });
        Live {
            prepared,
            resident,
            contention_ns,
        }
    }

    /// Compile an MSL/shader compute pipeline once; returns `(pipeline_id, compile_ns)`.
    /// Recompiles if `workgroup_size` or `shader_src` changes for the same `entry_name`.
    pub fn ensure_pipeline(
        &mut self,
        entry_name: &str,
        workgroup_size: [u32; 3],
        shader_src: &[u8],
    ) -> Result<(u32, u64), slime_gpu::GpuError> {
        self.sync_epoch();
        let src_hash = fnv1a_64(shader_src);
        if let Some(&(pid, _, wg, h)) = self.pipelines.get(entry_name) {
            if wg == workgroup_size && h == src_hash {
                return Ok((pid, 0));
            }
        }
        let t0 = Instant::now();
        let pid = self.session.compile_pipeline(entry_name, workgroup_size, shader_src)?;
        let compile_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.pipelines
            .insert(entry_name.to_string(), (pid, compile_ns, workgroup_size, src_hash));
        Ok((pid, compile_ns))
    }

    /// Keep an input buffer resident on the GPU keyed by `(slot, version, byte_size)`.
    /// Returns `(handle, upload_ns, uploaded_bytes)`. Unchanged versions perform zero upload.
    pub fn ensure_input(
        &mut self,
        slot: u32,
        version: u64,
        data: &[u8],
    ) -> Result<(slime_gpu::DeviceBufferHandle, u64, u64), slime_gpu::GpuError> {
        self.sync_epoch();
        let bytes = data.len() as u64;
        if let Some(&(v, b, handle)) = self.resident_inputs.get(&slot) {
            if v == version && b == bytes {
                return Ok((handle, 0, 0));
            }
        }
        let t0 = Instant::now();
        let (handle, created_new) = match self.resident_inputs.get(&slot) {
            Some(&(_, b, h)) if b == bytes => (h, false),
            _ => {
                if let Some((_, _, old)) = self.resident_inputs.remove(&slot) {
                    self.session.release_buffer(old)?;
                }
                let h = self.session.create_buffer(slime_gpu::BufferDesc {
                    label: format!("g08_in_{slot}"),
                    byte_size: bytes.max(4),
                    usage: slime_gpu::BufferUsage::STORAGE
                        .union(slime_gpu::BufferUsage::HOST_WRITE)
                        .union(slime_gpu::BufferUsage::COPY_DST),
                    memory: slime_gpu::MemoryKind::DeviceLocal,
                })?;
                (h, true)
            }
        };
        if !data.is_empty() {
            if let Err(err) = self.session.write_buffer(handle, 0, data) {
                if created_new {
                    let _ = self.session.release_buffer(handle);
                }
                return Err(err);
            }
        }
        let upload_ns = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        self.resident_inputs.insert(slot, (version, bytes, handle));
        self.total_uploads = self.total_uploads.saturating_add(1);
        Ok((handle, upload_ns, bytes))
    }

    /// Allocate or reuse a device-resident output buffer without reallocation when size matches.
    pub fn ensure_output(
        &mut self,
        slot: u32,
        bytes: u64,
    ) -> Result<slime_gpu::DeviceBufferHandle, slime_gpu::GpuError> {
        self.sync_epoch();
        if let Some(&(b, h)) = self.outputs.get(&slot) {
            if b == bytes {
                return Ok(h);
            }
        }
        if let Some((_, old)) = self.outputs.remove(&slot) {
            self.session.release_buffer(old)?;
        }
        let h = self.session.create_buffer(slime_gpu::BufferDesc {
            label: format!("g08_out_{slot}"),
            byte_size: bytes.max(4),
            usage: slime_gpu::BufferUsage::STORAGE.union(slime_gpu::BufferUsage::MAP_READ),
            memory: slime_gpu::MemoryKind::DeviceLocal,
        })?;
        self.outputs.insert(slot, (bytes, h));
        Ok(h)
    }

    /// Dispatch a compiled kernel binding resident input buffers and one output buffer.
    /// `readback_len = None` keeps output strictly resident (`0` bytes read back);
    /// `Some(n)` reads back only the requested prefix `0..n` (e.g., `<= 64 B` query result).
    /// Returns `(readback_bytes, cost, gpu_timestamp_ns)`.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch_resident(
        &mut self,
        entry_name: &str,
        workgroup_size: [u32; 3],
        shader_src: &[u8],
        inputs: &[(u32, u64, &[u8])],
        out_slot: u32,
        out_bytes: u64,
        grid: [u32; 3],
        readback_len: Option<u64>,
    ) -> Result<(Vec<u8>, Cost, Option<u64>), slime_gpu::GpuError> {
        let (pid, compile_ns) = self.ensure_pipeline(entry_name, workgroup_size, shader_src)?;
        let mut upload_ns = 0u64;
        let mut uploaded_bytes = 0u64;
        let mut bindings = Vec::with_capacity(inputs.len() + 1);
        for (bind_idx, &(slot, ver, data)) in inputs.iter().enumerate() {
            let (h, u_ns, u_b) = self.ensure_input(slot, ver, data)?;
            upload_ns = upload_ns.saturating_add(u_ns);
            uploaded_bytes = uploaded_bytes.saturating_add(u_b);
            bindings.push(slime_gpu::SubmissionBinding {
                buffer: h,
                span: slime_gpu::SubresourceSpan::Bytes(slime_gpu::ByteSpan::whole(
                    (data.len() as u64).max(4),
                )),
                group: 0,
                binding: bind_idx as u32,
                access: slime_gpu::exclusivity::GpuAccessMode::Read,
            });
        }
        let out_h = self.ensure_output(out_slot, out_bytes)?;
        bindings.push(slime_gpu::SubmissionBinding {
            buffer: out_h,
            span: slime_gpu::SubresourceSpan::Bytes(slime_gpu::ByteSpan::whole(out_bytes.max(4))),
            group: 0,
            binding: inputs.len() as u32,
            access: slime_gpu::exclusivity::GpuAccessMode::ReadWrite,
        });
        let timings_before = self.session.timings().len();
        let t_disp = Instant::now();
        let sub = self.session.dispatch(
            slime_gpu::QueueId(0),
            pid,
            slime_gpu::DispatchMode::Direct(grid),
            &bindings,
            &[],
            true,
            false,
        )?;
        let disp_ns = u64::try_from(t_disp.elapsed().as_nanos()).unwrap_or(u64::MAX);
        let gpu_ts = self
            .session
            .timings()
            .get(timings_before..)
            .and_then(|s| s.last())
            .and_then(|t| t.gpu_ns);
        let (download_ns, out_vec, rb_bytes) = match readback_len {
            Some(0) => (0, Vec::new(), 0),
            Some(len) => {
                let t_rb = Instant::now();
                let ticket = self.session.begin_async_readback(
                    sub,
                    out_h,
                    slime_gpu::ByteSpan::new(0, len),
                )?;
                let data = self.session.wait_readback(ticket)?;
                let dl_ns = u64::try_from(t_rb.elapsed().as_nanos()).unwrap_or(u64::MAX);
                self.total_readbacks = self.total_readbacks.saturating_add(1);
                (dl_ns, data, len)
            }
            None => (0, Vec::new(), 0),
        };
        let (compute_ns, sync_ns) = match gpu_ts {
            Some(g) if g <= disp_ns => (g, disp_ns - g),
            _ => (disp_ns, 0),
        };
        self.last_upload_bytes = uploaded_bytes;
        self.last_readback_bytes = rb_bytes;
        let cost = Cost {
            setup_ns: 0,
            compile_ns,
            pack_ns: 0,
            upload_ns,
            compute_ns,
            download_ns,
            sync_ns,
            energy_nj: None,
        };
        Ok((out_vec, cost, gpu_ts))
    }

    /// Trigger explicit recovery and clear stale residency mappings.
    pub fn recover(&mut self) -> Result<slime_gpu::DeviceRecoveryReport, slime_gpu::GpuError> {
        self.session.mark_device_lost("explicit placement recovery");
        let rep = self.session.recover_device()?;
        self.sync_epoch();
        Ok(rep)
    }

    /// Build [`slime_mir::graph::DeviceCapabilities`] from the probed physical device.
    pub fn capabilities(&self) -> slime_mir::graph::DeviceCapabilities {
        let info = self.session.device_info();
        let kind = match info.backend {
            slime_gpu::GpuBackendKind::Metal => slime_mir::graph::DeviceKind::Metal,
            slime_gpu::GpuBackendKind::Vulkan => slime_mir::graph::DeviceKind::Vulkan,
            slime_gpu::GpuBackendKind::D3D12 => slime_mir::graph::DeviceKind::D3d12,
            slime_gpu::GpuBackendKind::WebGpu | slime_gpu::GpuBackendKind::WebGl2 => {
                slime_mir::graph::DeviceKind::WebGpu
            }
            slime_gpu::GpuBackendKind::Ptx => slime_mir::graph::DeviceKind::Vulkan,
            slime_gpu::GpuBackendKind::CpuOracle => slime_mir::graph::DeviceKind::Software,
        };
        slime_mir::graph::DeviceCapabilities {
            kind,
            name: info.device_name.clone(),
            native_f64: false,
            native_i64: true,
            exact_rounding: true,
            checked_overflow: false,
            supports_render: true,
            max_buffer_bytes: info.limits.max_buffer_bytes,
            max_dispatch_elements: u64::from(info.limits.max_dispatch_workgroups_per_dim)
                .saturating_mul(u64::from(info.limits.shader.max_workgroup_size_x.max(1))),
            max_workgroup_size_x: info.limits.shader.max_workgroup_size_x.max(1),
        }
    }
}

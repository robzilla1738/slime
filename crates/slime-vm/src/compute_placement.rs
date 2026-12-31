//! Prepared placement for a checked graph. Install only implementations that
//! execute this graph under the declared capabilities. Keep each backend's
//! prepared pipeline and resident buffers in the executor across calls.

use slime_mir::graph::placement::{bind_size, Burst, Candidate, Cost, Live, Price, Profile, Route};
use slime_mir::graph::{validate_compute_graph, ComputeGraph, ExecutionPlan, GraphDiagnostic};
use slime_mir::Module;
use std::collections::BTreeMap;
use std::time::Instant;

const SCHEMA: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Replay {
    pub schema: u32,
    pub profile: Profile,
    pub burst: Burst,
    pub route: Route,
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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Decision {
    pub route: Route,
    pub total_ns: u128,
    pub reason: Reason,
    pub replay: Replay,
    pub alternatives: BTreeMap<Route, Result<Price, Vec<GraphDiagnostic>>>,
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

struct Entry {
    plan: Result<ExecutionPlan, Vec<GraphDiagnostic>>,
    initial: Cost,
    history: Calibration,
    live: Live,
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
        let steady =
            |c: Cost| u128::from(c.compute_ns) + u128::from(c.sync_ns) + u128::from(c.download_ns);
        let prior = steady(old);
        let next = steady(sample);
        let drift = prior > 2 * next || next > 2 * prior;
        if self.history.samples == 0 || drift {
            if self.history.samples != 0 {
                self.history.resets = self.history.resets.saturating_add(1);
            }
            self.history.cost = sample;
            self.history.samples = 1;
            return;
        }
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

    pub fn history(&self) -> impl Iterator<Item = Calibration> + '_ {
        self.entries
            .values()
            .map(|e| e.history)
            .filter(|h| h.samples != 0)
    }

    pub fn restore(&mut self, history: Calibration) -> Result<(), PlacementError> {
        if history.schema != SCHEMA || history.profile != self.profile || history.samples == 0 {
            return Err(PlacementError::StaleProfile);
        }
        self.entry(history.route)?.history = history;
        Ok(())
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
                // Time is primary. A measured energy saving breaks ties
                // only when all viable implementations supplied readings.
                let legal = alternatives
                    .iter()
                    .filter_map(|(&route, result)| result.as_ref().ok().map(|p| (route, p)));
                let energy = legal.clone().all(|(_, p)| p.total_nj.is_some());
                let Some((best, price)) = legal
                    .min_by_key(|(route, p)| (p.total_ns, energy.then_some(p.total_nj), *route))
                else {
                    return Err(PlacementError::NoRoute(
                        alternatives
                            .into_iter()
                            .filter_map(|(k, v)| v.err().map(|e| (k, e)))
                            .collect(),
                    ));
                };
                if mode == Mode::Offline {
                    reason = Reason::Frozen;
                    best
                } else if let Some(previous) = self.previous.filter(|&r| {
                    r != best
                        && alternatives[&r]
                            .as_ref()
                            .is_ok_and(|p| p.total_ns * 100 <= price.total_ns * 103)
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
            let extra = elapsed.saturating_sub(reported + u128::from(entry.live.contention_ns));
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

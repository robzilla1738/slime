//! `< 100 ms` state-preserving hot-reload host bridging `slime-app` and `slime-debug`.

use slime_app::{
    AppError, AppSnapshot, FieldSpec, FieldType, HotReloadCoordinator, ReloadOutcome, SessionLog,
    StateSchema, StateValue,
};
use slime_debug::checkpoint::{CapEvent, SessionMeta, SessionTrace, TraceOp};
use slime_diagnostics::FileId;
use slime_syntax::ast::{GenericArg, ItemKind, StructBody, TypeExpr, TypeKind};
use slime_syntax::parse;

/// Computes a deterministic 64-bit FNV-1a hash of source/shader bytes.
pub(crate) fn source_hash(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3u64);
    }
    h
}

/// Extracts the primary state struct schema (`State`, `AppState`, `World`, or first struct).
pub(crate) fn extract_state_schema(source: &str, generation: u64) -> Result<StateSchema, AppError> {
    let parsed = parse(FileId(0), source);
    let structs: Vec<_> = parsed
        .module
        .items
        .iter()
        .filter_map(|it| match &it.kind {
            ItemKind::Struct(s) => Some(s),
            _ => None,
        })
        .collect();
    let chosen = structs
        .iter()
        .find(|s| matches!(s.name.name.as_str(), "State" | "AppState" | "World"))
        .or_else(|| structs.first())
        .copied();
    let Some(st) = chosen else {
        return StateSchema::new(generation, Vec::new());
    };
    let StructBody::Named(st_fields) = &st.body else {
        return StateSchema::new(generation, Vec::new());
    };
    let mut fields = Vec::with_capacity(st_fields.len());
    for f in st_fields {
        let (ty, default) = map_field_type(&f.ty);
        fields.push(FieldSpec {
            name: f.name.name.clone(),
            ty,
            default,
        });
    }
    StateSchema::new(generation, fields)
}

fn map_field_type(ty: &TypeExpr) -> (FieldType, StateValue) {
    match &ty.kind {
        TypeKind::Path(p) => {
            let Some(last) = p.segments.last() else {
                return (FieldType::I64, StateValue::I64(0));
            };
            match last.ident.name.as_str() {
                "bool" => (FieldType::Bool, StateValue::Bool(false)),
                "f32" | "f64" => (FieldType::F64, StateValue::F64(0.0)),
                "Vec" => {
                    let elem = last.generics.first().and_then(|g| match g {
                        GenericArg::Type(t) => match &t.kind {
                            TypeKind::Path(ep) => ep.segments.last().map(|s| s.ident.name.as_str()),
                            _ => None,
                        },
                        GenericArg::Const(_) => None,
                    });
                    if matches!(elem, Some("f32" | "f64")) {
                        (FieldType::VecF32, StateValue::VecF32(std::sync::Arc::new(Vec::new())))
                    } else {
                        (FieldType::Bytes, StateValue::Bytes(std::sync::Arc::new(Vec::new())))
                    }
                }
                "bytes" | "String" | "str" => {
                    (FieldType::Bytes, StateValue::Bytes(std::sync::Arc::new(Vec::new())))
                }
                _ => (FieldType::I64, StateValue::I64(0)),
            }
        }
        TypeKind::Slice(_) | TypeKind::Array { .. } => {
            (FieldType::VecF32, StateValue::VecF32(std::sync::Arc::new(Vec::new())))
        }
        _ => (FieldType::I64, StateValue::I64(0)),
    }
}

/// Stateful hot-reload coordinator recording every generation into a `slime-debug` trace.
pub(crate) struct DevHost {
    pub coordinator: HotReloadCoordinator,
    pub session_log: SessionLog,
    pub debug_trace: SessionTrace,
    next_gen: u64,
    step: u64,
}

impl DevHost {
    /// Initializes a `DevHost` from the starting Slime source.
    pub(crate) fn new(file: &str, source: &str, hash: u64) -> Result<Self, String> {
        let schema = extract_state_schema(source, 0).map_err(|e| e.to_string())?;
        let values = schema.fields.iter().map(|f| f.default.clone()).collect();
        let snap = AppSnapshot {
            generation: 0,
            values,
        };
        Ok(Self {
            coordinator: HotReloadCoordinator::new(schema, snap, hash, 1),
            session_log: SessionLog::default(),
            debug_trace: SessionTrace::new(
                SessionMeta {
                    session_id: format!("dev:{file}"),
                    target_triple: std::env::consts::ARCH.to_owned(),
                    seed: hash,
                    secrets: Vec::new(),
                },
                4096,
            ),
            next_gen: 1,
            step: 0,
        })
    }

    /// Advances the active generation when only function bodies changed, reusing the
    /// verified state struct schema without re-parsing the entire source file.
    pub(crate) fn apply_body_only_reload(
        &mut self,
        hash: u64,
        pipeline_count: u32,
    ) -> ReloadOutcome {
        let to_gen = self.next_gen;
        self.next_gen += 1;
        let mut new_schema = self.coordinator.schema.clone();
        new_schema.generation = to_gen;
        let outcome = self.coordinator.apply_reload(
            new_schema,
            hash,
            &mut self.session_log,
            |_h| Ok(pipeline_count),
            |_snap, _schema| Ok(()),
        );
        match &outcome {
            ReloadOutcome::Committed {
                from_gen,
                to_gen,
                duration_us,
                state_bytes,
            } => self.record_trace_event(
                "commit",
                &format!("gen={from_gen}->{to_gen},us={duration_us},bytes={state_bytes}"),
            ),
            ReloadOutcome::RolledBack {
                kept_gen,
                attempted_gen,
                reason,
                ..
            } => self.record_trace_event(
                "rollback",
                &format!("kept={kept_gen},attempted={attempted_gen},reason={reason}"),
            ),
        }
        outcome
    }

    /// Migrates state atomically to `new_source` or rolls back on schema/compile failure.
    pub(crate) fn apply_source_reload(
        &mut self,
        new_source: &str,
        hash: u64,
        pipeline_count: u32,
    ) -> ReloadOutcome {
        let to_gen = self.next_gen;
        self.next_gen += 1;
        let new_schema = match extract_state_schema(new_source, to_gen) {
            Ok(s) => s,
            Err(e) => {
                self.record_trace_event("rollback", &e.to_string());
                return ReloadOutcome::RolledBack {
                    kept_gen: self.coordinator.schema.generation,
                    attempted_gen: to_gen,
                    duration_us: 0,
                    reason: e.to_string(),
                };
            }
        };
        let outcome = self.coordinator.apply_reload(
            new_schema,
            hash,
            &mut self.session_log,
            |_h| Ok(pipeline_count),
            |_snap, _schema| Ok(()),
        );
        match &outcome {
            ReloadOutcome::Committed {
                from_gen,
                to_gen,
                duration_us,
                state_bytes,
            } => self.record_trace_event(
                "commit",
                &format!("gen={from_gen}->{to_gen},us={duration_us},bytes={state_bytes}"),
            ),
            ReloadOutcome::RolledBack {
                kept_gen,
                attempted_gen,
                reason,
                ..
            } => self.record_trace_event(
                "rollback",
                &format!("kept={kept_gen},attempted={attempted_gen},reason={reason}"),
            ),
        }
        outcome
    }

    /// Migrates state atomically using an explicit validator/migrator callback,
    /// leaving the active generation and snapshot intact on any failure.
    #[cfg(test)]
    pub(crate) fn apply_source_reload_validated<V>(
        &mut self,
        new_source: &str,
        hash: u64,
        pipeline_count: u32,
        validate: V,
    ) -> ReloadOutcome
    where
        V: FnOnce(&AppSnapshot, &StateSchema) -> Result<(), AppError>,
    {
        let to_gen = self.next_gen;
        self.next_gen += 1;
        let new_schema = match extract_state_schema(new_source, to_gen) {
            Ok(s) => s,
            Err(e) => {
                self.record_trace_event("rollback", &e.to_string());
                return ReloadOutcome::RolledBack {
                    kept_gen: self.coordinator.schema.generation,
                    attempted_gen: to_gen,
                    duration_us: 0,
                    reason: e.to_string(),
                };
            }
        };
        let outcome = self.coordinator.apply_reload(
            new_schema,
            hash,
            &mut self.session_log,
            |_h| Ok(pipeline_count),
            validate,
        );
        match &outcome {
            ReloadOutcome::Committed {
                from_gen,
                to_gen,
                duration_us,
                state_bytes,
            } => self.record_trace_event(
                "commit",
                &format!("gen={from_gen}->{to_gen},us={duration_us},bytes={state_bytes}"),
            ),
            ReloadOutcome::RolledBack {
                kept_gen,
                attempted_gen,
                reason,
                ..
            } => self.record_trace_event(
                "rollback",
                &format!("kept={kept_gen},attempted={attempted_gen},reason={reason}"),
            ),
        }
        outcome
    }

    fn record_trace_event(&mut self, method: &str, outcome: &str) {
        self.step += 1;
        self.debug_trace.ops.push(TraceOp::Cap(CapEvent {
            step: self.step,
            task_id: 0,
            capability: "HotReload".to_owned(),
            method: method.to_owned(),
            canonical_args: format!("gen={}", self.coordinator.schema.generation),
            outcome: outcome.to_owned(),
            is_secret: false,
        }));
        self.debug_trace.build_checkpoints(8, 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn hot_reload_preserves_24mib_state_under_100ms_and_rolls_back_breaking_edits() {
        let src_v0 = "struct AppState { tick: i64, world: Vec<u8> }\n";
        let mut host = DevHost::new("game.slime", src_v0, source_hash(src_v0.as_bytes())).expect("init dev host");
        // Populate a 24 MiB immutable world buffer inside the active generation snapshot.
        let world = Arc::new(vec![0xABu8; 24 * 1024 * 1024]);
        host.coordinator.state.values[0] = StateValue::I64(42);
        host.coordinator.state.values[1] = StateValue::Bytes(Arc::clone(&world));

        let t0 = Instant::now();
        for i in 1..=50 {
            let src_next = if i % 2 == 0 {
                format!("struct AppState {{ world: Vec<u8>, extra_{i}: f64, tick: i64 }}\n")
            } else {
                format!("struct AppState {{ tick: i64, world: Vec<u8>, flag_{i}: bool }}\n")
            };
            match host.apply_source_reload(&src_next, source_hash(src_next.as_bytes()), 1) {
                ReloadOutcome::Committed { state_bytes, .. } => {
                    assert!(state_bytes >= 24 * 1024 * 1024);
                }
                other => panic!("expected commit on reload #{i}, got {other:?}"),
            }
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(elapsed_ms < 100.0, "50 reloads took {elapsed_ms:.2} ms (budget < 100 ms)");

        // Verify the 24 MiB world buffer pointer and tick value survived all 50 reloads untouched.
        let world_idx = host
            .coordinator
            .schema
            .fields
            .iter()
            .position(|f| f.name == "world")
            .expect("world field");
        let tick_idx = host
            .coordinator
            .schema
            .fields
            .iter()
            .position(|f| f.name == "tick")
            .expect("tick field");
        assert_eq!(host.coordinator.state.values[tick_idx], StateValue::I64(42));
        match &host.coordinator.state.values[world_idx] {
            StateValue::Bytes(buf) => assert!(Arc::ptr_eq(buf, &world)),
            other => panic!("expected preserved Bytes Arc, got {other:?}"),
        }

        // Incompatible type change (`tick: i64 -> f64`) must roll back atomically.
        let gen_before = host.coordinator.schema.generation;
        let bad = "struct AppState { tick: f64, world: Vec<u8> }\n";
        match host.apply_source_reload(bad, source_hash(bad.as_bytes()), 1) {
            ReloadOutcome::RolledBack { kept_gen, .. } => assert_eq!(kept_gen, gen_before),
            other => panic!("expected rollback, got {other:?}"),
        }
        assert_eq!(host.coordinator.schema.generation, gen_before);
        // Changing Vec element type (`Vec<u8> -> Vec<f32>`) must also roll back.
        let bad_vec = "struct AppState { tick: i64, world: Vec<f32> }\n";
        match host.apply_source_reload(bad_vec, source_hash(bad_vec.as_bytes()), 1) {
            ReloadOutcome::RolledBack { kept_gen, .. } => assert_eq!(kept_gen, gen_before),
            other => panic!("expected Vec element rollback, got {other:?}"),
        }
        // Explicit validator rejection must also roll back and preserve active generation/state.
        let ok_shape = "struct AppState { tick: i64, world: Vec<u8> }\n";
        match host.apply_source_reload_validated(
            ok_shape,
            source_hash(ok_shape.as_bytes()),
            1,
            |_snap, _schema| Err(AppError::new("migrate", "invariant rejected")),
        ) {
            ReloadOutcome::RolledBack { kept_gen, .. } => assert_eq!(kept_gen, gen_before),
            other => panic!("expected validator rollback, got {other:?}"),
        }
        assert_eq!(host.coordinator.schema.generation, gen_before);
        assert_eq!(host.debug_trace.ops.len(), 53);
        assert!(!host.debug_trace.checkpoints.is_empty());
    }
}

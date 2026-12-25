//! `< 100 ms` state-preserving hot-reload coordinator (`T21`).
//! Preserves unchanged multi-megabyte world/UI/audio buffers across struct field
//! reorders and additive defaults using zero-copy `Arc` handles, atomically rolling
//! back on compile, schema-migration, or validation failure while logging a `HotReload`
//! event in the continuous `SessionLog`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use crate::shell::{AppShellEvent, SessionLog};
use crate::AppError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldType {
    Bool,
    I64,
    F64,
    Bytes,
    VecF32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum StateValue {
    Bool(bool),
    I64(i64),
    F64(f64),
    /// Shared immutable blob so unchanged multi-MB world/scene/audio buffers migrate in O(1).
    Bytes(Arc<Vec<u8>>),
    VecF32(Arc<Vec<f32>>),
}

impl StateValue {
    pub fn field_type(&self) -> FieldType {
        match self {
            Self::Bool(_) => FieldType::Bool,
            Self::I64(_) => FieldType::I64,
            Self::F64(_) => FieldType::F64,
            Self::Bytes(_) => FieldType::Bytes,
            Self::VecF32(_) => FieldType::VecF32,
        }
    }

    pub fn byte_len(&self) -> usize {
        match self {
            Self::Bool(_) => 1,
            Self::I64(_) | Self::F64(_) => 8,
            Self::Bytes(b) => b.len(),
            Self::VecF32(v) => v.len() * 4,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct FieldSpec {
    pub name: String,
    pub ty: FieldType,
    pub default: StateValue,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StateSchema {
    pub generation: u64,
    pub fields: Vec<FieldSpec>,
}

impl StateSchema {
    pub fn new(generation: u64, fields: Vec<FieldSpec>) -> Result<Self, AppError> {
        let mut seen = HashMap::with_capacity(fields.len());
        for f in &fields {
            if f.default.field_type() != f.ty {
                return Err(AppError::new(
                    "hot_reload",
                    format!("default for '{}' has mismatched type", f.name),
                ));
            }
            if seen.insert(f.name.as_str(), ()).is_some() {
                return Err(AppError::new(
                    "hot_reload",
                    format!("duplicate schema field '{}'", f.name),
                ));
            }
        }
        Ok(Self { generation, fields })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AppSnapshot {
    pub generation: u64,
    /// Ordered identically to `StateSchema::fields`.
    pub values: Vec<StateValue>,
}

impl AppSnapshot {
    pub fn total_bytes(&self) -> u64 {
        self.values.iter().map(|v| v.byte_len() as u64).sum()
    }
}

/// Migrates `snap` from `old_schema` to `new_schema`, preserving unchanged fields
/// across reorders in O(fields) via `Arc` moves and initializing additive fields to defaults.
pub fn migrate_snapshot(
    snap: &AppSnapshot,
    old_schema: &StateSchema,
    new_schema: &StateSchema,
) -> Result<AppSnapshot, AppError> {
    if snap.values.len() != old_schema.fields.len() {
        return Err(AppError::new(
            "hot_reload",
            "snapshot field count does not match old schema",
        ));
    }
    let mut old_by_name: HashMap<&str, &StateValue> =
        HashMap::with_capacity(old_schema.fields.len());
    for (spec, val) in old_schema.fields.iter().zip(&snap.values) {
        old_by_name.insert(spec.name.as_str(), val);
    }

    let mut migrated = Vec::with_capacity(new_schema.fields.len());
    for target in &new_schema.fields {
        if let Some(&prev) = old_by_name.get(target.name.as_str()) {
            if prev.field_type() != target.ty {
                return Err(AppError::new(
                    "hot_reload",
                    format!(
                        "incompatible type change for field '{}': {:?} -> {:?}",
                        target.name,
                        prev.field_type(),
                        target.ty
                    ),
                ));
            }
            migrated.push(prev.clone());
        } else {
            migrated.push(target.default.clone());
        }
    }
    Ok(AppSnapshot {
        generation: new_schema.generation,
        values: migrated,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShaderPipelineState {
    pub generation: u64,
    pub shader_hash: u64,
    pub pipeline_count: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReloadOutcome {
    Committed {
        from_gen: u64,
        to_gen: u64,
        duration_us: u64,
        state_bytes: u64,
    },
    RolledBack {
        kept_gen: u64,
        attempted_gen: u64,
        duration_us: u64,
        reason: String,
    },
}

/// Atomic CPU + shader pipeline hot-reload coordinator preserving the last good generation.
pub struct HotReloadCoordinator {
    pub schema: StateSchema,
    pub state: AppSnapshot,
    pub shaders: ShaderPipelineState,
}

impl HotReloadCoordinator {
    pub fn new(schema: StateSchema, state: AppSnapshot, shader_hash: u64, pipeline_count: u32) -> Self {
        let gen = schema.generation;
        Self {
            schema,
            state,
            shaders: ShaderPipelineState {
                generation: gen,
                shader_hash,
                pipeline_count,
            },
        }
    }

    pub fn apply_reload<C, V>(
        &mut self,
        new_schema: StateSchema,
        new_shader_hash: u64,
        session: &mut SessionLog,
        compile_pipelines: C,
        validate_state: V,
    ) -> ReloadOutcome
    where
        C: FnOnce(u64) -> Result<u32, AppError>,
        V: FnOnce(&AppSnapshot, &StateSchema) -> Result<(), AppError>,
    {
        let start = Instant::now();
        let from_gen = self.schema.generation;
        let to_gen = new_schema.generation;

        let attempt = (|| -> Result<(AppSnapshot, ShaderPipelineState), AppError> {
            let pipeline_count = compile_pipelines(new_shader_hash)?;
            let next_state = migrate_snapshot(&self.state, &self.schema, &new_schema)?;
            validate_state(&next_state, &new_schema)?;
            Ok((
                next_state,
                ShaderPipelineState {
                    generation: to_gen,
                    shader_hash: new_shader_hash,
                    pipeline_count,
                },
            ))
        })();

        let duration_us = start.elapsed().as_micros() as u64;
        match attempt {
            Ok((next_state, next_shaders)) => {
                let state_bytes = next_state.total_bytes();
                self.schema = new_schema;
                self.state = next_state;
                self.shaders = next_shaders;
                session.push(AppShellEvent::HotReload {
                    from_gen,
                    to_gen,
                    ok: true,
                    duration_us,
                    state_bytes,
                });
                ReloadOutcome::Committed {
                    from_gen,
                    to_gen,
                    duration_us,
                    state_bytes,
                }
            }
            Err(err) => {
                session.push(AppShellEvent::HotReload {
                    from_gen,
                    to_gen,
                    ok: false,
                    duration_us,
                    state_bytes: self.state.total_bytes(),
                });
                ReloadOutcome::RolledBack {
                    kept_gen: from_gen,
                    attempted_gen: to_gen,
                    duration_us,
                    reason: err.to_string(),
                }
            }
        }
    }
}

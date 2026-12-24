//! Programmable history, deterministic `.tape` replay, divergence tracing,
//! and zero-heuristic schema validation for Slime.
#![forbid(unsafe_code)]
#![allow(missing_docs)]

pub mod codec;
pub mod error;
pub mod provider;
pub mod run;
pub mod schema;
pub mod tape;

pub use codec::{decode_tape_bin, decode_tape_json, encode_tape_bin, encode_tape_json};
pub use error::ReplayError;
pub use provider::ReplayCapabilityProvider;
pub use run::{
    Branch, CheckpointStore, DiffResult, DivergenceWitness, FailureReason, MinimizeResult, Run,
    RunConfig, TickDiff,
};
pub use schema::{apply_schema_plan, struct_schema_hash, validate_schema_transition, FieldAction, SchemaPlan};
pub use tape::{
    AssertOp, DeterminismProfile, Tape, TapeAssertion, TapeHeader, MAX_STRING_LEN, MAX_TAPE_BYTES,
    MAX_TAPE_EVENTS, TAPE_FORMAT_VERSION,
};

//! Standalone deterministic multi-node, multi-device cluster runtime for M04.
//! Provides typed DAG placement with per-link byte accounting, authenticated
//! `SLMCLST1` TCP framing with epoch fencing, exact order-invariant gradient
//! exchange (`i128` fixed-point superaccumulation across 1/2/4+ workers),
//! atomic snapshot/recovery, idempotent effect tracking (zero repeated effects),
//! and distributed M03 text-model training over real OS worker processes.

#![forbid(unsafe_code)]

pub mod auth;
pub mod collectives;
pub mod effect_log;
pub mod graph;
pub mod sha256;
pub mod text_model;
pub mod wire;

pub use auth::{
    ct_eq32, fence_frame_v2, hmac_sha256, open_frame_v2, peer_auth_proof, read_frame_v2,
    seal_frame_v2, verify_peer_auth_proof, write_frame_v2, SessionKey, MAGIC_V2, WIRE_VERSION_V2,
};
pub use collectives::{
    all_gather_f64, all_reduce_exact_sum_i128, all_reduce_rank_ordered_f64, broadcast_f64,
    f64_to_fixed, fixed_to_f64, reduce_scatter_f64, FIXED_SCALE,
};
pub use effect_log::{CheckpointSnapshot, EffectId, EffectLedger, EffectOutcome};
pub use graph::{
    ClusterGraph, ClusterNode, DeviceKind, DevicePlacement, LinkBytes, NodeId, StageId, StageOp,
    StageSpec, TensorEdge,
};
pub use sha256::{sha256_bytes, sha256_f32_le, sha256_f64_le, sha256_hex};
pub use text_model::{
    batch_micro_gradients_i128, init_m03_text_model, run_cluster_training_with_faults,
    M03TextModel, M03TextParams, TrainClusterConfig, TrainClusterResult,
};
pub use wire::{
    read_frame, write_frame, Frame, FrameType, LinkAccounting, WireError, MAGIC, MAX_FRAME_BYTES,
    WIRE_VERSION,
};

//! Standalone deterministic multi-node, multi-device cluster runtime for M04.
//! Provides typed DAG placement with per-link byte accounting, authenticated
//! `SLMCLST1` TCP framing with epoch fencing, exact order-invariant gradient
//! exchange (`i128` fixed-point superaccumulation across 1/2/4+ workers),
//! atomic snapshot/recovery, idempotent effect tracking (zero repeated effects),
//! and distributed M03 text-model training over real OS worker processes.

#![forbid(unsafe_code)]

#[allow(missing_docs)]
pub mod auth;
#[allow(missing_docs)]
pub mod collectives;
#[allow(missing_docs)]
pub mod effect_log;
#[allow(missing_docs)]
pub mod graph;
#[warn(missing_docs)]
pub mod mir_bridge;
#[allow(missing_docs)]
pub mod sha256;
#[allow(missing_docs)]
pub mod text_model;
#[allow(missing_docs)]
pub mod wire;
#[warn(missing_docs)]
pub mod worker;

pub use auth::{
    ct_eq32, fence_frame_v2, generate_session_key, hmac_sha256, open_frame_v2, os_random_bytes,
    peer_auth_proof, read_frame_v2, seal_frame_v2, try_fresh_session_challenge,
    verify_peer_auth_proof, write_frame_v2, SessionKey, MAGIC_V2, WIRE_VERSION_V2,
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
pub use mir_bridge::{
    place_mir_compute_graph, shard_mir_compute_graph, ClusterError, ClusterTopology,
    MirClusterPlacement, MirLinkTransfer, MirPurityTag, MirStageAnnotation,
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

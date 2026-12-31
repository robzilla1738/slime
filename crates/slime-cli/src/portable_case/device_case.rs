//! Offline inspection for T05 `SLMDEVR1` GPU/device replay records.
//!
//! Validates envelope integrity (SHA-256), schema version, dispatch shape
//! (including odd-tile tail), precision mode, fence outcomes, diagnostic
//! checkpoints, capture overhead, and no-readback restoration without
//! executing a GPU kernel or trusting CPU-only timing/fault claims.

use slime_gpu::device_replay::{
    DeviceReplayRecord, FenceOutcome, PrecisionMode, DEVICE_REPLAY_MAGIC,
};
use slime_replay::mini_json::Json;

pub(crate) fn is_device_replay(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let trimmed = text.trim_start();
    if !trimmed.starts_with('{') {
        return false;
    }
    let after_brace = trimmed[1..].trim_start();
    after_brace.starts_with("\"magic\"") && trimmed.contains(&format!("\"{DEVICE_REPLAY_MAGIC}\""))
}

pub(crate) fn inspect_device_replay(bytes: &[u8], json: bool) -> Result<i32, String> {
    if json {
        println!("{}", inspect_device_replay_json(bytes)?);
        return Ok(0);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| "device replay is not valid UTF-8")?;
    let rec = DeviceReplayRecord::decode_json(text).map_err(|e| e.to_string())?;
    let cancelled = rec
        .fence_outcomes
        .iter()
        .filter(|f| f.outcome == FenceOutcome::Cancelled)
        .count();
    let ov = &rec.capture_overhead;
    println!(
        "{DEVICE_REPLAY_MAGIC}  graph={}  backend={} ({})  precision={}  lanes={} (odd_tail={})  checkpoints={}  cancelled_fences={}  extra_readback_bytes={}  extra_sync_barriers={}  no_readback_restored={}",
        rec.graph_name,
        rec.backend.kind.as_str(),
        rec.backend.device_class.as_str(),
        rec.precision.mode.as_str(),
        rec.shape.total_lanes,
        rec.shape.odd_tile_tail,
        rec.checkpoints.len(),
        cancelled,
        ov.extra_readback_bytes,
        ov.extra_sync_barriers,
        ov.no_readback_restored,
    );
    if !rec.backend.is_real_gpu() {
        println!("Note: non-physical/CPU backend cannot certify device timing or driver-specific faults.");
    }
    Ok(0)
}

pub(crate) fn inspect_device_replay_json(bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "device replay is not valid UTF-8")?;
    let rec = DeviceReplayRecord::decode_json(text).map_err(|e| e.to_string())?;
    let cancelled_fences = rec
        .fence_outcomes
        .iter()
        .filter(|f| f.outcome == FenceOutcome::Cancelled)
        .count() as u64;
    let ov = &rec.capture_overhead;
    let digest = slime_gpu::sha256_hex(bytes);
    Ok(Json::obj([
        ("format", Json::s(DEVICE_REPLAY_MAGIC)),
        ("case_sha256", Json::s(digest)),
        ("graph_name", Json::s(&rec.graph_name)),
        ("graph_sha256", Json::s(&rec.graph_sha256)),
        ("build_id", Json::s(&rec.build_id)),
        ("backend", Json::s(rec.backend.kind.as_str())),
        ("device_class", Json::s(rec.backend.device_class.as_str())),
        ("is_real_gpu", Json::Bool(rec.backend.is_real_gpu())),
        (
            "can_certify_device_timing",
            Json::Bool(
                rec.backend.is_real_gpu()
                    && rec.precision.mode != PrecisionMode::WithinUlps
                    && rec
                        .fence_outcomes
                        .iter()
                        .any(|f| f.outcome == FenceOutcome::Completed && f.gpu_ns.is_some()),
            ),
        ),
        (
            "can_certify_driver_fault",
            Json::Bool(
                rec.backend.is_real_gpu() && rec.precision.mode != PrecisionMode::WithinUlps,
            ),
        ),
        ("precision_mode", Json::s(rec.precision.mode.as_str())),
        ("max_ulps", Json::Uint(u64::from(rec.precision.max_ulps))),
        ("total_lanes", Json::Uint(rec.shape.total_lanes)),
        ("odd_tile_tail", Json::Uint(rec.shape.odd_tile_tail)),
        ("stages", Json::Uint(rec.plan.stages.len() as u64)),
        ("inputs", Json::Uint(rec.inputs.len() as u64)),
        ("checkpoints", Json::Uint(rec.checkpoints.len() as u64)),
        ("fence_outcomes", Json::Uint(rec.fence_outcomes.len() as u64)),
        ("cancelled_fences", Json::Uint(cancelled_fences)),
        ("capture_enabled", Json::Bool(ov.capture_enabled)),
        ("extra_readback_bytes", Json::Uint(ov.extra_readback_bytes)),
        ("extra_staging_bytes", Json::Uint(ov.extra_staging_bytes)),
        ("extra_sync_barriers", Json::Uint(ov.extra_sync_barriers)),
        ("no_readback_restored", Json::Bool(ov.no_readback_restored)),
    ])
    .to_compact())
}

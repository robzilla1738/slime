//! Bitwise-deterministic collective operations and exact `i128` fixed-point
//! superaccumulation so gradient exchange produces identical results across
//! 1, 2, 4, or arbitrary shard partitions.

/// Fixed-point scale factor (`10^12`): preserves 12 decimal fractional digits
/// while leaving `> 10^25` headroom in signed `i128` for summing gradients across
/// arbitrary batch sizes and worker counts with ZERO rounding-order drift.
pub const FIXED_SCALE: f64 = 1.0e12;
const MAX_ABS_FIXED_F64: f64 = 1.0e20;

#[inline]
pub fn f64_to_fixed(x: f64) -> Result<i128, String> {
    if !x.is_finite() {
        return Err("E_NON_FINITE_GRAD: cannot quantize NaN/Inf gradient".to_string());
    }
    if x.abs() > MAX_ABS_FIXED_F64 {
        return Err("E_FIXED_OVERFLOW: gradient exceeds i128 range".to_string());
    }
    let scaled = (x * FIXED_SCALE).round_ties_even();
    if !scaled.is_finite() {
        return Err("E_FIXED_OVERFLOW: scaled gradient non-finite".to_string());
    }
    Ok(scaled as i128)
}

#[inline]
pub fn fixed_to_f64(v: i128) -> f64 {
    (v as f64) / FIXED_SCALE
}

/// Associative, commutative exact `i128` AllReduce sum (order-invariant across
/// 1, 2, 4, ... ranks). Fails closed on empty, shape mismatch, or overflow.
pub fn all_reduce_exact_sum_i128(ranks: &[Vec<i128>]) -> Result<Vec<i128>, String> {
    if ranks.is_empty() {
        return Err("E_EMPTY_RANKS".to_string());
    }
    let len = ranks[0].len();
    let mut out = vec![0i128; len];
    for (r, rv) in ranks.iter().enumerate() {
        if rv.len() != len {
            return Err(format!("E_SHAPE_MISMATCH: rank {r} len {} != {len}", rv.len()));
        }
        for i in 0..len {
            out[i] = out[i]
                .checked_add(rv[i])
                .ok_or_else(|| "E_FIXED_OVERFLOW: all_reduce i128 sum overflow".to_string())?;
        }
    }
    Ok(out)
}

/// Fixed rank-ordered Neumaier-compensated FP64 AllReduce sum.
pub fn all_reduce_rank_ordered_f64(ranks: &[Vec<f64>]) -> Result<Vec<f64>, String> {
    if ranks.is_empty() {
        return Err("E_EMPTY_RANKS".to_string());
    }
    let len = ranks[0].len();
    let mut sum = vec![0.0f64; len];
    let mut comp = vec![0.0f64; len];
    for (r, rv) in ranks.iter().enumerate() {
        if rv.len() != len {
            return Err(format!("E_SHAPE_MISMATCH: rank {r} len {} != {len}", rv.len()));
        }
        for i in 0..len {
            let x = rv[i];
            if !x.is_finite() {
                return Err(format!("E_NON_FINITE: rank {r} idx {i}"));
            }
            let t = sum[i] + x;
            if !t.is_finite() {
                return Err(format!("E_NON_FINITE: overflow at rank {r} idx {i}"));
            }
            if sum[i].abs() >= x.abs() {
                comp[i] += (sum[i] - t) + x;
            } else {
                comp[i] += (x - t) + sum[i];
            }
            if !comp[i].is_finite() {
                return Err(format!("E_NON_FINITE: compensation overflow at rank {r} idx {i}"));
            }
            sum[i] = t;
        }
    }
    let mut out = Vec::with_capacity(len);
    for (i, (s, c)) in sum.into_iter().zip(comp).enumerate() {
        let res = s + c;
        if !res.is_finite() {
            return Err(format!("E_NON_FINITE: final overflow at idx {i}"));
        }
        out.push(res);
    }
    Ok(out)
}

pub fn all_gather_f64(ranks: &[Vec<f64>]) -> Result<Vec<f64>, String> {
    if ranks.is_empty() {
        return Err("E_EMPTY_RANKS".to_string());
    }
    let len = ranks[0].len();
    let mut out = Vec::with_capacity(len * ranks.len());
    for (r, rv) in ranks.iter().enumerate() {
        if rv.len() != len {
            return Err(format!("E_SHAPE_MISMATCH: rank {r} len {} != {len}", rv.len()));
        }
        if rv.iter().any(|x| !x.is_finite()) {
            return Err(format!("E_NON_FINITE: rank {r}"));
        }
        out.extend_from_slice(rv);
    }
    Ok(out)
}

pub fn reduce_scatter_f64(ranks: &[Vec<f64>]) -> Result<Vec<Vec<f64>>, String> {
    let reduced = all_reduce_rank_ordered_f64(ranks)?;
    if reduced.is_empty() {
        return Err("E_EMPTY_PAYLOAD: cannot reduce_scatter empty tensors".to_string());
    }
    let w = ranks.len();
    if reduced.len() % w != 0 {
        return Err(format!(
            "E_SHAPE_MISMATCH: len {} not divisible by world_size {w}",
            reduced.len()
        ));
    }
    let chunk = reduced.len() / w;
    Ok(reduced.chunks_exact(chunk).map(|c| c.to_vec()).collect())
}

pub fn broadcast_f64(root: usize, ranks: &[Vec<f64>]) -> Result<Vec<Vec<f64>>, String> {
    if root >= ranks.len() {
        return Err(format!("E_RANK_OOB: root {root} >= {}", ranks.len()));
    }
    let src = &ranks[root];
    if src.iter().any(|x| !x.is_finite()) {
        return Err("E_NON_FINITE: broadcast root payload".to_string());
    }
    Ok(vec![src.clone(); ranks.len()])
}

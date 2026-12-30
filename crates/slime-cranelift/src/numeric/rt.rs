


pub(crate) extern "C" fn rt_f32_exp(x: f32) -> f32 {
    slime_math::expf(x)
}
pub(crate) extern "C" fn rt_f32_log(x: f32) -> f32 {
    slime_math::logf(x)
}
pub(crate) extern "C" fn rt_f32_log2(x: f32) -> f32 {
    slime_math::log2f(x)
}
pub(crate) extern "C" fn rt_f32_tan(x: f32) -> f32 {
    slime_math::tanf(x)
}
pub(crate) extern "C" fn rt_f32_atan2(y: f32, x: f32) -> f32 {
    slime_math::atan2f(y, x)
}
pub(crate) extern "C" fn rt_f32_round(x: f32) -> f32 {
    slime_math::canon_f32(x.round())
}
pub(crate) extern "C" fn rt_f32_fmod(a: f32, b: f32) -> f32 {
    slime_math::fmodf(a, b)
}
pub(crate) extern "C" fn rt_f32_sin(x: f32) -> f32 {
    slime_math::sinf(x)
}
pub(crate) extern "C" fn rt_f32_cos(x: f32) -> f32 {
    slime_math::cosf(x)
}
pub(crate) extern "C" fn rt_f32_asin(x: f32) -> f32 {
    slime_math::asinf(x)
}
pub(crate) extern "C" fn rt_f32_acos(x: f32) -> f32 {
    slime_math::acosf(x)
}
pub(crate) extern "C" fn rt_f32_pow(a: f32, b: f32) -> f32 {
    slime_math::powf(a, b)
}
pub(crate) extern "C" fn rt_f64_exp(x: f64) -> f64 {
    slime_math::exp(x)
}
pub(crate) extern "C" fn rt_f64_log(x: f64) -> f64 {
    slime_math::log(x)
}
pub(crate) extern "C" fn rt_f64_log2(x: f64) -> f64 {
    slime_math::log2(x)
}
pub(crate) extern "C" fn rt_f64_tan(x: f64) -> f64 {
    slime_math::tan(x)
}
pub(crate) extern "C" fn rt_f64_atan2(y: f64, x: f64) -> f64 {
    slime_math::atan2(y, x)
}
pub(crate) extern "C" fn rt_f64_round(x: f64) -> f64 {
    slime_math::canon_f64(x.round())
}
pub(crate) extern "C" fn rt_f64_fmod(a: f64, b: f64) -> f64 {
    slime_math::fmod(a, b)
}
pub(crate) extern "C" fn rt_f64_sin(x: f64) -> f64 {
    slime_math::sin(x)
}
pub(crate) extern "C" fn rt_f64_cos(x: f64) -> f64 {
    slime_math::cos(x)
}
pub(crate) extern "C" fn rt_f64_asin(x: f64) -> f64 {
    slime_math::asin(x)
}
pub(crate) extern "C" fn rt_f64_acos(x: f64) -> f64 {
    slime_math::acos(x)
}
pub(crate) extern "C" fn rt_f64_pow(a: f64, b: f64) -> f64 {
    slime_math::pow(a, b)
}
pub(crate) extern "C" fn rt_f32_min(a: f32, b: f32) -> f32 {
    slime_mir::semantics::min_f32(a, b)
}
pub(crate) extern "C" fn rt_f32_max(a: f32, b: f32) -> f32 {
    slime_mir::semantics::max_f32(a, b)
}
pub(crate) extern "C" fn rt_f64_min(a: f64, b: f64) -> f64 {
    slime_mir::semantics::min_f64(a, b)
}
pub(crate) extern "C" fn rt_f64_max(a: f64, b: f64) -> f64 {
    slime_mir::semantics::max_f64(a, b)
}

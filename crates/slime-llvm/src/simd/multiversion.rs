//! Multi-version SIMD compilation and lock-free atomic startup CPU dispatch.
//!
//! Emits multiple ISA-specific variants of a `@lanes` kernel into one LLVM IR
//! module with isolated per-function `"target-features"` attribute groups, then
//! chooses the widest supported tier once at startup via:
//! - **x86-64**: direct `cpuid` + `xgetbv(0)` inline probe (SSE2 / AVX2 / AVX-512F+DQ+BW+VL)
//! - **Linux AArch64**: `getauxval(AT_HWCAP)` (`HWCAP_SVE = 1 << 22`, fallback NEON)
//! - **Apple AArch64**: baseline NEON (no SVE silicon on Apple M-series)
//! - **Linux RISC-V 64**: `getauxval(AT_HWCAP)` (`HWCAP_V = 1 << ('V' - 'A')`, fallback scalar)
//! - **Wasm32**: SIMD128 (or scalar fallback)
//!
//! Zero heap allocations, zero locks, and zero per-call feature probes after startup.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use slime_mir::Function;

use super::lanes_ifconv::{
    emit_lanes_fixed_variant, emit_lanes_scalar_body, plan_lanes_func, LanesOptions,
};
use super::scalable::emit_lanes_scalable_variant;
use super::vec_elem::SimdIsa;

/// Hardware capability bitflags returned by the pure CPU probe helper.
pub const HW_BIT_SSE2: u64 = 1 << 0;
pub const HW_BIT_AVX2: u64 = 1 << 1;
pub const HW_BIT_AVX512_FULL: u64 = 1 << 2; // F + DQ + BW + VL + OS ZMM state
pub const HW_BIT_NEON: u64 = 1 << 3;
pub const HW_BIT_SVE: u64 = 1 << 4;
pub const HW_BIT_RVV: u64 = 1 << 5;
pub const HW_BIT_WASM_SIMD128: u64 = 1 << 6;

/// Complete emitted multi-version bundle for a single `@lanes` function.
#[derive(Clone, Debug)]
pub struct MultiVersionBundle {
    pub symbol: String,
    pub triple: String,
    pub tiers: Vec<SimdIsa>,
    pub ir: String,
    pub decls: BTreeSet<String>,
    pub attr_groups: Vec<String>,
    /// Internal startup initializer symbol (`None` on `wasm32`, which resolves lazily).
    pub init_fn: Option<String>,
}

/// Emits a single combined `@llvm.global_ctors` array for one or more multi-version
/// bundles placed into the same LLVM IR module.
pub fn emit_combined_global_ctors(init_fns: &[&str]) -> String {
    if init_fns.is_empty() {
        return String::new();
    }
    let entries = init_fns
        .iter()
        .map(|f| format!("{{ i32, ptr, ptr }} {{ i32 65535, ptr @{f}, ptr null }}"))
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "@llvm.global_ctors = appending global [{} x {{ i32, ptr, ptr }}] [{entries}]\n",
        init_fns.len()
    )
}

/// Returns the ordered (lowest -> highest) ISA tiers compiled into a single
/// binary for `triple`.
pub fn default_tiers_for_triple(triple: &str, include_wasm_simd: bool) -> Vec<SimdIsa> {
    if triple.starts_with("x86_64-") {
        vec![
            SimdIsa::Scalar,
            SimdIsa::Sse2,
            SimdIsa::Avx2,
            SimdIsa::Avx512F,
        ]
    } else if (triple.starts_with("aarch64-") || triple.starts_with("arm64-"))
        && triple.contains("linux")
    {
        vec![SimdIsa::Scalar, SimdIsa::Neon, SimdIsa::Sve]
    } else if triple.starts_with("aarch64-") || triple.starts_with("arm64-") {
        vec![SimdIsa::Scalar, SimdIsa::Neon]
    } else if triple.starts_with("riscv64") {
        vec![SimdIsa::Scalar, SimdIsa::Rvv]
    } else if triple.starts_with("wasm32") {
        if include_wasm_simd {
            vec![SimdIsa::Scalar, SimdIsa::WasmSimd128]
        } else {
            vec![SimdIsa::Scalar]
        }
    } else {
        vec![SimdIsa::Scalar]
    }
}

/// Selects the highest available [`SimdIsa`] tier from `hw_mask` among compiled `tiers`.
pub fn select_tier_from_hw_mask(tiers: &[SimdIsa], hw_mask: u64) -> SimdIsa {
    for &cand in [
        SimdIsa::Avx512F,
        SimdIsa::Avx2,
        SimdIsa::Sse2,
        SimdIsa::Sve,
        SimdIsa::Neon,
        SimdIsa::Rvv,
        SimdIsa::WasmSimd128,
    ]
    .iter()
    {
        if !tiers.contains(&cand) {
            continue;
        }
        let bit = match cand {
            SimdIsa::Avx512F => HW_BIT_AVX512_FULL,
            SimdIsa::Avx2 => HW_BIT_AVX2,
            SimdIsa::Sse2 => HW_BIT_SSE2,
            SimdIsa::Sve => HW_BIT_SVE,
            SimdIsa::Neon => HW_BIT_NEON,
            SimdIsa::Rvv => HW_BIT_RVV,
            SimdIsa::WasmSimd128 => HW_BIT_WASM_SIMD128,
            SimdIsa::Scalar => 0,
        };
        if hw_mask & bit != 0 {
            return cand;
        }
    }
    SimdIsa::Scalar
}

/// Emits a complete multi-version `@lanes` kernel family plus runtime CPUID /
/// HWCAP startup dispatch (`@{symbol}_dispatch`, `@{symbol}_resolve`,
/// `@{symbol}_select_with_mask`, `@{symbol}_selected_tier`, and startup ctor).
pub fn emit_multiversion_lanes(
    func: &Function,
    symbol: &str,
    triple: &str,
    tiers: &[SimdIsa],
    opts: LanesOptions,
    base_attr_id: usize,
) -> Result<MultiVersionBundle, String> {
    emit_multiversion_lanes_with_ctor(func, symbol, triple, tiers, opts, base_attr_id, true)
}

/// Emits a multi-version `@lanes` bundle while letting the caller emit a single
/// combined `@llvm.global_ctors` via [`emit_combined_global_ctors`] when bundling
/// multiple kernels into one LLVM IR module.
pub fn emit_multiversion_lanes_with_ctor(
    func: &Function,
    symbol: &str,
    triple: &str,
    tiers: &[SimdIsa],
    opts: LanesOptions,
    base_attr_id: usize,
    emit_ctor_global: bool,
) -> Result<MultiVersionBundle, String> {
    let plan = plan_lanes_func(func).map_err(|r| format!("{r}"))?;
    let mut ir = String::with_capacity(8192);
    let mut decls = BTreeSet::new();
    let mut attr_groups = Vec::new();
    let mut next_attr = base_attr_id;

    // Emit shared baseline scalar oracle body (always non-vectorized).
    let scalar_attr = next_attr;
    next_attr += 1;
    let scalar_body = emit_lanes_scalar_body(func, &plan, symbol, opts, scalar_attr, &mut decls)?;
    ir.push_str(&scalar_body);
    attr_groups.push(SimdIsa::Scalar.llvm_target_attr_group(triple, scalar_attr));

    let scalar_body_sym = format!("{symbol}_scalar_body");
    let mut variant_syms: Vec<(SimdIsa, String)> = Vec::new();
    for &isa in tiers {
        let attr_id = next_attr;
        next_attr += 1;
        let v_sym = format!("{symbol}_{}", isa.name());
        let emitted = if isa.is_scalable() {
            emit_lanes_scalable_variant(
                func,
                &plan,
                &v_sym,
                &scalar_body_sym,
                isa,
                triple,
                LanesOptions {
                    explicit_lanes: None,
                    ..opts
                },
                attr_id,
                false,
            )?
        } else {
            emit_lanes_fixed_variant(
                func,
                &plan,
                &v_sym,
                &scalar_body_sym,
                isa,
                triple,
                opts,
                attr_id,
            )?
        };
        ir.push_str(&emitted.ir);
        decls.extend(emitted.decls);
        attr_groups.push(emitted.attr_group);
        variant_syms.push((isa, v_sym));
    }

    // Ensure scalar symbol always exists for fallback safety.
    let scalar_sym = variant_syms
        .iter()
        .find(|(isa, _)| *isa == SimdIsa::Scalar)
        .map(|(_, s)| s.clone())
        .ok_or_else(|| "multi-version bundle must include SimdIsa::Scalar".to_owned())?;

    // Emit runtime CPU feature probe function (pure, allocation-free, zero libc dependency on x86-64).
    let probe_fn = format!("{symbol}_probe_hw");
    if triple.starts_with("x86_64-") {
        emit_x86_64_probe(&mut ir, &probe_fn, scalar_attr);
    } else if (triple.starts_with("aarch64-") || triple.starts_with("arm64-"))
        && triple.contains("linux")
    {
        decls.insert("declare i64 @getauxval(i64)".to_owned());
        emit_linux_arm64_probe(&mut ir, &probe_fn, scalar_attr);
    } else if triple.starts_with("aarch64-") || triple.starts_with("arm64-") {
        let _ = writeln!(
            ir,
            "\ndefine internal i64 @{probe_fn}() nounwind #{scalar_attr} {{\n  ret i64 {HW_BIT_NEON}\n}}"
        );
    } else if triple.starts_with("riscv64") {
        decls.insert("declare i64 @getauxval(i64)".to_owned());
        emit_linux_riscv64_probe(&mut ir, &probe_fn, scalar_attr);
    } else if triple.starts_with("wasm32") {
        let mask = if tiers.contains(&SimdIsa::WasmSimd128) {
            HW_BIT_WASM_SIMD128
        } else {
            0
        };
        let _ = writeln!(
            ir,
            "\ndefine internal i64 @{probe_fn}() nounwind #{scalar_attr} {{\n  ret i64 {mask}\n}}"
        );
    } else {
        let _ = writeln!(
            ir,
            "\ndefine internal i64 @{probe_fn}() nounwind #{scalar_attr} {{\n  ret i64 0\n}}"
        );
    }

    // Emit pure tier selector from hardware bitmask (also callable directly for deterministic fallback tests).
    let p_params = (0..plan.param_elems.len())
        .map(|i| format!("ptr %in{i}"))
        .chain(["ptr %out".to_owned()])
        .collect::<Vec<_>>()
        .join(", ");
    let p_args = (0..plan.param_elems.len())
        .map(|i| format!("ptr %in{i}"))
        .chain(["ptr %out".to_owned()])
        .collect::<Vec<_>>()
        .join(", ");

    let fn_ptr_global = format!("@__slime_mv_fn_{symbol}");
    let tier_global = format!("@__slime_mv_tier_{symbol}");
    let _ = writeln!(ir, "\n{fn_ptr_global} = internal global ptr null, align 8");
    let _ = writeln!(ir, "{tier_global} = internal global i32 -1, align 4");

    let pick_fn = format!("{symbol}_select_with_mask");
    let _ = writeln!(
        ir,
        "\ndefine i32 @{pick_fn}(i64 %hw_mask) nounwind #{scalar_attr} {{\nentry:"
    );
    for (idx, &cand) in [
        SimdIsa::Avx512F,
        SimdIsa::Avx2,
        SimdIsa::Sse2,
        SimdIsa::Sve,
        SimdIsa::Neon,
        SimdIsa::Rvv,
        SimdIsa::WasmSimd128,
    ]
    .iter()
    .enumerate()
    {
        if !variant_syms.iter().any(|(i, _)| *i == cand) {
            continue;
        }
        let bit = match cand {
            SimdIsa::Avx512F => HW_BIT_AVX512_FULL,
            SimdIsa::Avx2 => HW_BIT_AVX2,
            SimdIsa::Sse2 => HW_BIT_SSE2,
            SimdIsa::Sve => HW_BIT_SVE,
            SimdIsa::Neon => HW_BIT_NEON,
            SimdIsa::Rvv => HW_BIT_RVV,
            SimdIsa::WasmSimd128 => HW_BIT_WASM_SIMD128,
            SimdIsa::Scalar => unreachable!(),
        };
        let _ = writeln!(ir, "  %b{idx} = and i64 %hw_mask, {bit}");
        let _ = writeln!(ir, "  %ok{idx} = icmp ne i64 %b{idx}, 0");
        let _ = writeln!(ir, "  br i1 %ok{idx}, label %hit{idx}, label %next{idx}");
        let _ = writeln!(ir, "hit{idx}:\n  ret i32 {}\nnext{idx}:", cand.tier_id());
    }
    let _ = writeln!(ir, "  ret i32 0\n}}");

    // Emit resolver writing cached atomic function pointer + tier ID.
    let resolve_fn = format!("{symbol}_resolve");
    let _ = writeln!(
        ir,
        "\ndefine ptr @{resolve_fn}() nounwind #{scalar_attr} {{\nentry:"
    );
    let _ = writeln!(ir, "  %hw = call i64 @{probe_fn}()");
    let _ = writeln!(ir, "  %tier = call i32 @{pick_fn}(i64 %hw)");
    for &(isa, ref vsym) in &variant_syms {
        if isa == SimdIsa::Scalar {
            continue;
        }
        let _ = writeln!(ir, "  %is_{} = icmp eq i32 %tier, {}", isa.name(), isa.tier_id());
        let _ = writeln!(
            ir,
            "  br i1 %is_{}, label %pick_{}, label %chk_{}",
            isa.name(),
            isa.name(),
            isa.name()
        );
        let _ = writeln!(ir, "pick_{}:", isa.name());
        let _ = writeln!(ir, "  store atomic i32 {}, ptr {tier_global} monotonic, align 4", isa.tier_id());
        let _ = writeln!(ir, "  store atomic ptr @{vsym}, ptr {fn_ptr_global} monotonic, align 8");
        let _ = writeln!(ir, "  ret ptr @{vsym}");
        let _ = writeln!(ir, "chk_{}:", isa.name());
    }
    let _ = writeln!(ir, "  store atomic i32 0, ptr {tier_global} monotonic, align 4");
    let _ = writeln!(ir, "  store atomic ptr @{scalar_sym}, ptr {fn_ptr_global} monotonic, align 8");
    let _ = writeln!(ir, "  ret ptr @{scalar_sym}\n}}");

    // Startup constructor (native targets only; Wasm32 resolves lazily on first call).
    let init_fn_opt = if !triple.starts_with("wasm32") {
        let init_fn = format!("{symbol}_startup_init");
        let _ = writeln!(
            ir,
            "\ndefine internal void @{init_fn}() nounwind #{scalar_attr} {{\n  %p = call ptr @{resolve_fn}()\n  ret void\n}}"
        );
        if emit_ctor_global {
            ir.push_str(&emit_combined_global_ctors(&[&init_fn]));
        }
        Some(init_fn)
    } else {
        None
    };

    // Selected-tier getter (triggers resolve if not yet initialized).
    let _ = writeln!(
        ir,
        "\ndefine i32 @{symbol}_selected_tier() nounwind #{scalar_attr} {{\nentry:"
    );
    let _ = writeln!(ir, "  %t = load atomic i32, ptr {tier_global} monotonic, align 4");
    let _ = writeln!(ir, "  %uninit = icmp slt i32 %t, 0\n  br i1 %uninit, label %init, label %ready");
    let _ = writeln!(ir, "init:\n  %p = call ptr @{resolve_fn}()\n  %t2 = load atomic i32, ptr {tier_global} monotonic, align 4\n  ret i32 %t2");
    let _ = writeln!(ir, "ready:\n  ret i32 %t\n}}");

    // Lock-free atomic indirect dispatcher (zero allocation, single relaxed load in steady state).
    let _ = writeln!(
        ir,
        "\ndefine i32 @{symbol}_dispatch(i32 %count, {p_params}) nounwind #{scalar_attr} {{\nentry:"
    );
    let _ = writeln!(ir, "  %fp0 = load atomic ptr, ptr {fn_ptr_global} monotonic, align 8");
    let _ = writeln!(ir, "  %need_init = icmp eq ptr %fp0, null\n  br i1 %need_init, label %init, label %go");
    let _ = writeln!(ir, "init:\n  %fp1 = call ptr @{resolve_fn}()\n  br label %go");
    let _ = writeln!(ir, "go:\n  %fp = phi ptr [%fp0, %entry], [%fp1, %init]");
    let _ = writeln!(ir, "  %res = call i32 %fp(i32 %count, {p_args})\n  ret i32 %res\n}}");

    Ok(MultiVersionBundle {
        symbol: symbol.to_owned(),
        triple: triple.to_owned(),
        tiers: tiers.to_vec(),
        ir,
        decls,
        attr_groups,
        init_fn: init_fn_opt,
    })
}

fn emit_x86_64_probe(ir: &mut String, name: &str, attr_id: usize) {
    // Checks CPUID max leaf >= 7, leaf 1 ECX bits 27 (OSXSAVE) + 28 (AVX),
    // XGETBV(0) bits 1+2 (XMM/YMM OS save) and bits 5+6+7 (opmask/ZMM OS save),
    // leaf 7 subleaf 0 EBX bit 5 (AVX2) and bits 16|17|30|31 (AVX-512F/DQ/BW/VL).
    let _ = writeln!(
        ir,
        r#"
define internal i64 @{name}() nounwind #{attr_id} {{
entry:
  %l0 = call {{ i32, i32, i32, i32 }} asm sideeffect "cpuid", "={{ax}},={{bx}},={{cx}},={{dx}},{{ax}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}"(i32 0, i32 0)
  %max_leaf = extractvalue {{ i32, i32, i32, i32 }} %l0, 0
  %l1 = call {{ i32, i32, i32, i32 }} asm sideeffect "cpuid", "={{ax}},={{bx}},={{cx}},={{dx}},{{ax}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}"(i32 1, i32 0)
  %l1_ecx = extractvalue {{ i32, i32, i32, i32 }} %l1, 2
  %l1_edx = extractvalue {{ i32, i32, i32, i32 }} %l1, 3
  %sse2_bit = and i32 %l1_edx, 67108864
  %has_sse2 = icmp ne i32 %sse2_bit, 0
  %m0 = select i1 %has_sse2, i64 {HW_BIT_SSE2}, i64 0
  %osx_avx = and i32 %l1_ecx, 402653184
  %has_osx_avx = icmp eq i32 %osx_avx, 402653184
  %has_leaf7 = icmp uge i32 %max_leaf, 7
  %can_probe = and i1 %has_osx_avx, %has_leaf7
  br i1 %can_probe, label %check_xcr0, label %done
check_xcr0:
  %xcr = call {{ i32, i32 }} asm sideeffect "xgetbv", "={{ax}},={{dx}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}"(i32 0)
  %xcr0 = extractvalue {{ i32, i32 }} %xcr, 0
  %ymm_bits = and i32 %xcr0, 6
  %has_ymm = icmp eq i32 %ymm_bits, 6
  br i1 %has_ymm, label %check_leaf7, label %done
check_leaf7:
  %l7 = call {{ i32, i32, i32, i32 }} asm sideeffect "cpuid", "={{ax}},={{bx}},={{cx}},={{dx}},{{ax}},{{cx}},~{{dirflag}},~{{fpsr}},~{{flags}}"(i32 7, i32 0)
  %l7_ebx = extractvalue {{ i32, i32, i32, i32 }} %l7, 1
  %avx2_b = and i32 %l7_ebx, 32
  %has_avx2 = icmp ne i32 %avx2_b, 0
  %m1 = select i1 %has_avx2, i64 {HW_BIT_AVX2}, i64 0
  %m_a2 = or i64 %m0, %m1
  %zmm_bits = and i32 %xcr0, 230
  %has_zmm = icmp eq i32 %zmm_bits, 230
  %fma_f16c = and i32 %l1_ecx, 536875008
  %has_fma_f16c = icmp eq i32 %fma_f16c, 536875008
  %a512_b = and i32 %l7_ebx, -1073545216
  %has_a512_cpu = icmp eq i32 %a512_b, -1073545216
  %has_a512_0 = and i1 %has_zmm, %has_a512_cpu
  %has_a512 = and i1 %has_a512_0, %has_fma_f16c
  %m2 = select i1 %has_a512, i64 {HW_BIT_AVX512_FULL}, i64 0
  %m_all = or i64 %m_a2, %m2
  ret i64 %m_all
done:
  ret i64 %m0
}}"#
    );
}

fn emit_linux_arm64_probe(ir: &mut String, name: &str, attr_id: usize) {
    // AT_HWCAP = 16, HWCAP_SVE = 1 << 22 = 4194304.
    let _ = writeln!(
        ir,
        r#"
define internal i64 @{name}() nounwind #{attr_id} {{
entry:
  %hw = call i64 @getauxval(i64 16)
  %sve_b = and i64 %hw, 4194304
  %has_sve = icmp ne i64 %sve_b, 0
  %sve_m = select i1 %has_sve, i64 {HW_BIT_SVE}, i64 0
  %all = or i64 {HW_BIT_NEON}, %sve_m
  ret i64 %all
}}"#
    );
}

fn emit_linux_riscv64_probe(ir: &mut String, name: &str, attr_id: usize) {
    // AT_HWCAP = 16, HWCAP_ISA_V = 1 << ('V' - 'A') = 1 << 21 = 2097152.
    let _ = writeln!(
        ir,
        r#"
define internal i64 @{name}() nounwind #{attr_id} {{
entry:
  %hw = call i64 @getauxval(i64 16)
  %v_b = and i64 %hw, 2097152
  %has_v = icmp ne i64 %v_b, 0
  %res = select i1 %has_v, i64 {HW_BIT_RVV}, i64 0
  ret i64 %res
}}"#
    );
}

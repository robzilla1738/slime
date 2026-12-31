//! Compare equivalent Windows and Linux SIMD tiers across the two native CPU families.
use slime_llvm::simd::vec_elem::SimdIsa::{Avx2, Avx512F, Neon, Scalar, Sse2};

#[test]
fn windows_dispatch_tiers_keep_their_cpu_features_and_one_unwind_policy() {
    for (windows, linux, tiers) in [
        (
            "x86_64-pc-windows-msvc",
            "x86_64-unknown-linux-gnu",
            &[Scalar, Sse2, Avx2, Avx512F][..],
        ),
        (
            "x86_64-pc-windows-gnu",
            "x86_64-unknown-linux-gnu",
            &[Scalar, Sse2, Avx2, Avx512F],
        ),
        (
            "aarch64-pc-windows-msvc",
            "aarch64-unknown-linux-gnu",
            &[Scalar, Neon],
        ),
    ] {
        for &tier in tiers {
            let reference = tier.llvm_target_attr_group(linux, 17);
            let group = tier.llvm_target_attr_group(windows, 17);
            assert!(!reference.contains("uwtable"), "{reference}");
            assert_eq!(group.matches("uwtable(sync)").count(), 1, "{group}");
            assert_eq!(group.replace(" uwtable(sync)", ""), reference);
        }
    }
}

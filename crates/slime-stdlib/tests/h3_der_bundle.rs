//! Allocates a `Vec<u8>` via `H3DerBundle`, kept outside `std/http.slime` so
//! `v05_stdlib` keeps its zero-alloc check for inline `std/http.slime` tests intact.

use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_stdlib::get_module;
use slime_vm::Vm;

#[test]
fn h3_der_bundle_validates_der_sequence_prefix_and_chain_bounds() {
    let http = get_module("http").expect("missing std/http.slime");
    let src = format!(
        "{}\npub fn check_h3_der_bundle() {{\n\
            let mut bundle = H3DerBundle.new()\n\
            assert bundle.push([0x31u8, 0x00u8]).is_err()\n\
            assert bundle.push([0x30u8]).is_err()\n\
            assert bundle.push([0x30u8, 0x02u8, 0x01u8, 0x02u8]).is_ok()\n\
            assert bundle.push([0x30u8, 0x00u8]).is_ok()\n\
            assert bundle.len() == 2usize && bundle.as_slice().len() == 6usize\n\
            for _ in 2usize..16usize {{\n\
                assert bundle.push([0x30u8, 0x00u8]).is_ok()\n\
            }}\n\
            assert bundle.push([0x30u8, 0x00u8]).is_err()\n\
        }}\n",
        http.source()
    );
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut mir = compile_to_mir_for_target("http_h3_der_bundle", &src, BuildProfile::Dev, width)
            .unwrap_or_else(|e| panic!("failed to lower on {width:?}: {e:?}"));
        verify_all(&mut mir).unwrap_or_else(|e| panic!("MIR invalid on {width:?}: {e:?}"));
        let mut vm = Vm::new(&mir);
        vm.call_by_name("check_h3_der_bundle", Vec::new())
            .unwrap_or_else(|e| panic!("check_h3_der_bundle ({width:?}) failed: {e}"));
    }
}

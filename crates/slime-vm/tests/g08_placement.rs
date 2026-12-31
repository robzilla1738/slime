//! Horizon pricing and single-dispatch controls for G08.
use slime_mir::graph::placement::*;
use slime_mir::graph::{ComputeGraph, DeviceCapabilities};
use slime_mir::Module;
use slime_vm::compute_placement::{DispatchError, Mode, Placement};

const KEY: Profile = Profile {
    compiler: 4,
    kernel: 7,
    machine: 11,
    elements: 100_003,
};
const CPU: Route = Route::Scalar;
const GPU: Route = Route::Gpu(0);

fn routes() -> Vec<Candidate> {
    vec![
        Candidate {
            route: CPU,
            device: DeviceCapabilities::scalar(),
            estimate: Cost {
                compute_ns: 400,
                ..Cost::default()
            },
        },
        Candidate {
            route: GPU,
            device: DeviceCapabilities::metal_apple(),
            estimate: Cost {
                compile_ns: 10_000,
                upload_ns: 20_000,
                compute_ns: 80,
                download_ns: 10,
                sync_ns: 10,
                ..Cost::default()
            },
        },
    ]
}

#[test]
fn fixed_setup_and_retained_upload_change_the_break_even_horizon() {
    let mut placement = Placement::new(
        &ComputeGraph::new("prices"),
        &Module::new("model"),
        KEY,
        routes(),
    )
    .expect("legal CPU and GPU");
    for calls in [1, 8, 38] {
        let burst = Burst {
            calls,
            reuse_inputs: true,
        };
        let choice = placement.choose(burst, Mode::Auto).expect("scalar");
        assert_eq!(choice.route, CPU);
        assert_eq!(choice.total_ns, 400 * u128::from(calls));
    }
    let long = Burst {
        calls: 1_000,
        reuse_inputs: true,
    };
    let winner = placement.choose(long, Mode::Auto).expect("amortized Metal");
    assert_eq!(winner.route, GPU);
    assert_eq!(winner.total_ns, 130_000);
    assert_eq!(
        placement
            .choose(
                Burst {
                    reuse_inputs: false,
                    ..long
                },
                Mode::Auto
            )
            .expect("changing inputs")
            .route,
        CPU
    );
    let mut calls = 0;
    let failure = placement.run(long, Mode::Force(GPU), |route, _plan| {
        calls += 1;
        assert_eq!(route, GPU);
        Err::<((), Cost), _>("device lost")
    });
    assert!(matches!(
        failure,
        Err(DispatchError::Backend("device lost"))
    ));
    assert_eq!(calls, 1);
}

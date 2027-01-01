//! Race-checker cost must stay polynomial in loop nesting and helper-call depth.
//!
//! Each loop is checked for two iterations and each helper call re-walks its callee,
//! so a naive walk costs `(calls per body * 2)^depth`. These kernels would need about
//! a billion walks without reuse; they must finish well inside the watchdog, and the
//! same shapes with a real race buried at the bottom must still be rejected.

use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use slime_gpu::{
    validate_compute_races, GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuError,
    GpuErrorKind, GpuExpr, GpuFuncId, GpuFunction, GpuGlobalId, GpuGlobalVar, GpuIoBinding,
    GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuReturn, GpuStage, GpuStmt, GpuType,
};

const WATCHDOG: Duration = Duration::from_secs(60);
/// Deepest helper chain the checker accepts (it refuses call stacks of 16 or more).
const CALL_DEPTH: usize = 15;
const LOOP_DEPTH: usize = 30;

fn global(
    m: &mut GpuModule,
    name: &str,
    binding: u32,
    space: GpuAddressSpace,
    ty: GpuType,
) -> GpuGlobalId {
    m.add_global(GpuGlobalVar {
        name: name.into(),
        group: 0,
        binding,
        space,
        ty,
        source_table: None,
        source_column: None,
    })
}

fn builtin(name: &str, b: GpuBuiltin) -> GpuParam {
    GpuParam {
        mutable: false,
        name: name.into(),
        ty: GpuType::vec3u(),
        binding: Some(GpuIoBinding::Builtin(b)),
    }
}

fn lane_x(param: u32) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(GpuExpr::Param(param)),
        components: vec![0],
    }
}

fn u32_lit(v: u32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::U32(v))
}

fn load(g: GpuGlobalId, idx: GpuExpr) -> GpuExpr {
    GpuExpr::Index {
        base: Box::new(GpuExpr::Global(g)),
        index: Box::new(idx),
    }
}

fn store(g: GpuGlobalId, idx: GpuExpr, value: GpuExpr) -> GpuStmt {
    GpuStmt::Assign {
        target: GpuPlace::global(g).index(idx),
        value,
    }
}

fn add(lhs: GpuExpr, rhs: GpuExpr) -> GpuExpr {
    GpuExpr::Binary {
        op: GpuBinaryOp::Add,
        lhs: Box::new(lhs),
        rhs: Box::new(rhs),
    }
}

fn one_iteration_loop(body: Vec<GpuStmt>) -> GpuStmt {
    let mut body = body;
    body.push(GpuStmt::Break);
    GpuStmt::Loop {
        body,
        continuing: Vec::new(),
    }
}

fn function(
    name: &str,
    params: Vec<GpuParam>,
    stage: Option<GpuStage>,
    body: Vec<GpuStmt>,
) -> GpuFunction {
    GpuFunction {
        name: name.into(),
        params,
        ret: GpuReturn {
            ty: GpuType::Unit,
            binding: None,
        },
        stage,
        workgroup_size: stage.map(|_| [64, 1, 1]),
        body,
    }
}

/// `h0(i)` runs `leaf`; every `hk(i)` calls `h(k-1)(i)` twice inside a loop; the compute
/// entry calls the top helper with `gid.x`.
fn helper_chain(leaf: impl FnOnce(GpuGlobalId) -> Vec<GpuStmt>) -> GpuModule {
    let mut m = GpuModule::new("race_helper_chain");
    let out = global(
        &mut m,
        "out",
        0,
        GpuAddressSpace::StorageReadWrite,
        GpuType::RuntimeArray {
            elem: Box::new(GpuType::u32()),
        },
    );
    let index_param = || GpuParam {
        mutable: false,
        name: "i".into(),
        ty: GpuType::u32(),
        binding: None,
    };
    let mut callee: GpuFuncId =
        m.add_function(function("h0", vec![index_param()], None, leaf(out)));
    for depth in 1..CALL_DEPTH {
        let call = || {
            GpuStmt::Expr(GpuExpr::Call {
                func: callee,
                args: vec![GpuExpr::Param(0)],
            })
        };
        callee = m.add_function(function(
            &format!("h{depth}"),
            vec![index_param()],
            None,
            vec![one_iteration_loop(vec![call(), call()])],
        ));
    }
    m.add_function(function(
        "k",
        vec![builtin("gid", GpuBuiltin::GlobalInvocationId)],
        Some(GpuStage::Compute),
        vec![GpuStmt::Expr(GpuExpr::Call {
            func: callee,
            args: vec![lane_x(0)],
        })],
    ));
    m
}

/// `LOOP_DEPTH` nested loops in the compute entry around a workgroup exchange:
/// `v = wg[lid.x + 1]; barrier; wg[lid.x] = v`, optionally followed by a trailing barrier.
fn nested_exchange(trailing_barrier: bool) -> GpuModule {
    let mut m = GpuModule::new("race_nested_loops");
    let wg = global(
        &mut m,
        "wg",
        0,
        GpuAddressSpace::WorkGroup,
        GpuType::Array {
            elem: Box::new(GpuType::u32()),
            len: 65,
        },
    );
    let barrier = || GpuStmt::Barrier {
        barrier: GpuBarrier::WorkGroup,
        span: None,
    };
    let mut body = vec![
        GpuStmt::Let {
            id: 1,
            name: "v".into(),
            ty: GpuType::u32(),
            mutable: false,
            init: load(wg, add(lane_x(0), u32_lit(1))),
        },
        barrier(),
        store(wg, lane_x(0), GpuExpr::Local(1)),
    ];
    if trailing_barrier {
        body.push(barrier());
    }
    for _ in 0..LOOP_DEPTH {
        body = vec![one_iteration_loop(body)];
    }
    m.add_function(function(
        "k",
        vec![builtin("lid", GpuBuiltin::LocalInvocationId)],
        Some(GpuStage::Compute),
        body,
    ));
    m
}

fn check_within_watchdog(label: &'static str, m: GpuModule) -> Result<(), GpuError> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(validate_compute_races(&m));
    });
    rx.recv_timeout(WATCHDOG).unwrap_or_else(|_| {
        panic!("{label}: race check did not finish within {WATCHDOG:?} (exponential walk)")
    })
}

fn assert_race(label: &'static str, m: GpuModule) {
    let res = check_within_watchdog(label, m);
    assert!(
        matches!(&res, Err(e) if e.kind == GpuErrorKind::DataRace),
        "{label}: expected E_GPU_DATA_RACE, got {res:?}"
    );
}

#[test]
fn deep_helper_chain_in_loops_is_checked_quickly() {
    let safe = helper_chain(|out| {
        vec![store(
            out,
            GpuExpr::Param(0),
            add(load(out, GpuExpr::Param(0)), u32_lit(1)),
        )]
    });
    check_within_watchdog("out[i] += 1 under 15 nested helpers", safe)
        .expect("same-thread accesses are race free");
}

#[test]
fn deep_helper_chain_still_rejects_a_colliding_write() {
    assert_race(
        "out[0] = i under 15 nested helpers",
        helper_chain(|out| vec![store(out, u32_lit(0), GpuExpr::Param(0))]),
    );
}

#[test]
fn deeply_nested_loops_are_checked_quickly() {
    check_within_watchdog(
        "exchange with trailing barrier under 30 loops",
        nested_exchange(true),
    )
    .expect("a trailing barrier separates iterations");
}

#[test]
fn deeply_nested_loops_still_reject_a_missing_trailing_barrier() {
    assert_race(
        "exchange without trailing barrier under 30 loops",
        nested_exchange(false),
    );
}

#[test]
fn repeated_helper_checks_distinguish_lane_and_constant_arguments() {
    let mut module = helper_chain(|out| vec![store(out, GpuExpr::Param(0), u32_lit(1))]);
    let kernel = module.functions.last_mut().expect("entry");
    let GpuStmt::Expr(GpuExpr::Call { func, .. }) = kernel.body[0] else {
        panic!("expected helper call");
    };
    // The last two calls have the same incoming epoch and different indices.
    for index in [lane_x(0), u32_lit(0)] {
        kernel.body.push(GpuStmt::Expr(GpuExpr::Call {
            func,
            args: vec![index],
        }));
    }
    assert_race("same helper, different argument", module);
}

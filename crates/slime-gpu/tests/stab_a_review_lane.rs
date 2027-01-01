//! A helper may reuse its write proof only for a compatible set of active lanes.

use slime_gpu::{
    validate_compute_races, GpuAddressSpace, GpuBarrier, GpuBinaryOp, GpuBuiltin, GpuExpr,
    GpuFunction, GpuGlobalVar, GpuIoBinding, GpuLiteral, GpuModule, GpuParam, GpuPlace, GpuReturn,
    GpuStage, GpuStmt, GpuType,
};

#[test]
fn helper_proof_depends_on_the_calling_lane_after_a_barrier() {
    let mut module = GpuModule::new("lane_guard");
    let tile = module.add_global(GpuGlobalVar {
        name: "tile".into(),
        group: 0,
        binding: 0,
        space: GpuAddressSpace::WorkGroup,
        ty: GpuType::Array {
            elem: Box::new(GpuType::u32()),
            len: 1,
        },
        source_table: None,
        source_column: None,
    });
    let unit = GpuReturn {
        ty: GpuType::Unit,
        binding: None,
    };
    let zero = GpuExpr::Literal(GpuLiteral::U32(0));
    let helper = module.add_function(GpuFunction {
        name: "clear".into(),
        params: vec![],
        ret: unit.clone(),
        stage: None,
        workgroup_size: None,
        body: vec![GpuStmt::Assign {
            target: GpuPlace::global(tile).index(zero.clone()),
            value: zero.clone(),
        }],
    });
    let clear = GpuStmt::Expr(GpuExpr::Call {
        func: helper,
        args: vec![],
    });
    let guarded = GpuStmt::If {
        cond: GpuExpr::Binary {
            op: GpuBinaryOp::Eq,
            lhs: Box::new(GpuExpr::Param(0)),
            rhs: Box::new(zero),
        },
        then_body: vec![clear.clone()],
        else_body: vec![],
    };
    let mut kernel = GpuFunction {
        name: "reset".into(),
        params: vec![GpuParam {
            mutable: false,
            name: "lane".into(),
            ty: GpuType::u32(),
            binding: Some(GpuIoBinding::Builtin(GpuBuiltin::LocalInvocationIndex)),
        }],
        ret: unit,
        stage: Some(GpuStage::Compute),
        workgroup_size: Some([32, 1, 1]),
        body: vec![
            guarded.clone(),
            GpuStmt::barrier(GpuBarrier::WorkGroup),
            guarded,
        ],
    };
    let mut safe = module.clone();
    safe.add_function(kernel.clone());
    validate_compute_races(&safe).expect("only lane zero writes in each epoch");

    kernel.body[2] = clear;
    module.add_function(kernel);
    let error = validate_compute_races(&module).expect_err("32 lanes now write tile[0]");
    assert_eq!(error.code(), Some("E_GPU_DATA_RACE"));
}

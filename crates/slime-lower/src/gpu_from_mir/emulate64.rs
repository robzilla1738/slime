//! Pure 32-bit `vec2<u32>` emulation helpers for 64-bit integers and `f64`, plus IR builders.

use slime_gpu::{
    GpuBinaryOp, GpuExpr, GpuFuncId, GpuFunction, GpuLiteral, GpuMathFn, GpuParam, GpuPlace,
    GpuReturn, GpuScalar, GpuStmt, GpuStructDef, GpuStructField, GpuStructId, GpuType, GpuUnaryOp,
    GpuVecSize,
};

use super::MirGpuLowerer;

impl<'a> MirGpuLowerer<'a> {
    fn ensure_div_rem_struct(&mut self) -> GpuStructId {
        if let Some(id) = self.div_rem_struct {
            return id;
        }
        let id = self.module.add_struct(GpuStructDef {
            name: "__slime_u64_qr".into(),
            fields: vec![
                GpuStructField {
                    name: "q".into(),
                    ty: GpuType::vec2u(),
                    binding: None,
                },
                GpuStructField {
                    name: "r".into(),
                    ty: GpuType::vec2u(),
                    binding: None,
                },
            ],
            is_copy: true,
        });
        self.div_rem_struct = Some(id);
        id
    }

    pub(super) fn call_helper(&mut self, name: &'static str, args: Vec<GpuExpr>) -> GpuExpr {
        let fid = self.ensure_helper(name);
        GpuExpr::Call { func: fid, args }
    }

    fn ensure_helper(&mut self, name: &'static str) -> GpuFuncId {
        if let Some(&id) = self.helpers.get(name) {
            return id;
        }
        let id = match name {
            "u64_add" => self.add_u64_bin_fn(
                "__slime_u64_add",
                vec![
                    let_u32(0, "lo", uadd(px(0), px(1))),
                    let_u32(1, "c", sel(lt(l(0), px(0)), u32l(1), u32l(0))),
                    ret(v2u(l(0), uadd(uadd(py(0), py(1)), l(1)))),
                ],
            ),
            "u64_sub" => self.add_u64_bin_fn(
                "__slime_u64_sub",
                vec![
                    let_u32(0, "lo", usub(px(0), px(1))),
                    let_u32(1, "b", sel(lt(px(0), px(1)), u32l(1), u32l(0))),
                    ret(v2u(l(0), usub(usub(py(0), py(1)), l(1)))),
                ],
            ),
            "u64_neg" => {
                let sub = self.ensure_helper("u64_sub");
                self.add_fn("__slime_u64_neg", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
                    ret(GpuExpr::Call { func: sub, args: vec![u64_lit(0), p(0)] }),
                ])
            }
            "u64_mul" => self.add_u64_bin_fn(
                "__slime_u64_mul",
                vec![
                    let_u32(0, "a0", band(px(0), u32l(0xffff))),
                    let_u32(1, "a1", shr(px(0), u32l(16))),
                    let_u32(2, "b0", band(px(1), u32l(0xffff))),
                    let_u32(3, "b1", shr(px(1), u32l(16))),
                    let_u32(4, "p00", umul(l(0), l(2))),
                    let_u32(5, "p01", umul(l(0), l(3))),
                    let_u32(6, "p10", umul(l(1), l(2))),
                    let_u32(7, "p11", umul(l(1), l(3))),
                    let_u32(8, "mid", uadd(uadd(shr(l(4), u32l(16)), band(l(5), u32l(0xffff))), band(l(6), u32l(0xffff)))),
                    let_u32(9, "lo", bor(band(l(4), u32l(0xffff)), shl(band(l(8), u32l(0xffff)), u32l(16)))),
                    let_u32(10, "hi", uadd(uadd(uadd(uadd(uadd(l(7), shr(l(5), u32l(16))), shr(l(6), u32l(16))), shr(l(8), u32l(16))), umul(px(0), py(1))), umul(py(0), px(1)))),
                    ret(v2u(l(9), l(10))),
                ],
            ),
            "u64_eq" => self.add_fn(
                "__slime_u64_eq",
                vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())],
                GpuType::bool(),
                vec![ret(band_bool(eq(px(0), px(1)), eq(py(0), py(1))))],
            ),
            "u64_lt" => self.add_fn(
                "__slime_u64_lt",
                vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())],
                GpuType::bool(),
                vec![ret(bor_bool(lt(py(0), py(1)), band_bool(eq(py(0), py(1)), lt(px(0), px(1)))))],
            ),
            "i64_lt" => self.add_fn(
                "__slime_i64_lt",
                vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())],
                GpuType::bool(),
                vec![ret(bor_bool(
                    lt(bitcast_i32(py(0)), bitcast_i32(py(1))),
                    band_bool(eq(py(0), py(1)), lt(px(0), px(1))),
                ))],
            ),
            "u64_shl" => self.add_fn(
                "__slime_u64_shl",
                vec![param("a", GpuType::vec2u()), param("s", GpuType::u32())],
                GpuType::vec2u(),
                vec![
                    GpuStmt::If {
                        cond: eq(p(1), u32l(0)),
                        then_body: vec![ret(p(0))],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: lt(p(1), u32l(32)),
                        then_body: vec![ret(v2u(
                            shl(px(0), p(1)),
                            bor(shl(py(0), p(1)), shr(px(0), usub(u32l(32), p(1)))),
                        ))],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: lt(p(1), u32l(64)),
                        then_body: vec![ret(v2u(u32l(0), shl(px(0), usub(p(1), u32l(32)))))],
                        else_body: vec![],
                    },
                    ret(u64_lit(0)),
                ],
            ),
            "u64_shr" => self.add_fn(
                "__slime_u64_shr",
                vec![param("a", GpuType::vec2u()), param("s", GpuType::u32())],
                GpuType::vec2u(),
                vec![
                    GpuStmt::If {
                        cond: eq(p(1), u32l(0)),
                        then_body: vec![ret(p(0))],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: lt(p(1), u32l(32)),
                        then_body: vec![ret(v2u(
                            bor(shr(px(0), p(1)), shl(py(0), usub(u32l(32), p(1)))),
                            shr(py(0), p(1)),
                        ))],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: lt(p(1), u32l(64)),
                        then_body: vec![ret(v2u(shr(py(0), usub(p(1), u32l(32))), u32l(0)))],
                        else_body: vec![],
                    },
                    ret(u64_lit(0)),
                ],
            ),
            "i64_shr" => self.add_fn(
                "__slime_i64_shr",
                vec![param("a", GpuType::vec2u()), param("s", GpuType::u32())],
                GpuType::vec2u(),
                vec![
                    let_u32(0, "fill", sel(ne(band(py(0), u32l(0x8000_0000)), u32l(0)), u32l(0xffff_ffff), u32l(0))),
                    GpuStmt::If {
                        cond: eq(p(1), u32l(0)),
                        then_body: vec![ret(p(0))],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: lt(p(1), u32l(32)),
                        then_body: vec![ret(v2u(
                            bor(shr(px(0), p(1)), shl(py(0), usub(u32l(32), p(1)))),
                            bor(shr(py(0), p(1)), shl(l(0), usub(u32l(32), p(1)))),
                        ))],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: eq(p(1), u32l(32)),
                        then_body: vec![ret(v2u(py(0), l(0)))],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: lt(p(1), u32l(64)),
                        then_body: vec![
                            let_u32(1, "k", usub(p(1), u32l(32))),
                            ret(v2u(bor(shr(py(0), l(1)), shl(l(0), usub(u32l(32), l(1)))), l(0))),
                        ],
                        else_body: vec![],
                    },
                    ret(v2u(l(0), l(0))),
                ],
            ),
            "u64_count_ones" => self.add_fn(
                "__slime_u64_popcnt",
                vec![param("a", GpuType::vec2u())],
                GpuType::u32(),
                vec![ret(uadd(
                    GpuExpr::Math { func: GpuMathFn::CountOnes, args: vec![px(0)] },
                    GpuExpr::Math { func: GpuMathFn::CountOnes, args: vec![py(0)] },
                ))],
            ),
            "u64_clz" => self.add_fn(
                "__slime_u64_clz",
                vec![param("a", GpuType::vec2u())],
                GpuType::u32(),
                vec![ret(sel(
                    ne(py(0), u32l(0)),
                    GpuExpr::Math { func: GpuMathFn::LeadingZeros, args: vec![py(0)] },
                    uadd(u32l(32), GpuExpr::Math { func: GpuMathFn::LeadingZeros, args: vec![px(0)] }),
                ))],
            ),
            "u64_ctz" => self.add_fn(
                "__slime_u64_ctz",
                vec![param("a", GpuType::vec2u())],
                GpuType::u32(),
                vec![ret(sel(
                    ne(px(0), u32l(0)),
                    GpuExpr::Math { func: GpuMathFn::TrailingZeros, args: vec![px(0)] },
                    uadd(u32l(32), GpuExpr::Math { func: GpuMathFn::TrailingZeros, args: vec![py(0)] }),
                ))],
            ),
            "u64_div_rem" => {
                let qr = self.ensure_div_rem_struct();
                let u_lt = self.ensure_helper("u64_lt");
                let u_sub = self.ensure_helper("u64_sub");
                let u_shl = self.ensure_helper("u64_shl");
                let u_shr = self.ensure_helper("u64_shr");
                self.add_fn(
                    "__slime_u64_div_rem",
                    vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())],
                    GpuType::Struct(qr),
                    vec![
                        let_v2u_mut(0, "q", u64_lit(0)),
                        let_v2u_mut(1, "r", u64_lit(0)),
                        let_u32_mut(2, "i", u32l(64)),
                        GpuStmt::Loop {
                            body: vec![
                                GpuStmt::If {
                                    cond: eq(l(2), u32l(0)),
                                    then_body: vec![GpuStmt::Break],
                                    else_body: vec![],
                                },
                                GpuStmt::Assign {
                                    target: GpuPlace::local(2),
                                    value: usub(l(2), u32l(1)),
                                },
                                let_u32(3, "bit", band(GpuExpr::Swizzle {
                                    base: Box::new(GpuExpr::Call { func: u_shr, args: vec![p(0), l(2)] }),
                                    components: vec![0],
                                }, u32l(1))),
                                GpuStmt::Assign {
                                    target: GpuPlace::local(1),
                                    value: GpuExpr::Call { func: u_shl, args: vec![l(1), u32l(1)] },
                                },
                                GpuStmt::Assign {
                                    target: GpuPlace::local(1),
                                    value: v2u(bor(GpuExpr::Swizzle { base: Box::new(l(1)), components: vec![0] }, l(3)), GpuExpr::Swizzle { base: Box::new(l(1)), components: vec![1] }),
                                },
                                GpuStmt::If {
                                    cond: not(GpuExpr::Call { func: u_lt, args: vec![l(1), p(1)] }),
                                    then_body: vec![
                                        GpuStmt::Assign {
                                            target: GpuPlace::local(1),
                                            value: GpuExpr::Call { func: u_sub, args: vec![l(1), p(1)] },
                                        },
                                        GpuStmt::Assign {
                                            target: GpuPlace::local(0),
                                            value: bor_v2u(l(0), GpuExpr::Call { func: u_shl, args: vec![u64_lit(1), l(2)] }),
                                        },
                                    ],
                                    else_body: vec![],
                                },
                            ],
                            continuing: vec![],
                        },
                        ret(GpuExpr::StructCompose { struct_id: qr, args: vec![l(0), l(1)] }),
                    ],
                )
            }
            "u64_div" => {
                let dr = self.ensure_helper("u64_div_rem");
                self.add_u64_bin_fn("__slime_u64_div", vec![
                    ret(GpuExpr::Field { base: Box::new(GpuExpr::Call { func: dr, args: vec![p(0), p(1)] }), index: 0 }),
                ])
            }
            "u64_rem" => {
                let dr = self.ensure_helper("u64_div_rem");
                self.add_u64_bin_fn("__slime_u64_rem", vec![
                    ret(GpuExpr::Field { base: Box::new(GpuExpr::Call { func: dr, args: vec![p(0), p(1)] }), index: 1 }),
                ])
            }
            "i64_div" | "i64_rem" => {
                let is_div = name == "i64_div";
                let dr = self.ensure_helper("u64_div_rem");
                let neg = self.ensure_helper("u64_neg");
                self.add_u64_bin_fn(if is_div { "__slime_i64_div" } else { "__slime_i64_rem" }, vec![
                    let_bool(0, "na", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    let_bool(1, "nb", ne(band(py(1), u32l(0x8000_0000)), u32l(0))),
                    let_v2u(2, "ua", sel(l(0), GpuExpr::Call { func: neg, args: vec![p(0)] }, p(0))),
                    let_v2u(3, "ub", sel(l(1), GpuExpr::Call { func: neg, args: vec![p(1)] }, p(1))),
                    let_v2u(4, "raw", GpuExpr::Field { base: Box::new(GpuExpr::Call { func: dr, args: vec![l(2), l(3)] }), index: if is_div { 0 } else { 1 } }),
                    let_bool(5, "neg_out", if is_div { ne_bool(l(0), l(1)) } else { l(0) }),
                    ret(sel(l(5), GpuExpr::Call { func: neg, args: vec![l(4)] }, l(4))),
                ])
            }
            "u64_to_f32" => {
                let clz = self.ensure_helper("u64_clz");
                let shl64 = self.ensure_helper("u64_shl");
                self.add_fn("__slime_u64_to_f32", vec![param("a", GpuType::vec2u())], GpuType::f32(), vec![
                    GpuStmt::If { cond: eq(bor(px(0), py(0)), u32l(0)), then_body: vec![ret(GpuExpr::Literal(GpuLiteral::F32(0.0)))], else_body: vec![] },
                    let_u32(0, "lz", GpuExpr::Call { func: clz, args: vec![p(0)] }),
                    let_u32(1, "exp", uadd(usub(u32l(63), l(0)), u32l(127))),
                    let_v2u(2, "norm", GpuExpr::Call { func: shl64, args: vec![p(0), l(0)] }),
                    let_u32(3, "hi", v2y(l(2))),
                    let_u32(4, "lo", v2x(l(2))),
                    let_u32(5, "sig", band(shr(l(3), u32l(8)), u32l(0x007f_ffff))),
                    let_u32(6, "rb", band(shr(l(3), u32l(7)), u32l(1))),
                    let_u32(7, "st", sel(ne(bor(band(l(3), u32l(0x7f)), l(4)), u32l(0)), u32l(1), u32l(0))),
                    let_u32(8, "inc", sel(band_bool(eq(l(6), u32l(1)), bor_bool(eq(l(7), u32l(1)), eq(band(l(5), u32l(1)), u32l(1)))), u32l(1), u32l(0))),
                    ret(GpuExpr::Bitcast { expr: Box::new(uadd(bor(shl(l(1), u32l(23)), l(5)), l(8))), to: GpuScalar::F32 }),
                ])
            }
            "i64_to_f32" => {
                let neg = self.ensure_helper("u64_neg");
                let u2f = self.ensure_helper("u64_to_f32");
                self.add_fn("__slime_i64_to_f32", vec![param("a", GpuType::vec2u())], GpuType::f32(), vec![
                    let_bool(0, "is_neg", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    let_v2u(1, "mag", sel(l(0), GpuExpr::Call { func: neg, args: vec![p(0)] }, p(0))),
                    let_f32(2, "fv", GpuExpr::Call { func: u2f, args: vec![l(1)] }),
                    ret(sel(l(0), GpuExpr::Unary { op: GpuUnaryOp::Neg, expr: Box::new(l(2)) }, l(2))),
                ])
            }
            "f64_neg" => self.add_fn("__slime_f64_neg", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
                ret(v2u(px(0), bxor(py(0), u32l(0x8000_0000)))),
            ]),
            "f64_abs" => self.add_fn("__slime_f64_abs", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
                ret(v2u(px(0), band(py(0), u32l(0x7fff_ffff)))),
            ]),
            "f64_eq" => self.add_fn(
                "__slime_f64_eq",
                vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())],
                GpuType::bool(),
                vec![
                    let_bool(0, "nan_a", f64_is_nan_expr(p(0))),
                    let_bool(1, "nan_b", f64_is_nan_expr(p(1))),
                    GpuStmt::If { cond: bor_bool(l(0), l(1)), then_body: vec![ret(GpuExpr::Literal(GpuLiteral::Bool(false)))], else_body: vec![] },
                    let_bool(2, "za", eq(bor(band(py(0), u32l(0x7fff_ffff)), px(0)), u32l(0))),
                    let_bool(3, "zb", eq(bor(band(py(1), u32l(0x7fff_ffff)), px(1)), u32l(0))),
                    GpuStmt::If { cond: band_bool(l(2), l(3)), then_body: vec![ret(GpuExpr::Literal(GpuLiteral::Bool(true)))], else_body: vec![] },
                    ret(band_bool(eq(px(0), px(1)), eq(py(0), py(1)))),
                ],
            ),
            "f64_lt" => self.add_fn(
                "__slime_f64_lt",
                vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())],
                GpuType::bool(),
                vec![
                    GpuStmt::If { cond: bor_bool(f64_is_nan_expr(p(0)), f64_is_nan_expr(p(1))), then_body: vec![ret(GpuExpr::Literal(GpuLiteral::Bool(false)))], else_body: vec![] },
                    let_bool(0, "za", eq(bor(band(py(0), u32l(0x7fff_ffff)), px(0)), u32l(0))),
                    let_bool(1, "zb", eq(bor(band(py(1), u32l(0x7fff_ffff)), px(1)), u32l(0))),
                    GpuStmt::If { cond: band_bool(l(0), l(1)), then_body: vec![ret(GpuExpr::Literal(GpuLiteral::Bool(false)))], else_body: vec![] },
                    let_bool(2, "sa", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    let_bool(3, "sb", ne(band(py(1), u32l(0x8000_0000)), u32l(0))),
                    GpuStmt::If { cond: ne_bool(l(2), l(3)), then_body: vec![ret(l(2))], else_body: vec![] },
                    let_u32(4, "ahi", band(py(0), u32l(0x7fff_ffff))),
                    let_u32(5, "bhi", band(py(1), u32l(0x7fff_ffff))),
                    let_bool(6, "mag_lt", bor_bool(lt(l(4), l(5)), band_bool(eq(l(4), l(5)), lt(px(0), px(1))))),
                    let_bool(7, "mag_gt", bor_bool(lt(l(5), l(4)), band_bool(eq(l(4), l(5)), lt(px(1), px(0))))),
                    ret(sel(l(2), l(7), l(6))),
                ],
            ),
            "f64_le" => {
                let feq = self.ensure_helper("f64_eq");
                let flt = self.ensure_helper("f64_lt");
                self.add_fn("__slime_f64_le", vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())], GpuType::bool(), vec![
                    ret(bor_bool(GpuExpr::Call { func: flt, args: vec![p(0), p(1)] }, GpuExpr::Call { func: feq, args: vec![p(0), p(1)] })),
                ])
            }
            "f64_min" => {
                let flt = self.ensure_helper("f64_lt");
                self.add_u64_bin_fn("__slime_f64_min", vec![
                    GpuStmt::If { cond: f64_is_nan_expr(p(0)), then_body: vec![ret(p(1))], else_body: vec![] },
                    GpuStmt::If { cond: f64_is_nan_expr(p(1)), then_body: vec![ret(p(0))], else_body: vec![] },
                    let_bool(0, "za", eq(bor(band(py(0), u32l(0x7fff_ffff)), px(0)), u32l(0))),
                    let_bool(1, "zb", eq(bor(band(py(1), u32l(0x7fff_ffff)), px(1)), u32l(0))),
                    GpuStmt::If { cond: band_bool(l(0), l(1)), then_body: vec![ret(v2u(u32l(0), bor(py(0), py(1))))], else_body: vec![] },
                    ret(sel(GpuExpr::Call { func: flt, args: vec![p(0), p(1)] }, p(0), p(1))),
                ])
            }
            "f64_max" => {
                let flt = self.ensure_helper("f64_lt");
                self.add_u64_bin_fn("__slime_f64_max", vec![
                    GpuStmt::If { cond: f64_is_nan_expr(p(0)), then_body: vec![ret(p(1))], else_body: vec![] },
                    GpuStmt::If { cond: f64_is_nan_expr(p(1)), then_body: vec![ret(p(0))], else_body: vec![] },
                    let_bool(0, "za", eq(bor(band(py(0), u32l(0x7fff_ffff)), px(0)), u32l(0))),
                    let_bool(1, "zb", eq(bor(band(py(1), u32l(0x7fff_ffff)), px(1)), u32l(0))),
                    GpuStmt::If { cond: band_bool(l(0), l(1)), then_body: vec![ret(v2u(u32l(0), band(py(0), py(1))))], else_body: vec![] },
                    ret(sel(GpuExpr::Call { func: flt, args: vec![p(1), p(0)] }, p(0), p(1))),
                ])
            }
            "f32_to_f64" => self.add_fn("__slime_f32_to_f64", vec![param("x", GpuType::f32())], GpuType::vec2u(), vec![
                let_u32(0, "bits", GpuExpr::Bitcast { expr: Box::new(p(0)), to: GpuScalar::U32 }),
                let_u32(1, "sign", band(l(0), u32l(0x8000_0000))),
                let_u32(2, "exp", band(shr(l(0), u32l(23)), u32l(0xff))),
                let_u32(3, "mant", band(l(0), u32l(0x007f_ffff))),
                GpuStmt::If {
                    cond: eq(l(2), u32l(0)),
                    then_body: vec![
                        GpuStmt::If { cond: eq(l(3), u32l(0)), then_body: vec![ret(v2u(u32l(0), l(1)))], else_body: vec![] },
                        let_u32_mut(4, "m", l(3)),
                        let_i32_mut(5, "e", i32l(-126)),
                        GpuStmt::Loop {
                            body: vec![
                                GpuStmt::If { cond: ne(band(l(4), u32l(0x0080_0000)), u32l(0)), then_body: vec![GpuStmt::Break], else_body: vec![] },
                                GpuStmt::Assign { target: GpuPlace::local(4), value: shl(l(4), u32l(1)) },
                                GpuStmt::Assign { target: GpuPlace::local(5), value: usub(l(5), i32l(1)) },
                            ],
                            continuing: vec![],
                        },
                        let_u32(6, "m2", band(l(4), u32l(0x007f_ffff))),
                        let_u32(7, "e64", GpuExpr::Bitcast { expr: Box::new(uadd(l(5), i32l(1023))), to: GpuScalar::U32 }),
                        ret(v2u(shl(l(6), u32l(29)), bor(l(1), bor(shl(l(7), u32l(20)), shr(l(6), u32l(3)))))),
                    ],
                    else_body: vec![],
                },
                GpuStmt::If {
                    cond: eq(l(2), u32l(0xff)),
                    then_body: vec![ret(v2u(shl(l(3), u32l(29)), bor(l(1), bor(u32l(0x7ff0_0000), shr(l(3), u32l(3))))))],
                    else_body: vec![],
                },
                let_u32(8, "e64", uadd(usub(l(2), u32l(127)), u32l(1023))),
                ret(v2u(shl(l(3), u32l(29)), bor(l(1), bor(shl(l(8), u32l(20)), shr(l(3), u32l(3)))))),
            ]),
            "f64_to_f32" => {
                let shr64 = self.ensure_helper("u64_shr");
                let shl64 = self.ensure_helper("u64_shl");
                let sub64 = self.ensure_helper("u64_sub");
                self.add_fn("__slime_f64_to_f32", vec![param("a", GpuType::vec2u())], GpuType::f32(), vec![
                    let_u32(0, "sign", band(py(0), u32l(0x8000_0000))),
                    let_u32(1, "exp", band(shr(py(0), u32l(20)), u32l(0x7ff))),
                    let_u32(2, "mhi", band(py(0), u32l(0x000f_ffff))),
                    GpuStmt::If {
                        cond: eq(l(1), u32l(0x7ff)),
                        then_body: vec![
                            let_u32(3, "qnan", sel(ne(bor(l(2), px(0)), u32l(0)), u32l(0x0040_0000), u32l(0))),
                            ret(GpuExpr::Bitcast { expr: Box::new(bor(l(0), bor(u32l(0x7f80_0000), l(3)))), to: GpuScalar::F32 }),
                        ],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: eq(bor(l(1), bor(l(2), px(0))), u32l(0)),
                        then_body: vec![ret(GpuExpr::Bitcast { expr: Box::new(l(0)), to: GpuScalar::F32 })],
                        else_body: vec![],
                    },
                    let_i32(4, "e32", usub(GpuExpr::Bitcast { expr: Box::new(l(1)), to: GpuScalar::I32 }, i32l(1023 - 127))),
                    let_u32(5, "m23", bor(shl(l(2), u32l(3)), shr(px(0), u32l(29)))),
                    let_u32(6, "round_bit", band(shr(px(0), u32l(28)), u32l(1))),
                    let_u32(7, "sticky", sel(ne(band(px(0), u32l(0x0fff_ffff)), u32l(0)), u32l(1), u32l(0))),
                    GpuStmt::If {
                        cond: lt(l(4), i32l(1)),
                        then_body: vec![
                            GpuStmt::If { cond: lt(l(4), i32l(-24)), then_body: vec![ret(GpuExpr::Bitcast { expr: Box::new(l(0)), to: GpuScalar::F32 })], else_body: vec![] },
                            let_v2u(10, "m53", v2u(px(0), bor(l(2), u32l(0x0010_0000)))),
                            let_u32(11, "sh", GpuExpr::Bitcast { expr: Box::new(usub(i32l(30), l(4))), to: GpuScalar::U32 }),
                            let_u32(12, "q", v2x(GpuExpr::Call { func: shr64, args: vec![l(10), l(11)] })),
                            let_u32(13, "rb", band(v2x(GpuExpr::Call { func: shr64, args: vec![l(10), usub(l(11), u32l(1))] }), u32l(1))),
                            let_v2u(14, "mask", GpuExpr::Call { func: sub64, args: vec![GpuExpr::Call { func: shl64, args: vec![u64_lit(1), usub(l(11), u32l(1))] }, u64_lit(1)] }),
                            let_u32(15, "st", sel(ne(bor(band(v2x(l(10)), v2x(l(14))), band(v2y(l(10)), v2y(l(14)))), u32l(0)), u32l(1), u32l(0))),
                            let_u32(16, "inc", sel(band_bool(eq(l(13), u32l(1)), bor_bool(eq(l(15), u32l(1)), eq(band(l(12), u32l(1)), u32l(1)))), u32l(1), u32l(0))),
                            ret(GpuExpr::Bitcast { expr: Box::new(bor(l(0), uadd(l(12), l(16)))), to: GpuScalar::F32 }),
                        ],
                        else_body: vec![],
                    },
                    GpuStmt::If {
                        cond: ge(l(4), i32l(255)),
                        then_body: vec![ret(GpuExpr::Bitcast { expr: Box::new(bor(l(0), u32l(0x7f80_0000))), to: GpuScalar::F32 })],
                        else_body: vec![],
                    },
                    let_u32(8, "inc", sel(band_bool(eq(l(6), u32l(1)), bor_bool(eq(l(7), u32l(1)), eq(band(l(5), u32l(1)), u32l(1)))), u32l(1), u32l(0))),
                    let_u32(9, "out", uadd(bor(l(0), bor(shl(GpuExpr::Bitcast { expr: Box::new(l(4)), to: GpuScalar::U32 }, u32l(23)), l(5))), l(8))),
                    ret(GpuExpr::Bitcast { expr: Box::new(l(9)), to: GpuScalar::F32 }),
                ])
            }
            "u64_to_f64" => {
                let clz = self.ensure_helper("u64_clz");
                let shl64 = self.ensure_helper("u64_shl");
                let shr64 = self.ensure_helper("u64_shr");
                self.add_fn("__slime_u64_to_f64", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
                    GpuStmt::If { cond: eq(bor(px(0), py(0)), u32l(0)), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
                    let_u32(0, "lz", GpuExpr::Call { func: clz, args: vec![p(0)] }),
                    let_u32(1, "exp", uadd(usub(u32l(63), l(0)), u32l(1023))),
                    let_v2u(2, "norm", GpuExpr::Call { func: shl64, args: vec![p(0), l(0)] }),
                    // norm has MSB at bit 63; mantissa is bits 62..11 (shift right 11), round bit 10, sticky bits 9..0.
                    let_v2u(3, "mant", GpuExpr::Call { func: shr64, args: vec![l(2), u32l(11)] }),
                    let_u32(4, "mhi", band(GpuExpr::Swizzle { base: Box::new(l(3)), components: vec![1] }, u32l(0x000f_ffff))),
                    let_u32(5, "mlo", GpuExpr::Swizzle { base: Box::new(l(3)), components: vec![0] }),
                    let_u32(6, "rb", band(shr(GpuExpr::Swizzle { base: Box::new(l(2)), components: vec![0] }, u32l(10)), u32l(1))),
                    let_u32(7, "st", sel(ne(band(GpuExpr::Swizzle { base: Box::new(l(2)), components: vec![0] }, u32l(0x3ff)), u32l(0)), u32l(1), u32l(0))),
                    let_u32(8, "inc", sel(band_bool(eq(l(6), u32l(1)), bor_bool(eq(l(7), u32l(1)), eq(band(l(5), u32l(1)), u32l(1)))), u32l(1), u32l(0))),
                    let_u32(9, "nlo", uadd(l(5), l(8))),
                    let_u32(10, "carry", sel(lt(l(9), l(5)), u32l(1), u32l(0))),
                    let_u32(11, "packed_hi", uadd(bor(shl(l(1), u32l(20)), l(4)), l(10))),
                    ret(v2u(l(9), l(11))),
                ])
            }
            "i64_to_f64" => {
                let neg = self.ensure_helper("u64_neg");
                let u2f = self.ensure_helper("u64_to_f64");
                self.add_fn("__slime_i64_to_f64", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
                    let_bool(0, "is_neg", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    let_v2u(1, "mag", sel(l(0), GpuExpr::Call { func: neg, args: vec![p(0)] }, p(0))),
                    let_v2u(2, "fv", GpuExpr::Call { func: u2f, args: vec![l(1)] }),
                    ret(v2u(
                        GpuExpr::Swizzle { base: Box::new(l(2)), components: vec![0] },
                        bor(GpuExpr::Swizzle { base: Box::new(l(2)), components: vec![1] }, sel(l(0), u32l(0x8000_0000), u32l(0))),
                    )),
                ])
            }
            "f64_to_i64" => {
                let neg = self.ensure_helper("u64_neg");
                let shl64 = self.ensure_helper("u64_shl");
                let shr64 = self.ensure_helper("u64_shr");
                // Trap-free GPU presentation profile: NaN -> 0, out-of-range saturates to i64::MIN/MAX.
                self.add_fn("__slime_f64_to_i64", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
                    GpuStmt::If { cond: f64_is_nan_expr(p(0)), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
                    let_bool(0, "sign", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    let_i32(1, "exp", usub(GpuExpr::Bitcast { expr: Box::new(band(shr(py(0), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }, i32l(1023))),
                    GpuStmt::If { cond: lt(l(1), i32l(0)), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
                    GpuStmt::If {
                        cond: ge(l(1), i32l(63)),
                        then_body: vec![ret(sel(l(0), u64_lit(0x8000_0000_0000_0000), u64_lit(0x7fff_ffff_ffff_ffff)))],
                        else_body: vec![],
                    },
                    let_v2u(2, "mant", v2u(px(0), bor(band(py(0), u32l(0x000f_ffff)), u32l(0x0010_0000)))),
                    let_v2u(3, "mag", GpuExpr::Select {
                        cond: Box::new(lt(l(1), i32l(52))),
                        then_val: Box::new(GpuExpr::Call { func: shr64, args: vec![l(2), GpuExpr::Bitcast { expr: Box::new(usub(i32l(52), l(1))), to: GpuScalar::U32 }] }),
                        else_val: Box::new(GpuExpr::Call { func: shl64, args: vec![l(2), GpuExpr::Bitcast { expr: Box::new(usub(l(1), i32l(52))), to: GpuScalar::U32 }] }),
                    }),
                    ret(sel(l(0), GpuExpr::Call { func: neg, args: vec![l(3)] }, l(3))),
                ])
            }
            "f64_to_u64" => {
                let shl64 = self.ensure_helper("u64_shl");
                let shr64 = self.ensure_helper("u64_shr");
                self.add_fn("__slime_f64_to_u64", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
                    GpuStmt::If { cond: bor_bool(f64_is_nan_expr(p(0)), ne(band(py(0), u32l(0x8000_0000)), u32l(0))), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
                    let_i32(0, "exp", usub(GpuExpr::Bitcast { expr: Box::new(band(shr(py(0), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }, i32l(1023))),
                    GpuStmt::If { cond: lt(l(0), i32l(0)), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
                    GpuStmt::If { cond: ge(l(0), i32l(64)), then_body: vec![ret(u64_lit(u64::MAX))], else_body: vec![] },
                    let_v2u(1, "mant", v2u(px(0), bor(band(py(0), u32l(0x000f_ffff)), u32l(0x0010_0000)))),
                    ret(GpuExpr::Select {
                        cond: Box::new(lt(l(0), i32l(52))),
                        then_val: Box::new(GpuExpr::Call { func: shr64, args: vec![l(1), GpuExpr::Bitcast { expr: Box::new(usub(i32l(52), l(0))), to: GpuScalar::U32 }] }),
                        else_val: Box::new(GpuExpr::Call { func: shl64, args: vec![l(1), GpuExpr::Bitcast { expr: Box::new(usub(l(0), i32l(52))), to: GpuScalar::U32 }] }),
                    }),
                ])
            }
            "i32_sat_add" => self.add_fn("__slime_i32_sat_add", vec![param("a", GpuType::i32()), param("b", GpuType::i32())], GpuType::i32(), vec![
                let_u32(0, "au", GpuExpr::Bitcast { expr: Box::new(p(0)), to: GpuScalar::U32 }),
                let_u32(1, "bu", GpuExpr::Bitcast { expr: Box::new(p(1)), to: GpuScalar::U32 }),
                let_u32(2, "ru", uadd(l(0), l(1))),
                let_bool(3, "ov", ne(band(band(bxor(l(0), l(2)), bxor(l(1), l(2))), u32l(0x8000_0000)), u32l(0))),
                ret(sel(l(3), sel(lt(p(0), i32l(0)), i32l(i32::MIN), i32l(i32::MAX)), bitcast_i32(l(2)))),
            ]),
            "i32_sat_sub" => self.add_fn("__slime_i32_sat_sub", vec![param("a", GpuType::i32()), param("b", GpuType::i32())], GpuType::i32(), vec![
                let_u32(0, "au", GpuExpr::Bitcast { expr: Box::new(p(0)), to: GpuScalar::U32 }),
                let_u32(1, "bu", GpuExpr::Bitcast { expr: Box::new(p(1)), to: GpuScalar::U32 }),
                let_u32(2, "ru", usub(l(0), l(1))),
                let_bool(3, "ov", ne(band(band(bxor(l(0), l(1)), bxor(l(0), l(2))), u32l(0x8000_0000)), u32l(0))),
                ret(sel(l(3), sel(lt(p(0), i32l(0)), i32l(i32::MIN), i32l(i32::MAX)), bitcast_i32(l(2)))),
            ]),
            "u32_sat_add" => self.add_fn("__slime_u32_sat_add", vec![param("a", GpuType::u32()), param("b", GpuType::u32())], GpuType::u32(), vec![
                let_u32(0, "r", uadd(p(0), p(1))),
                ret(sel(lt(l(0), p(0)), u32l(u32::MAX), l(0))),
            ]),
            "u32_sat_sub" => self.add_fn("__slime_u32_sat_sub", vec![param("a", GpuType::u32()), param("b", GpuType::u32())], GpuType::u32(), vec![
                ret(sel(lt(p(0), p(1)), u32l(0), usub(p(0), p(1)))),
            ]),
            "u32_sat_mul" => {
                let u_mul = self.ensure_helper("u64_mul");
                self.add_fn("__slime_u32_sat_mul", vec![param("a", GpuType::u32()), param("b", GpuType::u32())], GpuType::u32(), vec![
                    let_v2u(0, "p", GpuExpr::Call { func: u_mul, args: vec![v2u(p(0), u32l(0)), v2u(p(1), u32l(0))] }),
                    ret(sel(ne(v2y(l(0)), u32l(0)), u32l(u32::MAX), v2x(l(0)))),
                ])
            }
            "i32_sat_mul" => {
                let u_mul = self.ensure_helper("u64_mul");
                let u_lt = self.ensure_helper("u64_lt");
                self.add_fn("__slime_i32_sat_mul", vec![param("a", GpuType::i32()), param("b", GpuType::i32())], GpuType::i32(), vec![
                    let_bool(0, "na", lt(p(0), i32l(0))),
                    let_bool(1, "nb", lt(p(1), i32l(0))),
                    let_u32(2, "ua", sel(l(0), usub(u32l(0), GpuExpr::Bitcast { expr: Box::new(p(0)), to: GpuScalar::U32 }), GpuExpr::Bitcast { expr: Box::new(p(0)), to: GpuScalar::U32 })),
                    let_u32(3, "ub", sel(l(1), usub(u32l(0), GpuExpr::Bitcast { expr: Box::new(p(1)), to: GpuScalar::U32 }), GpuExpr::Bitcast { expr: Box::new(p(1)), to: GpuScalar::U32 })),
                    let_v2u(4, "mag", GpuExpr::Call { func: u_mul, args: vec![v2u(l(2), u32l(0)), v2u(l(3), u32l(0))] }),
                    let_bool(5, "neg", ne_bool(l(0), l(1))),
                    let_v2u(6, "lim", sel(l(5), u64_lit(0x8000_0000), u64_lit(0x7fff_ffff))),
                    GpuStmt::If { cond: GpuExpr::Call { func: u_lt, args: vec![l(6), l(4)] }, then_body: vec![ret(sel(l(5), i32l(i32::MIN), i32l(i32::MAX)))], else_body: vec![] },
                    let_u32(7, "raw", v2x(l(4))),
                    ret(bitcast_i32(sel(l(5), usub(u32l(0), l(7)), l(7)))),
                ])
            }
            "u64_sat_add" => {
                let u_add = self.ensure_helper("u64_add");
                let u_lt = self.ensure_helper("u64_lt");
                self.add_u64_bin_fn("__slime_u64_sat_add", vec![
                    let_v2u(0, "r", GpuExpr::Call { func: u_add, args: vec![p(0), p(1)] }),
                    ret(sel(GpuExpr::Call { func: u_lt, args: vec![l(0), p(0)] }, u64_lit(u64::MAX), l(0))),
                ])
            }
            "u64_sat_sub" => {
                let u_sub = self.ensure_helper("u64_sub");
                let u_lt = self.ensure_helper("u64_lt");
                self.add_u64_bin_fn("__slime_u64_sat_sub", vec![
                    ret(sel(GpuExpr::Call { func: u_lt, args: vec![p(0), p(1)] }, u64_lit(0), GpuExpr::Call { func: u_sub, args: vec![p(0), p(1)] })),
                ])
            }
            "u64_sat_mul" => {
                let u_mul = self.ensure_helper("u64_mul");
                let u_div = self.ensure_helper("u64_div");
                let u_eq = self.ensure_helper("u64_eq");
                self.add_u64_bin_fn("__slime_u64_sat_mul", vec![
                    GpuStmt::If { cond: eq(bor(px(1), py(1)), u32l(0)), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
                    let_v2u(0, "r", GpuExpr::Call { func: u_mul, args: vec![p(0), p(1)] }),
                    let_v2u(1, "chk", GpuExpr::Call { func: u_div, args: vec![l(0), p(1)] }),
                    ret(sel(GpuExpr::Call { func: u_eq, args: vec![l(1), p(0)] }, l(0), u64_lit(u64::MAX))),
                ])
            }
            "i64_sat_add" => {
                let u_add = self.ensure_helper("u64_add");
                self.add_u64_bin_fn("__slime_i64_sat_add", vec![
                    let_v2u(0, "r", GpuExpr::Call { func: u_add, args: vec![p(0), p(1)] }),
                    let_bool(1, "ov", ne(band(band(bxor(py(0), v2y(l(0))), bxor(py(1), v2y(l(0)))), u32l(0x8000_0000)), u32l(0))),
                    let_bool(2, "neg", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    ret(sel(l(1), sel(l(2), u64_lit(0x8000_0000_0000_0000), u64_lit(0x7fff_ffff_ffff_ffff)), l(0))),
                ])
            }
            "i64_sat_sub" => {
                let u_sub = self.ensure_helper("u64_sub");
                self.add_u64_bin_fn("__slime_i64_sat_sub", vec![
                    let_v2u(0, "r", GpuExpr::Call { func: u_sub, args: vec![p(0), p(1)] }),
                    let_bool(1, "ov", ne(band(band(bxor(py(0), py(1)), bxor(py(0), v2y(l(0)))), u32l(0x8000_0000)), u32l(0))),
                    let_bool(2, "neg", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    ret(sel(l(1), sel(l(2), u64_lit(0x8000_0000_0000_0000), u64_lit(0x7fff_ffff_ffff_ffff)), l(0))),
                ])
            }
            "i64_sat_mul" => {
                let u_neg = self.ensure_helper("u64_neg");
                let u_mul = self.ensure_helper("u64_mul");
                let u_div = self.ensure_helper("u64_div");
                let u_lt = self.ensure_helper("u64_lt");
                let u_eq = self.ensure_helper("u64_eq");
                self.add_u64_bin_fn("__slime_i64_sat_mul", vec![
                    GpuStmt::If { cond: bor_bool(eq(bor(px(0), py(0)), u32l(0)), eq(bor(px(1), py(1)), u32l(0))), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
                    let_bool(0, "na", ne(band(py(0), u32l(0x8000_0000)), u32l(0))),
                    let_bool(1, "nb", ne(band(py(1), u32l(0x8000_0000)), u32l(0))),
                    let_v2u(2, "ua", sel(l(0), GpuExpr::Call { func: u_neg, args: vec![p(0)] }, p(0))),
                    let_v2u(3, "ub", sel(l(1), GpuExpr::Call { func: u_neg, args: vec![p(1)] }, p(1))),
                    let_bool(4, "neg", ne_bool(l(0), l(1))),
                    let_v2u(5, "mag", GpuExpr::Call { func: u_mul, args: vec![l(2), l(3)] }),
                    let_v2u(6, "chk", GpuExpr::Call { func: u_div, args: vec![l(5), l(3)] }),
                    let_v2u(7, "lim", sel(l(4), u64_lit(0x8000_0000_0000_0000), u64_lit(0x7fff_ffff_ffff_ffff))),
                    let_bool(8, "ov", bor_bool(not(GpuExpr::Call { func: u_eq, args: vec![l(6), l(2)] }), GpuExpr::Call { func: u_lt, args: vec![l(7), l(5)] })),
                    ret(sel(l(8), l(7), sel(l(4), GpuExpr::Call { func: u_neg, args: vec![l(5)] }, l(5)))),
                ])
            }
            "f64_add" | "f64_sub" => {
                // Delegate sub to add with negated sign bit; add performs exact binary64 round-to-nearest-even.
                let is_sub = name == "f64_sub";
                if is_sub {
                    let fadd = self.ensure_helper("f64_add");
                    self.add_u64_bin_fn("__slime_f64_sub", vec![
                        ret(GpuExpr::Call { func: fadd, args: vec![p(0), v2u(px(1), bxor(py(1), u32l(0x8000_0000)))] }),
                    ])
                } else {
                    self.build_f64_add()
                }
            }
            "f64_pack_sub" => self.build_f64_pack_subnormal(),
            "f64_mul" => self.build_f64_mul(),
            "f64_div" => self.build_f64_div(),
            "f64_sqrt" => self.build_f64_sqrt(),
            "f64_floor" | "f64_ceil" | "f64_round" => self.build_f64_round(name),
            _ => unreachable!("unknown helper {name}"),
        };
        self.helpers.insert(name, id);
        id
    }

    fn build_f64_add(&mut self) -> GpuFuncId {
        let u_add = self.ensure_helper("u64_add");
        let u_sub = self.ensure_helper("u64_sub");
        let u_lt = self.ensure_helper("u64_lt");
        let u_shl = self.ensure_helper("u64_shl");
        let u_shr = self.ensure_helper("u64_shr");
        let clz = self.ensure_helper("u64_clz");
        self.add_u64_bin_fn("__slime_f64_add", vec![
            GpuStmt::If { cond: f64_is_nan_expr(p(0)), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            GpuStmt::If { cond: f64_is_nan_expr(p(1)), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            let_u32(0, "sa", band(py(0), u32l(0x8000_0000))),
            let_u32(1, "sb", band(py(1), u32l(0x8000_0000))),
            let_u32_mut(2, "ea", band(shr(py(0), u32l(20)), u32l(0x7ff))),
            let_u32_mut(3, "eb", band(shr(py(1), u32l(20)), u32l(0x7ff))),
            let_v2u_mut(4, "ma", v2u(px(0), band(py(0), u32l(0x000f_ffff)))),
            let_v2u_mut(5, "mb", v2u(px(1), band(py(1), u32l(0x000f_ffff)))),
            GpuStmt::If {
                cond: eq(l(2), u32l(0x7ff)),
                then_body: vec![
                    GpuStmt::If {
                        cond: band_bool(eq(l(3), u32l(0x7ff)), ne(l(0), l(1))),
                        then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))],
                        else_body: vec![ret(p(0))],
                    }
                ],
                else_body: vec![],
            },
            GpuStmt::If { cond: eq(l(3), u32l(0x7ff)), then_body: vec![ret(p(1))], else_body: vec![] },
            // Check zero operands.
            GpuStmt::If { cond: eq(bor(l(2), bor(v2y(l(4)), v2x(l(4)))), u32l(0)), then_body: vec![ret(p(1))], else_body: vec![] },
            GpuStmt::If { cond: eq(bor(l(3), bor(v2y(l(5)), v2x(l(5)))), u32l(0)), then_body: vec![ret(p(0))], else_body: vec![] },
            // Add implicit leading 1 for normals, adjust subnormal exponent.
            GpuStmt::If { cond: ne(l(2), u32l(0)), then_body: vec![GpuStmt::Assign { target: GpuPlace::local(4), value: v2u(v2x(l(4)), bor(v2y(l(4)), u32l(0x0010_0000))) }], else_body: vec![GpuStmt::Assign { target: GpuPlace::local(2), value: u32l(1) }] },
            GpuStmt::If { cond: ne(l(3), u32l(0)), then_body: vec![GpuStmt::Assign { target: GpuPlace::local(5), value: v2u(v2x(l(5)), bor(v2y(l(5)), u32l(0x0010_0000))) }], else_body: vec![GpuStmt::Assign { target: GpuPlace::local(3), value: u32l(1) }] },
            // Shift left by 3 for guard/round/sticky (56 bits fits cleanly in u64).
            GpuStmt::Assign { target: GpuPlace::local(4), value: GpuExpr::Call { func: u_shl, args: vec![l(4), u32l(3)] } },
            GpuStmt::Assign { target: GpuPlace::local(5), value: GpuExpr::Call { func: u_shl, args: vec![l(5), u32l(3)] } },
            // Ensure (ea, ma) has the larger exponent (or magnitude on equal exp).
            let_u32_mut(6, "rs", l(0)),
            let_bool(7, "swap", bor_bool(lt(l(2), l(3)), band_bool(eq(l(2), l(3)), GpuExpr::Call { func: u_lt, args: vec![l(4), l(5)] }))),
            GpuStmt::If {
                cond: l(7),
                then_body: vec![
                    let_u32(8, "te", l(2)),
                    let_v2u(9, "tm", l(4)),
                    GpuStmt::Assign { target: GpuPlace::local(2), value: l(3) },
                    GpuStmt::Assign { target: GpuPlace::local(4), value: l(5) },
                    GpuStmt::Assign { target: GpuPlace::local(3), value: l(8) },
                    GpuStmt::Assign { target: GpuPlace::local(5), value: l(9) },
                    GpuStmt::Assign { target: GpuPlace::local(6), value: l(1) },
                ],
                else_body: vec![],
            },
            // Align mb down by diff, keeping sticky bit in LSB.
            let_u32(10, "diff", usub(l(2), l(3))),
            GpuStmt::If {
                cond: ge_u32(l(10), u32l(60)),
                then_body: vec![GpuStmt::Assign { target: GpuPlace::local(5), value: u64_lit(1) }],
                else_body: vec![
                    GpuStmt::If {
                        cond: ne(l(10), u32l(0)),
                        then_body: vec![
                            let_v2u(11, "lost_mask", GpuExpr::Call { func: u_sub, args: vec![GpuExpr::Call { func: u_shl, args: vec![u64_lit(1), l(10)] }, u64_lit(1)] }),
                            let_bool(12, "sticky", ne(bor(band(v2x(l(5)), v2x(l(11))), band(v2y(l(5)), v2y(l(11)))), u32l(0))),
                            GpuStmt::Assign { target: GpuPlace::local(5), value: GpuExpr::Call { func: u_shr, args: vec![l(5), l(10)] } },
                            GpuStmt::If { cond: l(12), then_body: vec![GpuStmt::Assign { target: GpuPlace::local(5), value: v2u(bor(v2x(l(5)), u32l(1)), v2y(l(5))) }], else_body: vec![] },
                        ],
                        else_body: vec![],
                    }
                ],
            },
            let_v2u_mut(13, "mr", sel(eq(l(0), l(1)), GpuExpr::Call { func: u_add, args: vec![l(4), l(5)] }, GpuExpr::Call { func: u_sub, args: vec![l(4), l(5)] })),
            GpuStmt::If { cond: eq(bor(v2x(l(13)), v2y(l(13))), u32l(0)), then_body: vec![ret(u64_lit(0))], else_body: vec![] },
            // Normalize mr so MSB sits at bit 55 (clz == 8).
            let_u32(14, "lz", GpuExpr::Call { func: clz, args: vec![l(13)] }),
            let_i32_mut(15, "er", GpuExpr::Bitcast { expr: Box::new(l(2)), to: GpuScalar::I32 }),
            GpuStmt::If {
                cond: lt(l(14), u32l(8)),
                then_body: vec![
                    let_u32(16, "sh", usub(u32l(8), l(14))),
                    let_u32(17, "st", sel(ne(band(v2x(l(13)), usub(shl(u32l(1), l(16)), u32l(1))), u32l(0)), u32l(1), u32l(0))),
                    GpuStmt::Assign { target: GpuPlace::local(13), value: GpuExpr::Call { func: u_shr, args: vec![l(13), l(16)] } },
                    GpuStmt::Assign { target: GpuPlace::local(13), value: v2u(bor(v2x(l(13)), l(17)), v2y(l(13))) },
                    GpuStmt::Assign { target: GpuPlace::local(15), value: uadd(l(15), GpuExpr::Bitcast { expr: Box::new(l(16)), to: GpuScalar::I32 }) },
                ],
                else_body: vec![
                    GpuStmt::If {
                        cond: lt(u32l(8), l(14)),
                        then_body: vec![
                            let_u32(18, "sh", usub(l(14), u32l(8))),
                            GpuStmt::Assign { target: GpuPlace::local(13), value: GpuExpr::Call { func: u_shl, args: vec![l(13), l(18)] } },
                            GpuStmt::Assign { target: GpuPlace::local(15), value: usub(l(15), GpuExpr::Bitcast { expr: Box::new(l(18)), to: GpuScalar::I32 }) },
                        ],
                        else_body: vec![],
                    }
                ],
            },
            // Round-to-nearest-even using lower 3 bits (grs).
            let_u32(19, "grs", band(v2x(l(13)), u32l(7))),
            GpuStmt::Assign { target: GpuPlace::local(13), value: GpuExpr::Call { func: u_shr, args: vec![l(13), u32l(3)] } },
            GpuStmt::If {
                cond: bor_bool(lt(u32l(4), l(19)), band_bool(eq(l(19), u32l(4)), eq(band(v2x(l(13)), u32l(1)), u32l(1)))),
                then_body: vec![
                    GpuStmt::Assign { target: GpuPlace::local(13), value: GpuExpr::Call { func: u_add, args: vec![l(13), u64_lit(1)] } },
                    GpuStmt::If {
                        cond: ne(band(v2y(l(13)), u32l(0x0020_0000)), u32l(0)),
                        then_body: vec![
                            GpuStmt::Assign { target: GpuPlace::local(13), value: GpuExpr::Call { func: u_shr, args: vec![l(13), u32l(1)] } },
                            GpuStmt::Assign { target: GpuPlace::local(15), value: uadd(l(15), i32l(1)) },
                        ],
                        else_body: vec![],
                    },
                ],
                else_body: vec![],
            },
            GpuStmt::If { cond: ge(l(15), i32l(0x7ff)), then_body: vec![ret(v2u(u32l(0), bor(l(6), u32l(0x7ff0_0000))))], else_body: vec![] },
            GpuStmt::If { cond: lt(l(15), i32l(1)), then_body: vec![ret(v2u(u32l(0), l(6)))], else_body: vec![] },
            ret(v2u(v2x(l(13)), bor(l(6), bor(shl(GpuExpr::Bitcast { expr: Box::new(l(15)), to: GpuScalar::U32 }, u32l(20)), band(v2y(l(13)), u32l(0x000f_ffff)))))),
        ])
    }

    fn build_f64_pack_subnormal(&mut self) -> GpuFuncId {
        let u_add = self.ensure_helper("u64_add");
        let u_sub = self.ensure_helper("u64_sub");
        let u_shl = self.ensure_helper("u64_shl");
        let u_shr = self.ensure_helper("u64_shr");
        // Pack (sign, mant53, er<1, rb, st) as IEEE-754 binary64 subnormal or signed zero.
        self.add_fn(
            "__slime_f64_pack_sub",
            vec![
                param("sign", GpuType::u32()),
                param("mant", GpuType::vec2u()),
                param("er", GpuType::i32()),
                param("rb", GpuType::u32()),
                param("st", GpuType::u32()),
            ],
            GpuType::vec2u(),
            vec![
                let_u32(0, "sh", GpuExpr::Bitcast { expr: Box::new(usub(i32l(1), p(2))), to: GpuScalar::U32 }),
                GpuStmt::If { cond: lt(u32l(54), l(0)), then_body: vec![ret(v2u(u32l(0), p(0)))], else_body: vec![] },
                let_u32_mut(1, "st2", bor(p(4), p(3))),
                let_u32_mut(2, "rb2", u32l(0)),
                GpuStmt::If {
                    cond: eq(l(0), u32l(1)),
                    then_body: vec![
                        GpuStmt::Assign { target: GpuPlace::local(2), value: band(px(1), u32l(1)) },
                    ],
                    else_body: vec![
                        let_u32(3, "s1", usub(l(0), u32l(1))),
                        let_v2u(4, "mask", GpuExpr::Call { func: u_sub, args: vec![GpuExpr::Call { func: u_shl, args: vec![u64_lit(1), l(3)] }, u64_lit(1)] }),
                        GpuStmt::Assign { target: GpuPlace::local(1), value: bor(l(1), sel(ne(bor(band(px(1), v2x(l(4))), band(py(1), v2y(l(4)))), u32l(0)), u32l(1), u32l(0))) },
                        GpuStmt::Assign { target: GpuPlace::local(2), value: band(v2x(GpuExpr::Call { func: u_shr, args: vec![p(1), l(3)] }), u32l(1)) },
                    ],
                },
                let_v2u_mut(5, "m", GpuExpr::Call { func: u_shr, args: vec![p(1), l(0)] }),
                GpuStmt::If {
                    cond: band_bool(eq(l(2), u32l(1)), bor_bool(ne(l(1), u32l(0)), eq(band(v2x(l(5)), u32l(1)), u32l(1)))),
                    then_body: vec![GpuStmt::Assign { target: GpuPlace::local(5), value: GpuExpr::Call { func: u_add, args: vec![l(5), u64_lit(1)] } }],
                    else_body: vec![],
                },
                ret(v2u(v2x(l(5)), bor(p(0), v2y(l(5))))),
            ],
        )
    }

    fn build_f64_mul(&mut self) -> GpuFuncId {
        // Compute via exact 53x53 -> 106-bit product using four 32x32->64 chunks (emulated via u64_mul/shr).
        let pack_sub = self.ensure_helper("f64_pack_sub");
        let u_add = self.ensure_helper("u64_add");
        let u_mul = self.ensure_helper("u64_mul");
        let u_shl = self.ensure_helper("u64_shl");
        let u_shr = self.ensure_helper("u64_shr");
        let clz = self.ensure_helper("u64_clz");
        self.add_u64_bin_fn("__slime_f64_mul", vec![
            GpuStmt::If { cond: bor_bool(f64_is_nan_expr(p(0)), f64_is_nan_expr(p(1))), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            let_u32(0, "sign", bxor(band(py(0), u32l(0x8000_0000)), band(py(1), u32l(0x8000_0000)))),
            let_i32_mut(1, "ea", GpuExpr::Bitcast { expr: Box::new(band(shr(py(0), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }),
            let_i32_mut(2, "eb", GpuExpr::Bitcast { expr: Box::new(band(shr(py(1), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }),
            let_v2u_mut(3, "ma", v2u(px(0), band(py(0), u32l(0x000f_ffff)))),
            let_v2u_mut(4, "mb", v2u(px(1), band(py(1), u32l(0x000f_ffff)))),
            let_bool(5, "za", eq(bor(GpuExpr::Bitcast { expr: Box::new(l(1)), to: GpuScalar::U32 }, bor(v2y(l(3)), v2x(l(3)))), u32l(0))),
            let_bool(6, "zb", eq(bor(GpuExpr::Bitcast { expr: Box::new(l(2)), to: GpuScalar::U32 }, bor(v2y(l(4)), v2x(l(4)))), u32l(0))),
            let_bool(7, "ia", eq(l(1), i32l(0x7ff))),
            let_bool(8, "ib", eq(l(2), i32l(0x7ff))),
            GpuStmt::If { cond: bor_bool(band_bool(l(7), l(6)), band_bool(l(8), l(5))), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            GpuStmt::If { cond: bor_bool(l(7), l(8)), then_body: vec![ret(v2u(u32l(0), bor(l(0), u32l(0x7ff0_0000))))], else_body: vec![] },
            GpuStmt::If { cond: bor_bool(l(5), l(6)), then_body: vec![ret(v2u(u32l(0), l(0)))], else_body: vec![] },
            GpuStmt::If {
                cond: eq(l(1), i32l(0)),
                then_body: vec![
                    let_u32(25, "sh", usub(GpuExpr::Call { func: clz, args: vec![l(3)] }, u32l(11))),
                    GpuStmt::Assign { target: GpuPlace::local(3), value: GpuExpr::Call { func: u_shl, args: vec![l(3), l(25)] } },
                    GpuStmt::Assign { target: GpuPlace::local(1), value: usub(i32l(1), GpuExpr::Bitcast { expr: Box::new(l(25)), to: GpuScalar::I32 }) },
                ],
                else_body: vec![GpuStmt::Assign { target: GpuPlace::local(3), value: v2u(v2x(l(3)), bor(v2y(l(3)), u32l(0x0010_0000))) }],
            },
            GpuStmt::If {
                cond: eq(l(2), i32l(0)),
                then_body: vec![
                    let_u32(26, "sh", usub(GpuExpr::Call { func: clz, args: vec![l(4)] }, u32l(11))),
                    GpuStmt::Assign { target: GpuPlace::local(4), value: GpuExpr::Call { func: u_shl, args: vec![l(4), l(26)] } },
                    GpuStmt::Assign { target: GpuPlace::local(2), value: usub(i32l(1), GpuExpr::Bitcast { expr: Box::new(l(26)), to: GpuScalar::I32 }) },
                ],
                else_body: vec![GpuStmt::Assign { target: GpuPlace::local(4), value: v2u(v2x(l(4)), bor(v2y(l(4)), u32l(0x0010_0000))) }],
            },
            // Split 53-bit mantissas into 26-bit lo + 27-bit hi pieces so every product fits cleanly in u64!
            let_u32(9, "a0", band(v2x(l(3)), u32l(0x03ff_ffff))),
            let_u32(10, "a1", v2x(GpuExpr::Call { func: u_shr, args: vec![l(3), u32l(26)] })),
            let_u32(11, "b0", band(v2x(l(4)), u32l(0x03ff_ffff))),
            let_u32(12, "b1", v2x(GpuExpr::Call { func: u_shr, args: vec![l(4), u32l(26)] })),
            let_v2u(13, "p00", GpuExpr::Call { func: u_mul, args: vec![v2u(l(9), u32l(0)), v2u(l(11), u32l(0))] }),
            let_v2u(14, "p01", GpuExpr::Call { func: u_mul, args: vec![v2u(l(9), u32l(0)), v2u(l(12), u32l(0))] }),
            let_v2u(15, "p10", GpuExpr::Call { func: u_mul, args: vec![v2u(l(10), u32l(0)), v2u(l(11), u32l(0))] }),
            let_v2u(16, "p11", GpuExpr::Call { func: u_mul, args: vec![v2u(l(10), u32l(0)), v2u(l(12), u32l(0))] }),
            let_v2u(17, "mid", GpuExpr::Call { func: u_add, args: vec![l(14), l(15)] }),
            let_v2u(18, "t", GpuExpr::Call { func: u_add, args: vec![GpuExpr::Call { func: u_shr, args: vec![l(13), u32l(26)] }, l(17)] }),
            let_v2u_mut(19, "res", GpuExpr::Call { func: u_add, args: vec![l(16), GpuExpr::Call { func: u_shr, args: vec![l(18), u32l(26)] }] }),
            let_u32(20, "rem26", band(v2x(l(18)), u32l(0x03ff_ffff))),
            let_u32(21, "st0", sel(ne(band(v2x(l(13)), u32l(0x03ff_ffff)), u32l(0)), u32l(1), u32l(0))),
            let_i32_mut(22, "er", usub(uadd(l(1), l(2)), i32l(1023))),
            let_u32_mut(23, "round_bit", shr(l(20), u32l(25))),
            let_u32_mut(24, "sticky", bor(l(21), sel(ne(band(l(20), u32l(0x01ff_ffff)), u32l(0)), u32l(1), u32l(0)))),
            GpuStmt::If {
                cond: ne(band(v2y(l(19)), u32l(0x0020_0000)), u32l(0)),
                then_body: vec![
                    GpuStmt::Assign { target: GpuPlace::local(24), value: bor(l(24), l(23)) },
                    GpuStmt::Assign { target: GpuPlace::local(23), value: band(v2x(l(19)), u32l(1)) },
                    GpuStmt::Assign { target: GpuPlace::local(19), value: GpuExpr::Call { func: u_shr, args: vec![l(19), u32l(1)] } },
                    GpuStmt::Assign { target: GpuPlace::local(22), value: uadd(l(22), i32l(1)) },
                ],
                else_body: vec![],
            },
            GpuStmt::If { cond: lt(l(22), i32l(1)), then_body: vec![ret(GpuExpr::Call { func: pack_sub, args: vec![l(0), l(19), l(22), l(23), l(24)] })], else_body: vec![] },
            GpuStmt::If {
                cond: band_bool(eq(l(23), u32l(1)), bor_bool(ne(l(24), u32l(0)), eq(band(v2x(l(19)), u32l(1)), u32l(1)))),
                then_body: vec![
                    GpuStmt::Assign { target: GpuPlace::local(19), value: GpuExpr::Call { func: u_add, args: vec![l(19), u64_lit(1)] } },
                    GpuStmt::If {
                        cond: ne(band(v2y(l(19)), u32l(0x0020_0000)), u32l(0)),
                        then_body: vec![
                            GpuStmt::Assign { target: GpuPlace::local(19), value: GpuExpr::Call { func: u_shr, args: vec![l(19), u32l(1)] } },
                            GpuStmt::Assign { target: GpuPlace::local(22), value: uadd(l(22), i32l(1)) },
                        ],
                        else_body: vec![],
                    },
                ],
                else_body: vec![],
            },
            GpuStmt::If { cond: ge(l(22), i32l(0x7ff)), then_body: vec![ret(v2u(u32l(0), bor(l(0), u32l(0x7ff0_0000))))], else_body: vec![] },
            ret(v2u(v2x(l(19)), bor(l(0), bor(shl(GpuExpr::Bitcast { expr: Box::new(l(22)), to: GpuScalar::U32 }, u32l(20)), band(v2y(l(19)), u32l(0x000f_ffff)))))),
        ])
    }

    fn build_f64_div(&mut self) -> GpuFuncId {
        let pack_sub = self.ensure_helper("f64_pack_sub");
        let u_add = self.ensure_helper("u64_add");
        let u_sub = self.ensure_helper("u64_sub");
        let u_lt = self.ensure_helper("u64_lt");
        let u_shl = self.ensure_helper("u64_shl");
        let u_shr = self.ensure_helper("u64_shr");
        let clz = self.ensure_helper("u64_clz");
        self.add_u64_bin_fn("__slime_f64_div", vec![
            GpuStmt::If { cond: bor_bool(f64_is_nan_expr(p(0)), f64_is_nan_expr(p(1))), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            let_u32(0, "sign", bxor(band(py(0), u32l(0x8000_0000)), band(py(1), u32l(0x8000_0000)))),
            let_i32_mut(1, "ea", GpuExpr::Bitcast { expr: Box::new(band(shr(py(0), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }),
            let_i32_mut(2, "eb", GpuExpr::Bitcast { expr: Box::new(band(shr(py(1), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }),
            let_bool(3, "za", eq(bor(GpuExpr::Bitcast { expr: Box::new(l(1)), to: GpuScalar::U32 }, bor(band(py(0), u32l(0x000f_ffff)), px(0))), u32l(0))),
            let_bool(4, "zb", eq(bor(GpuExpr::Bitcast { expr: Box::new(l(2)), to: GpuScalar::U32 }, bor(band(py(1), u32l(0x000f_ffff)), px(1))), u32l(0))),
            let_bool(5, "ia", eq(l(1), i32l(0x7ff))),
            let_bool(6, "ib", eq(l(2), i32l(0x7ff))),
            GpuStmt::If { cond: bor_bool(band_bool(l(3), l(4)), band_bool(l(5), l(6))), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            GpuStmt::If { cond: bor_bool(l(5), l(4)), then_body: vec![ret(v2u(u32l(0), bor(l(0), u32l(0x7ff0_0000))))], else_body: vec![] },
            GpuStmt::If { cond: bor_bool(l(3), l(6)), then_body: vec![ret(v2u(u32l(0), l(0)))], else_body: vec![] },
            let_v2u_mut(7, "rem", v2u(px(0), band(py(0), u32l(0x000f_ffff)))),
            let_v2u_mut(8, "den", v2u(px(1), band(py(1), u32l(0x000f_ffff)))),
            GpuStmt::If {
                cond: eq(l(1), i32l(0)),
                then_body: vec![
                    let_u32(15, "sh", usub(GpuExpr::Call { func: clz, args: vec![l(7)] }, u32l(11))),
                    GpuStmt::Assign { target: GpuPlace::local(7), value: GpuExpr::Call { func: u_shl, args: vec![l(7), l(15)] } },
                    GpuStmt::Assign { target: GpuPlace::local(1), value: usub(i32l(1), GpuExpr::Bitcast { expr: Box::new(l(15)), to: GpuScalar::I32 }) },
                ],
                else_body: vec![GpuStmt::Assign { target: GpuPlace::local(7), value: v2u(v2x(l(7)), bor(v2y(l(7)), u32l(0x0010_0000))) }],
            },
            GpuStmt::If {
                cond: eq(l(2), i32l(0)),
                then_body: vec![
                    let_u32(16, "sh", usub(GpuExpr::Call { func: clz, args: vec![l(8)] }, u32l(11))),
                    GpuStmt::Assign { target: GpuPlace::local(8), value: GpuExpr::Call { func: u_shl, args: vec![l(8), l(16)] } },
                    GpuStmt::Assign { target: GpuPlace::local(2), value: usub(i32l(1), GpuExpr::Bitcast { expr: Box::new(l(16)), to: GpuScalar::I32 }) },
                ],
                else_body: vec![GpuStmt::Assign { target: GpuPlace::local(8), value: v2u(v2x(l(8)), bor(v2y(l(8)), u32l(0x0010_0000))) }],
            },
            let_i32_mut(9, "er", uadd(usub(l(1), l(2)), i32l(1023))),
            GpuStmt::If {
                cond: GpuExpr::Call { func: u_lt, args: vec![l(7), l(8)] },
                then_body: vec![
                    GpuStmt::Assign { target: GpuPlace::local(7), value: GpuExpr::Call { func: u_shl, args: vec![l(7), u32l(1)] } },
                    GpuStmt::Assign { target: GpuPlace::local(9), value: usub(l(9), i32l(1)) },
                ],
                else_body: vec![],
            },
            let_v2u_mut(10, "q", u64_lit(0)),
            let_u32_mut(11, "i", u32l(0)),
            GpuStmt::Loop {
                body: vec![
                    GpuStmt::If { cond: eq(l(11), u32l(55)), then_body: vec![GpuStmt::Break], else_body: vec![] },
                    GpuStmt::Assign { target: GpuPlace::local(10), value: GpuExpr::Call { func: u_shl, args: vec![l(10), u32l(1)] } },
                    GpuStmt::If {
                        cond: not(GpuExpr::Call { func: u_lt, args: vec![l(7), l(8)] }),
                        then_body: vec![
                            GpuStmt::Assign { target: GpuPlace::local(7), value: GpuExpr::Call { func: u_sub, args: vec![l(7), l(8)] } },
                            GpuStmt::Assign { target: GpuPlace::local(10), value: v2u(bor(v2x(l(10)), u32l(1)), v2y(l(10))) },
                        ],
                        else_body: vec![],
                    },
                    GpuStmt::Assign { target: GpuPlace::local(7), value: GpuExpr::Call { func: u_shl, args: vec![l(7), u32l(1)] } },
                    GpuStmt::Assign { target: GpuPlace::local(11), value: uadd(l(11), u32l(1)) },
                ],
                continuing: vec![],
            },
            let_u32(12, "sticky", sel(ne(bor(v2x(l(7)), v2y(l(7))), u32l(0)), u32l(1), u32l(0))),
            let_u32(13, "rb", band(v2x(l(10)), u32l(1))),
            let_u32(14, "gb", band(shr(v2x(l(10)), u32l(1)), u32l(1))),
            GpuStmt::Assign { target: GpuPlace::local(10), value: GpuExpr::Call { func: u_shr, args: vec![l(10), u32l(2)] } },
            GpuStmt::If { cond: lt(l(9), i32l(1)), then_body: vec![ret(GpuExpr::Call { func: pack_sub, args: vec![l(0), l(10), l(9), l(14), bor(l(13), l(12))] })], else_body: vec![] },
            GpuStmt::If {
                cond: band_bool(eq(l(14), u32l(1)), bor_bool(ne(bor(l(13), l(12)), u32l(0)), eq(band(v2x(l(10)), u32l(1)), u32l(1)))),
                then_body: vec![
                    GpuStmt::Assign { target: GpuPlace::local(10), value: GpuExpr::Call { func: u_add, args: vec![l(10), u64_lit(1)] } },
                    GpuStmt::If {
                        cond: ne(band(v2y(l(10)), u32l(0x0020_0000)), u32l(0)),
                        then_body: vec![
                            GpuStmt::Assign { target: GpuPlace::local(10), value: GpuExpr::Call { func: u_shr, args: vec![l(10), u32l(1)] } },
                            GpuStmt::Assign { target: GpuPlace::local(9), value: uadd(l(9), i32l(1)) },
                        ],
                        else_body: vec![],
                    },
                ],
                else_body: vec![],
            },
            GpuStmt::If { cond: ge(l(9), i32l(0x7ff)), then_body: vec![ret(v2u(u32l(0), bor(l(0), u32l(0x7ff0_0000))))], else_body: vec![] },
            ret(v2u(v2x(l(10)), bor(l(0), bor(shl(GpuExpr::Bitcast { expr: Box::new(l(9)), to: GpuScalar::U32 }, u32l(20)), band(v2y(l(10)), u32l(0x000f_ffff)))))),
        ])
    }

    fn build_f64_sqrt(&mut self) -> GpuFuncId {
        let f2f32 = self.ensure_helper("f64_to_f32");
        let f32t64 = self.ensure_helper("f32_to_f64");
        let fadd = self.ensure_helper("f64_add");
        let fdiv = self.ensure_helper("f64_div");
        let fmul = self.ensure_helper("f64_mul");
        let clz = self.ensure_helper("u64_clz");
        let u_shl = self.ensure_helper("u64_shl");
        // Scale input into [1.0, 4.0) by removing an even exponent 2*k before f32 seeding, then restore k.
        self.add_fn("__slime_f64_sqrt", vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
            GpuStmt::If { cond: f64_is_nan_expr(p(0)), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            GpuStmt::If { cond: eq(bor(band(py(0), u32l(0x7fff_ffff)), px(0)), u32l(0)), then_body: vec![ret(p(0))], else_body: vec![] },
            GpuStmt::If { cond: ne(band(py(0), u32l(0x8000_0000)), u32l(0)), then_body: vec![ret(u64_lit(0x7ff8_0000_0000_0000))], else_body: vec![] },
            GpuStmt::If { cond: eq(band(py(0), u32l(0x7ff0_0000)), u32l(0x7ff0_0000)), then_body: vec![ret(p(0))], else_body: vec![] },
            let_i32_mut(2, "e", GpuExpr::Bitcast { expr: Box::new(band(shr(py(0), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }),
            let_v2u_mut(3, "m", v2u(px(0), band(py(0), u32l(0x000f_ffff)))),
            GpuStmt::If {
                cond: eq(l(2), i32l(0)),
                then_body: vec![
                    let_u32(4, "sh", usub(GpuExpr::Call { func: clz, args: vec![l(3)] }, u32l(11))),
                    GpuStmt::Assign { target: GpuPlace::local(3), value: GpuExpr::Call { func: u_shl, args: vec![l(3), l(4)] } },
                    GpuStmt::Assign { target: GpuPlace::local(2), value: usub(i32l(1), GpuExpr::Bitcast { expr: Box::new(l(4)), to: GpuScalar::I32 }) },
                ],
                else_body: vec![],
            },
            let_i32(5, "eu", usub(l(2), i32l(1023))),
            let_i32(6, "odd", band(l(5), i32l(1))),
            let_i32(7, "k", GpuExpr::Binary { op: GpuBinaryOp::Div, lhs: Box::new(usub(l(5), l(6))), rhs: Box::new(i32l(2)) }),
            let_u32(8, "sc_exp", GpuExpr::Bitcast { expr: Box::new(uadd(i32l(1023), l(6))), to: GpuScalar::U32 }),
            let_v2u(9, "scaled", v2u(v2x(l(3)), bor(shl(l(8), u32l(20)), band(v2y(l(3)), u32l(0x000f_ffff))))),
            let_v2u_mut(0, "x", GpuExpr::Call { func: f32t64, args: vec![GpuExpr::Math { func: GpuMathFn::Sqrt, args: vec![GpuExpr::Call { func: f2f32, args: vec![l(9)] }] }] }),
            let_v2u(1, "half", u64_lit(0.5f64.to_bits())),
            GpuStmt::Assign { target: GpuPlace::local(0), value: GpuExpr::Call { func: fmul, args: vec![l(1), GpuExpr::Call { func: fadd, args: vec![l(0), GpuExpr::Call { func: fdiv, args: vec![l(9), l(0)] }] }] } },
            GpuStmt::Assign { target: GpuPlace::local(0), value: GpuExpr::Call { func: fmul, args: vec![l(1), GpuExpr::Call { func: fadd, args: vec![l(0), GpuExpr::Call { func: fdiv, args: vec![l(9), l(0)] }] }] } },
            let_i32(10, "out_exp", uadd(GpuExpr::Bitcast { expr: Box::new(band(shr(v2y(l(0)), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }, l(7))),
            ret(v2u(v2x(l(0)), bor(shl(GpuExpr::Bitcast { expr: Box::new(l(10)), to: GpuScalar::U32 }, u32l(20)), band(v2y(l(0)), u32l(0x000f_ffff))))),
        ])
    }

    fn build_f64_round(&mut self, name: &'static str) -> GpuFuncId {
        let u_add = self.ensure_helper("u64_add");
        let u_sub = self.ensure_helper("u64_sub");
        let u_shl = self.ensure_helper("u64_shl");
        let f_add = self.ensure_helper("f64_add");
        let fn_name = match name {
            "f64_floor" => "__slime_f64_floor",
            "f64_ceil" => "__slime_f64_ceil",
            _ => "__slime_f64_round",
        };
        let is_floor = name == "f64_floor";
        let is_ceil = name == "f64_ceil";
        let is_round = name == "f64_round";
        self.add_fn(fn_name, vec![param("a", GpuType::vec2u())], GpuType::vec2u(), vec![
            let_u32(0, "sign", band(py(0), u32l(0x8000_0000))),
            let_i32(1, "exp", usub(GpuExpr::Bitcast { expr: Box::new(band(shr(py(0), u32l(20)), u32l(0x7ff))), to: GpuScalar::I32 }, i32l(1023))),
            GpuStmt::If { cond: ge(l(1), i32l(52)), then_body: vec![ret(p(0))], else_body: vec![] },
            GpuStmt::If {
                cond: lt(l(1), i32l(0)),
                then_body: vec![
                    let_bool(2, "nz", ne(bor(band(py(0), u32l(0x7fff_ffff)), px(0)), u32l(0))),
                    if is_floor {
                        ret(sel(band_bool(ne(l(0), u32l(0)), l(2)), u64_lit((-1.0f64).to_bits()), v2u(u32l(0), l(0))))
                    } else if is_ceil {
                        ret(sel(band_bool(eq(l(0), u32l(0)), l(2)), u64_lit(1.0f64.to_bits()), v2u(u32l(0), l(0))))
                    } else {
                        ret(sel(ge(l(1), i32l(-1)), v2u(u32l(0), bor(l(0), u32l(0x3ff0_0000))), v2u(u32l(0), l(0))))
                    },
                ],
                else_body: vec![],
            },
            let_u32(3, "frac_bits", GpuExpr::Bitcast { expr: Box::new(usub(i32l(52), l(1))), to: GpuScalar::U32 }),
            let_v2u(4, "mask", GpuExpr::Call { func: u_sub, args: vec![GpuExpr::Call { func: u_shl, args: vec![u64_lit(1), l(3)] }, u64_lit(1)] }),
            let_bool(5, "has_frac", ne(bor(band(px(0), v2x(l(4))), band(py(0), v2y(l(4)))), u32l(0))),
            let_v2u(6, "trunc", v2u(band(px(0), bnot(v2x(l(4)))), band(py(0), bnot(v2y(l(4)))))),
            if is_round {
                let half = GpuExpr::Call { func: u_shl, args: vec![u64_lit(1), usub(l(3), u32l(1))] };
                ret(GpuExpr::Call {
                    func: f_add,
                    args: vec![
                        v2u(v2x(l(6)), v2y(l(6))),
                        sel(
                            ne(bor(band(px(0), v2x(half.clone())), band(py(0), v2y(half))), u32l(0)),
                            v2u(u32l(0), bor(l(0), u32l(0x3ff0_0000))),
                            u64_lit(0),
                        ),
                    ],
                })
            } else {
                let need_bump = if is_floor {
                    band_bool(ne(l(0), u32l(0)), l(5))
                } else {
                    band_bool(eq(l(0), u32l(0)), l(5))
                };
                let step = GpuExpr::Call { func: u_shl, args: vec![u64_lit(1), l(3)] };
                ret(sel(need_bump, GpuExpr::Call { func: u_add, args: vec![l(6), step] }, l(6)))
            },
        ])
    }

    fn add_u64_bin_fn(&mut self, name: &str, body: Vec<GpuStmt>) -> GpuFuncId {
        self.add_fn(
            name,
            vec![param("a", GpuType::vec2u()), param("b", GpuType::vec2u())],
            GpuType::vec2u(),
            body,
        )
    }

    fn add_fn(
        &mut self,
        name: &str,
        params: Vec<GpuParam>,
        ret_ty: GpuType,
        body: Vec<GpuStmt>,
    ) -> GpuFuncId {
        self.module.add_function(GpuFunction {
            name: name.into(),
            params,
            ret: GpuReturn {
                ty: ret_ty,
                binding: None,
            },
            stage: None,
            workgroup_size: None,
            body,
        })
    }
}

pub(super) fn sanitize_ident(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else {
            out.push('_');
        }
    }
    if out.is_empty() || out.starts_with(|c: char| c.is_ascii_digit()) {
        out.insert(0, '_');
    }
    out
}

fn param(name: &str, ty: GpuType) -> GpuParam {
    GpuParam {
        mutable: false,
        name: name.into(),
        ty,
        binding: None,
    }
}
fn p(i: u32) -> GpuExpr {
    GpuExpr::Param(i)
}
fn l(i: u32) -> GpuExpr {
    GpuExpr::Local(i)
}
pub(super) fn v2x(e: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(e),
        components: vec![0],
    }
}
pub(super) fn v2y(e: GpuExpr) -> GpuExpr {
    GpuExpr::Swizzle {
        base: Box::new(e),
        components: vec![1],
    }
}
fn px(i: u32) -> GpuExpr {
    v2x(p(i))
}
fn py(i: u32) -> GpuExpr {
    v2y(p(i))
}
pub(super) fn u32l(v: u32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::U32(v))
}
pub(super) fn i32l(v: i32) -> GpuExpr {
    GpuExpr::Literal(GpuLiteral::I32(v))
}
pub(super) fn u64_lit(v: u64) -> GpuExpr {
    GpuExpr::VectorCompose {
        size: GpuVecSize::Bi,
        scalar: GpuScalar::U32,
        args: vec![u32l(v as u32), u32l((v >> 32) as u32)],
    }
}
pub(super) fn v2u(lo: GpuExpr, hi: GpuExpr) -> GpuExpr {
    GpuExpr::VectorCompose {
        size: GpuVecSize::Bi,
        scalar: GpuScalar::U32,
        args: vec![lo, hi],
    }
}
fn let_u32(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::u32(),
        init,
        mutable: false,
    }
}
fn let_u32_mut(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::u32(),
        init,
        mutable: true,
    }
}
fn let_i32(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::i32(),
        init,
        mutable: false,
    }
}
fn let_i32_mut(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::i32(),
        init,
        mutable: true,
    }
}
fn let_bool(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::bool(),
        init,
        mutable: false,
    }
}
fn let_f32(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::f32(),
        init,
        mutable: false,
    }
}
fn let_v2u(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::vec2u(),
        init,
        mutable: false,
    }
}
fn let_v2u_mut(id: u32, name: &str, init: GpuExpr) -> GpuStmt {
    GpuStmt::Let {
        id,
        name: name.into(),
        ty: GpuType::vec2u(),
        init,
        mutable: true,
    }
}
fn ret(e: GpuExpr) -> GpuStmt {
    GpuStmt::Return(Some(e))
}
fn bin(op: GpuBinaryOp, a: GpuExpr, b: GpuExpr) -> GpuExpr {
    GpuExpr::Binary {
        op,
        lhs: Box::new(a),
        rhs: Box::new(b),
    }
}
fn uadd(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Add, a, b)
}
pub(super) fn usub(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Sub, a, b)
}
pub(super) fn umul(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Mul, a, b)
}
pub(super) fn band(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::BitAnd, a, b)
}
fn bor(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::BitOr, a, b)
}
pub(super) fn bor_v2u(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::BitOr, a, b)
}
pub(super) fn bxor(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::BitXor, a, b)
}
pub(super) fn shl(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Shl, a, b)
}
pub(super) fn shr(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Shr, a, b)
}
pub(super) fn eq(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Eq, a, b)
}
pub(super) fn ne(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Ne, a, b)
}
fn lt(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Lt, a, b)
}
fn ge(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Ge, a, b)
}
pub(super) fn ge_u32(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Ge, a, b)
}
fn band_bool(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::And, a, b)
}
fn bor_bool(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Or, a, b)
}
fn ne_bool(a: GpuExpr, b: GpuExpr) -> GpuExpr {
    bin(GpuBinaryOp::Ne, a, b)
}
pub(super) fn not(a: GpuExpr) -> GpuExpr {
    GpuExpr::Unary {
        op: GpuUnaryOp::Not,
        expr: Box::new(a),
    }
}
pub(super) fn bnot(a: GpuExpr) -> GpuExpr {
    GpuExpr::Unary {
        op: GpuUnaryOp::BitNot,
        expr: Box::new(a),
    }
}
pub(super) fn sel(c: GpuExpr, t: GpuExpr, e: GpuExpr) -> GpuExpr {
    GpuExpr::Select {
        cond: Box::new(c),
        then_val: Box::new(t),
        else_val: Box::new(e),
    }
}
fn bitcast_i32(e: GpuExpr) -> GpuExpr {
    GpuExpr::Bitcast {
        expr: Box::new(e),
        to: GpuScalar::I32,
    }
}
pub(super) fn f64_is_nan_expr(v: GpuExpr) -> GpuExpr {
    let hi = v2y(v.clone());
    let lo = v2x(v);
    band_bool(
        eq(band(hi.clone(), u32l(0x7ff0_0000)), u32l(0x7ff0_0000)),
        ne(bor(band(hi, u32l(0x000f_ffff)), lo), u32l(0)),
    )
}

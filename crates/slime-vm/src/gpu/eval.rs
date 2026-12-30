use super::*;
use super::exec::{Cursor, ExecCtx, Fiber, FiberYield};

impl<'a, 'm> ExecCtx<'a, 'm> {
    pub(super) fn eval(
        &mut self,
        expr: &'m GpuExpr,
        params: &mut [OracleValue],
        locals: &mut HashMap<u32, OracleValue>,
    ) -> Result<OracleValue, OracleError> {
        if !matches!(expr, GpuExpr::Located { .. }) {
            self.tick()?;
        }
        match expr {
            GpuExpr::Located { expr, .. } => self.eval(expr, params, locals),
            GpuExpr::Literal(lit) => Ok(literal_to_value(*lit)),
            GpuExpr::Const(cid) => {
                let c = self
                    .module
                    .constants
                    .get(cid.0 as usize)
                    .ok_or_else(|| OracleError::Execution(format!("invalid const id {cid:?}")))?;
                Ok(literal_to_value(c.value))
            }
            GpuExpr::Param(idx) => {
                if let Some(&gid) = self.storage_bindings.get(idx) {
                    return self.read_global(gid, &[], params, locals);
                }
                params
                    .get(*idx as usize)
                    .cloned()
                    .ok_or_else(|| OracleError::Execution(format!("invalid param index {idx}")))
            }
            GpuExpr::Local(id) => locals
                .get(id)
                .cloned()
                .ok_or_else(|| OracleError::Execution(format!("uninitialized local {id}"))),
            GpuExpr::Global(gid) => self.read_global(*gid, &[], params, locals),
            GpuExpr::Index { base, index } => {
                // Track element-level read path on global buffers for accurate race detection.
                if let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? {
                    let i = self.eval(index, params, locals)?.as_index()?;
                    if i < 0 {
                        return Err(OracleError::Bounds {
                            entry: self.entry_name.to_owned(),
                            global: self.global_name(gid),
                            index: i,
                            len: 0,
                        });
                    }
                    path.push(i as u32);
                    return self.read_global(gid, &path, params, locals);
                }
                let bv = self.eval(base, params, locals)?;
                let i = self.eval(index, params, locals)?.as_index()?;
                read_index(&bv, i, self.entry_name, "<expr>")
            }
            GpuExpr::Field { base, index } => {
                if let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? {
                    path.push(*index);
                    return self.read_global(gid, &path, params, locals);
                }
                let bv = self.eval(base, params, locals)?;
                read_field(&bv, *index as usize)
            }
            GpuExpr::Swizzle { base, components } => {
                let bv = self.eval(base, params, locals)?;
                match bv {
                    OracleValue::Vec {
                        scalar,
                        lanes,
                        bits,
                    } => {
                        if components.len() == 1 {
                            let c = components[0] as usize;
                            Ok(match scalar {
                                GpuScalar::F16 | GpuScalar::F32 => OracleValue::F32(lanes[c]),
                                GpuScalar::I32 => OracleValue::I32(bits[c] as i32),
                                GpuScalar::U32 => OracleValue::U32(bits[c]),
                                GpuScalar::Bool => OracleValue::Bool(bits[c] != 0),
                            })
                        } else {
                            let mut nl = Vec::with_capacity(components.len());
                            let mut nb = Vec::with_capacity(components.len());
                            for &c in components {
                                let ci = c as usize;
                                if let Some(&v) = lanes.get(ci) {
                                    nl.push(v);
                                }
                                nb.push(bits[ci]);
                            }
                            Ok(OracleValue::Vec {
                                scalar,
                                lanes: nl,
                                bits: nb,
                            })
                        }
                    }
                    other => Err(OracleError::Execution(format!("swizzle on non-vector {other:?}"))),
                }
            }
            GpuExpr::VectorCompose { size, scalar, args } => {
                let target = size.count() as usize;
                let mut lanes = Vec::with_capacity(target);
                let mut bits = Vec::with_capacity(target);
                if args.len() == 1 {
                    let v = self.eval(&args[0], params, locals)?;
                    for _ in 0..target {
                        push_scalar_component(&v, *scalar, &mut lanes, &mut bits)?;
                    }
                } else {
                    for a in args {
                        let v = self.eval(a, params, locals)?;
                        match v {
                            OracleValue::Vec {
                                lanes: vl,
                                bits: vb,
                                ..
                            } => {
                                lanes.extend(vl);
                                bits.extend(vb);
                            }
                            other => push_scalar_component(&other, *scalar, &mut lanes, &mut bits)?,
                        }
                    }
                }
                Ok(OracleValue::Vec {
                    scalar: *scalar,
                    lanes,
                    bits,
                })
            }
            GpuExpr::MatrixCompose {
                cols,
                rows,
                columns,
            } => {
                let mut data = Vec::with_capacity((cols.count() * rows.count()) as usize);
                for c in columns {
                    match self.eval(c, params, locals)? {
                        OracleValue::Vec { lanes, .. } => data.extend(lanes),
                        other => {
                            return Err(OracleError::Execution(format!(
                                "matrix column expected vector, got {other:?}"
                            )));
                        }
                    }
                }
                Ok(OracleValue::Mat {
                    cols: cols.count() as usize,
                    rows: rows.count() as usize,
                    data,
                })
            }
            GpuExpr::ArrayCompose { args, .. } => {
                let mut out = Vec::with_capacity(args.len());
                for a in args {
                    out.push(self.eval(a, params, locals)?);
                }
                Ok(OracleValue::Array(out))
            }
            GpuExpr::StructCompose { struct_id, args } => {
                let mut fields = Vec::with_capacity(args.len());
                for a in args {
                    fields.push(self.eval(a, params, locals)?);
                }
                Ok(OracleValue::Struct {
                    id: *struct_id,
                    fields,
                })
            }
            GpuExpr::Unary { op, expr: inner } => {
                let v = self.eval(inner, params, locals)?;
                eval_unary(*op, v)
            }
            GpuExpr::Binary { op, lhs, rhs } => {
                if *op == GpuBinaryOp::And {
                    let l = self.eval(lhs, params, locals)?.as_bool()?;
                    return Ok(OracleValue::Bool(
                        l && self.eval(rhs, params, locals)?.as_bool()?,
                    ));
                }
                if *op == GpuBinaryOp::Or {
                    let l = self.eval(lhs, params, locals)?.as_bool()?;
                    return Ok(OracleValue::Bool(
                        l || self.eval(rhs, params, locals)?.as_bool()?,
                    ));
                }
                let l = self.eval(lhs, params, locals)?;
                let r = self.eval(rhs, params, locals)?;
                eval_binary(*op, l, r)
            }
            GpuExpr::Cast { expr: inner, to } => {
                let v = self.eval(inner, params, locals)?;
                eval_cast(v, *to)
            }
            GpuExpr::Bitcast { expr: inner, to } => {
                let v = self.eval(inner, params, locals)?;
                eval_bitcast(v, *to)
            }
            GpuExpr::Select {
                cond,
                then_val,
                else_val,
            } => {
                let c = self.eval(cond, params, locals)?.as_bool()?;
                let tv = self.eval(then_val, params, locals)?;
                let ev = self.eval(else_val, params, locals)?;
                Ok(if c { tv } else { ev })
            }
            GpuExpr::IfElse {
                cond,
                then_body,
                then_value,
                else_body,
                else_value,
                ..
            } => {
                let c = self.eval(cond, params, locals)?.as_bool()?;
                let (body, tail) = if c {
                    (then_body, then_value)
                } else {
                    (else_body, else_value)
                };
                let mut sub = Fiber {
                    inv_id: self.inv_id,
                    params: params.to_vec(),
                    locals: locals.clone(),
                    cursors: vec![Cursor::Seq {
                        stmts: body,
                        idx: 0,
                    }],
                    ret_val: OracleValue::Unit,
                    done: false,
                    discarded: false,
                    returned: false,
                };
                match self.run_fiber(&mut sub)? {
                    FiberYield::Done => {}
                    FiberYield::Barrier(_) => {
                        return Err(OracleError::Unsupported(
                            "barriers inside if-expression branches are not supported by oracle"
                                .into(),
                        ));
                    }
                }
                if sub.discarded {
                    return Err(OracleError::Unsupported(
                        "discard inside if-expression branches is not supported by oracle".into(),
                    ));
                }
                if sub.returned {
                    return Err(OracleError::Unsupported(
                        "early return inside if-expression branches is not supported by oracle"
                            .into(),
                    ));
                }
                self.eval(tail, &mut sub.params, &mut sub.locals)
            }
            GpuExpr::Math { func, args } => {
                let mut vals = Vec::with_capacity(args.len());
                for a in args {
                    vals.push(self.eval(a, params, locals)?);
                }
                eval_math(*func, &vals)
            }
            GpuExpr::Call { func, args } => {
                let mut vals = Vec::with_capacity(args.len());
                let mut callee_storage = HashMap::new();
                for (i, a) in args.iter().enumerate() {
                    if self.module.storage_param_space(*func, i as u32).is_some() {
                        let gid = match a {
                            GpuExpr::Global(gid) => *gid,
                            GpuExpr::Param(pidx) => *self.storage_bindings.get(pidx).ok_or_else(|| {
                                OracleError::Execution(format!(
                                    "storage parameter {pidx} has no bound global"
                                ))
                            })?,
                            _ => {
                                return Err(OracleError::Execution(
                                    "storage parameter expects a global or forwarded storage param".into(),
                                ));
                            }
                        };
                        callee_storage.insert(i as u32, gid);
                        vals.push(OracleValue::Unit);
                    } else {
                        vals.push(self.eval(a, params, locals)?);
                    }
                }
                let (ret, out_params) = self.call_helper(*func, vals, callee_storage)?;
                if let Some(callee) = self.module.functions.get(func.0 as usize) {
                    for (i, (p, a)) in callee.params.iter().zip(args.iter()).enumerate() {
                        if !p.mutable || self.module.storage_param_space(*func, i as u32).is_some() {
                            continue;
                        }
                        if let Some(updated) = out_params.get(i).cloned() {
                            match a {
                                GpuExpr::Param(pi) => {
                                    if let Some(slot) = params.get_mut(*pi as usize) {
                                        *slot = updated;
                                    }
                                }
                                GpuExpr::Local(li) => {
                                    locals.insert(*li, updated);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                Ok(ret)
            }
            GpuExpr::Sample { .. } | GpuExpr::Load { .. } => {
                Err(OracleError::Unsupported("texture sampling requires sampled image binding".into()))
            }
            GpuExpr::Barrier(_) => Err(OracleError::Execution(
                "barrier may only appear as a statement".into(),
            )),
        }
    }

    pub(super) fn extract_global_path(
        &mut self,
        expr: &'m GpuExpr,
        params: &mut [OracleValue],
        locals: &mut HashMap<u32, OracleValue>,
    ) -> Result<Option<(GpuGlobalId, Vec<u32>)>, OracleError> {
        match expr {
            GpuExpr::Global(gid) => Ok(Some((*gid, Vec::new()))),
            GpuExpr::Param(pidx) => Ok(self.storage_bindings.get(pidx).map(|&gid| (gid, Vec::new()))),
            GpuExpr::Index { base, index } => {
                let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? else {
                    return Ok(None);
                };
                let i = self.eval(index, params, locals)?.as_index()?;
                if i < 0 {
                    return Err(OracleError::Bounds {
                        entry: self.entry_name.to_owned(),
                        global: self.global_name(gid),
                        index: i,
                        len: 0,
                    });
                }
                path.push(i as u32);
                Ok(Some((gid, path)))
            }
            GpuExpr::Field { base, index } => {
                let Some((gid, mut path)) = self.extract_global_path(base, params, locals)? else {
                    return Ok(None);
                };
                path.push(*index);
                Ok(Some((gid, path)))
            }
            _ => Ok(None),
        }
    }

    fn global_name(&self, gid: GpuGlobalId) -> String {
        self.module
            .globals
            .get(gid.0 as usize)
            .map(|g| g.name.clone())
            .unwrap_or_else(|| format!("global_{}", gid.0))
    }

    pub(super) fn read_global(
        &mut self,
        gid: GpuGlobalId,
        path: &[u32],
        _params: &[OracleValue],
        _locals: &HashMap<u32, OracleValue>,
    ) -> Result<OracleValue, OracleError> {
        let g = self
            .module
            .globals
            .get(gid.0 as usize)
            .ok_or_else(|| OracleError::Execution(format!("invalid global {gid:?}")))?;
        if matches!(g.space, GpuAddressSpace::WorkGroup | GpuAddressSpace::StorageReadWrite) {
            self.epoch.record_read(gid.0, path.to_vec(), self.inv_id);
        }
        let root = if g.space == GpuAddressSpace::WorkGroup {
            self.wg_storage.get(&gid.0)
        } else {
            self.globals.get(&gid.0)
        }
        .ok_or_else(|| OracleError::Execution(format!("unbound global `{}`", g.name)))?;
        navigate_read(root, path, self.entry_name, &g.name)
    }

    pub(super) fn assign(
        &mut self,
        target: &'m GpuPlace,
        value: OracleValue,
        params: &mut [OracleValue],
        locals: &mut HashMap<u32, OracleValue>,
    ) -> Result<(), OracleError> {
        let mut path = Vec::with_capacity(target.projections.len());
        for proj in &target.projections {
            match proj {
                GpuPlaceProj::Field(fi) => path.push(*fi),
                GpuPlaceProj::Index(idx_expr) => {
                    let i = self.eval(idx_expr, params, locals)?.as_index()?;
                    if i < 0 {
                        return Err(OracleError::Bounds {
                            entry: self.entry_name.to_owned(),
                            global: format!("{:?}", target.root),
                            index: i,
                            len: 0,
                        });
                    }
                    path.push(i as u32);
                }
            }
        }
        match target.root {
            GpuPlaceRoot::Local(id) => {
                if path.is_empty() {
                    locals.insert(id, value);
                    Ok(())
                } else {
                    let slot = locals
                        .get_mut(&id)
                        .ok_or_else(|| OracleError::Execution(format!("uninitialized local {id}")))?;
                    navigate_write(slot, &path, value, self.entry_name, "local variable")
                }
            }
            GpuPlaceRoot::Param(pidx) => {
                if let Some(&gid) = self.storage_bindings.get(&pidx) {
                    let g = self
                        .module
                        .globals
                        .get(gid.0 as usize)
                        .ok_or_else(|| OracleError::Execution(format!("invalid global {gid:?}")))?;
                    let gname = g.name.clone();
                    self.epoch.record_write(gid.0, path.clone(), self.inv_id);
                    let root = if g.space == GpuAddressSpace::WorkGroup {
                        self.wg_storage.get_mut(&gid.0)
                    } else {
                        self.globals.get_mut(&gid.0)
                    }
                    .ok_or_else(|| OracleError::Execution(format!("unbound global `{gname}`")))?;
                    return navigate_write(root, &path, value, self.entry_name, &gname);
                }
                let slot = params
                    .get_mut(pidx as usize)
                    .ok_or_else(|| OracleError::Execution(format!("invalid param {pidx}")))?;
                navigate_write(slot, &path, value, self.entry_name, "parameter")
            }
            GpuPlaceRoot::Global(gid) => {
                let g = self
                    .module
                    .globals
                    .get(gid.0 as usize)
                    .ok_or_else(|| OracleError::Execution(format!("invalid global {gid:?}")))?;
                let gname = g.name.clone();
                self.epoch.record_write(gid.0, path.clone(), self.inv_id);
                let root = if g.space == GpuAddressSpace::WorkGroup {
                    self.wg_storage.get_mut(&gid.0)
                } else {
                    self.globals.get_mut(&gid.0)
                }
                .ok_or_else(|| OracleError::Execution(format!("unbound global `{gname}`")))?;
                navigate_write(root, &path, value, self.entry_name, &gname)
            }
        }
    }
}

fn literal_to_value(lit: GpuLiteral) -> OracleValue {
    match lit {
        GpuLiteral::Bool(b) => OracleValue::Bool(b),
        GpuLiteral::I32(v) => OracleValue::I32(v),
        GpuLiteral::U32(v) => OracleValue::U32(v),
        GpuLiteral::F16(bits) => {
            let sign = u32::from((bits >> 15) & 1) << 31;
            let exp = u32::from((bits >> 10) & 0x1f);
            let frac = u32::from(bits & 0x3ff);
            let f = if exp == 0 && frac == 0 {
                f32::from_bits(sign)
            } else if exp == 31 {
                f32::from_bits(sign | 0x7f80_0000 | (frac << 13))
            } else if exp == 0 {
                let (mut e, mut m) = (-14i32, frac);
                while (m & 0x400) == 0 { m <<= 1; e -= 1; }
                f32::from_bits(sign | (((e + 127) as u32) << 23) | ((m & 0x3ff) << 13))
            } else {
                f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13))
            };
            OracleValue::F32(f)
        }
        GpuLiteral::F32(v) => OracleValue::F32(v),
    }
}

fn read_index(
    val: &OracleValue,
    idx: i64,
    entry: &str,
    label: &str,
) -> Result<OracleValue, OracleError> {
    match val {
        OracleValue::Array(items) => {
            if idx < 0 || idx as usize >= items.len() {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: idx,
                    len: items.len(),
                });
            }
            Ok(items[idx as usize].clone())
        }
        OracleValue::Vec {
            scalar,
            lanes,
            bits,
        } => {
            if idx < 0 || idx as usize >= bits.len() {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: idx,
                    len: bits.len(),
                });
            }
            let i = idx as usize;
            Ok(match scalar {
                GpuScalar::F16 | GpuScalar::F32 => OracleValue::F32(lanes[i]),
                GpuScalar::I32 => OracleValue::I32(bits[i] as i32),
                GpuScalar::U32 => OracleValue::U32(bits[i]),
                GpuScalar::Bool => OracleValue::Bool(bits[i] != 0),
            })
        }
        OracleValue::Mat { cols, rows, data } => {
            if idx < 0 || idx as usize >= *cols {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: idx,
                    len: *cols,
                });
            }
            let start = idx as usize * *rows;
            Ok(OracleValue::vec_f32(&data[start..start + *rows]))
        }
        other => Err(OracleError::Execution(format!("cannot index {other:?}"))),
    }
}

fn read_field(val: &OracleValue, index: usize) -> Result<OracleValue, OracleError> {
    match val {
        OracleValue::Struct { fields, .. } => fields
            .get(index)
            .cloned()
            .ok_or_else(|| OracleError::Execution(format!("invalid field index {index}"))),
        other => Err(OracleError::Execution(format!("field access on {other:?}"))),
    }
}

fn navigate_read(
    root: &OracleValue,
    path: &[u32],
    entry: &str,
    label: &str,
) -> Result<OracleValue, OracleError> {
    let mut cur = root.clone();
    for &step in path {
        cur = match cur {
            OracleValue::Struct { fields, .. } => fields
                .get(step as usize)
                .cloned()
                .ok_or_else(|| OracleError::Execution(format!("invalid field {step} on `{label}`")))?,
            other => read_index(&other, i64::from(step), entry, label)?,
        };
    }
    Ok(cur)
}

fn navigate_write(
    root: &mut OracleValue,
    path: &[u32],
    value: OracleValue,
    entry: &str,
    label: &str,
) -> Result<(), OracleError> {
    if path.is_empty() {
        *root = value;
        return Ok(());
    }
    let step = path[0] as usize;
    let rest = &path[1..];
    match root {
        OracleValue::Array(items) => {
            let len = items.len();
            let slot = items.get_mut(step).ok_or_else(|| OracleError::Bounds {
                entry: entry.to_owned(),
                global: label.to_owned(),
                index: step as i64,
                len,
            })?;
            navigate_write(slot, rest, value, entry, label)
        }
        OracleValue::Struct { fields, .. } => {
            let slot = fields
                .get_mut(step)
                .ok_or_else(|| OracleError::Execution(format!("invalid field {step} on `{label}`")))?;
            navigate_write(slot, rest, value, entry, label)
        }
        OracleValue::Vec {
            scalar,
            lanes,
            bits,
        } if rest.is_empty() => {
            let len = bits.len();
            if step >= len {
                return Err(OracleError::Bounds {
                    entry: entry.to_owned(),
                    global: label.to_owned(),
                    index: step as i64,
                    len,
                });
            }
            match (scalar, value) {
                (GpuScalar::F32, OracleValue::F32(f)) => {
                    lanes[step] = f;
                    bits[step] = f.to_bits();
                }
                (GpuScalar::U32, OracleValue::U32(u)) => {
                    bits[step] = u;
                    lanes[step] = u as f32;
                }
                (GpuScalar::I32, OracleValue::I32(i)) => {
                    bits[step] = i as u32;
                    lanes[step] = i as f32;
                }
                (GpuScalar::Bool, OracleValue::Bool(b)) => bits[step] = u32::from(b),
                (_, other) => {
                    return Err(OracleError::Execution(format!(
                        "mismatched vector lane write {other:?}"
                    )));
                }
            }
            Ok(())
        }
        other => Err(OracleError::Execution(format!("cannot assign into {other:?}"))),
    }
}

fn push_scalar_component(
    val: &OracleValue,
    target: GpuScalar,
    lanes: &mut Vec<f32>,
    bits: &mut Vec<u32>,
) -> Result<(), OracleError> {
    match (target, val) {
        (GpuScalar::F32, OracleValue::F32(f)) => {
            lanes.push(*f);
            bits.push(f.to_bits());
        }
        (GpuScalar::F32, OracleValue::I32(i)) => {
            lanes.push(*i as f32);
            bits.push((*i as f32).to_bits());
        }
        (GpuScalar::F32, OracleValue::U32(u)) => {
            lanes.push(*u as f32);
            bits.push((*u as f32).to_bits());
        }
        (GpuScalar::U32, OracleValue::U32(u)) => {
            lanes.push(*u as f32);
            bits.push(*u);
        }
        (GpuScalar::U32, OracleValue::I32(i)) => {
            lanes.push(*i as f32);
            bits.push(*i as u32);
        }
        (GpuScalar::I32, OracleValue::I32(i)) => {
            lanes.push(*i as f32);
            bits.push(*i as u32);
        }
        (GpuScalar::I32, OracleValue::U32(u)) => {
            lanes.push(*u as f32);
            bits.push(*u);
        }
        (GpuScalar::Bool, OracleValue::Bool(b)) => bits.push(u32::from(*b)),
        _ => {
            return Err(OracleError::Execution(format!(
                "incompatible vector component {val:?} for {target:?}"
            )));
        }
    }
    Ok(())
}

// Scalar operands broadcast in their original argument position. Extract
// integer components from their bits, never the approximate f32 projection.
fn map_lanes(
    args: &[OracleValue],
    eval: impl Fn(&[OracleValue]) -> Result<OracleValue, OracleError>,
) -> Result<OracleValue, OracleError> {
    use OracleValue as V;
    let mut width = None;
    for arg in args {
        match arg {
            V::Vec {
                scalar,
                lanes,
                bits,
            } => {
                let n = bits.len();
                if !(2..=4).contains(&n)
                    || width.is_some_and(|w| w != n)
                    || (*scalar == GpuScalar::F32 && lanes.len() != n)
                {
                    return Err(OracleError::Execution("inconsistent vector width".into()));
                }
                width = Some(n);
            }
            V::Bool(_) | V::F32(_) | V::I32(_) | V::U32(_) => {}
            _ => return Err(OracleError::Execution("expected scalar or vector".into())),
        }
    }
    let n = width.ok_or_else(|| OracleError::Execution("missing vector".into()))?;
    let mut operands = [V::Unit, V::Unit, V::Unit];
    let inputs = operands
        .get_mut(..args.len())
        .ok_or_else(|| OracleError::Execution("too many vector operands".into()))?;
    let mut lanes = Vec::with_capacity(n);
    let mut bits = Vec::with_capacity(n);
    let mut scalar = GpuScalar::F32;
    for i in 0..n {
        for (input, arg) in inputs.iter_mut().zip(args) {
            *input = match arg {
                V::Vec { .. } => read_index(arg, i as i64, "math", "operand")?,
                _ => arg.clone(),
            };
        }
        let result = eval(inputs)?;
        let kind = match result {
            V::Bool(_) => GpuScalar::Bool,
            V::U32(_) => GpuScalar::U32,
            V::I32(_) => GpuScalar::I32,
            V::F32(_) => GpuScalar::F32,
            _ => return Err(OracleError::Execution("expected scalar result".into())),
        };
        if i != 0 && scalar != kind {
            return Err(OracleError::Execution("inconsistent vector result".into()));
        }
        scalar = kind;
        push_scalar_component(&result, scalar, &mut lanes, &mut bits)?;
    }
    Ok(V::Vec {
        scalar,
        lanes,
        bits,
    })
}

fn eval_unary(op: GpuUnaryOp, v: OracleValue) -> Result<OracleValue, OracleError> {
    match (op, v) {
        (GpuUnaryOp::Neg, OracleValue::F32(x)) => Ok(OracleValue::F32(-x)),
        (GpuUnaryOp::Neg, OracleValue::I32(x)) => Ok(OracleValue::I32(x.wrapping_neg())),
        (_, v @ OracleValue::Vec { .. }) => map_lanes(&[v], |a| eval_unary(op, a[0].clone())),
        (GpuUnaryOp::Not, OracleValue::Bool(b)) => Ok(OracleValue::Bool(!b)),
        (GpuUnaryOp::BitNot, OracleValue::I32(x)) => Ok(OracleValue::I32(!x)),
        (GpuUnaryOp::BitNot, OracleValue::U32(x)) => Ok(OracleValue::U32(!x)),
        (op, other) => Err(OracleError::Execution(format!("invalid unary {op:?} on {other:?}"))),
    }
}

fn eval_binary(op: GpuBinaryOp, l: OracleValue, r: OracleValue) -> Result<OracleValue, OracleError> {
    use GpuBinaryOp::*;
    match (l, r) {
        (OracleValue::Bool(a), OracleValue::Bool(b)) => Ok(OracleValue::Bool(match op {
            Eq => a == b,
            Ne => a != b,
            And => a && b,
            Or => a || b,
            _ => return Err(OracleError::Execution(format!("invalid bool op {op:?}"))),
        })),
        (OracleValue::I32(a), OracleValue::I32(b)) => Ok(match op {
            Add => OracleValue::I32(a.wrapping_add(b)),
            Sub => OracleValue::I32(a.wrapping_sub(b)),
            Mul => OracleValue::I32(a.wrapping_mul(b)),
            Div => OracleValue::I32(if b == 0 { 0 } else { a.wrapping_div(b) }),
            Rem => OracleValue::I32(if b == 0 { 0 } else { a.wrapping_rem(b) }),
            Eq => OracleValue::Bool(a == b),
            Ne => OracleValue::Bool(a != b),
            Lt => OracleValue::Bool(a < b),
            Le => OracleValue::Bool(a <= b),
            Gt => OracleValue::Bool(a > b),
            Ge => OracleValue::Bool(a >= b),
            BitAnd => OracleValue::I32(a & b),
            BitOr => OracleValue::I32(a | b),
            BitXor => OracleValue::I32(a ^ b),
            Shl => OracleValue::I32(a.wrapping_shl(b as u32)),
            Shr => OracleValue::I32(a.wrapping_shr(b as u32)),
            _ => return Err(OracleError::Execution(format!("invalid i32 op {op:?}"))),
        }),
        (OracleValue::U32(a), OracleValue::U32(b)) => Ok(match op {
            Add => OracleValue::U32(a.wrapping_add(b)),
            Sub => OracleValue::U32(a.wrapping_sub(b)),
            Mul => OracleValue::U32(a.wrapping_mul(b)),
            Div => OracleValue::U32(a.checked_div(b).unwrap_or(0)),
            Rem => OracleValue::U32(a.checked_rem(b).unwrap_or(0)),
            Eq => OracleValue::Bool(a == b),
            Ne => OracleValue::Bool(a != b),
            Lt => OracleValue::Bool(a < b),
            Le => OracleValue::Bool(a <= b),
            Gt => OracleValue::Bool(a > b),
            Ge => OracleValue::Bool(a >= b),
            BitAnd => OracleValue::U32(a & b),
            BitOr => OracleValue::U32(a | b),
            BitXor => OracleValue::U32(a ^ b),
            Shl => OracleValue::U32(a.wrapping_shl(b)),
            Shr => OracleValue::U32(a.wrapping_shr(b)),
            _ => return Err(OracleError::Execution(format!("invalid u32 op {op:?}"))),
        }),
        (OracleValue::F32(a), OracleValue::F32(b)) => Ok(match op {
            Add => OracleValue::F32(a + b),
            Sub => OracleValue::F32(a - b),
            Mul => OracleValue::F32(a * b),
            Div => OracleValue::F32(a / b),
            Rem => OracleValue::F32(a % b),
            Eq => OracleValue::Bool(a == b),
            Ne => OracleValue::Bool(a != b),
            Lt => OracleValue::Bool(a < b),
            Le => OracleValue::Bool(a <= b),
            Gt => OracleValue::Bool(a > b),
            Ge => OracleValue::Bool(a >= b),
            _ => return Err(OracleError::Execution(format!("invalid f32 op {op:?}"))),
        }),
        (
            OracleValue::Mat { cols, rows, data },
            OracleValue::Vec { lanes, .. },
        ) if op == Mul && lanes.len() == cols => {
            let mut out = vec![0.0f32; rows];
            for (c, &x) in lanes.iter().enumerate() {
                for (r, slot) in out.iter_mut().enumerate() {
                    *slot += data[c * rows + r] * x;
                }
            }
            Ok(OracleValue::vec_f32(&out))
        }
        (l @ OracleValue::Vec { .. }, r) | (l, r @ OracleValue::Vec { .. }) => {
            map_lanes(&[l, r], |a| eval_binary(op, a[0].clone(), a[1].clone()))
        }
        (l, r) => Err(OracleError::Execution(format!("invalid binary {op:?} on ({l:?}, {r:?})"))),
    }
}

fn eval_cast(v: OracleValue, to: GpuScalar) -> Result<OracleValue, OracleError> {
    match (v, to) {
        (OracleValue::F32(x), GpuScalar::F32) => Ok(OracleValue::F32(x)),
        (OracleValue::I32(x), GpuScalar::F32) => Ok(OracleValue::F32(x as f32)),
        (OracleValue::U32(x), GpuScalar::F32) => Ok(OracleValue::F32(x as f32)),
        (OracleValue::F32(x), GpuScalar::I32) => Ok(OracleValue::I32(x as i32)),
        (OracleValue::I32(x), GpuScalar::I32) => Ok(OracleValue::I32(x)),
        (OracleValue::U32(x), GpuScalar::I32) => Ok(OracleValue::I32(x as i32)),
        (OracleValue::F32(x), GpuScalar::U32) => Ok(OracleValue::U32(x as u32)),
        (OracleValue::I32(x), GpuScalar::U32) => Ok(OracleValue::U32(x as u32)),
        (OracleValue::U32(x), GpuScalar::U32) => Ok(OracleValue::U32(x)),
        (OracleValue::Bool(b), GpuScalar::U32) => Ok(OracleValue::U32(u32::from(b))),
        (OracleValue::Bool(b), GpuScalar::I32) => Ok(OracleValue::I32(i32::from(b))),
        (other, to) => Err(OracleError::Execution(format!("invalid cast {other:?} -> {to:?}"))),
    }
}

fn eval_bitcast(v: OracleValue, to: GpuScalar) -> Result<OracleValue, OracleError> {
    let bits = match v {
        OracleValue::F32(x) => x.to_bits(),
        OracleValue::U32(x) => x,
        OracleValue::I32(x) => x as u32,
        other => {
            return Err(OracleError::Execution(format!(
                "invalid bitcast {other:?} -> {to:?}"
            )));
        }
    };
    Ok(match to {
        GpuScalar::F16 => {
            return Err(OracleError::Execution("cannot bitcast 32-bit value to f16".into()));
        }
        GpuScalar::F32 => OracleValue::F32(f32::from_bits(bits)),
        GpuScalar::U32 => OracleValue::U32(bits),
        GpuScalar::I32 => OracleValue::I32(bits as i32),
        GpuScalar::Bool => {
            return Err(OracleError::Execution("cannot bitcast to bool".into()));
        }
    })
}

fn eval_math(func: GpuMathFn, args: &[OracleValue]) -> Result<OracleValue, OracleError> {
    use GpuMathFn::*;
    if !matches!(
        func,
        Dot | Cross | Length | LengthSq | Normalize | Reflect | Refract | Dpdx | Dpdy | Fwidth
    ) && args.iter().any(|v| matches!(v, OracleValue::Vec { .. })) {
        return map_lanes(args, |a| eval_math(func, a));
    }
    let map1 = |f: fn(f32) -> f32| -> Result<OracleValue, OracleError> {
        Ok(OracleValue::F32(f(args[0].as_f32()?)))
    };
    match func {
        Sin => map1(slime_math::sinf),
        Cos => map1(slime_math::cosf),
        Tan => map1(slime_math::tanf),
        Exp => map1(slime_math::expf),
        Exp2 => map1(|x| slime_math::powf(2.0, x)),
        Log => map1(slime_math::logf),
        Log2 => map1(slime_math::log2f),
        Asin => map1(slime_math::asinf),
        Acos => map1(slime_math::acosf),
        Atan => map1(slime_math::atanf),
        Sqrt => map1(slime_math::sqrtf),
        InverseSqrt => map1(|x| slime_math::canon_f32((1.0f64 / (x as f64).sqrt()) as f32)),
        Abs => match &args[0] {
            OracleValue::I32(x) => Ok(OracleValue::I32(x.wrapping_abs())),
            _ => map1(f32::abs),
        },
        Floor => map1(f32::floor),
        Ceil => map1(f32::ceil),
        DivRn => Ok(OracleValue::F32(args[0].as_f32()? / args[1].as_f32()?)),
        Round => map1(f32::round),
        Fract => map1(|x| x - x.floor()),
        Sign => map1(|x| if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 }),
        Min => match (&args[0], &args[1]) {
            (OracleValue::F32(a), OracleValue::F32(b)) => Ok(OracleValue::F32(a.min(*b))),
            (OracleValue::I32(a), OracleValue::I32(b)) => Ok(OracleValue::I32((*a).min(*b))),
            (OracleValue::U32(a), OracleValue::U32(b)) => Ok(OracleValue::U32((*a).min(*b))),
            _ => Err(OracleError::Execution("invalid min args".into())),
        },
        Max => match (&args[0], &args[1]) {
            (OracleValue::F32(a), OracleValue::F32(b)) => Ok(OracleValue::F32(a.max(*b))),
            (OracleValue::I32(a), OracleValue::I32(b)) => Ok(OracleValue::I32((*a).max(*b))),
            (OracleValue::U32(a), OracleValue::U32(b)) => Ok(OracleValue::U32((*a).max(*b))),
            _ => Err(OracleError::Execution("invalid max args".into())),
        },
        Clamp => match (&args[0], &args[1], &args[2]) {
            (OracleValue::F32(x), OracleValue::F32(lo), OracleValue::F32(hi)) => {
                Ok(OracleValue::F32(x.max(*lo).min(*hi)))
            }
            (OracleValue::I32(x), OracleValue::I32(lo), OracleValue::I32(hi)) => {
                Ok(OracleValue::I32((*x).max(*lo).min(*hi)))
            }
            (OracleValue::U32(x), OracleValue::U32(lo), OracleValue::U32(hi)) => {
                Ok(OracleValue::U32((*x).max(*lo).min(*hi)))
            }
            _ => Err(OracleError::Execution("invalid clamp args".into())),
        },
        Fma => Ok(OracleValue::F32(slime_math::fmaf(args[0].as_f32()?, args[1].as_f32()?, args[2].as_f32()?))),
        Pow => Ok(OracleValue::F32(slime_math::powf(args[0].as_f32()?, args[1].as_f32()?))),
        Atan2 => Ok(OracleValue::F32(slime_math::atan2f(args[0].as_f32()?, args[1].as_f32()?))),
        Hypot => {
            let x = args[0].as_f32()?;
            let y = args[1].as_f32()?;
            let res = if x.is_infinite() || y.is_infinite() {
                f32::INFINITY
            } else {
                slime_math::canon_f32((((x as f64) * (x as f64)) + ((y as f64) * (y as f64))).sqrt() as f32)
            };
            Ok(OracleValue::F32(res))
        }
        Distance => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: a, .. }, OracleValue::Vec { lanes: b, .. }) => Ok(
                OracleValue::F32(a.iter().zip(b).map(|(x, y)| (x - y) * (x - y)).sum::<f32>().sqrt()),
            ),
            _ => Err(OracleError::Execution("distance expects vectors".into())),
        },
        Step => {
            let edge = args[0].as_f32()?;
            let x = args[1].as_f32()?;
            Ok(OracleValue::F32(if x < edge { 0.0 } else { 1.0 }))
        }
        Mix => {
            let a = args[0].as_f32()?;
            let b = args[1].as_f32()?;
            let t = args[2].as_f32()?;
            Ok(OracleValue::F32(a + (b - a) * t))
        }
        Smoothstep => {
            let e0 = args[0].as_f32()?;
            let e1 = args[1].as_f32()?;
            let x = args[2].as_f32()?;
            let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
            Ok(OracleValue::F32(t * t * (3.0 - 2.0 * t)))
        }
        Dot => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: a, .. }, OracleValue::Vec { lanes: b, .. }) => {
                Ok(OracleValue::F32(a.iter().zip(b).map(|(x, y)| x * y).sum()))
            }
            _ => Err(OracleError::Execution("dot expects vectors".into())),
        },
        LengthSq => match &args[0] {
            OracleValue::Vec { lanes, .. } => {
                Ok(OracleValue::F32(lanes.iter().map(|x| x * x).sum()))
            }
            _ => Err(OracleError::Execution("len_sq expects vector".into())),
        },
        Length => match &args[0] {
            OracleValue::Vec { lanes, .. } => {
                Ok(OracleValue::F32(lanes.iter().map(|x| x * x).sum::<f32>().sqrt()))
            }
            OracleValue::F32(x) => Ok(OracleValue::F32(x.abs())),
            _ => Err(OracleError::Execution("length expects vector".into())),
        },
        Normalize => match &args[0] {
            OracleValue::Vec { lanes, .. } => {
                let len = lanes.iter().map(|x| x * x).sum::<f32>().sqrt();
                // Match VecNormalize in the VM, including positive zero and the
                // single rounding of each quotient.
                let normalized = lanes.iter().map(|x| if len == 0.0 { 0.0 } else { x / len });
                Ok(OracleValue::vec_f32(&normalized.collect::<Vec<_>>()))
            }
            _ => Err(OracleError::Execution("normalize expects vector".into())),
        },
        Cross => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: a, .. }, OracleValue::Vec { lanes: b, .. })
                if a.len() == 3 && b.len() == 3 =>
            {
                Ok(OracleValue::vec_f32(&[
                    a[1] * b[2] - a[2] * b[1],
                    a[2] * b[0] - a[0] * b[2],
                    a[0] * b[1] - a[1] * b[0],
                ]))
            }
            _ => Err(OracleError::Execution("cross expects vec3".into())),
        },
        Reflect => match (&args[0], &args[1]) {
            (OracleValue::Vec { lanes: i, .. }, OracleValue::Vec { lanes: n, .. }) => {
                let d: f32 = i.iter().zip(n).map(|(x, y)| x * y).sum();
                Ok(OracleValue::vec_f32(
                    &i.iter().zip(n).map(|(x, y)| x - 2.0 * d * y).collect::<Vec<_>>(),
                ))
            }
            _ => Err(OracleError::Execution("reflect expects vectors".into())),
        },
        Refract => match (&args[0], &args[1], &args[2]) {
            (OracleValue::Vec { lanes: i, .. }, OracleValue::Vec { lanes: n, .. }, eta) => {
                let eta = eta.as_f32()?;
                let d: f32 = n.iter().zip(i).map(|(x, y)| x * y).sum();
                let k = 1.0 - eta * eta * (1.0 - d * d);
                if k < 0.0 {
                    Ok(OracleValue::vec_f32(&vec![0.0; i.len()]))
                } else {
                    let s = eta * d + k.sqrt();
                    Ok(OracleValue::vec_f32(
                        &i.iter().zip(n).map(|(iv, nv)| eta * iv - s * nv).collect::<Vec<_>>(),
                    ))
                }
            }
            (OracleValue::F32(i), OracleValue::F32(n), eta) => {
                let eta = eta.as_f32()?;
                let d = n * i;
                let k = 1.0 - eta * eta * (1.0 - d * d);
                Ok(OracleValue::F32(if k < 0.0 {
                    0.0
                } else {
                    eta * i - (eta * d + k.sqrt()) * n
                }))
            }
            _ => Err(OracleError::Execution("refract expects (vec/f32, vec/f32, f32)".into())),
        },
        CountOnes => match &args[0] {
            OracleValue::U32(x) => Ok(OracleValue::U32(x.count_ones())),
            OracleValue::I32(x) => Ok(OracleValue::I32(x.count_ones() as i32)),
            other => Err(OracleError::Execution(format!("count_ones expects i32/u32, got {other:?}"))),
        },
        LeadingZeros => match &args[0] {
            OracleValue::U32(x) => Ok(OracleValue::U32(x.leading_zeros())),
            OracleValue::I32(x) => Ok(OracleValue::I32(x.leading_zeros() as i32)),
            other => Err(OracleError::Execution(format!("leading_zeros expects i32/u32, got {other:?}"))),
        },
        TrailingZeros => match &args[0] {
            OracleValue::U32(x) => Ok(OracleValue::U32(x.trailing_zeros())),
            OracleValue::I32(x) => Ok(OracleValue::I32(x.trailing_zeros() as i32)),
            other => Err(OracleError::Execution(format!("trailing_zeros expects i32/u32, got {other:?}"))),
        },
        Dpdx | Dpdy | Fwidth => Err(OracleError::Unsupported(format!(
            "fragment derivative {func:?} requires a 2x2 pixel quad"
        ))),
    }
}

/// Checks unused import cleanliness if `GpuVecSize` is needed in callers.
pub fn vec_size_count(v: GpuVecSize) -> usize {
    v.count() as usize
}

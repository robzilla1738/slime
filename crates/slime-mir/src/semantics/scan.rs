use std::collections::BTreeMap;

use crate::ir::{
    Function, MirIntrinsic, Module, Operand, Place, Projection, Rvalue, Statement, Terminator,
};
use crate::span::Span;
use crate::types::{LocalId, TrapCode, Type};

use super::*;

struct MirContractScan<'a> {
    module: &'a Module,
    func: &'a Function,
    contract: FunctionContract,
    field_accesses: BTreeMap<String, BTreeMap<String, Span>>,
}

impl<'a> MirContractScan<'a> {
    fn place_label(&mut self, place: &Place, span: Span) -> Option<String> {
        if place.local.index() >= self.func.param_count {
            return None;
        }
        let decl = self.func.locals.get(place.local.index())?;
        let name = if decl.name.is_empty() || decl.name == "_" {
            format!("local#{}", place.local.0)
        } else {
            decl.name.clone()
        };
        let root = format!("param:{name}");
        let mut label = root.clone();
        let mut cur_ty = &decl.ty;
        for projection in &place.projections {
            match projection {
                Projection::Deref => {
                    if let Type::Ref { inner, .. } = cur_ty {
                        cur_ty = inner;
                    }
                }
                Projection::Field(index) => {
                    let field = match cur_ty {
                        Type::Struct(sid) => self
                            .module
                            .structs
                            .get(sid.index())
                            .and_then(|def| def.fields.get(*index as usize)),
                        _ => None,
                    };
                    if let Some(field) = field {
                        label.push('.');
                        label.push_str(&field.name);
                        cur_ty = &field.ty;
                    } else {
                        label.push_str(&format!(".f{index}"));
                    }
                }
                Projection::Index(_) => {
                    label.push_str("[]");
                    match cur_ty {
                        Type::Array(elem, _) | Type::Slice { elem, .. } => cur_ty = elem,
                        _ => {}
                    }
                }
                Projection::Downcast(variant) => {
                    label.push_str(&format!(".variant{variant}"));
                }
            }
        }
        if let Some(rest) = label.strip_prefix(&format!("{root}.")) {
            if !rest.contains('.') && !rest.contains('[') {
                let entry = self
                    .field_accesses
                    .entry(root)
                    .or_default()
                    .entry(rest.to_owned())
                    .or_insert(span);
                if span < *entry {
                    *entry = span;
                }
            }
        }
        Some(label)
    }

    fn note_read(&mut self, place: &Place, span: Span) {
        if let Some(label) = self.place_label(place, span) {
            push_unique_fact(
                &mut self.contract.reads,
                Fact::proven(label, span, FactOrigin::Body),
            );
        }
    }

    fn note_write(&mut self, place: &Place, span: Span) {
        if let Some(label) = self.place_label(place, span) {
            push_unique_fact(
                &mut self.contract.writes,
                Fact::proven(label, span, FactOrigin::Body),
            );
        }
    }

    fn note_consumed(&mut self, place: &Place, span: Span) {
        if crate::verify::place_type(self.module, self.func, place)
            .is_ok_and(|(ty, _)| self.module.is_type_copy(&ty))
        {
            return;
        }
        if let Some(label) = self.place_label(place, span) {
            push_unique_fact(
                &mut self.contract.consumed,
                Fact::proven(label, span, FactOrigin::Body),
            );
        }
    }

    fn note_operand(&mut self, operand: &Operand, span: Span) {
        match operand {
            Operand::Copy(place) => self.note_read(place, span),
            Operand::Move(place) => {
                self.note_read(place, span);
                self.note_consumed(place, span);
            }
            Operand::Const(_) | Operand::FuncRef(_) => {}
        }
    }

    fn note_trap(&mut self, code: TrapCode, span: Span) {
        push_unique_fact(
            &mut self.contract.trap_behavior,
            Fact::proven(code.as_str().to_owned(), span, FactOrigin::Body),
        );
    }

    fn note_rvalue(&mut self, rvalue: &Rvalue, span: Span) {
        match rvalue {
            Rvalue::Use(operand) => self.note_operand(operand, span),
            Rvalue::Borrow { place, mutable, .. } => {
                if *mutable {
                    self.note_write(place, span);
                } else {
                    self.note_read(place, span);
                }
            }
            Rvalue::BinaryOp { op, lhs, rhs } => {
                self.note_operand(lhs, span);
                self.note_operand(rhs, span);
                match op {
                    crate::ir::BinOp::CheckedAdd
                    | crate::ir::BinOp::CheckedSub
                    | crate::ir::BinOp::CheckedMul
                    | crate::ir::BinOp::CheckedDiv
                    | crate::ir::BinOp::CheckedRem => {
                        self.note_trap(TrapCode::IntegerOverflow, span)
                    }
                    _ => {}
                }
                match op {
                    crate::ir::BinOp::CheckedDiv | crate::ir::BinOp::CheckedRem => {
                        self.note_trap(TrapCode::DivideByZero, span);
                    }
                    crate::ir::BinOp::Shl | crate::ir::BinOp::Shr => {
                        self.note_trap(TrapCode::IntegerOverflow, span);
                    }
                    _ => {}
                }
            }
            Rvalue::UnaryOp { op, operand } => {
                self.note_operand(operand, span);
                if matches!(op, crate::ir::UnOp::CheckedNeg) {
                    self.note_trap(TrapCode::IntegerOverflow, span);
                }
            }
            Rvalue::Cast { operand, .. } | Rvalue::HandleParts(operand) => self.note_operand(operand, span),
            Rvalue::Aggregate { operands, .. } => {
                for operand in operands {
                    self.note_operand(operand, span);
                }
            }
            Rvalue::EnumTag(place)
            | Rvalue::TableLen { table: place }
            | Rvalue::BufferCapacity { table: place }
            | Rvalue::TableMetric { table: place, .. }
            | Rvalue::FreezeBuffer { table: place }
            | Rvalue::TableIntoColumns { table: place }
            | Rvalue::ColumnsLen { columns: place }
            | Rvalue::ColumnsCap { columns: place } => self.note_read(place, span),
            Rvalue::StaticBytes(_) | Rvalue::ReadGlobal(_) => {}
            Rvalue::Subslice {
                place, start, end, ..
            } => {
                self.note_read(place, span);
                self.note_operand(start, span);
                self.note_operand(end, span);
                self.note_trap(TrapCode::OutOfBounds, span);
            }
            Rvalue::SliceOffset { base, sub } => {
                self.note_read(base, span);
                self.note_read(sub, span);
                self.note_trap(TrapCode::OutOfBounds, span);
            }
            Rvalue::Len(place) => self.note_read(place, span),
            Rvalue::TableNew { capacity, .. } => self.note_operand(capacity, span),
            Rvalue::BufferView { table, .. } => self.note_read(table, span),
            Rvalue::TableContains { table, handle } => {
                self.note_read(table, span);
                self.note_operand(handle, span);
            }
            Rvalue::TableInsert { table, value } => {
                self.note_read(table, span);
                self.note_write(table, span);
                self.note_operand(value, span);
            }
            Rvalue::TableTryInsert { table, value, .. } => {
                self.note_read(table, span);
                self.note_write(table, span);
                self.note_operand(value, span);
            }
            Rvalue::TableGet { table, handle } => {
                self.note_read(table, span);
                self.note_operand(handle, span);
            }
            Rvalue::TableGetMut { table, handle } => {
                self.note_read(table, span);
                self.note_write(table, span);
                self.note_operand(handle, span);
            }
            Rvalue::TableGetAt { dense_index, .. }
            | Rvalue::TableHandleAt { dense_index, .. } => {
                self.note_operand(dense_index, span);
            }
            Rvalue::ColumnsNew { capacity, .. } => self.note_operand(capacity, span),
            Rvalue::ColumnsTryPush { columns, value, .. } => {
                self.note_read(columns, span);
                self.note_write(columns, span);
                self.note_operand(value, span);
            }
            Rvalue::ColumnsGetAt { columns, index } => {
                self.note_read(columns, span);
                self.note_operand(index, span);
            }
            Rvalue::ColumnsProject { columns, .. } => self.note_read(columns, span),
            Rvalue::ColumnsViewLen { view } | Rvalue::ColumnsViewField { view, .. } => {
                self.note_read(view, span)
            }
            Rvalue::ColumnsIntoTable { columns, .. } => self.note_read(columns, span),
            Rvalue::Alloc { count, .. } => self.note_operand(count, span),
        }
    }

    fn note_statement(&mut self, statement: &Statement) {
        match statement {
            Statement::Assign {
                place,
                rvalue,
                span,
            } => {
                self.note_write(place, *span);
                self.note_rvalue(rvalue, *span);
            }
            Statement::WriteGlobal { value, span, .. } => self.note_operand(value, *span),
            Statement::TableReserve {
                table,
                additional,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(additional, *span);
            }
            Statement::TableSet {
                table,
                handle,
                value,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle, *span);
                self.note_operand(value, *span);
            }
            Statement::TableSetAt {
                table,
                dense_index,
                value,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(dense_index, *span);
                self.note_operand(value, *span);
            }
            Statement::TableRemove {
                table,
                handle,
                dst,
                span,
            }
            | Statement::TableSwapRemove {
                table,
                handle,
                dst,
                span,
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle, *span);
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::TableTake {
                table,
                handle,
                dst,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle, *span);
                self.note_write(dst, *span);
            }
            Statement::TableRetainMut {
                table,
                extra_args,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::TablePairMut {
                table,
                handle_a,
                handle_b,
                extra_args,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                self.note_operand(handle_a, *span);
                self.note_operand(handle_b, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::TableForEachPairMut {
                table,
                extra_args,
                span,
                ..
            } => {
                self.note_read(table, *span);
                self.note_write(table, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::ColumnsReserve {
                columns,
                additional,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(additional, *span);
            }
            Statement::ColumnsClear { columns, span } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
            }
            Statement::ColumnsPush {
                columns,
                value,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(value, *span);
            }
            Statement::ColumnsSetAt {
                columns,
                index,
                value,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(index, *span);
                self.note_operand(value, *span);
            }
            Statement::ColumnsPop { columns, dst, span } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::ColumnsRemove {
                columns,
                index,
                dst,
                span,
            }
            | Statement::ColumnsSwapRemove {
                columns,
                index,
                dst,
                span,
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(index, *span);
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::ColumnsRetainMut {
                columns,
                extra_args,
                span,
                ..
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
            }
            Statement::ColumnsWithAt {
                columns,
                index,
                extra_args,
                dst,
                span,
                ..
            } => {
                self.note_read(columns, *span);
                self.note_write(columns, *span);
                self.note_operand(index, *span);
                for arg in extra_args {
                    self.note_operand(arg, *span);
                }
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::Swap { a, b, span } => {
                self.note_read(a, *span);
                self.note_read(b, *span);
                self.note_write(a, *span);
                self.note_write(b, *span);
            }
            Statement::CapabilityCall {
                cap,
                method,
                args,
                dst,
                span,
            } => {
                push_unique_fact(
                    &mut self.contract.effects,
                    Fact::proven(cap.clone(), *span, FactOrigin::Body),
                );
                if capability_method_may_suspend(method) {
                    self.contract.possible_suspension = Fact::proven(
                        SuspensionFact::MaySuspend,
                        *span,
                        FactOrigin::Body,
                    );
                }
                for arg in args {
                    self.note_operand(arg, *span);
                }
                if let Some(dst) = dst {
                    self.note_write(dst, *span);
                }
            }
            Statement::Print { value, span, .. } => {
                if let Some(value) = value {
                    self.note_operand(value, *span);
                }
                push_unique_fact(
                    &mut self.contract.effects,
                    Fact::proven("io".to_owned(), *span, FactOrigin::Body),
                );
            }
            Statement::Drop { place, span } => self.note_read(place, *span),
            Statement::StorageLive { .. } | Statement::StorageDead { .. } | Statement::Nop { .. } => {}
            Statement::Assert { cond, code, span } => {
                self.note_operand(cond, *span);
                self.note_trap(*code, *span);
            }
        }
    }
}

fn capability_method_may_suspend(method: &str) -> bool {
    matches!(
        method,
        "recv"
            | "send"
            | "recv_wait"
            | "send_wait"
            | "wait"
            | "wait_event"
            | "join"
            | "sleep"
            | "acquire"
            | "lock"
            | "with"
    ) || method.contains("recv")
        || method.contains("wait")
        || method.contains("sleep")
}

fn intrinsic_may_suspend(intrinsic: &MirIntrinsic) -> bool {
    matches!(
        intrinsic,
        MirIntrinsic::ChanRecv { .. }
            | MirIntrinsic::ChanSend { .. }
            | MirIntrinsic::ChanRecvWait { .. }
            | MirIntrinsic::ChanSendWait { .. }
            | MirIntrinsic::ChanSelectWait
            | MirIntrinsic::NetWait { .. }
            | MirIntrinsic::LockAcquire
            | MirIntrinsic::LockWith { .. }
            | MirIntrinsic::TaskScopeRun { .. }
            | MirIntrinsic::TaskScopeJoin
            | MirIntrinsic::TaskScopeNew
            | MirIntrinsic::TaskSpawn { .. }
            | MirIntrinsic::ParForReduce { .. }
    )
}

pub(super) fn mir_transfer_status(
    module: &Module,
    ty: &Type,
    requirement: TransferRequirement,
) -> TransferStatus {
    fn check(
        module: &Module,
        ty: &Type,
        requirement: TransferRequirement,
        seen: &mut Vec<(Type, TransferRequirement)>,
    ) -> bool {
        if seen.iter().any(|(seen_ty, seen_req)| seen_ty == ty && *seen_req == requirement) {
            return true;
        }
        seen.push((ty.clone(), requirement));
        let ok = match ty {
            Type::Unit | Type::Bool | Type::I32 | Type::I64 | Type::U32 | Type::U64
            | Type::F32 | Type::F64 | Type::Vec2 | Type::Vec3 | Type::Vec4 | Type::Mat4 => true,
            Type::Func(_) => false,
            Type::Ref { mutable, inner } => {
                requirement == TransferRequirement::Sync
                    && !*mutable
                    && check(module, inner, requirement, seen)
            }
            Type::Slice { mutable, elem } => {
                requirement == TransferRequirement::Sync
                    && !*mutable
                    && check(module, elem, requirement, seen)
            }
            Type::ColumnsView { mutable, .. } => {
                requirement == TransferRequirement::Sync && !*mutable
            }
            Type::Tuple(items) => items.iter().all(|ty| check(module, ty, requirement, seen)),
            Type::Array(inner, _) => check(module, inner, requirement, seen),
            Type::Struct(id) => {
                if module.linear_structs.contains(id) {
                    false
                } else {
                    module.structs.get(id.index()).is_some_and(|def| {
                        def.fields
                            .iter()
                            .all(|field| check(module, &field.ty, requirement, seen))
                    })
                }
            }
            Type::Enum(id) => {
                if module.linear_enums.contains(id) {
                    false
                } else {
                    module.enums.get(id.index()).is_some_and(|def| {
                        def.variants.iter().all(|variant| {
                            variant
                                .payload
                                .iter()
                                .all(|ty| check(module, ty, requirement, seen))
                        })
                    })
                }
            }
            Type::Table(elem) | Type::Columns(elem) => module
                .table_types
                .get(elem.index())
                .is_some_and(|def| check(module, &def.elem_ty, requirement, seen)),
            Type::Handle(table) => module
                .tables
                .get(table.index())
                .and_then(|def| module.table_types.get(def.elem_type.index()))
                .is_some_and(|def| check(module, &def.elem_ty, requirement, seen)),
        };
        seen.pop();
        ok
    }
    let mut seen = Vec::new();
    if check(module, ty, requirement, &mut seen) {
        TransferStatus::Satisfied
    } else {
        TransferStatus::Violated
    }
}

pub(super) fn mir_direct_contract(module: &Module, func: &Function) -> FunctionContract {
    let visibility = if func.is_pub {
        ContractVisibility::Public
    } else {
        ContractVisibility::Private
    };
    let mut contract = FunctionContract::new(func.name.clone(), visibility, func.span);
    contract.allocation = Fact::proven(AllocationFact::NoAlloc, func.span, FactOrigin::Body);
    contract.possible_suspension =
        Fact::proven(SuspensionFact::NoSuspend, func.span, FactOrigin::Body);

    for cap in &func.needs.caps {
        push_unique_fact(
            &mut contract.effects,
            Fact::proven(cap.clone(), func.span, FactOrigin::Declared),
        );
    }
    if func.is_no_alloc {
        push_unique_fact(
            &mut contract.effects,
            Fact::proven("@no_alloc".to_owned(), func.span, FactOrigin::Declared),
        );
    }

    for (index, decl) in func.param_locals().iter().enumerate() {
        if func.param_takes.get(index) == Some(&true) {
            push_unique_fact(
                &mut contract.consumed,
                Fact::proven(format!("param:{}", decl.name), decl.span, FactOrigin::Declared),
            );
        }
    }

    if func.return_loan_shared_mask != 0 || func.return_loan_mut_mask != 0 {
        for (index, param) in func.param_locals().iter().enumerate() {
            if index < 64 && (func.return_loan_shared_mask & (1u64 << index)) != 0 {
                push_unique_fact(
                    &mut contract.escaping_origins,
                    Fact::proven(
                        format!("return<-param:{}:shared", param.name),
                        func.span,
                        FactOrigin::Body,
                    ),
                );
            }
            if index < 64 && (func.return_loan_mut_mask & (1u64 << index)) != 0 {
                push_unique_fact(
                    &mut contract.escaping_origins,
                    Fact::proven(
                        format!("return<-param:{}:mut", param.name),
                        func.span,
                        FactOrigin::Body,
                    ),
                );
            }
        }
    }

    if let Some(intrinsic) = &func.intrinsic {
        if intrinsic_may_suspend(intrinsic) {
            contract.possible_suspension =
                Fact::proven(SuspensionFact::MaySuspend, func.span, FactOrigin::Body);
        }
        match intrinsic {
            MirIntrinsic::SharedNew { .. }
            | MirIntrinsic::SharedClone { .. }
            | MirIntrinsic::SharedGet { .. }
            | MirIntrinsic::SharedRefCount { .. }
            | MirIntrinsic::SharedDrop { .. }
            | MirIntrinsic::OnceGet { .. }
            | MirIntrinsic::OnceLockNew { .. }
            | MirIntrinsic::OnceLockCommit { .. }
            | MirIntrinsic::FatPtrClone { .. }
            | MirIntrinsic::WeakDowngrade { .. }
            | MirIntrinsic::WeakClone { .. }
            | MirIntrinsic::WeakUpgrade { .. }
            | MirIntrinsic::WeakStrongCount { .. }
            | MirIntrinsic::WeakWeakCount { .. }
            | MirIntrinsic::WeakDrop { .. }
            | MirIntrinsic::FatPtrMake { owned: true, .. }
            | MirIntrinsic::AtomicU64New
            | MirIntrinsic::AtomicBoolNew
            | MirIntrinsic::ChanNew { .. }
            | MirIntrinsic::ChanNewRendezvous { .. }
            | MirIntrinsic::HandleSlot { op: crate::HandleOp::Publish, .. }
            | MirIntrinsic::LockNew { .. }
            | MirIntrinsic::TaskScopeRun { .. }
            | MirIntrinsic::TaskScopeNew
            | MirIntrinsic::TaskSpawn { .. }
            | MirIntrinsic::TaskScopeJoin
            | MirIntrinsic::ParForReduce { .. } => {
                contract.allocation =
                    Fact::proven(AllocationFact::MayAlloc, func.span, FactOrigin::Body);
            }
            MirIntrinsic::ExternCall { .. } => {
                contract.allocation =
                    Fact::unknown(AllocationFact::Unknown, func.span, FactOrigin::Unknown);
                contract.possible_suspension =
                    Fact::unknown(SuspensionFact::Unknown, func.span, FactOrigin::Unknown);
                push_unique_fact(
                    &mut contract.trap_behavior,
                    Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
                );
                push_unique_fact(
                    &mut contract.writes,
                    Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
                );
                push_unique_fact(
                    &mut contract.effects,
                    Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
                );
            }
            _ => {}
        }
    }
    if func.extern_c.is_some() {
        contract.allocation =
            Fact::unknown(AllocationFact::Unknown, func.span, FactOrigin::Unknown);
        contract.possible_suspension =
            Fact::unknown(SuspensionFact::Unknown, func.span, FactOrigin::Unknown);
        push_unique_fact(
            &mut contract.trap_behavior,
            Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
        );
        push_unique_fact(
            &mut contract.writes,
            Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
        );
        push_unique_fact(
            &mut contract.effects,
            Fact::unknown("unknown".to_owned(), func.span, FactOrigin::Unknown),
        );
    }

    let mut scan = MirContractScan {
        module,
        func,
        contract,
        field_accesses: BTreeMap::new(),
    };
    for block in &func.blocks {
        for statement in &block.stmts {
            scan.note_statement(statement);
        }
        match &block.terminator {
            Terminator::Branch { cond, span, .. } => scan.note_operand(cond, *span),
            Terminator::SwitchInt { discr, span, .. } => scan.note_operand(discr, *span),
            Terminator::Call {
                callee,
                args,
                dst,
                span,
                ..
            } => {
                scan.note_operand(callee, *span);
                for arg in args {
                    scan.note_operand(arg, *span);
                }
                if let Some(dst) = dst {
                    scan.note_write(dst, *span);
                }
            }
            Terminator::Return { value, span } => scan.note_operand(value, *span),
            Terminator::Trap { code, span } => scan.note_trap(*code, *span),
            Terminator::Unreachable { span } => scan.note_trap(TrapCode::Unreachable, *span),
            Terminator::Goto(_) => {}
        }
    }
    let mut contract = scan.contract;
    for (root, fields) in &scan.field_accesses {
        let entries: Vec<(&String, &Span)> = fields.iter().collect();
        for (i, (left, left_span)) in entries.iter().enumerate() {
            for (right, _) in entries.iter().skip(i + 1) {
                if left == right {
                    continue;
                }
                let mut pair = [left.as_str(), right.as_str()];
                pair.sort_unstable();
                push_unique_fact(
                    &mut contract.disjointness,
                    Fact::proven(
                        DisjointFact {
                            left: format!("{root}.{}", pair[0]),
                            right: format!("{root}.{}", pair[1]),
                        },
                        **left_span,
                        FactOrigin::Body,
                    ),
                );
            }
        }
    }

    if matches!(contract.allocation.value, AllocationFact::NoAlloc) {
        let mut allocating_span = None;
        let mut unknown_span = None;
        for path in crate::no_alloc::allocation_paths(module, func) {
            let span = path
                .hops
                .last()
                .map_or(func.span, |(_, span)| if span.is_synthetic() { func.span } else { *span });
            match path.kind {
                "IndirectCall" | "ForeignCall" | "ProviderCall" => {
                    unknown_span.get_or_insert(span);
                }
                _ => {
                    allocating_span.get_or_insert(span);
                    break;
                }
            }
        }
        if let Some(span) = allocating_span {
            contract.allocation =
                Fact::proven(AllocationFact::MayAlloc, span, FactOrigin::Body);
        } else if let Some(span) = unknown_span {
            contract.allocation =
                Fact::unknown(AllocationFact::Unknown, span, FactOrigin::Unknown);
        }
    }

    if !func.carried_transfer.is_empty() {
        for carried in &func.carried_transfer {
            let mut fact = carried.clone();
            // Lowering preserves source obligations across type erasure, while MIR
            // still overrides any false `Satisfied` when it can directly prove a violation.
            let subject_ty = if fact.value.subject == "return" {
                Some(&func.ret_ty)
            } else {
                fact.value.subject.strip_prefix("param:").and_then(|name| {
                    func.param_locals()
                        .iter()
                        .find(|decl| decl.name == name)
                        .map(|decl| match &decl.ty {
                            // Unwrap calling-convention refs added for `mut` or by-ref reads.
                            Type::Ref { inner, .. } => inner.as_ref(),
                            other => other,
                        })
                })
            };
            if let Some(ty) = subject_ty {
                if fact.value.status == TransferStatus::Satisfied
                    && mir_transfer_status(module, ty, fact.value.requirement)
                        == TransferStatus::Violated
                {
                    fact.value.status = TransferStatus::Violated;
                }
            }
            push_unique_fact(&mut contract.transfer_obligations, fact);
        }
    } else {
        for index in 0..func.param_count.min(64) {
            let local = LocalId(index as u32);
            let decl = &func.locals[local.index()];
            for requirement in [TransferRequirement::Send, TransferRequirement::Sync] {
                let status = mir_transfer_status(module, &decl.ty, requirement);
                push_unique_fact(
                    &mut contract.transfer_obligations,
                    Fact::proven(
                        TransferObligation {
                            subject: format!("param:{}", decl.name),
                            requirement,
                            status,
                            detail: format!("{:?}", decl.ty),
                        },
                        decl.span,
                        FactOrigin::Body,
                    ),
                );
            }
        }
        for requirement in [TransferRequirement::Send, TransferRequirement::Sync] {
            let status = mir_transfer_status(module, &func.ret_ty, requirement);
            push_unique_fact(
                &mut contract.transfer_obligations,
                Fact::proven(
                    TransferObligation {
                        subject: "return".to_owned(),
                        requirement,
                        status,
                        detail: format!("{:?}", func.ret_ty),
                    },
                    func.span,
                    FactOrigin::Body,
                ),
            );
        }
    }

    if module.target.is_some() || module.declared_targets.is_some() {
        let declared = module.declared_targets.as_deref();
        let native_only = func.extern_c.is_some()
            || matches!(func.intrinsic, Some(MirIntrinsic::ExternCall { .. }));
        for label in ["native", "web"] {
            let in_manifest = match declared {
                None => true,
                Some(targets) => targets.iter().any(|t| t == label),
            };
            let available = in_manifest && !(native_only && label == "web");
            push_unique_fact(
                &mut contract.target_availability,
                Fact::proven(
                    TargetFact {
                        target: label.to_owned(),
                        available,
                    },
                    func.span,
                    FactOrigin::Declared,
                ),
            );
        }
    }

    if contract.trap_behavior.is_empty() {
        push_unique_fact(
            &mut contract.trap_behavior,
            Fact::proven("none".to_owned(), func.span, FactOrigin::Body),
        );
    }
    contract.canonicalize();
    contract
}

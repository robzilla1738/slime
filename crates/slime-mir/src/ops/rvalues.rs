use super::*;

macro_rules! define_binop_enum {
    ($(($variant:ident, $($rest:tt)*)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum BinOp {
            $($variant,)*
        }
    };
}
crate::for_each_binop!(define_binop_enum);

macro_rules! define_unop_enum {
    ($(($variant:ident, $($rest:tt)*)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum UnOp {
            $($variant,)*
        }
    };
}
crate::for_each_unop!(define_unop_enum);

macro_rules! define_cast_enum {
    ($(($variant:ident, $($rest:tt)*)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum CastKind {
            $($variant,)*
        }
    };
}
crate::for_each_cast!(define_cast_enum);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum AggregateKind {
    Struct(StructId),
    Enum { enum_id: EnumId, variant: u32 },
    Tuple,
    Array(Type),
    Vec2,
    Vec3,
    Vec4,
    Mat4,
}

/// Per-table counters. The numeric discriminants are the stable JIT ABI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum TableMetric {
    Capacity = 0,
    Holes = 1,
    Retired = 2,
    Growth = 3,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Rvalue {
    Use(Operand),
    Borrow { mutable: bool, place: Place },
    BinaryOp { op: BinOp, lhs: Operand, rhs: Operand },
    UnaryOp { op: UnOp, operand: Operand },
    Cast { kind: CastKind, operand: Operand },
    Aggregate { kind: AggregateKind, operands: Vec<Operand> },
    EnumTag(Place),
    /// Immutable UTF-8 or raw `embed` data. Each byte uses the U32 register carrier.
    StaticBytes(Vec<u8>),
    /// Checked, non-owning half-open view. Both bounds are u64 on every backend.
    Subslice { place: Place, start: Operand, end: Operand, mutable: bool },
    /// O(1) provenance-checked byte/element offset of `sub` within `base` (`u64`).
    /// Traps `OutOfBounds` if `sub` does not derive from `base`'s backing buffer.
    SliceOffset { base: Place, sub: Place },
    Len(Place),
    ReadGlobal(GlobalId),
    /// Allocates a new SoA table (counts as an allocation site for `@no_alloc`).
    TableNew { table_id: TableId, capacity: Operand },
    TableLen { table: Place },
    /// Allocated element slots in a dense vector or string buffer.
    BufferCapacity { table: Place },
    /// Read one counter from a generational table, never a dense buffer.
    TableMetric { table: Place, metric: TableMetric },
    /// A scoped, zero-copy view of a contiguous collection.
    BufferView { table: Place, mutable: bool },
    /// Immutable backing view of an `Owned<V>` buffer (stable provenance across moves).
    FreezeBuffer { table: Place },
    TableContains { table: Place, handle: Operand },
    /// Inserts value into table, returning a generational `Handle(table_id)`.
    /// Counts as an allocation site for `@no_alloc` (may grow backing columns).
    TableInsert { table: Place, value: Operand },
    /// Fixed-capacity, `@no_alloc`-safe insert returning `result_enum`
    /// (variant 0 = `Ok(Handle(tid))`, variant 1 = `Err(CapacityError)` when full or slot-exhausted).
    TableTryInsert {
        table: Place,
        value: Operand,
        result_enum: EnumId,
    },
    TableGet { table: Place, handle: Operand },
    TableGetMut { table: Place, handle: Operand },
    TableGetAt { table: Place, dense_index: Operand },
    TableHandleAt { table: Place, dense_index: Operand },
    /// Extract `(table_id, slot, generation)` from a generational `Handle(table_id)` as `(u32, u32, u32)`.
    HandleParts(Operand),
    /// Allocates a new handle-free SoA columns store (counts as an allocation site for `@no_alloc`).
    ColumnsNew { elem_type: ElemTypeId, capacity: Operand },
    ColumnsLen { columns: Place },
    ColumnsCap { columns: Place },
    /// Fixed-capacity, `@no_alloc`-safe append returning `result_enum` (`Ok(())` / `Err(CapacityError)`).
    ColumnsTryPush {
        columns: Place,
        value: Operand,
        result_enum: EnumId,
    },
    ColumnsGetAt { columns: Place, index: Operand },
    /// Scoped, zero-copy borrowed view over a compile-time subset of columns.
    ColumnsProject {
        columns: Place,
        fields: Vec<u32>,
        mutable: bool,
    },
    ColumnsViewLen { view: Place },
    /// Yields a borrowed slice for projected column index `field_pos` within the view.
    ColumnsViewField { view: Place, field_pos: u32 },
    /// Moves a `table<T>`'s dense columns directly into a handle-free `columns<T>`, freeing handle metadata.
    TableIntoColumns { table: Place },
    /// Moves a `columns<T>`'s dense columns directly into a generational `table<T>` with fresh identity slots.
    ColumnsIntoTable { columns: Place, table_id: TableId },
    /// Explicit heap allocation returning an owned scoped mutable reference.
    Alloc { ty: Type, count: Operand },
}

/// Formatting kind for [`Statement::Print`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PrintFormat {
    Empty,
    Str,
    String,
    Bool,
    Signed,
    Unsigned,
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Statement {
    Assign { place: Place, rvalue: Rvalue, span: Span },
    WriteGlobal { global: GlobalId, value: Operand, span: Span },
    TableReserve { table: Place, additional: Operand, span: Span },
    TableSet { table: Place, handle: Operand, value: Operand, span: Span },
    TableSetAt { table: Place, dense_index: Operand, value: Operand, span: Span },
    TableRemove { table: Place, handle: Operand, dst: Option<Place>, span: Span },
    TableSwapRemove { table: Place, handle: Operand, dst: Option<Place>, span: Span },
    /// Move the live row at `handle` into `dst` and remove its slot without running element drop.
    TableTake { table: Place, handle: Operand, swap: bool, dst: Place, span: Span },
    TableRetainMut {
        table: Place,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    TablePairMut {
        table: Place,
        handle_a: Operand,
        handle_b: Operand,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    TableForEachPairMut {
        table: Place,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    ColumnsReserve { columns: Place, additional: Operand, span: Span },
    ColumnsClear { columns: Place, span: Span },
    ColumnsPush { columns: Place, value: Operand, span: Span },
    ColumnsSetAt { columns: Place, index: Operand, value: Operand, span: Span },
    ColumnsPop { columns: Place, dst: Option<Place>, span: Span },
    ColumnsRemove { columns: Place, index: Operand, dst: Option<Place>, span: Span },
    ColumnsSwapRemove { columns: Place, index: Operand, dst: Option<Place>, span: Span },
    ColumnsRetainMut {
        columns: Place,
        callback: FuncId,
        extra_args: Vec<Operand>,
        span: Span,
    },
    /// Scoped SoA row access. Use a dense u32 for columns and a typed
    /// generational handle for a table. Writeback preserves row ownership.
    ColumnsWithAt {
        columns: Place,
        index: Operand,
        mutable: bool,
        callback: FuncId,
        extra_args: Vec<Operand>,
        dst: Option<Place>,
        span: Span,
    },
    Swap {
        a: Place,
        b: Place,
        span: Span,
    },
    CapabilityCall {
        cap: String,
        method: String,
        args: Vec<Operand>,
        dst: Option<Place>,
        span: Span,
    },
    Print {
        format: PrintFormat,
        value: Option<Operand>,
        newline: bool,
        span: Span,
    },
    Drop { place: Place, span: Span },
    StorageLive { local: LocalId, span: Span },
    StorageDead { local: LocalId, span: Span },
    Assert { cond: Operand, code: TrapCode, span: Span },
    Nop { span: Span },
}

impl Statement {
    pub(crate) fn span_mut(&mut self) -> &mut Span {
        match self {
            Statement::Assign { span, .. }
            | Statement::WriteGlobal { span, .. }
            | Statement::TableReserve { span, .. }
            | Statement::TableSet { span, .. }
            | Statement::TableSetAt { span, .. }
            | Statement::TableRemove { span, .. }
            | Statement::TableSwapRemove { span, .. }
            | Statement::TableTake { span, .. }
            | Statement::TableRetainMut { span, .. }
            | Statement::TablePairMut { span, .. }
            | Statement::TableForEachPairMut { span, .. }
            | Statement::ColumnsReserve { span, .. }
            | Statement::ColumnsClear { span, .. }
            | Statement::ColumnsPush { span, .. }
            | Statement::ColumnsSetAt { span, .. }
            | Statement::ColumnsPop { span, .. }
            | Statement::ColumnsRemove { span, .. }
            | Statement::ColumnsSwapRemove { span, .. }
            | Statement::ColumnsRetainMut { span, .. }
            | Statement::ColumnsWithAt { span, .. }
            | Statement::Swap { span, .. }
            | Statement::CapabilityCall { span, .. }
            | Statement::Print { span, .. }
            | Statement::Drop { span, .. }
            | Statement::StorageLive { span, .. }
            | Statement::StorageDead { span, .. }
            | Statement::Assert { span, .. }
            | Statement::Nop { span } => span,
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Statement::Assign { span, .. }
            | Statement::WriteGlobal { span, .. }
            | Statement::TableReserve { span, .. }
            | Statement::TableSet { span, .. }
            | Statement::TableSetAt { span, .. }
            | Statement::TableRemove { span, .. }
            | Statement::TableSwapRemove { span, .. }
            | Statement::TableTake { span, .. }
            | Statement::TableRetainMut { span, .. }
            | Statement::TablePairMut { span, .. }
            | Statement::TableForEachPairMut { span, .. }
            | Statement::ColumnsReserve { span, .. }
            | Statement::ColumnsClear { span, .. }
            | Statement::ColumnsPush { span, .. }
            | Statement::ColumnsSetAt { span, .. }
            | Statement::ColumnsPop { span, .. }
            | Statement::ColumnsRemove { span, .. }
            | Statement::ColumnsSwapRemove { span, .. }
            | Statement::ColumnsRetainMut { span, .. }
            | Statement::ColumnsWithAt { span, .. }
            | Statement::Swap { span, .. }
            | Statement::CapabilityCall { span, .. }
            | Statement::Print { span, .. }
            | Statement::Drop { span, .. }
            | Statement::StorageLive { span, .. }
            | Statement::StorageDead { span, .. }
            | Statement::Assert { span, .. }
            | Statement::Nop { span } => *span,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub enum Terminator {
    Goto(BlockId),
    Branch {
        cond: Operand,
        then_block: BlockId,
        else_block: BlockId,
        span: Span,
    },
    SwitchInt {
        discr: Operand,
        targets: Vec<(u64, BlockId)>,
        otherwise: BlockId,
        span: Span,
    },
    Call {
        callee: Operand,
        args: Vec<Operand>,
        dst: Option<Place>,
        next: BlockId,
        span: Span,
    },
    Return { value: Operand, span: Span },
    Trap { code: TrapCode, span: Span },
    Unreachable { span: Span },
}

impl Terminator {
    pub(crate) fn span_mut(&mut self) -> Option<&mut Span> {
        match self {
            Terminator::Goto(_) => None,
            Terminator::Branch { span, .. }
            | Terminator::SwitchInt { span, .. }
            | Terminator::Call { span, .. }
            | Terminator::Return { span, .. }
            | Terminator::Trap { span, .. }
            | Terminator::Unreachable { span } => Some(span),
        }
    }

    pub fn successors(&self) -> Vec<BlockId> {
        match self {
            Terminator::Goto(b) => vec![*b],
            Terminator::Branch {
                then_block,
                else_block,
                ..
            } => vec![*then_block, *else_block],
            Terminator::SwitchInt {
                targets, otherwise, ..
            } => {
                let mut v: Vec<BlockId> = targets.iter().map(|(_, b)| *b).collect();
                v.push(*otherwise);
                v
            }
            Terminator::Call { next, .. } => vec![*next],
            Terminator::Return { .. }
            | Terminator::Trap { .. }
            | Terminator::Unreachable { .. } => Vec::new(),
        }
    }

    pub fn span(&self) -> Span {
        match self {
            Terminator::Goto(_) => Span::synthetic(),
            Terminator::Branch { span, .. }
            | Terminator::SwitchInt { span, .. }
            | Terminator::Call { span, .. }
            | Terminator::Return { span, .. }
            | Terminator::Trap { span, .. }
            | Terminator::Unreachable { span } => *span,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Hash)]
pub struct BasicBlock {
    pub id: BlockId,
    pub stmts: Vec<Statement>,
    pub terminator: Terminator,
}

impl BasicBlock {
    pub fn push(&mut self, stmt: Statement) {
        self.stmts.push(stmt);
    }

    pub fn set_term(&mut self, term: Terminator) {
        self.terminator = term;
    }
}

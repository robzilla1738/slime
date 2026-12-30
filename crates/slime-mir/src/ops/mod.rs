use crate::span::Span;
use crate::types::{
    BlockId, CapabilitySet, ElemTypeId, EnumDef, EnumId, ExternFnId, FuncId, FuncSig, FuncSigId,
    GlobalId, GpuParamAttr, GpuStage, LocalId, StructDef, StructId, TableDef, TableId,
    TableTypeDef, TrapCode, Type, VtableId,
};


mod module;
mod function;
mod rvalues;
pub use module::*;
pub use function::*;
pub use rvalues::*;

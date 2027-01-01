//! Static worst-case stack, heap allocation, step, and chip timing analysis (K02).

pub mod analyze;
pub mod asm;
pub mod loops;
pub mod model;
mod stack_su;

pub use analyze::{
    analyze_function, analyze_module, verify_machine_stack_su, AllocBoundSite, BoundReport,
    LoopBoundReport, MachineStackReport,
};
pub use asm::{analyze_machine_wcet, parse_objdump_function, score_machine_trace, MachineInsn, MachineWcetReport, TraceCost};
pub use loops::{find_natural_loops, IrreducibleCycle, LoopForest, NaturalLoop};
pub use model::{AllocPolicy, BoundConfig, ChipModel, IntRange, LoopBoundOrigin, LoopBoundTable, OpCycleCosts, TargetIsa};

//! Target chip timing models, allocation policies, and loop-bound annotations.

use std::collections::BTreeMap;

use crate::span::Span;
use crate::types::{BlockId, FuncId, LayoutRule, LocalId};

/// Instruction set modeled by [`ChipModel`] for machine-code WCET checking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TargetIsa {
    ThumbV7em,
    Rv32imac,
}

/// Conservative per-operation cycle costs for MIR-level worst-case timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OpCycleCosts {
    pub alu: u64,
    pub mul: u64,
    pub div_rem: u64,
    pub shift: u64,
    pub bit_count: u64,
    pub float_basic: u64,
    pub float_div_sqrt: u64,
    pub float_math: u64,
    pub cast: u64,
    pub mem_load: u64,
    pub mem_store: u64,
    pub branch_taken: u64,
    pub branch_not_taken: u64,
    pub call_overhead: u64,
    pub fn_prologue_epilogue: u64,
    pub move_op: u64,
    pub vec_scalar_op: u64,
    pub trap_check: u64,
    pub table_op: u64,
}

/// Hardware parameters and cycle model for a deterministic target chip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChipModel {
    pub name: &'static str,
    pub isa: TargetIsa,
    pub clock_hz: u64,
    pub layout_rule: LayoutRule,
    pub pointer_bytes: u64,
    pub stack_align: u64,
    pub frame_header_bytes: u64,
    pub interrupt_frame_bytes: u64,
    pub op_costs: OpCycleCosts,
}

impl ChipModel {
    /// ARM Cortex-M4 (`mps2-an386`, `thumbv7em-none-eabihf`, 25 MHz SysTick clock).
    ///
    /// Cycle costs follow the ARM Cortex-M4 Technical Reference Manual (3-stage
    /// in-order pipeline, FPv4-SP, no cache): single-cycle ALU/MUL/shift, up to
    /// 12-cycle `SDIV`/`UDIV`, 2-cycle load/store, and 3-cycle taken branch refill.
    pub const fn cortex_m4_25mhz() -> Self {
        Self {
            name: "cortex-m4-25mhz",
            isa: TargetIsa::ThumbV7em,
            clock_hz: 25_000_000,
            layout_rule: LayoutRule::Wasm32Abi,
            pointer_bytes: 4,
            stack_align: 8,
            frame_header_bytes: 8,
            // 8 hardware words + optional FP state (18 words) + alignment, matching tools/freestanding/build.py.
            interrupt_frame_bytes: 112,
            op_costs: OpCycleCosts {
                alu: 1,
                mul: 1,
                div_rem: 12,
                shift: 1,
                bit_count: 1,
                float_basic: 1,
                float_div_sqrt: 14,
                float_math: 120,
                cast: 1,
                mem_load: 2,
                mem_store: 2,
                branch_taken: 3,
                branch_not_taken: 1,
                call_overhead: 6,
                fn_prologue_epilogue: 4,
                move_op: 1,
                vec_scalar_op: 1,
                trap_check: 2,
                table_op: 8,
            },
        }
    }

    /// SiFive FE310-G002 / E31 (`sifive_e`, `riscv32-unknown-none-elf`, 16 MHz oscillator clock).
    ///
    /// Cycle costs follow the SiFive E31 Core Complex Manual (in-order scalar
    /// pipeline): single-cycle RV32I ALU/shift, 5-cycle RV32M `MUL`, up to
    /// 33-cycle RV32M `DIV`/`REM`, 3-cycle load, 2-cycle store, and 3-cycle branch.
    pub const fn fe310_rv32imac_16mhz() -> Self {
        Self {
            name: "fe310-rv32imac-16mhz",
            isa: TargetIsa::Rv32imac,
            clock_hz: 16_000_000,
            layout_rule: LayoutRule::Wasm32Abi,
            pointer_bytes: 4,
            stack_align: 16,
            frame_header_bytes: 16,
            // 16 caller-clobbered registers saved by timer_irq, matching tools/freestanding/build.py.
            interrupt_frame_bytes: 64,
            op_costs: OpCycleCosts {
                alu: 1,
                mul: 5,
                div_rem: 33,
                shift: 1,
                bit_count: 10,
                float_basic: 40,
                float_div_sqrt: 160,
                float_math: 800,
                cast: 1,
                mem_load: 3,
                mem_store: 2,
                branch_taken: 3,
                branch_not_taken: 1,
                call_overhead: 6,
                fn_prologue_epilogue: 4,
                move_op: 1,
                vec_scalar_op: 40,
                trap_check: 2,
                table_op: 12,
            },
        }
    }

    /// Convert cycles to nanoseconds, rounding UP so the bound never falls below exact time.
    pub fn cycles_to_ns(&self, cycles: u64) -> Option<u64> {
        if self.clock_hz == 0 {
            return None;
        }
        let hz = u128::from(self.clock_hz);
        let num = u128::from(cycles)
            .checked_mul(1_000_000_000u128)?
            .checked_add(hz - 1)?;
        u64::try_from(num / hz).ok()
    }
}

/// How heap allocations are treated by the bounds analyzer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AllocPolicy {
    /// Reject every reachable heap allocation (always enforced on `@no_alloc`, `@real_time`, `@gpu`).
    ForbidAll,
    /// Allow statically bounded allocations (`Alloc`, `TableNew`, `ColumnsNew` with proven constant
    /// sizes/counts) and reject all dynamic or unbounded heap growth.
    #[default]
    BoundKnown,
}

/// Closed inclusive integer interval `[min, max]` in exact `i128` arithmetic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IntRange {
    pub min: i128,
    pub max: i128,
}

impl IntRange {
    pub const fn exact(value: i128) -> Self {
        Self { min: value, max: value }
    }

    pub const fn new(min: i128, max: i128) -> Option<Self> {
        if min <= max {
            Some(Self { min, max })
        } else {
            None
        }
    }

    pub const fn exact_value(self) -> Option<i128> {
        if self.min == self.max {
            Some(self.min)
        } else {
            None
        }
    }

    pub fn intersect(self, other: Self) -> Option<Self> {
        Self::new(self.min.max(other.min), self.max.min(other.max))
    }

    pub fn checked_add(self, other: Self) -> Option<Self> {
        Self::new(self.min.checked_add(other.min)?, self.max.checked_add(other.max)?)
    }

    pub fn checked_sub(self, other: Self) -> Option<Self> {
        Self::new(self.min.checked_sub(other.max)?, self.max.checked_sub(other.min)?)
    }

    pub fn checked_mul(self, other: Self) -> Option<Self> {
        let products = [
            self.min.checked_mul(other.min)?,
            self.min.checked_mul(other.max)?,
            self.max.checked_mul(other.min)?,
            self.max.checked_mul(other.max)?,
        ];
        let min = *products.iter().min()?;
        let max = *products.iter().max()?;
        Self::new(min, max)
    }

    pub fn contains(self, value: i128) -> bool {
        self.min <= value && value <= self.max
    }

    pub const fn for_mir_type(ty: &crate::types::Type) -> Option<Self> {
        match ty {
            crate::types::Type::I32 => Some(Self { min: i32::MIN as i128, max: i32::MAX as i128 }),
            crate::types::Type::U32 => Some(Self { min: 0, max: u32::MAX as i128 }),
            crate::types::Type::I64 => Some(Self { min: i64::MIN as i128, max: i64::MAX as i128 }),
            crate::types::Type::U64 => Some(Self { min: 0, max: u64::MAX as i128 }),
            _ => None,
        }
    }
}

/// Source of a proven loop iteration bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoopBoundOrigin {
    Stated,
    Inferred,
}

/// Explicit upper bounds on loop back-edges, keyed by MIR block or source span.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoopBoundTable {
    by_block: BTreeMap<(FuncId, BlockId), u64>,
    by_span: BTreeMap<Span, u64>,
}

impl LoopBoundTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// State the maximum number of loop body iterations (back-edges for header-tested loops).
    pub fn insert_block(&mut self, func: FuncId, header: BlockId, max_iterations: u64) {
        self.by_block.insert((func, header), max_iterations);
    }

    /// State the maximum number of iterations by loop header source span.
    pub fn insert_span(&mut self, span: Span, max_iterations: u64) {
        if !span.is_synthetic() {
            self.by_span.insert(span, max_iterations);
        }
    }

    pub fn lookup(&self, func: FuncId, header: BlockId, header_span: Span) -> Option<u64> {
        self.by_block
            .get(&(func, header))
            .copied()
            .or_else(|| (!header_span.is_synthetic()).then(|| self.by_span.get(&header_span).copied()).flatten())
    }
}

/// Analysis configuration and optional hard acceptance ceilings.
#[derive(Clone, Debug)]
pub struct BoundConfig {
    pub chip: ChipModel,
    pub alloc_policy: AllocPolicy,
    pub include_interrupt_frame: bool,
    pub loop_bounds: LoopBoundTable,
    pub param_bounds: BTreeMap<(FuncId, LocalId), IntRange>,
    pub stack_limit_bytes: Option<u64>,
    pub alloc_limit_bytes: Option<u64>,
    pub step_limit: Option<u64>,
    pub time_limit_ns: Option<u64>,
}

impl BoundConfig {
    pub fn for_chip(chip: ChipModel) -> Self {
        Self {
            chip,
            alloc_policy: AllocPolicy::BoundKnown,
            include_interrupt_frame: true,
            loop_bounds: LoopBoundTable::new(),
            param_bounds: BTreeMap::new(),
            stack_limit_bytes: None,
            alloc_limit_bytes: None,
            step_limit: None,
            time_limit_ns: None,
        }
    }
}

//! Eight independent MIR optimization passes dispatched by [`PassId`].

pub mod bounds_elim;
pub mod cold_outline;
pub mod copy_removal;
pub mod dead_store;
pub mod fixed_size_alloc;
pub mod inline;
pub mod specialize;
pub mod vectorize;

use crate::ir::Module;
use crate::opt::{OptMode, PassId};

pub(crate) fn run(module: &mut Module, pass: PassId, mode: &OptMode) -> usize {
    match pass {
        PassId::Inline => inline::run(module, mode),
        PassId::Specialize => specialize::run(module, mode),
        PassId::DeadStoreElim => dead_store::run(module, mode),
        PassId::BoundsElim => bounds_elim::run(module, mode),
        PassId::CopyRemoval => copy_removal::run(module, mode),
        PassId::Vectorize => vectorize::run(module, mode),
        PassId::FixedSizeAlloc => fixed_size_alloc::run(module, mode),
        PassId::ColdOutline => cold_outline::run(module, mode),
    }
}

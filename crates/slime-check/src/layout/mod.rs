//! Layout, type-contract, place, storage and view-alias checks.
use super::*;

mod aliases;
mod contracts;
mod cycles;
mod places;
mod storage;

pub(crate) use aliases::{contains_view, ty_may_contain_fn};
pub(crate) use cycles::SpecializationFlow;
pub(crate) use places::{PlacePath, PlaceProj};
pub(crate) use storage::col_name_sets_overlap;


#[cfg(test)]
mod tests;

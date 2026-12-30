//! Places, references, aggregates and value construction.

mod places;
mod value;

pub(crate) use places::{step_mut, step_read, step_ref};
pub(crate) use value::default_value;
pub use value::const_to_value;

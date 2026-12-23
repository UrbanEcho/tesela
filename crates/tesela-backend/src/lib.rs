#![deny(warnings)]
#![deny(missing_docs)]

//! Backend contracts for Tesela ontology runtimes.
//!
//! Tesela owns the ontology contract. Hosts own concrete persistence and service integrations.

mod aggregate;
pub mod conformance;
mod linked;
#[cfg(any(feature = "dev", test))]
mod memory;
mod native;
mod query;
mod residual;
mod traits;

pub use aggregate::AggregateAccumulator;
pub use linked::{LinkedAccumulator, LinkedAggregate, PlannedLink};
#[cfg(any(feature = "dev", test))]
pub use memory::MemoryBackend;
pub use native::native_page;
pub use query::*;
pub use residual::{
    DEFAULT_PAGE_SIZE, RowAccess, RowPage, ScanOrder, aggregate_residual, aggregate_rows,
    execute_residual, execute_residual_owned, execute_residual_try_owned, execute_rows,
};
pub use traits::*;

//! Flow-insensitive concrete receivers for ordinary C++ virtual calls.

mod collect;
mod expressions;
mod facts;
mod origins;
mod receivers;
mod solve;
#[cfg(test)]
mod tests;

pub(crate) use collect::Collect;
pub(crate) use facts::Method;
pub use facts::{Facts, Origin, Slot};
pub(crate) use origins::Origins;
pub(crate) use receivers::{ReceiverPlan, RecvStateId, concrete};

const SET_MAX: usize = 64;
const THIS: usize = usize::MAX;

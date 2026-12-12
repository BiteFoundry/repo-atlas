//! Regression tests for D1: functions reading `const` and `static` items reach the functions
//! referenced in their initializers (including transitive const chains), while unused tables and
//! same-named constants in other modules do not create spurious production edges.
#[path = "const_init/fixture.rs"]
mod fixture;
#[path = "const_init/locals.rs"]
mod locals;
#[path = "const_init/scope.rs"]
mod scope;

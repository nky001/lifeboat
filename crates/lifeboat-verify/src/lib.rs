//! Verification.
//!
//! Collectors ([`database`], [`http`], [`files`], [`infrastructure`]) turn a
//! rehearsal environment into typed evidence. [`differential`] is a pure
//! function from two bodies of evidence to findings, so every verdict can be
//! reproduced from a stored report without Docker.

pub mod database;
pub mod differential;
pub mod files;
pub mod http;
pub mod infrastructure;

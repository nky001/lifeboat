//! Lifeboat domain core.
//!
//! This crate holds the vocabulary every other crate speaks and the policies that
//! must stay true no matter which infrastructure is plugged in. It performs no
//! I/O: anything that touches the outside world goes through the
//! [`runtime::ContainerRuntime`] port.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`checks`] | Declarative check definitions |
//! | [`deployment`] | Normalized model of a discovered deployment |
//! | [`policy`] | Safety assessment: what may and may not be rehearsed |
//! | [`lifecycle`] | Durable run state machine |
//! | [`evidence`] | Typed observations and check results |
//! | [`verdict`] | Findings and the final result classification |
//! | [`report`] | The versioned, secret-free result document |
//! | [`runtime`] | Port implemented by container-runtime adapters |
//! | [`ownership`] | Labels that prove a resource belongs to Lifeboat |
//! | [`secret`] | Redaction of sensitive values |

pub mod checks;
pub mod deployment;
pub mod evidence;
pub mod ids;
pub mod image;
pub mod lifecycle;
pub mod ownership;
pub mod policy;
pub mod report;
pub mod runtime;
pub mod secret;
pub mod verdict;
pub mod version;

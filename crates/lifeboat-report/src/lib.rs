//! Report renderers.
//!
//! Each renderer is a pure function of [`lifeboat_core::report::RunReport`].
//! Everything in a report that came from a deployment — service names, log
//! lines, response fields — is untrusted and is escaped for its output format.

mod digest;
mod html;
mod junit;
mod terminal;
mod text;

pub use digest::{Digest, DigestChange, DigestFinding, DigestRollback, digest};
pub use html::render_html;
pub use junit::render_junit;
pub use terminal::{Style, render_terminal};
pub use text::printable;

#[cfg(test)]
mod fixtures;

//! semguard's home (`~/.semguard`) and its cache: per-file results kept by content, so every
//! worktree, branch and CI run of a project shares them (RFD0001, "The cache").
//!
//! - [`Home`]: where semguard keeps its files, and the only place semguard reads its environment.
//! - [`ProjectId`]: which project a checkout is.
//! - [`FileCache`]: per-file results by content, and a worktree's stat index.
//! - [`Inputs`]: what a check read of a project, and whether any of it changed.
//! - [`Memories`]: what a server keeps in memory of a project's caches between checks.
//!
//! The mechanisms ([`CacheDir`], [`Digest`], [`Stat`], [`Observation`]) follow `oxc_cache`.
//! A cache never changes an answer by failing: anything unreadable is a miss, anything
//! unwritable is skipped.

mod digest;
mod dir;
mod files;
mod home;
mod inputs;
mod later;
mod memory;
mod project;
mod stat;
pub mod walk;

pub use digest::Digest;
pub use dir::CacheDir;
pub use files::{FileCache, Found, Inspected, Loaded, extractor_key};
pub use home::{
    Home, ServerMode, color_allowed, github_step_summary, in_ci, rust_analyzer_from_env,
    scip_typescript_from_env,
};
pub use inputs::{Inputs, Kind, Listing, Look};
pub use later::flush;
pub use memory::{Memories, Memory};
pub use project::ProjectId;
pub use stat::{Observation, Stat, Timestamp};

pub mod agents;
pub mod config;
pub mod create;
pub mod discovery;
pub mod git;
pub mod git_ops;
pub mod hub;
mod lossy;
pub mod moves;
pub mod references;
pub mod remote;
pub mod review;
pub mod selfbuild;

pub use config::Config;
pub use discovery::{Catalogue, Project, ScanOptions, scan};

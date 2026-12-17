//! AlitaDM: multi-connection download manager (Rust rewrite of FireDM).

pub mod config;
pub mod engine;
pub mod limiter;
pub mod probe;
pub mod util;
pub mod video;

pub use config::Settings;
pub use engine::{Downloader, Job};

//! AlitaDM: multi-connection download manager (Rust rewrite of FireDM).

pub mod config;
pub mod engine;
pub mod gui;
pub mod limiter;
pub mod manager;
pub mod probe;
pub mod server;
pub mod util;
pub mod video;

pub use config::Settings;
pub use engine::{Downloader, Job};

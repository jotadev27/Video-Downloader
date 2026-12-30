//! Rules that do not depend on the network, the screen or the file system.

pub mod errors;
pub mod links;
pub mod models;
pub mod names;
pub mod progress;
pub mod text;

pub use errors::{AppError, ErrorCode, Result};
pub use models::*;

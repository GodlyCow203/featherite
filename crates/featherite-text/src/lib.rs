//! Text storage and editing for Featherite. No UI code lives here.

mod buffer;
mod history;
pub mod motion;

pub use buffer::{Buffer, LineEnding};

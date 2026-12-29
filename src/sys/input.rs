//! Mouse and keyboard, as every system's part offers them.

use serde::{Deserialize, Serialize};

pub use super::os::input::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Button {
    Left,
    Right,
    Middle,
}

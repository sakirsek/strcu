//! The apps this computer has: listing and launching.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::i18n::Msg;

pub use super::os::apps::*;

/// Read back as well, because the list comes from the agent (agent.rs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct App {
    pub name: String,
    /// AppUserModelID or program path; used when launching
    pub id: String,
    /// Store (packaged) app
    pub store: bool,
}

/// Launches an app from the list. Ids not in the list are refused, so no arbitrary path reaches explorer.
/// The app is not a child process of strcu and stays open when strcu exits.
pub fn launch(id: &str) -> Result<App> {
    let app = list()?.into_iter().find(|a| a.id == id).context(Msg::new("err.no_app"))?;
    start(&app)?;
    Ok(app)
}

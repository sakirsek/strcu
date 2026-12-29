//! StrCu as a service of the system: what it is doing, and starting and stopping it.

pub use super::os::service::*;

/// What the system says about the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Running,
    Stopped,
    /// On its way from one to the other
    Between,
}

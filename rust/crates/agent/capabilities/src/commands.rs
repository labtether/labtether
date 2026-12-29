//! What the pages that start programs are given: the command security rules,
//! built once by the binary from the settings and environment read at start.

use std::sync::Arc;

use labtether_agent_security::CommandPolicy;

/// The command rules the pages run their programs under.
#[derive(Debug, Clone)]
pub struct Commands {
    pub(crate) policy: Arc<CommandPolicy>,
}

impl Commands {
    /// Pages start every program through `policy`.
    pub fn new(policy: CommandPolicy) -> Self {
        Self {
            policy: Arc::new(policy),
        }
    }
}

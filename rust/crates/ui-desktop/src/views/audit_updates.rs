//! What the audit log says about update plans and updates of the agent.

use super::audit_words::{Words, say};

pub(super) fn words(event: &str) -> Option<Words> {
    Some(match event {
        "rollout.create" | "update_plan.create" => say(
            "created the update plan {}",
            "create the update plan {}",
            "",
        ),
        "rollout.advance" | "update_plan.run" => {
            say("ran the update plan {}", "run the update plan {}", "")
        }
        "update_plan.approve" => say(
            "approved the update plan {}",
            "approve the update plan {}",
            "",
        ),
        "update_plan.cancel" => say(
            "canceled the update plan {}",
            "cancel the update plan {}",
            "",
        ),
        "update_plan.delete" => say(
            "deleted the update plan {}",
            "delete the update plan {}",
            "",
        ),
        "agent.update.start" => say(
            "started the agent update to {}",
            "start the agent update to {}",
            "the release",
        ),
        "agent.update.stop" => say(
            "stopped the agent update to {}",
            "stop the agent update to {}",
            "the release",
        ),
        "agent.update" => say(
            "updated the agent of {}",
            "update the agent of {}",
            "a device",
        ),
        _ => return None,
    })
}

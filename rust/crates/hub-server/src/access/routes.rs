//! What each route needs: nothing, a sign-in, a scope, or a full admin.

use axum::http::Method;

/// Access a request must have before it reaches its handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Need {
    /// The route has no sign-in, or checks its own kind of token.
    Public,
    /// Any valid token.
    SignedIn,
    /// Something a person does for their own phone. API keys need the scope.
    Own(&'static str),
    /// `<area>:<read|write|run>`. `groups:write` can change which devices a schedule or
    /// action reaches, because both can target a group.
    Scope(String),
    /// An admin whose token is not limited by scopes.
    Admin,
}

/// Returns the access that `method path` needs. A route that is not listed needs an admin.
pub(super) fn needed(method: &Method, path: &str) -> Need {
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match segments.as_slice() {
        [] | ["healthz"] => Need::Public,
        ["live-activities", ..] => Need::Own("notifications:write"),
        ["api", "v1", rest @ ..] => needed_v1(method, rest),
        ["api", "v2", rest @ ..] => needed_v2(method, rest),
        _ => Need::Admin,
    }
}

fn needed_v1(method: &Method, segments: &[&str]) -> Need {
    match segments {
        ["discover"] | ["ca"] | ["ca.crt"] => Need::Public,
        ["devices", ..] => Need::Own("notifications:write"),
        ["agents", ..] => read_or_write("agents", method),
        ["docker", ..] => read_or_write("docker", method),
        ["services", "web", ..] => read_or_write("web-services", method),
        _ => Need::Admin,
    }
}

fn needed_v2(method: &Method, segments: &[&str]) -> Need {
    match segments {
        ["auth", "login"]
        | ["agents", "ws"]
        | ["agents", "heartbeat"]
        | ["enrollment", "enroll"] => Need::Public,
        ["auth", ..] | ["whoami"] => Need::SignedIn,
        ["backup", ..] => Need::Admin,
        // A limited key must not make a stronger key or account.
        ["users" | "api-keys", ..] if *method != Method::GET => Need::Admin,
        ["mcp"] => scope("hub", "write"),
        ["health", ..] => scope("hub", "read"),
        ["nodes"] => scope("assets", "read"),
        ["agents", _, "command"] => scope("shell", "run"),
        ["terminal", _, "ws"] | ["remote-view", ..] => scope("terminal", "write"),
        ["enrollment", ..] | ["certs", ..] => read_or_write("credentials", method),
        ["edges"] | ["topology", ..] => read_or_write("topology", method),
        // The address decides where the Hub connects to, so only an admin changes hosts.
        ["connectors", "docker"]
        | ["connectors", "docker", _]
        | ["connectors", "docker", _, "test"]
            if *method != Method::GET =>
        {
            Need::Admin
        }
        // Mounts and privileges of a container can give control of its host, and its
        // environment and the text of a stack can hold passwords.
        ["connectors", "docker", _, "containers"] if *method != Method::GET => {
            scope("docker-admin", "write")
        }
        ["connectors", "docker", _, "containers", _, "update"]
        | ["stacks", _, _, "check" | "update"] => scope("docker-admin", "write"),
        ["stacks", _, _] if *method == Method::PUT => scope("docker-admin", "write"),
        ["connectors", "docker", _, "containers", _, "environment"] | ["stacks", _, _, "file"] => {
            scope("docker-admin", "read")
        }
        // An error of Compose can quote a line of the Compose file.
        ["stacks", _, _, "output"] => scope("docker", "write"),
        ["containers" | "stacks", ..] | ["connectors", "docker", ..] => {
            read_or_write("docker", method)
        }
        ["synthetic-checks", ..] => read_or_write("services", method),
        ["assets", _, rest @ ..] => needed_asset(method, rest),
        [area @ ("actions" | "schedules"), _, "run"] => scope(area, "run"),
        ["updates", "plans", _, "execute"] | ["updates", "rollouts", _, "advance"] => {
            scope("updates", "run")
        }
        [
            area @ ("agents" | "alerts" | "actions" | "api-keys" | "audit" | "connectors"
            | "events" | "groups" | "logs" | "schedules" | "security" | "services"
            | "settings" | "terminal" | "updates" | "users" | "web-services" | "webhooks"),
            ..,
        ] => read_or_write(area, method),
        _ => Need::Admin,
    }
}

fn needed_asset(method: &Method, segments: &[&str]) -> Need {
    match segments {
        // Listing files is a POST because it sends a path.
        ["files", "list"] => scope("files", "read"),
        ["power"] if *method != Method::GET => scope("assets", "run"),
        // `users` here are the accounts of the device, not of the Hub.
        [] | ["power"] | ["users"] => read_or_write("assets", method),
        [
            area @ ("cron" | "disks" | "files" | "network" | "packages" | "processes" | "services"),
            ..,
        ] => read_or_write(area, method),
        _ => Need::Admin,
    }
}

fn read_or_write(area: &str, method: &Method) -> Need {
    let reads = matches!(*method, Method::GET | Method::HEAD);
    scope(area, if reads { "read" } else { "write" })
}

fn scope(area: &str, action: &str) -> Need {
    Need::Scope(format!("{area}:{action}"))
}

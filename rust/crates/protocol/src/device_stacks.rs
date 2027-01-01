//! Compose stacks of a device. The Docker API knows no Compose, so the Hub asks the agent,
//! which runs `docker compose` in a folder of its own.

use std::fmt;

use serde::{Deserialize, Serialize};

/// An agent says this word while it can run `docker compose`.
pub const STACKS_CAPABILITY: &str = "stacks";
/// Longest Compose text. It fits in one frame even when half of it needs escaping.
pub const MAX_STACK_TEXT_BYTES: usize = 100 * 1024;
/// Longest `.env` text beside a Compose file.
pub const MAX_STACK_ENV_BYTES: usize = 64 * 1024;
/// Most private registry credentials carried with one Compose run.
pub const MAX_STACK_REGISTRIES: usize = 32;

/// The text of a Compose or `.env` file, which can hold passwords. It is never printed.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ComposeText(pub String);

impl fmt::Debug for ComposeText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ComposeText({} bytes)", self.0.len())
    }
}

/// Ephemeral Docker registry credentials passed to an agent for one Compose run.
/// Never logged or persisted on the device.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryAuth {
    pub server: String,
    pub username: String,
    pub password: String,
}

impl fmt::Debug for RegistryAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryAuth")
            .field("server", &self.server)
            .field("username", &self.username)
            .field("password", &"[REDACTED]")
            .finish()
    }
}

/// What the Hub asks. Every request has one answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum StackRequest {
    List,
    /// The Compose text (and optional `.env`) of a stack that this agent made.
    Text {
        name: String,
    },
    /// What Compose wrote the last time.
    Output {
        name: String,
    },
    /// Whether Compose understands the text. Nothing is changed.
    Check {
        name: String,
        text: ComposeText,
        /// `.env` text checked alongside the Compose file. Without it, the saved one counts.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<ComposeText>,
    },
    Deploy {
        name: String,
        text: ComposeText,
        /// `.env` text stored beside the Compose file (`0600`). Without it, the saved one stays;
        /// empty removes it.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<ComposeText>,
        /// Change a stack that this agent made. Without it, a known name is refused.
        #[serde(default)]
        replace: bool,
        /// The version of the text that the person changed. Without it, any text is replaced.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        version: Option<String>,
        /// Ephemeral private registry sign-in credentials for image pulls during deploy.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        registries: Vec<RegistryAuth>,
    },
    Start {
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        registries: Vec<RegistryAuth>,
    },
    Stop {
        name: String,
    },
    /// Pull newer images and use them.
    Update {
        name: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        registries: Vec<RegistryAuth>,
    },
    Remove {
        name: String,
        #[serde(default)]
        volumes: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "answer", rename_all = "snake_case")]
pub enum StackReply {
    Stacks {
        stacks: Vec<DeviceStack>,
    },
    Text {
        text: ComposeText,
        /// Optional `.env` text stored beside the Compose file.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<ComposeText>,
        /// Another one whenever the text (or `.env`) is another one.
        #[serde(default)]
        version: String,
    },
    /// Compose ended.
    Ran {
        ok: bool,
        /// The end of what it wrote.
        #[serde(default)]
        output: String,
    },
    /// Compose was not started.
    Refused {
        code: StackRefusal,
        message: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackRefusal {
    /// A stack with this name exists and `replace` was not asked for.
    Exists,
    /// It was made elsewhere, so its file is not touched.
    Foreign,
    /// Its text is not the one that the person changed.
    Changed,
    NotFound,
    /// Something else is being done with it.
    Busy,
    /// The name or the text cannot be used.
    Invalid,
    /// The device could not do it.
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceStack {
    pub name: String,
    /// This agent made it and holds its file.
    pub managed: bool,
    /// True when the managed stack has a `.env` file beside `docker-compose.yml`.
    #[serde(default)]
    pub has_env: bool,
    /// The file of a stack that was made elsewhere, as Compose noted it.
    pub file: String,
    pub containers: Vec<DeviceStackContainer>,
    pub last_run: Option<DeviceStackRun>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceStackContainer {
    pub id: String,
    pub name: String,
    pub image: String,
    pub state: String,
    pub status: String,
}

/// The last thing that was done with a stack.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceStackRun {
    /// `deploy`, `start`, `stop`, `update` or `remove`.
    pub action: String,
    /// `None` while it runs.
    pub ok: Option<bool>,
    pub started_unix: i64,
    pub finished_unix: Option<i64>,
}

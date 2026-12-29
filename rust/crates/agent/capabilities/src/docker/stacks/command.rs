//! Running `docker compose` for a stack, always in the same form.

use std::path::Path;
use std::time::Duration;

use labtether_agent_security::{Capture, RunRequest};
use labtether_protocol::RegistryAuth;

use super::HubStacks;
use super::files;
use super::registry_auth::EphemeralDockerConfig;
use crate::docker::compose_actions::{compose_daemon_host, compose_env_overrides};
use crate::docker::compose_tls::ComposeTlsMaterial;

/// Compose writes a line for each piece of an image.
const READ_OUTPUT: usize = 4 * 1024 * 1024;
const KEPT_OUTPUT: usize = 16 * 1024;

/// How Compose ended.
pub(super) struct Ended {
    pub ok: bool,
    pub output: String,
}

impl Ended {
    pub fn could_not(message: impl Into<String>) -> Self {
        let output = message.into();
        Self { ok: false, output }
    }

    pub fn and(mut self, next: Self) -> Self {
        self.ok &= next.ok;
        self.add(&next.output);
        self
    }

    pub fn add(&mut self, text: &str) {
        if !self.output.is_empty() && !text.is_empty() {
            self.output.push('\n');
        }
        self.output.push_str(text);
    }

    /// The end of what Compose wrote, as much as is worth keeping.
    pub fn kept_output(&self) -> &str {
        end_of(&self.output, KEPT_OUTPUT)
    }
}

impl HubStacks {
    /// Runs Compose for a stack. `folder` holds its file; without one Compose finds the
    /// containers by the name of the stack.
    pub(super) fn compose(
        &self,
        name: &str,
        folder: Option<&Path>,
        action: &[&str],
        limit: Duration,
        registries: &[RegistryAuth],
    ) -> Ended {
        let host = match compose_daemon_host(self.endpoint.raw(), self.endpoint.outbound()) {
            Ok(host) => host,
            Err(reason) => return Ended::could_not(reason),
        };
        let mut trust = None;
        if self.endpoint.is_https() {
            match ComposeTlsMaterial::prepare(&self.endpoint) {
                Ok(material) => trust = Some(material),
                Err(reason) => return Ended::could_not(reason),
            }
        }
        let docker_auth = if registries.is_empty() {
            None
        } else {
            match EphemeralDockerConfig::prepare(registries) {
                Ok(cfg) => Some(cfg),
                Err(reason) => return Ended::could_not(reason),
            }
        };
        let mut args = vec!["--host".to_owned(), host.clone()];
        args.extend(trust.iter().flat_map(ComposeTlsMaterial::flags));
        args.push("compose".to_owned());
        if let Some(folder) = folder {
            args.extend(["--project-directory".to_owned(), text_of(folder)]);
        }
        args.extend(["-p".to_owned(), name.to_owned()]);
        if let Some(folder) = folder {
            args.extend(["-f".to_owned(), text_of(&files::file_in(folder))]);
        }
        args.extend(action.iter().map(|&word| word.to_owned()));

        let mut request = RunRequest::new("docker", args);
        request.capture = Capture::Combined;
        request.output_limit = READ_OUTPUT;
        request.timeout = Some(limit);
        // Without a file, Compose would take one from the folder it runs in.
        let fallback_dir = if cfg!(unix) {
            Path::new("/").to_owned()
        } else {
            std::env::temp_dir()
        };
        request.current_dir = Some(folder.map_or(fallback_dir, Path::to_owned));
        let mut env_overrides = compose_env_overrides(&host, name);
        if let Some(ref auth) = docker_auth {
            env_overrides.push(("DOCKER_CONFIG".to_owned(), text_of(auth.dir())));
        }
        request.env_overrides = env_overrides;
        let ran = self.policy.run(&request);
        let auth_dir_text = docker_auth.as_ref().map(|a| text_of(a.dir()));
        drop(docker_auth);
        if let Some(mut trust) = trust
            && trust.close().is_err()
        {
            log::warn!("the certificates for Compose could not be removed");
        }
        match ran {
            Ok(finished) => {
                let mut output = String::from_utf8_lossy(&finished.output).into_owned();
                if let Some(folder) = folder {
                    output = output.replace(&format!("{}/", text_of(folder)), "");
                }
                if let Some(auth_dir) = auth_dir_text {
                    output = output.replace(&auth_dir, "<registry-config>");
                }
                let mut ended = Ended {
                    ok: finished.status.success() && !finished.timed_out,
                    output: end_of(even(&output).trim(), KEPT_OUTPUT).to_owned(),
                };
                if finished.timed_out {
                    let minutes = limit.as_secs() / 60;
                    ended.add(&format!("Stopped after {minutes} minutes."));
                }
                ended
            }
            Err(error) => Ended::could_not(error.to_string()),
        }
    }
}

fn text_of(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Without the single space that Compose puts before the lines of its progress. Deeper lines
/// are indented on purpose and stay.
fn even(text: &str) -> String {
    let lines = text.lines().map(|line| match line.strip_prefix(' ') {
        Some(rest) if !rest.starts_with(' ') => rest,
        _ => line,
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// The last `most` bytes, from the start of a line where there is one.
fn end_of(text: &str, most: usize) -> &str {
    let Some(from) = text.len().checked_sub(most) else {
        return text;
    };
    let from = (from..=text.len()).find(|at| text.is_char_boundary(*at));
    let end = &text[from.unwrap_or(text.len())..];
    end.split_once('\n').map_or(end, |(_, lines)| lines)
}

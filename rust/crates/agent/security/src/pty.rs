//! Interactive PTY process spawning through [`CommandPolicy`], backed by
//! `portable-pty` so the crate stays `#![forbid(unsafe_code)]`.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::policy::CommandPolicy;
use crate::run::{RunError, RunRequest};

/// Resizes or closes the PTY master side from another thread.
#[derive(Clone)]
pub struct PtyMasterHandle {
    master: Arc<Mutex<Option<Box<dyn MasterPty + Send>>>>,
}

impl PtyMasterHandle {
    /// Updates the PTY window size. Returns `false` if already closed.
    pub fn resize(&self, cols: u16, rows: u16) -> bool {
        let guard = self
            .master
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(master) = guard.as_ref() else {
            return false;
        };
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .is_ok()
    }

    /// The process group in front of the terminal: the shell, or the program
    /// it runs. `None` once closed or on non-Unix platforms.
    pub fn front_group(&self) -> Option<u32> {
        #[cfg(unix)]
        {
            let guard = self
                .master
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let group = guard.as_ref()?.process_group_leader()?;
            u32::try_from(group).ok().filter(|group| *group > 0)
        }
        #[cfg(not(unix))]
        {
            None
        }
    }

    /// Drops the PTY master handle (releasing the master fd).
    pub fn close(&self) {
        let mut guard = self
            .master
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.take();
    }
}

/// Thread-safe handle to terminate a running [`PtySession`]'s child process.
#[derive(Clone)]
pub struct PtyKiller {
    killer: Arc<Mutex<Box<dyn ChildKiller + Send + Sync>>>,
}

impl PtyKiller {
    /// Terminates the PTY child process.
    pub fn kill(&self) {
        let mut guard = self
            .killer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let _ = guard.kill();
    }
}

/// A live PTY-backed child process with separable reader, writer, resize,
/// killer, and wait handles.
pub struct PtySession {
    master: PtyMasterHandle,
    reader: Option<Box<dyn Read + Send>>,
    writer: Option<Box<dyn Write + Send>>,
    killer: PtyKiller,
    child: Option<Box<dyn Child + Send + Sync>>,
    disarmed: bool,
}

/// Owned parts returned by [`PtySession::into_parts`].
pub struct PtyParts {
    pub master: PtyMasterHandle,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub killer: PtyKiller,
    pub child: Box<dyn Child + Send + Sync>,
}

impl PtySession {
    /// Transfers ownership of all PTY handles without closing the master on drop.
    pub fn into_parts(mut self) -> Option<PtyParts> {
        self.disarmed = true;
        Some(PtyParts {
            master: self.master.clone(),
            reader: self.reader.take()?,
            writer: self.writer.take()?,
            killer: self.killer.clone(),
            child: self.child.take()?,
        })
    }
}

impl Drop for PtySession {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        self.master.close();
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl CommandPolicy {
    /// Starts `request` attached to a new PTY of `cols x rows`, checking
    /// `request.program` with the full exec allowlist + `PATH` verification.
    pub fn start_pty(
        &self,
        request: &RunRequest,
        cols: u16,
        rows: u16,
    ) -> Result<PtySession, RunError> {
        let checked = self.resolve_exec_program(&request.program)?;
        let path = match checked {
            Some(path) => path,
            None => self.resolve(&request.program)?,
        };
        self.spawn_pty(path, request, cols, rows)
    }

    /// Starts `request` attached to a new PTY of `cols x rows`, validating the
    /// program name against the exec rules without requiring an absolute path
    /// to match `PATH` (Go's `NewAgentPathCommandContext` — for default shells
    /// chosen by the agent itself, never Hub message input).
    pub fn start_agent_path_pty(
        &self,
        request: &RunRequest,
        cols: u16,
        rows: u16,
    ) -> Result<PtySession, RunError> {
        self.validate_agent_path(&request.program)?;
        let path = self.resolve(&request.program)?;
        self.spawn_pty(path, request, cols, rows)
    }

    /// True when the rules let the agent start `program`, a path it chose
    /// itself.
    pub fn allows_program(&self, program: &str) -> bool {
        self.validate_agent_path(program).is_ok()
    }

    /// True when the agent may start `program` in a terminal and this machine
    /// gives it one.
    pub fn offers_pty(&self, program: &str) -> bool {
        self.allows_program(program)
            && self.resolve(program).is_ok()
            && native_pty_system().openpty(PtySize::default()).is_ok()
    }

    fn spawn_pty(
        &self,
        path: PathBuf,
        request: &RunRequest,
        cols: u16,
        rows: u16,
    ) -> Result<PtySession, RunError> {
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| RunError::Start(io::Error::other(err.to_string())))?;

        let mut cmd = CommandBuilder::new(path);
        cmd.args(&request.args);
        cmd.env_clear();
        for (key, value) in &self.child_env {
            cmd.env(key, value);
        }
        for (key, value) in &request.env_overrides {
            cmd.env(key, value);
        }
        if let Some(dir) = &request.current_dir {
            cmd.cwd(dir);
        }

        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| RunError::Start(io::Error::other(err.to_string())))?;
        // Release the slave fd in the parent immediately so reading the master
        // sees EOF/EIO as soon as the child closes its terminal.
        drop(pair.slave);

        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| RunError::Start(io::Error::other(err.to_string())))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| RunError::Start(io::Error::other(err.to_string())))?;
        let killer = child.clone_killer();

        Ok(PtySession {
            master: PtyMasterHandle {
                master: Arc::new(Mutex::new(Some(pair.master))),
            },
            reader: Some(reader),
            writer: Some(writer),
            killer: PtyKiller {
                killer: Arc::new(Mutex::new(killer)),
            },
            child: Some(child),
            disarmed: false,
        })
    }
}

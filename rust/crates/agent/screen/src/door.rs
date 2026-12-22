//! Where the agent comes in. Nobody but the agent and the person who is signed in gets through.

#[cfg(unix)]
pub use unix::{Door, Stream};
#[cfg(windows)]
pub use windows::{Door, Stream};

#[cfg(unix)]
mod unix {
    use std::io;

    use labtether_agent_platform::screen::own_socket;
    use tokio::net::UnixListener;
    pub use tokio::net::UnixStream as Stream;

    const ROOT: u32 = 0;

    pub struct Door {
        listener: UnixListener,
        own: u32,
    }

    impl Door {
        pub fn open() -> io::Result<Self> {
            let path = own_socket()?;
            if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                return Err(io::Error::other("it runs already for this account"));
            }
            match std::fs::remove_file(&path) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            Ok(Self {
                listener: UnixListener::bind(&path)?,
                own: rustix::process::getuid().as_raw(),
            })
        }

        pub async fn next(&mut self) -> io::Result<Stream> {
            loop {
                let (stream, _) = self.listener.accept().await?;
                let uid = stream.peer_cred()?.uid();
                if uid == ROOT || uid == self.own {
                    return Ok(stream);
                }
                log::warn!("account {uid} asked for the screen and was turned away");
            }
        }
    }
}

#[cfg(windows)]
mod windows {
    use std::io;

    use labtether_agent_platform::screen::own_pipe;
    pub use tokio::net::windows::named_pipe::NamedPipeServer as Stream;
    use tokio::net::windows::named_pipe::ServerOptions;

    /// Without rules of its own a pipe lets only the system, administrators and the person who
    /// made it write, and nobody from another computer in.
    pub struct Door {
        name: String,
        free: Stream,
    }

    impl Door {
        pub fn open() -> io::Result<Self> {
            let name = own_pipe()?;
            let free = ServerOptions::new()
                .first_pipe_instance(true)
                .create(&name)?;
            Ok(Self { name, free })
        }

        pub async fn next(&mut self) -> io::Result<Stream> {
            self.free.connect().await?;
            let free = ServerOptions::new().create(&self.name)?;
            Ok(std::mem::replace(&mut self.free, free))
        }
    }
}

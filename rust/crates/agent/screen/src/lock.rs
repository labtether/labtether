//! Whether the session is locked. A locked screen is not shown, even where the system would let
//! a program see what is behind the lock.

#[cfg(target_os = "linux")]
pub use linux::Lock;
#[cfg(not(target_os = "linux"))]
pub use other::Lock;

#[cfg(target_os = "linux")]
mod linux {
    use std::time::Duration;

    use ashpd::zbus::fdo::DBusProxy;
    use ashpd::zbus::names::BusName;
    use ashpd::zbus::{Connection, Proxy};
    use tokio::time::timeout;

    const TIME: Duration = Duration::from_secs(1);
    /// The programs that lock a desktop, which have the same method.
    const LOCKERS: [(&str, &str); 6] = [
        ("org.gnome.ScreenSaver", "/org/gnome/ScreenSaver"),
        ("org.cinnamon.ScreenSaver", "/org/cinnamon/ScreenSaver"),
        ("org.mate.ScreenSaver", "/org/mate/ScreenSaver"),
        ("org.xfce.ScreenSaver", "/org/xfce/ScreenSaver"),
        (
            "org.freedesktop.ScreenSaver",
            "/org/freedesktop/ScreenSaver",
        ),
        ("org.freedesktop.ScreenSaver", "/ScreenSaver"),
    ];

    /// The two buses that know. A session without them has no lock that says so.
    pub struct Lock {
        system: Option<Connection>,
        session: Option<Connection>,
    }

    impl Lock {
        pub async fn new() -> Self {
            let connect = async { (Connection::system().await, Connection::session().await) };
            let (system, session) = match timeout(TIME, connect).await {
                Ok((system, session)) => (system.ok(), session.ok()),
                Err(_) => (None, None),
            };
            Self { system, session }
        }

        pub async fn is_locked(&self) -> bool {
            let look = async { self.is_marked().await || self.has_locker().await };
            timeout(TIME, look).await.unwrap_or(false)
        }

        /// logind keeps a mark for each session.
        async fn is_marked(&self) -> bool {
            let Some(bus) = &self.system else {
                return false;
            };
            let session = Proxy::new(
                bus,
                "org.freedesktop.login1",
                "/org/freedesktop/login1/session/auto",
                "org.freedesktop.login1.Session",
            );
            let Ok(session) = session.await else {
                return false;
            };
            session.get_property("LockedHint").await.unwrap_or(false)
        }

        async fn has_locker(&self) -> bool {
            let Some(bus) = &self.session else {
                return false;
            };
            let Ok(names) = DBusProxy::new(bus).await else {
                return false;
            };
            for (name, path) in LOCKERS {
                // A call would start a program that does not run.
                let owner = match BusName::try_from(name) {
                    Ok(owner) => names.name_has_owner(owner).await,
                    Err(_) => continue,
                };
                if !owner.unwrap_or(false) {
                    continue;
                }
                let answer = bus.call_method(Some(name), path, Some(name), "GetActive", &());
                if let Ok(answer) = answer.await
                    && answer.body().deserialize().unwrap_or(false)
                {
                    return true;
                }
            }
            false
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    #[cfg(target_os = "macos")]
    use crate::macos as system;
    #[cfg(target_os = "windows")]
    use crate::windows as system;

    pub struct Lock;

    impl Lock {
        pub async fn new() -> Self {
            Self
        }

        pub async fn is_locked(&self) -> bool {
            system::is_locked()
        }
    }
}

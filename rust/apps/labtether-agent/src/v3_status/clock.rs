//! Times as the person at this device writes them.

use labtether_agent_platform::gotime::Civil;

use super::now_unix;

/// Wall-clock formatter for `status` output, using the host's local time zone
/// without bundling a timezone database into the agent binary.
pub struct LocalClock {
    pub unix: i64,
    #[cfg(unix)]
    zone: labtether_agent_platform::gotime::Zone,
    #[cfg(not(unix))]
    utc_only: bool,
}

impl LocalClock {
    pub fn system() -> Self {
        Self {
            unix: now_unix(),
            #[cfg(unix)]
            zone: labtether_agent_platform::gotime::local_zone(std::env::var("TZ").ok().as_deref()),
            #[cfg(not(unix))]
            utc_only: false,
        }
    }

    #[cfg(test)]
    pub fn utc(unix: i64) -> Self {
        Self {
            unix,
            #[cfg(unix)]
            zone: labtether_agent_platform::gotime::Zone::utc(),
            #[cfg(not(unix))]
            utc_only: true,
        }
    }

    fn wall(&self, unix: i64) -> Option<Civil> {
        #[cfg(unix)]
        {
            Some(self.zone.civil(unix))
        }
        #[cfg(target_os = "windows")]
        {
            if self.utc_only {
                return Some(Civil::from_unix(unix));
            }
            labtether_agent_windows_sys::local_date_time(unix).map(|dt| Civil {
                year: i64::from(dt.year),
                month: i64::from(dt.month),
                day: i64::from(dt.day),
                hour: i64::from(dt.hour),
                minute: i64::from(dt.minute),
                second: 0,
            })
        }
        #[cfg(not(any(unix, target_os = "windows")))]
        {
            let _ = self.utc_only;
            Some(Civil::from_unix(unix))
        }
    }

    /// `14:05`, with the date when it was another day.
    pub fn format_time(&self, unix: i64) -> String {
        let (Some(at), Some(today)) = (self.wall(unix), self.wall(self.unix)) else {
            return "an unknown time".to_owned();
        };
        if (at.year, at.month, at.day) == (today.year, today.month, today.day) {
            format!("{:02}:{:02}", at.hour, at.minute)
        } else {
            format!(
                "{:04}-{:02}-{:02} {:02}:{:02}",
                at.year, at.month, at.day, at.hour, at.minute
            )
        }
    }
}

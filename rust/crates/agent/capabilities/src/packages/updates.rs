//! How many programs have a newer version, for the people at this device.

use labtether_agent_platform::own_status::Packages;
use labtether_agent_security::CommandPolicy;

pub(crate) fn count_updates(policy: &CommandPolicy) -> Option<Packages> {
    let (source, count) = system::count(policy)?;
    let updates = count
        .inspect_err(|error| log::info!("package: updates were not counted: {error}"))
        .ok()?;
    Some(Packages {
        source: source.to_owned(),
        updates: u32::try_from(updates).unwrap_or(u32::MAX),
    })
}

/// A package manager, and the answer when it was asked for updates.
type Count = Option<(&'static str, Result<usize, String>)>;

#[cfg(not(target_os = "windows"))]
mod system {
    use super::super::lists::{UPGRADABLE_TIMEOUT, detect_manager, list_upgradable};
    use super::{CommandPolicy, Count};

    pub fn count(policy: &CommandPolicy) -> Count {
        // As people know it.
        let source = match detect_manager(policy.search_path())? {
            "apt-get" => "apt",
            "brew" => "Homebrew",
            other => other,
        };
        let updates = list_upgradable(policy, UPGRADABLE_TIMEOUT);
        Some((source, updates.map(|updates| updates.len())))
    }
}

/// winget works only for a person who is signed in, and the agent is a service. Windows itself
/// knows its updates.
#[cfg(target_os = "windows")]
mod system {
    use std::path::Path;
    use std::time::Duration;

    use super::{CommandPolicy, Count};

    /// The answer of the latest search that Windows did. Nothing goes over the network for it.
    const SCRIPT: &str = "$s = (New-Object -ComObject Microsoft.Update.Session).CreateUpdateSearcher(); $s.Online = $false; $s.Search('IsInstalled=0 and IsHidden=0 and BrowseOnly=0').Updates.Count";
    const LIMIT: Duration = Duration::from_secs(120);

    pub fn count(policy: &CommandPolicy) -> Count {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let shell = Path::new(&root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        // A fixed command, so the list of commands that the Hub may use says nothing about it.
        let args = ["-NoProfile", "-NonInteractive", "-Command", SCRIPT];
        let answer = policy.run_fixed_power_command(&shell, &args, LIMIT);
        let updates = answer.map_err(|error| error.to_string()).and_then(|done| {
            let text = String::from_utf8_lossy(&done.output).trim().to_owned();
            text.parse().map_err(|_| text)
        });
        Some(("Windows Update", updates))
    }
}

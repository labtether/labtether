//! The default lists, copied from the Go agent in Go's order. Windows and
//! macOS entries stay so the lists remain equal to Go's;
//! `tests/go_lists.rs` reads the Go source and fails when they differ.

/// Go's `defaultAllowedExecBinaries` (`command.go`).
pub const DEFAULT_ALLOWED_EXEC_BINARIES: &[&str] = &[
    "apk",
    "apt",
    "apt-get",
    "ash",
    "bash",
    "brew",
    "cat",
    "choco",
    "cmd",
    "dash",
    "defaults",
    "df",
    "dnf",
    "docker",
    "docker-compose",
    "dpkg-query",
    "dscl",
    "du",
    "ffmpeg",
    "free",
    "grep",
    "gst-inspect-1.0",
    "gst-launch-1.0",
    "head",
    "hostname",
    "ifconfig",
    "ip",
    "ipconfig",
    "istats",
    "journalctl",
    "launchctl",
    "loginctl",
    "log",
    "ls",
    "lscpu",
    "netplan",
    "netsh",
    "netstat",
    "networksetup",
    "needs-restarting",
    "nmcli",
    "osascript",
    "osx-cpu-temp",
    "pacman",
    "pbcopy",
    "pbpaste",
    "ping",
    "plutil",
    "powershell",
    "ps",
    "pwsh",
    "route",
    "rpm",
    "sc",
    "sensors",
    "sh",
    "sysctl",
    "systeminfo",
    "system_profiler",
    "systemctl",
    "schtasks",
    "tailscale",
    "tail",
    "tasklist",
    "tmux",
    "top",
    "uname",
    "uptime",
    "vncserver",
    "tvnserver",
    "wevtutil",
    "winget",
    "winvnc4",
    "who",
    "whoami",
    "wl-copy",
    "wl-paste",
    "xvfb",
    "x11vnc",
    "xauth",
    "xsetroot",
    "xterm",
    "yum",
    "xclip",
    "xdotool",
    "xmodmap",
    "labtether-x11-input",
    "ydotool",
    "xrandr",
    "xsel",
    "xset",
    "zsh",
    "zypper",
];

/// Go's `defaultShellAllowlistPrefixes`. A rule starting with `=` must
/// match the whole command: `hostname` and `ipconfig` change settings when
/// given arguments.
pub const DEFAULT_SHELL_ALLOWLIST_PREFIXES: &[&str] = &[
    "cmd /c echo",
    "uptime",
    "uname",
    "df",
    "du",
    "free",
    "ps",
    "top",
    "journalctl",
    "systemctl status",
    "docker ps",
    "docker images",
    "ls",
    "cat",
    "grep",
    "tail",
    "head",
    "whoami",
    "=hostname",
    "=ipconfig",
    "=ipconfig /all",
    "systeminfo",
    "tasklist",
    "=cmd /c ver",
    "=powershell -Command Get-Date",
];

/// Go's `defaultShellBlockedSubstrings`: refused anywhere in the lowercased,
/// space-normalized command.
pub const DEFAULT_SHELL_BLOCKED_SUBSTRINGS: &[&str] = &[
    "rm -rf /",
    ":(){ :|:& };:",
    "mkfs",
    "systemctl poweroff",
    "systemctl reboot",
    "systemctl halt",
];

/// Go's `defaultShellBlockedTokens`: refused as a whole word. No setting
/// changes this list.
pub const DEFAULT_SHELL_BLOCKED_TOKENS: &[&str] =
    &["shutdown", "reboot", "halt", "poweroff", "init"];

/// Go's `isCommandInterpreter` cases: extra arguments to these run as code.
pub const COMMAND_INTERPRETERS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ash",
    "cmd",
    "powershell",
    "pwsh",
    "osascript",
];

/// Go's `journalctlChangingOptions` (`command_readonly.go`).
pub const JOURNALCTL_CHANGING_OPTIONS: &[&str] = &[
    "--vacuum-size",
    "--vacuum-time",
    "--vacuum-files",
    "--rotate",
    "--flush",
    "--sync",
    "--relinquish-var",
    "--smart-relinquish-var",
    "--setup-keys",
    "--update-catalog",
    "--cursor-file",
];

/// Go's `journalctlReadOptionsLikeChanging`: read-only options whose whole
/// name begins a changing option's name.
pub const JOURNALCTL_READ_OPTIONS_LIKE_CHANGING: &[&str] = &["--cursor"];

/// Go's `builtinProtectedReadPaths`.
pub const BUILTIN_PROTECTED_READ_PATHS: &[&str] = &[
    "/etc/shadow",
    "/etc/shadow-",
    "/etc/gshadow",
    "/etc/gshadow-",
    "/etc/sudoers",
    "/etc/sudoers.d",
    "/etc/master.passwd",
    "/etc/spwd.db",
];

/// Where macOS keeps the passwords of its accounts and the keys of the system.
pub const MACOS_PROTECTED_READ_PATHS: &[&str] = &[
    "/var/db/dslocal/nodes",
    "/var/db/SystemKey",
    "/Library/Keychains",
];

/// Go's `allowedChildEnv` (`child_env.go`), in Go's (sorted) order. Names
/// starting with `LC_` are also kept.
pub const ALLOWED_CHILD_ENV: &[&str] = &[
    "ALLUSERSPROFILE",
    "APPDATA",
    "COLORTERM",
    "COMMONPROGRAMFILES",
    "COMMONPROGRAMFILES(X86)",
    "COMMONPROGRAMW6432",
    "COMPUTERNAME",
    "COMSPEC",
    "DBUS_SESSION_BUS_ADDRESS",
    "DESKTOP_SESSION",
    "DISPLAY",
    "HOME",
    "HOMEDRIVE",
    "HOMEPATH",
    "LANG",
    "LANGUAGE",
    "LOCALAPPDATA",
    "LOGNAME",
    "NO_COLOR",
    "NUMBER_OF_PROCESSORS",
    "OS",
    "PATH",
    "PATHEXT",
    "PROCESSOR_ARCHITECTURE",
    "PROCESSOR_IDENTIFIER",
    "PROCESSOR_LEVEL",
    "PROCESSOR_REVISION",
    "PROGRAMDATA",
    "PROGRAMFILES",
    "PROGRAMFILES(X86)",
    "PROGRAMW6432",
    "PUBLIC",
    "PWD",
    "SHELL",
    "SYSTEMDRIVE",
    "SYSTEMROOT",
    "TEMP",
    "TERM",
    "TMP",
    "TMPDIR",
    "TZ",
    "USER",
    "USERDOMAIN",
    "USERDOMAIN_ROAMINGPROFILE",
    "USERNAME",
    "USERPROFILE",
    "WAYLAND_DISPLAY",
    "WINDIR",
    "XAUTHORITY",
    "XDG_CURRENT_DESKTOP",
    "XDG_RUNTIME_DIR",
    "XDG_SESSION_TYPE",
];

/// Go's `DefaultCommandOutputLimit` (`output.go`): 8 MiB.
pub const DEFAULT_COMMAND_OUTPUT_LIMIT: usize = 8 * 1024 * 1024;
/// Go's `commandStderrCaptureLimit`: stderr kept beside stdout-only output.
pub const COMMAND_STDERR_CAPTURE_LIMIT: usize = 64 * 1024;
/// Go's `maxCommandBytes` in `ParseCommandLine`.
pub const MAX_COMMAND_BYTES: usize = 64 * 1024;

#[cfg(test)]
mod tests {
    use super::*;

    /// Risk: a list in the settings replaces the default one. Somebody who copies an old list
    /// from the docs takes programs away from the agent that it needs.
    #[test]
    fn the_docs_have_the_lists_to_copy() {
        let page = include_str!("../../../../docs/commands-on-devices.md");
        for (setting, list) in [
            (
                "LABTETHER_SHELL_COMMAND_ALLOWLIST_PREFIXES",
                DEFAULT_SHELL_ALLOWLIST_PREFIXES,
            ),
            (
                "LABTETHER_EXEC_ALLOWED_BINARIES",
                DEFAULT_ALLOWED_EXEC_BINARIES,
            ),
        ] {
            let line = format!("\n{setting}={},zpool", list.join(","));
            assert!(
                page.contains(&line),
                "{setting} in the docs is not the default"
            );
        }
    }
}

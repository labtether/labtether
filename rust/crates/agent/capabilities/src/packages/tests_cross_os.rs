//! Cross-platform package manager parser and action-command tests for macOS
//! (`brew`) and Windows (`winget`, `choco`) plus host power command tables.

use labtether_agent_platform::tool_output::packages::{Lister, validate};
use labtether_agent_platform::tool_output::upgradable::{
    normalize, parse_brew, parse_choco, parse_winget,
};
use labtether_agent_security::GoOutcome;
use labtether_protocol::PowerAction;

use super::actions::build_action_commands;
use super::lists::installed;
use super::request;
use crate::power::{LinuxPowerBackend, MacOsPowerBackend, WindowsPowerBackend};

/// Risk: Homebrew, Chocolatey, or Winget output parsing breaks on real
/// headers, spinners, multi-version lines, or pinned entries.
#[test]
fn parses_brew_choco_and_winget_inventories() {
    let brew = validate(
        Lister::Brew
            .parse(b"git 2.47.0 2.47.1\nripgrep 14.1.1\n")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(brew.len(), 2);
    assert_eq!(
        (brew[0].name.as_str(), brew[0].version.as_str()),
        ("git", "2.47.1")
    );
    assert_eq!(
        (brew[1].name.as_str(), brew[1].version.as_str()),
        ("ripgrep", "14.1.1")
    );

    let brew_up =
        normalize(parse_brew(b"git (2.47.0, 2.47.1) < 2.48.0\ncask-app (1.0) != 1.1\n").unwrap())
            .unwrap();
    assert_eq!(brew_up.len(), 2);
    assert_eq!(
        (
            brew_up[0].name.as_str(),
            brew_up[0].version.as_str(),
            brew_up[0].available_version.as_str()
        ),
        ("cask-app", "1.0", "1.1")
    );
    assert_eq!(
        (
            brew_up[1].name.as_str(),
            brew_up[1].version.as_str(),
            brew_up[1].available_version.as_str()
        ),
        ("git", "2.47.1", "2.48.0")
    );

    let choco = validate(Lister::Choco.parse(b"git|2.47.1\n7zip|24.08\n").unwrap()).unwrap();
    assert_eq!(choco.len(), 2);
    assert_eq!(
        (choco[1].name.as_str(), choco[1].version.as_str()),
        ("7zip", "24.08")
    );

    let choco_up =
        normalize(parse_choco(b"git|2.47.1|2.48.0|false\npinned|1.0|2.0|true\n").unwrap()).unwrap();
    assert_eq!(choco_up.len(), 1);
    assert_eq!(
        (
            choco_up[0].name.as_str(),
            choco_up[0].version.as_str(),
            choco_up[0].available_version.as_str()
        ),
        ("git", "2.47.1", "2.48.0")
    );

    let winget_installed = concat!(
        "   - \rName                    Id                     Version   Source\n",
        "---------------------------------------------------------------------\n",
        "Git                     Git.Git                2.47.1    winget\n",
        "Legacy App              ARP\\Machine\\X64\\Old    1.0.0\n",
    );
    let wg = validate(Lister::Winget.parse(winget_installed.as_bytes()).unwrap()).unwrap();
    assert_eq!(wg.len(), 1);
    assert_eq!(
        (wg[0].name.as_str(), wg[0].version.as_str()),
        ("Git.Git", "2.47.1")
    );

    let winget_upgradable = concat!(
        "   \\ \rName              Id                     Version   Available Source\n",
        "-------------------------------------------------------------------------\n",
        "Git               Git.Git                < 2.47.1  2.48.0    winget\n",
        "1 upgrades available.\n",
    );
    let wg_up = normalize(parse_winget(winget_upgradable.as_bytes()).unwrap()).unwrap();
    assert_eq!(wg_up.len(), 1);
    assert_eq!(
        (
            wg_up[0].name.as_str(),
            wg_up[0].version.as_str(),
            wg_up[0].available_version.as_str()
        ),
        ("Git.Git", "2.47.1", "2.48.0")
    );
}

/// Risk: the installed agent of a Mac is root, and Homebrew refuses every list and every update.
#[test]
fn homebrew_does_not_run_as_root() {
    let args = |program, as_root| request(program, ["list", "--versions"], as_root).args;
    assert_eq!(args("brew", true), ["as-brew-user", "list", "--versions"]);
    assert_eq!(args("brew", false), ["list", "--versions"]);
    assert_eq!(args("apk", true), ["list", "--versions"]);
    let home = request("brew", ["list"], true).env_overrides;
    assert!(home.iter().any(|(name, _)| name == "HOME"), "{home:?}");
}

/// Risk: one app that Homebrew does not trust hides all packages of a Mac.
#[test]
fn homebrew_lists_the_rest_when_it_distrusts_one_app() {
    let outcome = |output: &[u8]| GoOutcome {
        output: output.to_vec(),
        error: Some("exit status 1".to_owned()),
        exit_code: 1,
        ..GoOutcome::default()
    };
    let rows = installed(Lister::Brew, &outcome(b"git 2.47.1\nripgrep 14.1.1\n")).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(installed(Lister::Brew, &outcome(b"")).is_err());
    assert!(installed(Lister::Apk, &outcome(b"git-2.47.1\n")).is_err());
}

/// Risk: macOS/Windows package action flags or fixed power command tables
/// drift from safe non-interactive forms.
#[test]
fn builds_macos_and_windows_package_and_power_commands() {
    let brew_install = build_action_commands("brew", "install", &["ripgrep".into()]).unwrap();
    assert_eq!(brew_install.len(), 1);
    assert_eq!(brew_install[0].program, "brew");
    assert_eq!(brew_install[0].args, ["install", "--", "ripgrep"]);

    let brew_all = build_action_commands("brew", "upgrade", &[]).unwrap();
    assert_eq!(brew_all[0].args, ["upgrade"]);

    let choco_all = build_action_commands("choco", "upgrade", &[]).unwrap();
    assert_eq!(choco_all[0].args, ["upgrade", "all", "-y", "--no-progress"]);

    let wg_install =
        build_action_commands("winget", "install", &["Git.Git".into(), "7zip.7zip".into()])
            .unwrap();
    assert_eq!(wg_install.len(), 2);
    assert_eq!(
        wg_install[0].args[..4],
        ["install", "--exact", "--id", "Git.Git"]
    );
    assert_eq!(
        wg_install[1].args[..4],
        ["install", "--exact", "--id", "7zip.7zip"]
    );

    let wg_all = build_action_commands("winget", "upgrade", &[]).unwrap();
    assert_eq!(wg_all.len(), 1);
    assert_eq!(wg_all[0].args[..2], ["upgrade", "--all"]);

    assert_eq!(
        LinuxPowerBackend::args_for(&PowerAction::REBOOT),
        Some(&["reboot", "--no-wall"][..])
    );
    assert_eq!(
        MacOsPowerBackend::args_for(&PowerAction::REBOOT),
        Some(&["-r", "now"][..])
    );
    assert_eq!(
        MacOsPowerBackend::args_for(&PowerAction::SHUTDOWN),
        Some(&["-h", "now"][..])
    );
    assert_eq!(
        WindowsPowerBackend::args_for(&PowerAction::REBOOT),
        Some(&["/r", "/t", "1", "/f"][..])
    );
    assert_eq!(
        WindowsPowerBackend::args_for(&PowerAction::SHUTDOWN),
        Some(&["/s", "/t", "1", "/f"][..])
    );
}

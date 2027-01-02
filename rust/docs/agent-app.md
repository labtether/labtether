# LabTether Agent app

The app shows the agent of this device in the menu bar on macOS, in the tray on Windows and in the top bar on Linux. It runs as you, without administrator rights. The agent is a service of its own and goes on when you quit the app.

It shows:

- whether the device is connected to its Hub, and since when
- whether somebody sees the screen now
- CPU, memory and disk, while the panel is open
- package updates that wait, and containers that run

## Install it

| System | How |
|---|---|
| macOS | Open the download from the [release page](https://github.com/labtether/labtether/releases) and drag the app to Applications |
| Windows | Run the installer from the [release page](https://github.com/labtether/labtether/releases) |
| Linux with a desktop | Install the package from the [release page](https://github.com/labtether/labtether/releases) |

Open the app and enter the Hub address, the token of this device and the fingerprint of the Hub's CA. The system asks for an administrator, and then the app installs the agent that came with it. [Set up LabTether](set-up-labtether.md#5-add-a-device) says where the address and the fingerprint are.

The command for a device installs the app too, on macOS, on Windows and on a Linux with a desktop:

- `--with-app` or `-WithApp` installs it in any case, and stops when the release has no app
- `--no-app` or `-NoApp` leaves it out, and removes one that is there

The app starts when somebody signs in. To remove the agent and the app, run the installer with `--uninstall` or `-Uninstall`. An app from a Linux package stays until you remove the package.

## Settings

Two settings can be changed in the app, and on the command line:

```bash
sudo labtether-agent-rs configure LABTETHER_REMOTE_VIEW=ask
sudo labtether-agent-rs configure LABTETHER_UPDATES=manual
```

| Setting | Values |
|---|---|
| `LABTETHER_REMOTE_VIEW` | `off`: nobody sees the screen. `ask`: you allow it each time. `on`: it opens without a question |
| `LABTETHER_UPDATES` | `on`: the agent installs updates of LabTether by itself. `manual`: only when somebody asks for it |

Both commands change one line in `agent.env` and start the agent again. `sudo labtether-agent-rs restart` only starts it again. On Windows, use PowerShell as an administrator and leave `sudo` out. What the Hub does on the device at that moment ends, for example an open terminal.

## The status file

The app and `labtether-agent-rs status` read a file that the running agent keeps:

- Linux and macOS: `/var/run/labtether/agent-status.json`
- Windows: `C:\ProgramData\LabTether\public\agent-status.json`

Every account on the device can read it, and only an administrator can change it. It has the name of the device, the address of the Hub, the connection, the last error, Remote View and the two counts. It has no token and no key.

The agent counts packages and containers only on a device with the app: containers every 30 seconds, packages two minutes after the start, then every 6 hours, and after the Hub installed some.

An agent without root, for example in a container, cannot make that folder. It keeps the file in `/var/lib/labtether`, or where `LABTETHER_AGENT_STATUS_FILE` says.

## Install from a folder

The app brings the programs of the agent in a folder and gives it to the installer. This also works on a device without internet access:

```bash
sudo bash install-agent.sh --from /path/to/folder --hub-url https://192.0.2.10:8443 --ca-fingerprint "2cf2 4dba ... 938b 9824"
```

On Windows the option is `-From`. The folder has `labtether-agent-rs`, `labtether-screen-helper` and `SHA256SUMS`; on Windows the two programs end with `.exe`. The installer checks the sums and installs nothing when one is wrong. An installed agent that is newer than the one in the folder stays.

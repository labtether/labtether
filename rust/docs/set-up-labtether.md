# Set up LabTether

Six steps, from an empty folder to the first connected device.

You have a LabTether 2.0 Hub? Follow [Move from LabTether 2.0](move-from-2.0.md).

You need:

- A Linux machine that stays on, with Docker and the Compose plugin.
- A computer with a current browser.
- A device to add. It can be the same Linux machine.

The examples use `192.0.2.10` for the machine that runs the Hub. Use its real address in your network.

## 1. Get the compose file

On the machine that runs the Hub:

```bash
mkdir labtether
cd labtether
curl -fsSL -o compose.yml https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/docker-compose.v3.yml
```

## 2. Write the settings

Change `192.0.2.10` in the first line, then run all of it. It makes the passwords and tokens for you.

```bash
HUB_IP=192.0.2.10
umask 077
cat > .env <<EOF
LABTETHER_EXTERNAL_URL=https://$HUB_IP:8443
LABTETHER_BIND_HOST=0.0.0.0
LABTETHER_ADMIN_PASSWORD=$(openssl rand -hex 12)
LABTETHER_API_TOKEN=$(openssl rand -hex 32)
LABTETHER_AGENT_TOKEN=$(openssl rand -hex 32)
TZ=$(timedatectl show --property=Timezone --value || echo UTC)
EOF
```

| Setting | What it is for |
| --- | --- |
| `LABTETHER_EXTERNAL_URL` | The address browsers, apps and devices use. The Hub's certificate is made for it. |
| `LABTETHER_BIND_HOST` | `0.0.0.0` lets other machines connect. Without it only this machine can. |
| `LABTETHER_ADMIN_PASSWORD` | The password of the account `admin`, which the first start creates. At least 12 characters. |
| `LABTETHER_API_TOKEN` | Full access to the Hub, for the CLI and other programs. It also makes the first account. |
| `LABTETHER_AGENT_TOKEN` | Devices connect with it. |
| `TZ` | The time zone of the times in notifications, such as `Europe/Berlin`. |

By default, the Hub stores everything in a built-in SQLite (WAL mode) database at `/var/lib/labtether/hub.db` inside the `hub-data` volume. No separate database container is needed.

To use PostgreSQL 19 instead, download `docker-compose.postgres.yml` beside `compose.yml`, add `POSTGRES_PASSWORD=$(openssl rand -hex 24)` to `.env`, and start with `docker compose -f compose.yml -f docker-compose.postgres.yml up -d`.

Keep a copy of `.env` somewhere safe.

## 3. Start the Hub

```bash
docker compose up -d
docker compose logs labtether-hub-rs
```

When the Hub is ready, its log ends with its address and the fingerprint of its CA certificate:

```text
labtether-hub: Hub address: https://192.0.2.10:8443
labtether-hub: CA fingerprint (SHA-256): 2cf2 4dba 5fb0 a30e 26e8 3b2a c5b9 e29e 1b16 1e5c 1fa7 425e 7304 3362 938b 9824
labtether-hub: Open this address in a browser, or enter it in the desktop app.
```

Apps and devices compare the fingerprint with the Hub they reach. Copy it from your own log.

If a firewall is on, allow TCP port 8443.

## 4. Open LabTether in a browser

Open the Hub address from the log, `https://192.0.2.10:8443`, and sign in with the name `admin` and `LABTETHER_ADMIN_PASSWORD` from `.env`. Without that setting the page asks for `LABTETHER_API_TOKEN` and makes the first account.

The Hub makes its own certificate by default, so a browser warns until it trusts the Hub's CA (with a public name, the Hub can get a certificate from Let's Encrypt instead; see [Certificates](v3-cutover-guide.md#certificates)). Copy the CA certificate out of the Hub, move `ca.crt` to your computer and add it there:

```bash
docker compose cp labtether-hub-rs:/var/lib/labtether/certs/ca.crt ca.crt
```

| Where | How |
| --- | --- |
| Windows | `certutil -addstore -user Root ca.crt` |
| macOS | `security add-trusted-cert -r trustRoot -k ~/Library/Keychains/login.keychain-db ca.crt` |
| Chrome on Linux | Settings, Privacy and security, Security, Manage certificates |
| Firefox | Settings, Privacy & Security, View Certificates, Authorities, Import |

With the CA trusted, macOS 27.3 accepts the Hub's certificate. Safari itself and iOS were not tested.

Then open the address again. If you go past the warning instead, the connection is encrypted, but the browser does not check that it is your Hub that answers.

The Hub accepts only connections with post-quantum key exchange (`X25519MLKEM768`). These browsers have it: Chrome and Edge from version 131, Firefox from 132, Safari on macOS 26 and iOS 26. An older one shows its own page about a failed secure connection. Update it to sign in.

A browser keeps some keys for itself: Ctrl+W, Ctrl+T and Ctrl+N close and open tabs and do not reach a shell or a screen. While one is open, the browser asks before it closes the tab.

## Desktop app

The desktop app does the same as the browser and keeps the Hub's certificate itself. Download it from the [release page](https://github.com/labtether/labtether/releases), open it and enter:

- the Hub address from the log
- your name and password, or `LABTETHER_API_TOKEN` from `.env`
- the CA certificate `ca.crt`, under "Certificate and encryption"

## 5. Add a device

Run this on the device. Use the address and fingerprint from the Hub's log, and enter `LABTETHER_AGENT_TOKEN` from `.env` when it asks for a token.

Linux and macOS:

```bash
curl -fsSL https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/install-agent.sh |
  sudo bash -s -- --hub-url https://192.0.2.10:8443 --ca-fingerprint "2cf2 4dba ... 938b 9824"
```

Windows, in PowerShell as an administrator:

```powershell
$installer = Invoke-RestMethod https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/install-agent.ps1
& ([scriptblock]::Create($installer)) -HubUrl https://192.0.2.10:8443 -CaFingerprint "2cf2 4dba ... 938b 9824"
```

The token you type at the prompt does not end up in the shell history or in the list of running programs.

The installer checks the SHA-256 of the download, starts the agent and waits for the Hub. It ends with the result:

```text
nas01 connected to https://192.0.2.10:8443
```

On macOS, on Windows and on a Linux with a desktop it also installs the [LabTether Agent app](agent-app.md), when the release has it. Leave it out with `--no-app` or `-NoApp`.

## 6. Check it

The device is listed on the Devices page with the status Online. On the device itself:

```bash
labtether-agent-rs status
```

## See the screen of a device

Remote View uses the companion `labtether-screen-helper` binary so servers stay headless. On Linux, pass `--with-remote-view` to `install-agent.sh` to install it. On macOS and Windows, the installer includes it by default (pass `--no-remote-view` or `-NoRemoteView` to skip it).

Remote View stays off until you turn it on, in the [LabTether Agent app](agent-app.md) or with this command. On Windows, use PowerShell as an administrator and leave `sudo` out:

```bash
sudo labtether-agent-rs configure LABTETHER_REMOTE_VIEW=ask
```

With `ask`, the person at the device allows it each time. With `on`, the screen opens without a question. Either way a notice on the screen says who is watching, with a button that ends it.

The command writes the line to `agent.env` and starts the agent again. All settings of the agent are in that file, in `/etc/labtether` or in `C:\ProgramData\LabTether`. After a change by hand, run `sudo labtether-agent-rs restart`.

The device then has a Remote View button, for the roles operator and admin.

A viewer sees how devices are doing, but not their screens, files, terminals, processes, cron jobs, service logs or the [Logs page](device-logs.md).

The agent shows the screen of the person who is signed in at the device. The login screen and a locked screen are not shown.

- Linux with X11: works after the next sign-in. It needs the package `libxkbcommon-x11-0` (its name on Debian and Ubuntu), which most desktops already have.
- Linux with Wayland: the desktop asks the person each time, also with `on`. It needs the packages `gstreamer1.0-tools` and `gstreamer1.0-pipewire` (their names on Debian and Ubuntu).
- macOS: allow `labtether-screen-helper` under System Settings > Privacy & Security, in Screen & System Audio Recording and, for typing and clicking, in Accessibility.
- Windows: windows of programs that run as administrator are shown and do not take keys and clicks.

### With a VNC server

A device can show the screen of its own VNC server instead, for example at the login screen:

```text
LABTETHER_REMOTE_VIEW_VNC=127.0.0.1:5900
```

The address must be on the device itself. The app asks for the VNC password each time and does not save it. With both settings, the VNC server is used while nobody is signed in.

## Remove a device

For a device that is gone for good. Only an admin can do this.

1. On the device, run the installer with `--uninstall` (`-Uninstall` on Windows). Skip this if the device no longer exists.
2. In the app, open the device's menu (the button with three dots) and choose Remove device. The item is there once the agent is no longer connected.

| What | After the removal |
| --- | --- |
| The device, its alert, its access, services, links, serial consoles, alert rules and silences, measurements and log lines | Deleted |
| Groups and rollouts | Go on with the other devices |
| Schedules, update plans and notification channels | Go on with the other devices. One that was only for this device shows its name with "(unknown device)", and does nothing until you choose another. |
| Actions | Keep the step. A run stops there and says why. |
| IPMI consoles | Stay, without the device |
| The audit log, incidents, recordings and finished update plans | Stay |

An agent that still runs there cannot come back with its old key. To add the device again, run the installer with a new token.

A device that comes from a connection, such as a Proxmox VM, goes away with the connection, or when its server no longer reports it. A Docker host goes away when you remove it under Containers.

Over the API it is `DELETE /api/v2/assets/<device ID>`.

## When it does not connect

The installer and `labtether-agent-rs status` print the last error. The agent keeps trying, so a fixed setting is enough.

| Message | What to do |
| --- | --- |
| No answer from … | Check the address, the firewall and that the Hub is running: `docker compose ps`. |
| The Hub's certificate is not trusted. | Run the installer again with `--ca-fingerprint` from the Hub's log. |
| The Hub's certificate does not name … | Set `LABTETHER_EXTERNAL_URL` in `.env` to this address and run `docker compose up -d`. |
| The Hub rejected this device's token. | The token is wrong, or an admin revoked the device's access or removed it. Run the installer again with a new token. |
| A group is called … | A device cannot have the name of a group. Change the host name of the device, then run the installer again. |
| Access for … was revoked. | An admin revoked its access or removed it. Run the installer again with a new token. |
| … is already connected to this hub. | Revoke the device's access on the Hub, then run the installer again. |

The agent's log:

- Linux: `journalctl -u labtether-agent-rs -n 50`
- macOS: `sudo tail -n 50 /var/log/labtether/agent.err.log`
- Windows: `Get-Content -Tail 50 C:\ProgramData\LabTether\agent.log`

## Next

- [Passwords, two-factor sign-in and single sign-on](sign-in.md)
- [What the Logs page collects, and how to turn it off](device-logs.md)
- [Get alerts by email, ntfy, Gotify, Slack or on an iPhone](v3-cutover-guide.md#notifications)
- [Use your own certificates, a proxy or the CLI, back up, and update](v3-cutover-guide.md)
- [Choose what actions and schedules may run on a device](commands-on-devices.md)
- [Update agents](v3-cutover-guide.md#updates)
- [Remove a device](#remove-a-device)
- Stop the Hub: `docker compose down`. With `-v` this also deletes the database, the certificates and the encryption key.

# Set up LabTether

Six steps, from an empty folder to the first connected device.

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
POSTGRES_PASSWORD=$(openssl rand -hex 24)
EOF
```

| Setting | What it is for |
| --- | --- |
| `LABTETHER_EXTERNAL_URL` | The address browsers, apps and devices use. The Hub's certificate is made for it. |
| `LABTETHER_BIND_HOST` | `0.0.0.0` lets other machines connect. Without it only this machine can. |
| `LABTETHER_ADMIN_PASSWORD` | The password of the account `admin`, which the first start creates. At least 12 characters. |
| `LABTETHER_API_TOKEN` | Full access to the Hub, for the CLI and other programs. It also makes the first account. |
| `LABTETHER_AGENT_TOKEN` | Devices connect with it. |
| `POSTGRES_PASSWORD` | The database password. Letters and numbers only. |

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

The Hub makes its own certificate, so a browser warns until it trusts the Hub's CA. Copy the CA certificate out of the Hub, move `ca.crt` to your computer and add it there:

```bash
docker compose cp labtether-hub-rs:/var/lib/labtether/certs/ca.crt ca.crt
```

| Where | How |
| --- | --- |
| Windows | `certutil -addstore -user Root ca.crt` |
| macOS | `security add-trusted-cert -r trustRoot -k ~/Library/Keychains/login.keychain-db ca.crt` |
| Chrome on Linux | Settings, Privacy and security, Security, Manage certificates |
| Firefox | Settings, Privacy & Security, View Certificates, Authorities, Import |

Then open the address again. If you go past the warning instead, the connection is encrypted, but the browser does not check that it is your Hub that answers.

The Hub accepts only connections with post-quantum key exchange (`X25519MLKEM768`). These browsers have it: Chrome and Edge from version 131, Firefox from 132, Safari on macOS 26 and iOS 26. An older one shows its own page about a failed secure connection. Update it to sign in.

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

## 6. Check it

The device is listed on the Devices page with the status Online. On the device itself:

```bash
sudo labtether-agent-rs status
```

## When it does not connect

The installer and `labtether-agent-rs status` print the last error. The agent keeps trying, so a fixed setting is enough.

| Message | What to do |
| --- | --- |
| No answer from … | Check the address, the firewall and that the Hub is running: `docker compose ps`. |
| The Hub's certificate is not trusted. | Run the installer again with `--ca-fingerprint` from the Hub's log. |
| The Hub's certificate does not name … | Set `LABTETHER_EXTERNAL_URL` in `.env` to this address and run `docker compose up -d`. |
| The Hub rejected this device's token. | Run the installer again with the right token. |
| A group is called … | A device cannot have the name of a group. Change the host name of the device, then run the installer again. |
| … is already connected to this hub. | Revoke the device's access on the Hub, then run the installer again. |

The agent's log:

- Linux: `journalctl -u labtether-agent-rs -n 50`
- macOS: `sudo tail -n 50 /var/log/labtether/agent.err.log`
- Windows: `Get-Content -Tail 50 C:\ProgramData\LabTether\agent.log`

## Next

- [Use your own certificates, a proxy or the CLI, back up, and update](v3-cutover-guide.md)
- Remove an agent: run the installer with `--uninstall` (`-Uninstall` on Windows).
- Stop the Hub: `docker compose down`. With `-v` this also deletes the database, the certificates and the encryption key.

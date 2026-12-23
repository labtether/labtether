# Known issues and limits

What LabTether v3 does not do yet, and what to use instead. The limits of 2.0
are in the tag `v2.0.0` and in the [docs](https://labtether.com/docs).

## Hub

- **Browsers do not trust the Hub's own certificate.** Download the CA from the
  Hub and trust it, or use your own certificate:
  [set up LabTether](rust/docs/set-up-labtether.md#4-open-labtether-in-a-browser),
  [certificates](rust/docs/v3-cutover-guide.md#certificates).
- **Older browsers cannot connect.** The Hub takes only TLS 1.3 with
  `X25519MLKEM768`: Chrome and Edge from version 131, Firefox from 132, Safari
  on macOS 26 and iOS 26.
- **Run one Hub for each database.** Device connections and open sessions live
  in the memory of the Hub. v3 does not stop a second Hub on the same database.
- **No metrics endpoint.** The Hub has no Prometheus `/metrics` and does not
  send `remote_write`. `/healthz` says whether it runs.
- **Behind a reverse proxy, everyone shares one limit for wrong passwords.** The
  Hub sees only the address of the proxy.
- **The encryption key cannot be replaced.** No command encrypts the saved
  secrets again with a new key.
- **The Hub does not get certificates from Let's Encrypt.** Use your own
  certificate or a proxy.

## Devices and connections

- **Connections:** Proxmox VE, Proxmox Backup Server, TrueNAS, Portainer and
  Docker. There is none for Unraid, UniFi or TP-Link.
- **The agent on Windows and macOS does less than on Linux.** Terminal, files,
  package updates, restart and shut down, and stacks need Linux. Windows has
  readings, disks, network, the process list, services and Remote View. macOS
  has readings, disks, network and Remote View.
- **TrueNAS:** the Hub uses the REST API v2.0 only.
- **Stacks:** no sign-in to a private registry, and no `.env` file.
- **Remote View:** the login screen and a locked screen are not shown, unless
  the device has its own VNC server. On Linux with Wayland the person at the
  device allows it each time.
  [What each system needs](rust/docs/set-up-labtether.md#see-the-screen-of-a-device).
- **Agents of 2.0 cannot connect to v3.**
  [Move the devices](rust/docs/move-from-2.0.md#6-move-the-devices).
- **Agent updates need a signed release.** Until the first one, update an agent
  with the installer. [How releases are signed](docs/agent-release-signing.md).

## Apps

- **iPhone:** Terminal, Remote View, charts, package updates, single sign-on,
  two-factor setup, downtime of groups, stack actions and container logs still
  use the calls of a 2.x Hub and do not work with v3. Live Activity sign-ups are lost when the Hub
  restarts.
- **Home Assistant add-on:** experimental. It lives in
  [labtether-homeassistant](https://github.com/labtether/labtether-homeassistant).
  Use Docker Compose for a Hub you depend on.

Report anything else as described in [SUPPORT.md](SUPPORT.md).

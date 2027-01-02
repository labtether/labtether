# Docs in this repo

| Page | What it covers |
|---|---|
| [Set up LabTether](../rust/docs/set-up-labtether.md) | From an empty folder to the first device |
| [LabTether Agent app](../rust/docs/agent-app.md) | The app in the menu bar, tray or top bar of a device, its settings and its status file |
| [v3 deployment and operations](../rust/docs/v3-cutover-guide.md) | Certificates, backup and restore, the encryption key, notifications, agents, updates, CLI |
| [Commands on devices](../rust/docs/commands-on-devices.md) | What actions and schedules may run on a device, and how to allow more |
| [Move from LabTether 2.0](../rust/docs/move-from-2.0.md) | Bring the data of a 2.0 Hub to v3, and go back |
| [Sign-in](../rust/docs/sign-in.md) | Passwords and roles, two-factor sign-in, single sign-on, sign-in calls for client apps |
| [Device logs](../rust/docs/device-logs.md) | What the Logs page collects, what stays private, how to turn it off |
| [Security](SECURITY.md) | Security rules, reviews and proof for every LabTether repo |
| [Agent release signing](agent-release-signing.md) | The keys that agents trust, and how to replace one |
| [Design](design.md) | Colour roles and layout rules of the app |
| [Workspace](../rust/README.md) | Crates and commands |
| [Push relay](../services/push-relay/README.md) | The Cloudflare Worker for iPhone notifications, and [what the iOS app calls](../services/push-relay/IOS-CONTRACT.md) |

The website has the user docs: <https://labtether.com/docs>.

The docs of the 2.0 Hub are in the tag `v2.0.0`:
`git show v2.0.0:docs/internal/OPERATIONS.md`.

Older plans and guides were removed on 2026-12-24. Read one with
`git show e1080c03:<path>`.

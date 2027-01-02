# Changelog

All notable changes to LabTether are documented in this file.

This changelog starts on 2026-03-09, when work on the first public release
began. Hub v1.2.0 was the first public release.

## [3.0.0]

The Hub, the agent, the command line program and the desktop app are written
new, in Rust.

### Upgrade notes

- **3.0 is a new Hub beside the old one, not an update in place.** It reads the
  database of 2.0 and fills its own. The old Hub stays as it is. Follow
  [Move from LabTether 2.0 to v3](rust/docs/move-from-2.0.md), which also lists
  what does not move.
- **Every device needs the 3.0 agent.** Agents of 2.0 cannot connect.
- **Older browsers cannot connect.** The Hub takes only TLS 1.3 with
  `X25519MLKEM768`: Chrome and Edge from version 131, Firefox from 132, Safari
  on macOS 26 and iOS 26.
- **Read [Known issues and limits](KNOWN_ISSUES.md) first**, above all when you
  use the iPhone app.

### Hub

- SQLite is the default database, so the Hub runs as one container. PostgreSQL
  19 is the other choice.
- The Hub makes its own certificates and listens on port 8443. It can also use
  yours, get them from Let's Encrypt, or use Tailscale.
- Backup and restore are commands of the Hub.

### Apps

- One app for the browser, macOS and Windows, with the same pages.
- Connections to Proxmox VE, Proxmox Backup Server, TrueNAS, Unraid, Portainer
  and Docker.
- Two-factor sign-in with recovery codes, and single sign-on with OpenID
  Connect.
- People change their own password. Admins set a new one for somebody who forgot
  it, and change roles.
- Remote View can record sessions for admins.

### Agents

- One agent for Linux, macOS and Windows, with an app for its settings and its
  state.
- Each device has its own credential, and a list of the commands that it
  allows.
- Updates of the agent are signed. One that fails goes back to the version
  before.

### Removed

- FreeBSD, devices read over SSH or WinRM, and the Home Assistant add-on. The
  Home Assistant integration stays.

## [2.0.1]

Changes since v2.0.0. There is no database migration and no new or removed
setting.

### Upgrade notes

- **Upgrade the same way as before.** Run the installer again from the folder
  you first ran it in, with `LABTETHER_VERSION=v2.0.1`, or run
  `./scripts/upgrade-compose.sh --version v2.0.1`. Both keep your
  `.env.deploy`.
- **Agents move to 2.0.1.** The Go agent, the Mac app, the Windows app and the
  CLI are released again as 2.0.1 with no code change, so that every part of
  LabTether carries one version. An agent with automatic updates on installs
  2.0.1 by itself.

### Console

- Device charts offer 7 days and 30 days after 24 hours, on the device page
  and in the System tab's Metrics view. A chart longer than a day labels its
  time axis with dates. The Hub now serves device metrics for windows up to 30
  days; a longer window used to fall back to one hour without saying so.
- Dashboard: an alert under Needs attention names the devices it fired for.
- Alerts: an alert that fired for several devices has a Silence menu on each
  device row, which silences that rule for that device only. A silenced device
  shows until when, with End silence. Silence on the alert itself still covers
  every device. On a narrow window the device name stays whole and the silence
  state wraps below it.
- First-run setup starts on "The hub's own address" when the hub's host has no
  Tailscale, so Finish is available without picking it by hand.
- Health: with `LABTETHER_TLS_MODE=disabled` the hub's own API is no longer
  shown as down.
- A device whose agent lists what it can do shows only that: tabs, header
  buttons, the ⋯ menu (Restart and Shut down too), the Devices list menu, the
  command palette, the device lists in Terminal, Files and Remote View, Remote
  View protocols, the Hub SSH key card and the service and package actions. A
  page opened by its address for anything else says "Not offered by this
  device's agent", and so does a request the hub refuses for that reason. The Mac App Store edition is labelled "Monitoring only".
  Devices with the Go agent look as before.

### Demo mode

- Demo mode shows a sample home lab of 18 machines. The hub plays them itself
  by sending the messages real agents send, so Devices, charts, Containers,
  Services and the Map show the same things as on a real hub. Real agents
  cannot connect in demo mode.
- A visitor lands in the console signed in as the read-only viewer, with no
  sign-in form.
- Demo mode sends no notifications and no webhooks.
- The demo data loads with times relative to the load, so it does not go out
  of date.
- The demo sign-in link can no longer send a visitor to another site. A
  `redirect` value with a doubly encoded backslash or tab was passed on, and
  a browser read it as an address on another host. Such a value now goes to
  the Dashboard.

### Device requests

These cover the requests the hub answers by asking a device's agent: disks,
scheduled jobs, signed-in users, logs, processes, services, network,
packages, displays, clipboard, the desktop check, the Docker endpoint test
and reboot or shut down.

- A device that does not answer in time now says "device did not answer in
  time" (504). It used to say "An internal error occurred." The v2 API gives
  the code `agent_timeout` with the same words.
- When a device's agent disconnects while the hub waits for its answer, the
  request ends at once with "agent is not connected" (409). It used to wait
  out its full time, up to ten minutes for a package action, and then report a
  timeout. This also happens when the agent reconnects during the wait, since
  the answer can only come back on the connection the request went out on.
  Reboot and shut down are the exception: the device going down closes the
  connection, so they still wait and report a timeout.
- The hub takes an answer only from the device the request was sent to, on
  its own connection, with the device ID matching exactly. The desktop check
  used to take an answer from any device, disk, scheduled jobs and users took
  one that came without a connection, and most requests treated two device
  IDs that differ only in letter case as the same device.
- An answer of the wrong kind no longer answers a request: for example a
  process list can no longer answer a process kill, or a clipboard read a
  clipboard write.
- An agent can say in its heartbeat that it lists everything it can do
  (`agent_capability_mode=explicit`). The hub then offers such a device only
  what its agent lists, and answers any other request with "this device's
  agent does not support this" (422, v2 code `agent_unsupported`) without
  sending it. Timed checks skip it too. Agents that do not say this, which
  includes every Go agent, keep everything they had. The status data and the
  v2 device record report the agent's edition and what it offers.

### Fixed

- The hub's own diagnostics shell keeps its size when the console sends a
  width or height above 65,535. Before, the number wrapped and the shell
  could end up 0 columns wide.
- The Go security scan in CI reads the code again. Its scanner could not
  read Go 1.27 packages and passed without checking anything.

## [2.0.0] - unreleased

Hub 2.0.0 ships a rebuilt console. Every page has a new design, and the
console gains a Dashboard that lists what needs attention, one Devices list for
every kind of machine, a network Map and a Sign out control. Changes since
v1.7.1.

### Upgrade notes

- **Upgrade from v1.7.1 the same way as before.** Run the installer again
  from the folder you first ran it in, with `LABTETHER_VERSION=v2.0.0`, or run
  `./scripts/upgrade-compose.sh --version v2.0.0`. Both keep your
  `.env.deploy`.
- **Five small database migrations and no new or removed setting** since
  v1.7.1. Migration 109 lets the database store alert rules for a group and
  health-check rules; migration 110 turns automatic Docker "runs on" links
  the right way round; migration 111 turns any device name with a line break
  or other control character into one line; migration 112 adds "Send every
  alert here" to notification channels; migration 113 adds a table for the
  SSH host keys trusted through Quick connect and a bookmark's own host key.
  None removes your data, and v1.7.1 still runs on the migrated database, so
  going back to v1.7.1 needs no database restore.
- **Channels start getting alerts.** A notification channel that a person
  signed in to the console (or the owner) made, and that no alert route
  names, gets every alert after the upgrade: "Send every alert here" is on for
  it. In 1.x such channels got no alerts. Channels an API key made, channels
  older than the audit log's record of who made them, channels a route names
  and push channels keep what they got; turn on "Send every alert here" for
  the ones that should get alerts.
- **From v1.4.0 or older,** read the v1.7.1 upgrade notes below first. They
  still apply.
- **Saved choices carry over.** Your theme and language stay as they were.
  Page addresses have not changed, so bookmarks keep working.
- **Agents from v1.7.1 keep working** with a 2.0.0 Hub. Upgrade the Hub first,
  then the agents.
- **Updating agents.** An agent with auto-update on (the default) installs the
  Hub's newer agent release when it starts. To update a running agent, click
  **Update to v2.0.0** on the device's Settings tab; the Hub does not send
  updates by itself. The macOS and Windows apps update by installing the new
  app.
- **New installs get the console address setting.** The release file
  `deploy.env.example`, which the installer copies to `.env.deploy` on a new
  install, now lists `LABTETHER_EXTERNAL_URL` and `LABTETHER_CONSOLE_URL`. An
  existing `.env.deploy` is not changed. Single sign-on through the console
  still needs `LABTETHER_CONSOLE_URL`, as in v1.7.1.

### Added

- A new look across the console: new colours and type, and a sidebar with one
  list (Dashboard, Devices, Map, Services, Containers, Alerts, Automations and
  Logs). Terminal, Files and Remote View sit apart, and Settings and your
  account are at the bottom. Below 900 px wide the sidebar folds into a
  drawer.
- An account menu with theme, language and **Sign out**. The console had no
  way to sign out before.
- Dashboard: **Needs attention** lists open alerts (most severe first),
  devices that stopped answering, and containers and services in trouble.
  **Running** shows action runs, update runs and terminal commands in
  progress. **Servers** shows CPU, memory and disk for Proxmox hosts, NAS,
  backup servers and Docker hosts, with a 24-hour CPU curve. **Services**
  puts every web service one click away.
- Devices: one list in sections by type (Servers, Storage, Computers and VMs)
  with CPU, memory and disk bars. Devices that need attention come first in
  each section, and VMs fold under their Proxmox host. The toolbar has a
  filter, a Needs attention chip and a Group menu (Type, Status, Group or
  None).
- Map (the Topology page) draws a top-down network tree with details for the
  device you pick. The Dashboard shows a small copy.
- Alerts: the list sits beside the alert you pick, with Acknowledge and then
  Resolve. Tabs for Alerts, Issues, Rules, Silences and Delivery log. A rule
  can be turned on or off, and edited, from the Rules tab.
- Each issue has its own page with a timeline, notes, write-up, owner and
  state.
- Updates shows update plans and their history.
- Automations groups Actions, Schedules and Webhooks, each a list with an
  editor and run results.
- Settings has new Notifications and Agents tabs, and holds Users, Groups,
  Security, Health and the Audit log. Recordings open from the Audit log.
- The device page has a new header, tabs and a ⋯ menu, which every Devices
  row also has. The Proxmox, Proxmox Backup Server, TrueNAS, Home Assistant
  and storage tabs are rebuilt.
- Terminal, Files and Remote View are rebuilt.

### Changed

- Every time in the console uses the 24-hour clock.
- Settings, a device's agent settings and the alert rule templates use
  short sentence-case names, and a line under a setting appears only when it
  adds something: "Docker containers" instead of "Default Agent Docker
  Discovery" with "Default agent setting for Docker-backed service
  discovery.", "High CPU" instead of "CPU Saturation". Rules made from a
  template before keep their name.
- The sign-in page says "Sign in to LabTether", and the label under the logo
  says "homelab hub".
- Features that moved: the device group tree with drag and drop is under
  Devices ⋯ › Arrange groups, and the old Map layout editor is under Map ⋯ ›
  Edit layout.
- The audit log stores a row when someone changes something, or tries to and
  is refused, instead of one for every API request. Reads go to the Hub log
  only. Each row names the person or API key; sign-in attempts name the
  client address. `GET /api/v2/audit/events` no longer returns the read rows
  older versions stored; they stay in the database until audit retention
  removes them.
- The audit log API follows the reader's role. `GET /audit/events` and
  `GET /api/v2/audit/events` (and `labtether audit`) give the owner, admins
  and admin API keys every row. Operators, viewers and other API keys get
  only their own rows. Before, anyone with `audit:read` got every row, so a
  viewer could read what the owner and admins did. In the console, admins
  now see the whole log, like the owner.
- Audit rows keep the name of what changed (device, webhook, user, API key,
  saved login, notification channel, schedule, update plan) in
  `details.target_name`, so a row can say which webhook was deleted after it is
  gone. Removing a device through the console now writes a "Removed a
  device" row, and a refused removal no longer writes one.
- Creating, changing or deleting an API key, a schedule, an alert rule or a
  group writes an audit row with its name. Before, these changes left only
  an "API request" row, which the Audit log hides unless you turn on All
  requests. A row never holds an API key's secret or a schedule's command.
- These changes also write an audit row with a name now: renaming a device,
  moving it to another group or changing its tags; creating, changing or
  deleting a maintenance window, an alert route or a terminal bookmark;
  acknowledging, resolving or deleting an alert; creating or ending a silence;
  creating, editing or deleting an issue; creating or deleting an update plan.
  An issue row says what changed (status, owner), never the text of a note. A
  bookmark row holds where it points, never the user name or a saved login.
  An alert row names the device the alert was for, or the devices when it
  fired on several.

### Removed

- From the Dashboard: the summary paragraph, number cards, fleet focus,
  activity feed, hotspots, the export button and the old topology panel.
  Containers in trouble now show under Needs attention.

### Fixed

- Settings: Edit on a webhook or Slack channel opens the channel. It showed
  "Something went wrong in Settings" because the Hub leaves a channel's
  settings out when its only one is the secret URL.
- Devices: Test connection over SSH, and the SSH health check, log in when the
  device's ed25519 host key is pinned. They failed with "host key mismatch"
  when the device also has an ECDSA key; the terminal already handled this.
- Alerts: Silence on an alert silences that alert's rule on that alert's
  devices only; the same rule keeps alerting for its other devices. It works
  for rules without labels (it answered "matchers are required" before).
  Silences may match `rule_id` and `asset_id` as well as rule labels, and
  label silences work as before. Silences list a rule and device by name.
- Alerts: a rule for a group and a health-check rule can be saved. Both failed
  with "An internal error occurred." because the database still allowed the
  old scope name "site" and no health-check kind. Rules stored with "site"
  become group rules.
- Devices: the breadcrumb of a host with Docker no longer lists its own
  containers and Docker engine as its parents, and a container's breadcrumb
  reads host, Docker engine, container. Link discovery stored a container's
  "runs on" link from the host to the container, the reverse of every other
  link; migration 110 turns the stored ones around. A suggested link is not a
  parent until it is accepted.

- A change to Settings › General › Service discovery defaults now reaches
  connected agents at once. Before, agents got it only when they next
  connected, and after a reset they kept the old value.
- A `LABTETHER_ADMIN_PASSWORD` shorter than 8 characters is refused at start
  with a plain message. Before, it made an owner who could never sign in.
- With `LABTETHER_TLS_MODE=external` (certificate from the environment) the
  bundled console reaches the Hub again; the Hub keeps its own certificate for
  the console's internal connection, as it does for an uploaded certificate.
- Changing data retention writes a named Audit log row ("Changed data
  retention").
- Settings › General › Reset hub works again. It failed every time with
  "reset failed" because it tried to clear a table that was renamed long ago.
- The Dashboard's first-run checklist no longer marks "Connect Proxmox,
  TrueNAS or Docker" as done on a Hub with nothing connected.
- Settings › Agents › Connection names each address and how agents trust it
  in your language, like Add device.
- The API key scope groups are in your language ("Devices and inventory"),
  and each key's Edit and Revoke buttons name the key for screen readers.
- A refused Prometheus remote-write address says why (for example plain
  http), and the API no longer tells the owner to transfer ownership, which
  the Hub cannot do.
- Console answers no longer carry an `X-Powered-By: Next.js` header.
- Settings in your language: the Hub SSH key card and its Rotate dialog,
  the theme and layout choices, the retention presets and the service
  discovery defaults were English in every language. The SSH key card's
  errors no longer end with a bare status code.
- The first-run checklist's "Add someone" names the person who was added,
  not the owner.
- Health checks say why a check failed in words, with the host: "192.0.2.10:8080
  refused the connection.", "nas01.example was not found in DNS.", "… did not
  answer within 10s.", "…'s certificate has expired or is not valid yet.".
  Results showed Go's error text, such as `Get "http://…": dial tcp …:
  connect: connection refused`.
- Alerts › Delivery log names the alert of a message whose rule or alert was
  deleted, instead of "Unknown alert". Notification history has `alert_name`.
- A single sign-on account is no longer offered a LabTether password change
  (the Hub refuses it) or two-factor setup (its sign-ins never ask for the
  code, so the account only looked protected). The Hub refuses that setup
  too, and `/auth/me` says how the account signs in (`auth_provider`).
- A device's blast radius (`/assets/{id}/blast-radius`) and upstream
  (`/assets/{id}/upstream`) follow what each link means: a device that depends
  on, runs on or is hosted on another is hit when that one goes down. A
  dependency such as "nas01 depends on host01" was in neither host01's blast
  radius nor nas01's upstream. Each device is listed once, and suggested links
  count only after they are accepted.
- The two-factor code fields under Account security have names for screen
  readers.
- A request whose body is not the JSON the route takes is refused with a 400
  that says why ("The request needs a JSON body.", "count must be a whole
  number."). Twenty-nine routes, among them SFTP rename and copy, device and
  bookmark edits, webhooks, schedules, actions, exec, bulk actions and the
  Map's links and zones, answered an empty 200 and did nothing.
- Devices: a name with a line break, tab or other control character is
  refused when a device is added or renamed ("The name can't contain line
  breaks, tabs or other control characters."). Names from agents and
  connectors are stored as one line, and migration 111 turns existing ones the
  same way. Before, such a name was stored as typed and showed as
  "nas01 Bcc: x@example.com".
- Alerts: email, Slack, ntfy, Gotify and push messages name the device the
  alert is for ("Disk nearly full is firing on nas01."), in the title and the
  email subject too. They no longer show the rule's and alert's internal IDs or
  "No description provided."; the webhook channel's JSON keeps every field and
  adds `devices`. A device name with line breaks or markup cannot break an email
  subject, an ntfy title or a Slack message.
- Alerts reach the channels made under Settings › Notifications. Each channel
  has "Send every alert here" (on by default; "Off: only alerts a route sends
  here."), and each alert reaches a channel once. Turning it on needs the
  `alerts:write` permission as well as `notifications:write`, the same as
  making a route, and so does changing where or whether a channel that gets
  alerts sends them (its settings, or switching it on); a new name does not.
  Push channels keep their own route. Before, the Hub sent
  alerts only to channels an alert route names, and the console makes no
  routes, so a new email or ntfy channel never got an alert.
- Notifications: a failed send says what the receiver refused, for example
  "Gotify did not accept the app token (HTTP 401)", in Send test and the
  Delivery log, instead of "gotify returned status 401". A webhook, Slack, ntfy
  or Gotify channel with an http:// address is refused when it is saved, unless
  `LABTETHER_ALLOW_INSECURE_TRANSPORT=true` is set. It used to save and then
  fail at every send.
- Services: adding, renaming or removing an icon in the icon library needs
  `web-services:write`. A viewer or a read-only API key could change it.
- The bulk service API (`POST /api/v2/bulk/service-action`) starts, stops,
  restarts, enables and disables services through each agent's service
  manager, like a device's Services page. It ran `systemctl` as a shell
  command, which the default command allowlist refuses, so it failed on every
  Hub. A failed device says why in words. Like one device's Services route,
  it needs `services:write` (`services:read` for `status`) as well as
  `bulk:*`. The `reload` action, which never worked, is no longer accepted.

- Security › Saved logins: the Add login, Rotate and Delete dialogs, login
  types and the saved login picker are in your language, and their errors
  name what happened without internal words.
- The terminal's own connection steps and errors ("Opening secure stream…",
  "The connection closed unexpectedly.", "Session ended") are in your
  language.
- The first-run setup screen says where the setup token is for a Home
  Assistant add-on too (its labtether_setup_token option or
  /data/labtether-addon/setup-token), not only on a Docker host.
- Removing an agent device says how to add it back: a new single-use token
  from Add device.
- Add device follows the console language (English, German, French, Spanish
  and Chinese) and uses plain, sentence-case labels in every setup step, its
  checks and its sync messages. It was English only, partly in Title Case.
- Settings › Audit log shows the owner the whole log: Load older entries
  pages back, and Export CSV writes every row the filters match. Before, the
  page and the export stopped at the 20 newest entries.
- Terminal: while you type in the shell, Ctrl+Shift+C copies the selection
  and, on a Mac, ⌘F opens the terminal's Find. Before, the pane's keys worked
  only when the shell did not have focus. Ctrl+A, Ctrl+F and paste stay with
  the shell.
- Terminal: a session whose shell you ended with `exit` moves from Running
  sessions to Ended, with its scroll-back. Before, it stayed listed as
  Detached. This needs the 2.0 agent on the device.
- Settings › Audit log hides the "API request" rows that repeat each change
  (pick "All requests" to see them) and names the object a row is about when
  the Hub stored its name, instead of its ID.
- Files: a typed path outside the folder the device's agent shares says so
  ("/etc is outside the folder this device shares (/root).") and keeps the
  open folder. Before, Files stayed put with no message, and a device's Files
  tab emptied the list and showed the agent's English refusal.
- New schedule: picking Custom after a preset starts from the preset's line in
  your time zone (`CRON_TZ=…`), so the schedule keeps its time. Before, Custom
  started from a UTC line and the next run moved by your UTC offset.
- Security › Saved logins: the metadata field sits under Advanced in Add
  login.
- Settings › Security › Saved logins lists the saved logins, and the login
  pickers for terminals, remote view and file connections offer them. With a
  real Hub the list showed "Credential profile response was invalid".
- Saved webhooks show in the Webhooks list. The list read the Hub's reply as
  empty.
- Container links on hosts whose names contain a dash open the right
  container.
- A critical alert opens one issue per rule. When the rule fires again
  while its issue is still open, the firing joins that issue instead of
  opening a second one. The issue is named after the rule and its device
  ("High CPU on nas01"), not "Auto: High CPU". Its timeline shows each time
  the alert fired and recovered; before, it said "No events recorded".
  Timeline lines name the rule, device, update plan or person instead of
  IDs.
- In the ⌘K palette, Enter on a plain word no longer opens a terminal through
  Quick connect.
- A Docker host whose agent goes offline keeps its containers and stacks.
  They show as offline until the agent is back. Before, the Hub deleted
  them about a minute after the agent disconnected and added them again
  when it returned, so Home Assistant removed and re-created their
  devices. Removing the host still removes them.
- A Docker action on a host whose agent is offline says so: "docker01 is
  offline. Its agent was last seen at 2026-11-03 10:06 UTC." In the seconds
  after the agent reconnects, before it reports its containers, it says
  "docker01 has not sent its containers since it connected." Both said
  "cannot bind connector action target".
- `/api-docs` without a language in the address opens the API docs instead of
  an "unauthorized" error.
- `scripts/db-backup.sh` and `scripts/db-restore.sh` work with the Compose
  stack, which publishes no Postgres port: with `--install-dir <folder>` (a
  release install) or `--compose` (a checkout's deploy stack) they run
  `pg_dump` and `psql` inside the postgres container. The restore stops the
  Hub, replaces the database with an empty one, loads the backup and starts
  the Hub again, so it works on a Hub that already has data. Before, both
  needed a reachable `DATABASE_URL`, and a restore stopped at the first
  existing table.
- Settings › Security › API keys says "Expired" for a key past its expiry.
  It showed only the past time. The plain-HTTP note on a file connection no
  longer names version 1.7.1.
- Clearing a schedule's group when editing it is saved.
- Pausing a schedule keeps the result of its last run. Schedules showed
  "Cancelled" for a run that had already finished; now only a run that is
  still queued or running is cancelled.
- Running a saved action adds each step to Automations › Recent runs, with
  its device, result and output. Before, only scheduled runs were listed.
  Runs of a saved action show to the person who ran it and to the owner.
- When the Hub's status or alert list does not load, Devices, the Dashboard
  and Alerts say so in your language, with Try again. Devices showed "No
  devices yet" with Add your first device, the Dashboard showed "status
  fetch failed: 500", and Alerts and Issues showed "No alerts" and "No active
  issues".
- Terminal links that name a target or a quick-connect address open it.
- Reconnecting to a terminal no longer types stray text such as `0c1;2c0;276`
  at the prompt. The replayed history held old terminal queries, the console
  answered them, and each reconnect added more and broke the next command.
- A terminal whose stream cannot open, for example behind a proxy without
  websocket support or at a console address the Hub does not allow, shows
  the error with Try again. Before, it tried again several times a second
  for as long as the tab stayed open.
- Device names on the Map and the Dashboard's small map no longer run into
  each other, and a cut name shows in full when you point at it.
- The LabTether Console a host runs shows the LabTether mark in Services and
  on the Dashboard instead of a globe.
- An alert shows the device it fired for, with Open device in its menu. The
  console looked for the device in a label the Hub does not set, so metric
  and heartbeat alerts showed no device, and the Dashboard could list an
  offline device twice: once for the device and once for its alert.
- When your session ends while the console is open (it expired, or someone
  signed you out everywhere), the console opens sign-in within 30 seconds or
  when you come back to the tab, and returns you to the same page after you
  sign in. Before, every page said it could not load its data.
- Settings › Users shows two-factor sign-in as on when it is on, with
  Disable and new recovery codes. After a reload it always said 2FA was off,
  and Enable 2FA failed.
- A wrong password or two-factor code says so in your language ("Wrong
  username or password") instead of the Hub's "invalid credentials".
- Viewers are no longer offered changes the Hub refuses them: New rule,
  rule switches, acknowledge, resolve and silence in Alerts; New action, Run,
  schedule and webhook switches and menus in Automations; Add service, Edit
  and Hide in Services; New group and group menus; Add device in Devices.
  Each ended in an error such as "forbidden". Approve and Reject for agents
  waiting for approval show for owners and admins only. A viewer's Refresh
  in Services reads the list again instead of starting a scan.
- A terminal whose stream gets no answer at all, for example from a hung
  proxy, shows the error with Try again after 45 seconds. Before, it showed
  "Opening secure stream" with a counter that never stopped.
- The Linux install command in Add device asks for the enrollment token and
  passes the token you paste. It read the command's next line as the token,
  so the agent could not enroll, and the pasted token ran as a command in
  your shell. The same fix applies to the command that starts a downloaded
  agent by hand.
- CPU and other percent charts stop at 100% on a busy device instead of
  drawing up to 104%.
- The Audit log shows people's actions again. Every open console added an
  "API request GET" row every few seconds, which pushed real actions out of
  the list and showed client addresses as the person.
- An agent at or above the Hub's agent release shows as up to date. Before,
  any other version showed "update available", so an agent updated before
  the Hub was offered the older release, which the agent refuses.
- A switch that is off is easy to see on a light page.
- Section error pages, the screen shown while the Hub cannot be reached and
  busy buttons are in your language. They showed English text before.
- Agents waiting for approval and suggested relationships on Devices use the
  new look and your language. A merge, link or dismiss that the Hub refuses
  now says so; before, nothing happened.
- Settings › Security › Prometheus shows `https://<hub-host>:8443/metrics`
  as the scrape address when Hub TLS is on. It showed the plain-HTTP port,
  which only redirects.
- Changing a connection's type on the Map keeps its label. Before, the Hub
  erased the label.
- Remote View and Files open, and Copy buttons copy, when the console is
  opened over plain HTTP on a LAN address such as `http://<hub-host>:3000`.
  Remote View showed an error page there, and Copy did nothing.
- Remote View: a session that never started (for example when the device's
  VNC server failed) no longer leaves a "completed" recording of 0 bytes. The
  empty recording and its file are removed, and older ones are not listed.
- Add device and a device's Proxmox settings say in your language whether a
  connection test, save or sync worked. They showed the Hub's English text,
  such as "pbs API reachable". A failed test keeps the Hub's reason after a
  translated start, and a lost network connection no longer shows the
  browser's "Failed to fetch".
- German addresses you as "Sie" on every page. Sign-in, Add device, saved
  logins and a few settings lines said "du".
- The Audit log has sentences for the new rows about API keys, schedules,
  alert rules and groups, such as "Changed a schedule", in every language.
  Revoking an API key reads "Revoked an API key", like its button.
- The Map keeps the connections it had when the Hub does not return them,
  and says "The connections between devices did not load." with Try again.
  Before, it drew every device unconnected and said nothing. The Devices
  list keeps its nesting the same way, and reloads when a device is added or
  removed while a load is still running.
- Add device shows "Hub certificate fingerprint" for macOS and Windows when
  the Hub uses its own CA, with a Copy button. Mac and Windows setup show the
  same value before they trust the Hub. It is written in groups of four
  characters everywhere, and Settings › Security shows it too, as "LabTether
  CA fingerprint". The macOS and Windows steps no longer say that the install
  command adds the CA.
- In the Audit log, "Load older entries" and Export CSV work for everyone,
  not only the owner. The owner and admins get the whole log; other people
  get their own rows, which is all the Hub sends them. Before, an admin or
  anyone else saw only their own 20 newest rows.
- A device's page shows the devices it sits in above its name again, such as
  a VM's host. The console read another field than the one the Hub sends, so
  the trail was always empty.
- The Audit log has a sentence for every kind of row the Hub writes, in
  every language: device edits ("Renamed nas01 to nas02", "Moved a device to
  Rack 2"), maintenance windows, alerts acknowledged, resolved or deleted,
  silences, alert routes, issues ("Resolved an issue", "Gave an issue to
  sam"), update plans, terminal bookmarks, users, passwords, two-factor
  sign-in, Wake-on-LAN, saved actions and single sign-on settings. Before,
  37 kinds showed their type as words, such as "Alert acknowledged".
- In the Audit log, a row for an alert that was acknowledged, resolved or
  deleted says which device it was about after the rule's name: "on nas01",
  or "on 3 devices" with their names on hover and in the row's details.
  Lists in a row's details read as words, not as JSON.
- The Audit log no longer shows IDs the Hub made up, such as
  `usr_1793…` or `wh_1793…`, in its rows. An object without a name is left
  out of the sentence, an API key reads "API key", and a person without a
  name reads "Unknown", as on iPhone. The IDs are in the row's details and
  in the CSV export.
- A device added by hand (Add device › Manual) shows on the Devices page,
  the Dashboard, the Map and Remote View. Before, it was saved but listed
  nowhere.
- A device added by hand has a Device card under Settings to change its
  name, group and tags. Edit… in any device's ⋯ menu can change its tags
  too; before, tags were set only when adding a device by hand.
- Restart… and Shut down… in a device's ⋯ menu restart or shut the device
  down through its agent. Before, they sent the words "restart" and
  "shutdown" as a shell command, which the Hub refused ("command not in
  allowlist") or no system runs.
- Windows and Mac devices have the Disks and Users tabs, as Linux devices
  do. The agent reported both, but the console showed them only for Linux.
- A Windows device's Logs tab names its log "Event Log" and suggests event
  log channels and sources, not systemd units. Its Cron / Timers tab names
  scheduled tasks "Task Scheduler", and Services shows "Manual" for
  services that start on demand.
- The Processes tab shows each process's memory in the right unit. Agents
  report it in KiB and the tab read it as bytes, so a 97 MB process showed
  as 97 KB.
- Updates › New plan offers Linux devices only. A plan with a Windows or
  Mac device always failed for it with "os_packages updates require linux".
- Terminal: Quick connect (`user@host`) and a bookmark to a host that is not
  a device connect to SSH hosts the Hub has never seen. The first connect
  shows the host's SSH host key fingerprint with Trust and connect. The Hub
  saves exactly that key for the host and port (on the bookmark, or in its
  own list for Quick connect) and checks every later connect strictly
  against it. A changed key is refused with both fingerprints before any
  password or key is sent; Remove saved key lets you check the new one.
  Before, both always failed with "strict host key enabled but no
  SSH_HOST_KEY provided and no known_hosts file is available". A bookmark to
  a host with a saved login now logs in with it, and the Audit log names
  each trusted and removed host key. A device with no agent and no SSH login
  says so in words instead of "no agent connected and no SSH credentials
  configured".
- Settings › Security › Upload certificate… says that an agent which
  connects to an address the certificate covers stops connecting until it
  also trusts the certificate's issuer, and that Remove uploaded certificate
  brings it back.
- API keys and agent tokens work behind an HTTPS reverse proxy with
  `LABTETHER_TLS_MODE=disabled`. The Hub accepts the proxy's
  `X-Forwarded-Proto: https` when the proxy's address is in
  `LABTETHER_TRUST_PROXY_CIDRS` or `LABTETHER_TRUST_PROXY_HOSTS`. Before, only
  a proxy on the Hub's own host counted, so every key got 403 "api keys
  require HTTPS". The header from any other address is still ignored.

## [1.7.1] - 2026-10-31

User-visible changes since v1.4.0. Hub v1.7.0 was never released, so v1.7.1 is
the upgrade from v1.4.0. Hub and agents use wire protocol v1.7.1.

### Upgrade notes

Read these before upgrading; several change who can do what or need a
configuration step.

- **Upgrade Docker installs with the installer or `scripts/upgrade-compose.sh`,
  not a bare `docker compose up`.** v1.4.0 mounted `postgres-data` at
  `/var/lib/postgresql/data`, but PostgreSQL 18 keeps its database in
  `/var/lib/postgresql/18/docker`, so v1.4.0 databases live in the postgres
  container's unnamed volume and `postgres-data` is empty. Both upgrade paths
  stop the stack and copy that database into `postgres-data` once; the old
  volume is left as a backup. If the database is missing from `postgres-data`,
  the `labtether-bootstrap` job now stops the stack instead of letting
  PostgreSQL create an empty database. If you already ran `docker compose up`
  with the new files, find the old volume with
  `docker volume ls --filter dangling=true` and re-run the upgrade with
  `LABTETHER_POSTGRES_LEGACY_VOLUME=<that volume>`. To start empty on purpose,
  set `LABTETHER_POSTGRES_NEW_DATABASE=true` in `.env.deploy` once. Before
  upgrading, back up the unnamed volume, not `postgres-data`. Do not run
  `docker compose pull` on v1.4.0 first: `postgres:18-alpine` images built
  since 21 October 2026 refuse v1.4.0's mount at `/var/lib/postgresql/data`,
  so PostgreSQL does not start.
- **The Hub no longer runs as root.** v1.4.0 ran it as root, so the files it
  wrote (including `/data/install/secrets.json`, `state.json` and the TLS keys
  in `/data/certs`) are owned by root with mode 0600. 1.7.1 runs the Hub as
  `65532:65532`. On every start, the `labtether-bootstrap` job gives
  root-owned files in the Hub's data, CA, service-token and agent-cache
  volumes to that user. It does not follow symlinks or leave the volume.
  Nothing else changes, and v1.4.0 can still read the files if you restore
  it.
- **Old enrollment tokens stop working.** Migration v98 disables every
  enrollment token created before 1.7.1, because those tokens name no device
  or group. Agents that are already enrolled keep their own credentials and
  stay connected. Create a new token for any agent you have not installed yet.
  Do not roll back only the Hub after v98; restore the pre-upgrade database
  backup together with the older Hub.
- **Agents can no longer connect with the shared owner token.** Agent
  WebSockets and legacy HTTP heartbeats that authenticate with the Hub's
  owner token are refused. Set `LABTETHER_ALLOW_LEGACY_SHARED_AGENT_AUTH=true`
  only while you move such an agent to its own enrollment.
- **Viewers are now read-only for host contents.** A `viewer` (session or API
  key, whatever its scopes) can no longer download or list host files, open
  terminal, desktop, Docker-exec or Portainer-exec streams or their tickets,
  read session recordings, process lists, cron entries, host users, host
  journal, Proxmox node syslog, TrueNAS directory listings or container logs,
  the remote clipboard, or use the MCP tools
  `files_list`, `files_read`, `system_processes` and `docker_container_logs`.
  These now return `403 operator role required`. Inventory, status, alerts
  and the central log view stay readable. Give such users the `operator` role.
- **Admin-only actions:** approving pending agents (`/api/v1/agents/approve`,
  `/api/v2/agents/pending/approve`) and changing retention settings now need
  `admin` or `owner`. Audit retention cannot go below 30 days; stored shorter
  values are raised to 30 days.
- **A Hub with no encryption key will not start over encrypted data.** If
  the database holds saved credentials, webhook secrets or 2FA enrolments but
  `secrets.json` has no key and `LABTETHER_ENCRYPTION_KEY` is not set, the Hub
  refuses to start (`encryption_configuration`) instead of making a new key
  that cannot read them. Restore `secrets.json` from the same backup as the
  database. `scripts/db-backup.sh` covers the database only and now says so.
- **`LABTETHER_ENCRYPTION_KEY` must match the stored key.** If it differs from
  the key in `$LABTETHER_DATA_DIR/install/secrets.json`, the Hub refuses to
  start (`encryption_configuration`) instead of silently making saved
  credentials unreadable. Unset the variable or set it to the stored value.
  To deliberately discard data encrypted with the old key, start once with
  `LABTETHER_ENCRYPTION_KEY_REPLACE=true`.
- **A restored database needs the key it was written with.** The database
  now keeps a check value encrypted with the Hub's key. If the Hub's key
  cannot read it, for example after restoring a database onto a Hub with its
  own `secrets.json`, the Hub refuses to start (`encryption_configuration`)
  and logs the ID of the key the database needs and of its own key. The first
  start after the upgrade writes the check, so a mismatch that already exists
  is not caught. `LABTETHER_ENCRYPTION_KEY_REPLACE=true` discards the old
  secrets and rewrites the check.
- **The Hub SSH key is set per device.** Devices that exist at the upgrade
  keep the Hub's root SSH key; devices added later start without it. Admins
  turn it on or off on the device's Connect panel
  (`/assets/{id}/hub-ssh-key`). Turning it off removes the key through the
  agent. Uninstall and purge remove every `labtether-hub` key line.
- **Linux agent installer:** `install.sh` no longer adds the Hub CA to the
  system trust store; purge removes a matching copy left by older installers,
  and the `labtether` helper. The systemd unit no longer sets
  `ProtectHome=read-only`, so Files, terminal writes and the Hub SSH key work
  in `/root` and `/home`. Plain-HTTP and `localhost` Hub URLs get the agent
  settings they need to connect. Docker and file-scope settings go into
  `agent.env` only when you pass their flag, so the Hub manages them
  otherwise.
- **SSO roles: no IdP group grants admin by default.** The admin group list
  (`LABTETHER_OIDC_ADMIN_ROLES`, or Admin Role Values under Security → OIDC /
  SSO) used to default to `admin`, so members of any IdP group named `admin`
  became LabTether admins. It is now empty, and a group named `admin` or
  `owner` grants nothing by its name. Before upgrading, put the names of the
  groups that should grant admin in that list, or send a `labtether_role`
  claim; otherwise those users drop to the default role at their next
  sign-in. Saving the SSO settings in the console before 1.7.1 stored the
  prefilled `admin` in the list; remove it if that group should not grant
  admin.
- **API keys follow their creator:** a key's role is capped at its creator's
  current role, and keys whose creator was deleted stop working. Keys made
  with the owner token keep their role.
- **Console token file:** `/run/labtether/api-token` now holds a token only
  the console can use, not the API token. Scripts that sent it as an owner
  credential get `403`; give them an API key.
- **Admin accounts:** only the owner can create an admin, make a user an
  admin, or change, sign out or delete an admin. Only the owner can save SSO
  settings, because the issuer, role claim, default role and group lists
  decide who signs in as an admin, and only the owner can change or delete an
  admin-role API key another user made. Admins keep managing operators and
  viewers, and their own keys. The console no longer offers admins these
  controls and shows them the SSO settings read-only. An edited schedule runs
  with the editor's rights. Action run history
  (`/actions/runs`) needs `operator` and shows a key only its allowed devices.
- **Webhooks:** a new or changed `http://` webhook URL is refused unless
  `LABTETHER_ALLOW_INSECURE_TRANSPORT=true`. Viewers see only the scheme and
  host of webhook URLs.
- **Wake-on-LAN from a container:** with no online agent on the device's
  network, a Hub in a bridged container returns `409` instead of reporting a
  packet that never left the container. On macvlan networking, set
  `LABTETHER_WOL_HUB_BROADCAST=true`.
- **Command allowlist rules:** a rule that starts with `=` must match the
  whole command. Rules for `cmd`, `powershell`, `pwsh`, `sh`, `bash` and other
  command interpreters always need a whole-command match, because extra
  arguments to them run as code. Check custom `COMMAND_ALLOWLIST_PREFIXES`
  lists.
- **First admin in development:** without `LABTETHER_ADMIN_PASSWORD`, no admin
  is created with an unseen random password any more. Open `/setup` and enter
  the one-time token from `$LABTETHER_DATA_DIR/install/setup-token` (the log
  names the path), as in production.
- **Portainer collectors verify TLS by default.** Collectors without an explicit
  `skip_verify` now verify the server certificate. For a self-signed Portainer,
  trust its CA or set `skip_verify` on the collector.
- **WebDAV uses HTTPS by default.** Connections saved by older releases that
  used plain HTTP (no `webdav_tls`, port other than 443) now fail with `409` and
  an explanation, and the connection list marks them with `transport_notice`.
  Edit the connection to use HTTPS, or keep plain HTTP by setting
  `webdav_allow_cleartext=true` on the connection and
  `LABTETHER_ALLOW_INSECURE_TRANSPORT=true` on the Hub. Plain HTTP is never
  re-enabled automatically.
- **Session recordings live on the data volume:** new recordings go to
  `$LABTETHER_DATA_DIR/recordings`. Files written by older releases to the
  working directory's `data/recordings` stay downloadable while that directory
  exists; copy them into the data volume to keep them across container
  replacement.
- **Long migrations:** schema migrations run without the 30 s statement
  timeout. The whole run is bounded by `LABTETHER_DB_MIGRATION_TIMEOUT`
  (default `30m`) and each lock wait by `LABTETHER_DB_MIGRATION_LOCK_TIMEOUT`
  (default `5m`). The first start on a large `metric_samples` table can take
  several minutes (migration v88 builds an index).
- **File transfers** left pending or in progress when the Hub stopped are
  marked failed at the next start.
- **Removed `LABTETHER_AGENT_MANIFEST_REFRESH`**; no code read it.
  `POST /api/v1/agent/cache/refresh` now answers `status: "reloaded"`,
  `source: "disk"` and the loaded agent versions.
- **Slow first start after an upgrade:** the deploy Compose file now gives
  the Hub up to 30 minutes (the default migration time limit) to become
  healthy before Compose gives up on it, and checks every 5 seconds meanwhile.
  Before, a migration longer than about 45 seconds left the console stopped.
- **Uploaded TLS certificates:** the Hub keeps serving its built-in
  certificate for names the uploaded one does not cover, such as the
  `labtether` name the bundled console uses. Before, uploading a certificate
  cut the console off from the Hub.
- **Release asset renamed:** the deploy env template is published as
  `deploy.env.example` (GitHub renamed `.env.deploy.example` to
  `default.env.deploy.example`). `SHA256SUMS` lists `deploy-manifest.json`,
  `deploy.env.example` and `docker-compose.deploy.yml`.
- **Image tags:** a release tags `ghcr.io/labtether/labtether:<version>` only
  after the pushed image has started the full deploy stack, console included.
  `:latest` and the GitHub latest release move only for the highest `vX.Y.Z`
  tag, so a patch for an older line no longer takes them over.
- **Login limits:** each client gets 30 login attempts per minute before the
  shared 120-per-minute budget. Behind your own reverse proxy, set
  `LABTETHER_TRUST_PROXY_CIDRS` or `LABTETHER_TRUST_PROXY_HOSTS` so the
  forwarded client address is used. Through the deploy Compose console each
  browser has its own limit. The all-in-one image has no console ingress, so
  console sign-ins there share one limit unless `LABTETHER_TRUST_PROXY_HOPS`
  names your proxy.
- **Agent auto-update:** `install.sh` now writes the Hub's release-signing key
  (`LABTETHER_AUTO_UPDATE_TRUSTED_PUBLIC_KEY`) to `/etc/labtether/agent.env`.
  Agents installed earlier need the installer re-run (or that line added)
  before signed auto-updates can succeed.

### Security

- Role floor for host data and interactive sessions, enforced in the Hub auth
  middleware for sessions, API keys and stream tickets, and in MCP.
- Portainer collector TLS verification on by default; exact SSH host-key
  matching and bounded SSH handshakes; WebDAV TLS policy.
- Encryption-key replacement guard, 30-day audit floor, admin-only agent
  approval and retention changes, per-client login limiting.
- An admin can no longer create or promote another admin, directly or
  through SSO settings; only the owner can.
- Connector actions check maintenance windows and authorization at admission
  and at dispatch; agent-reported services bind to the authenticated
  connection's asset; asset-restricted keys no longer see PBS task details.
- API key scope boundaries on legacy routes, secure session cookies, console
  auth request body limits, hardened agent binary downloads.
- Terminal, remote view, container shell and event streams close when the
  sign-in session, user, role or API key behind them ends. Stream tickets are
  checked again when used.
- SSO sign-in finishes only in the browser that started it, and the login
  page shows only its own error messages. No IdP group grants admin unless
  it is in the admin group list, which is now empty by default.
- Container shell output and agent log streams are no longer sent to every
  console and webhook. Docker events name the agent that sent them.
- An agent can no longer pick the Hub address it moves to after enrolling, or
  the host the Hub's SSH key is used on. New Hub CAs sign server certificates
  only.
- Home Assistant attributes holding tokens or passwords are not stored.
  Redirects to another host drop connector API key headers.
- Unauthenticated discover lists Hub addresses only to local and tailnet
  callers.
- The console opens only `http` and `https` service links.
- Audit events name who changed users, passwords, 2FA and OIDC settings, who
  ran an admin reset or a multi-host command, and who read a saved desktop
  password. Admin reset keeps the audit log.

### Added

- `GET /recordings/{id}/download` streams a finished recording as an
  attachment (operator and above, own recordings unless admin); list entries
  carry `download_url`.
- Auto-TLS serves the Hub CA with the leaf certificate, and the CA stays the
  same across leaf renewals, so clients that pin the CA (iOS app) keep trusting
  the Hub after renewals.
- `LABTETHER_DB_MIGRATION_TIMEOUT` and `LABTETHER_DB_MIGRATION_LOCK_TIMEOUT`.

### Fixed

- Upgrades no longer fail when a migration outlasts 30 s.
- One stalled agent socket or slow browser no longer stalls routing for every
  agent; slow desktop viewers are closed after a 1 s bounded wait.
- A panic in a file-transfer goroutine fails that transfer instead of the Hub.
- Outbound HTTP (connectors, notifications, telemetry) reuses connection pools
  instead of opening a new pool per request.
- Remote control: exact stream ownership and reconnects for agent terminal,
  SSH, desktop, audio, WebRTC and Docker exec streams; deleting a session
  closes every stream it owns; console viewer clipboard and pointer fixes.
- Alert evaluation, firing scope, incident correlation and notification
  pagination; file transfers fail promptly when the agent disconnects or the
  request is cancelled.
- v2 agent response envelopes, bundled console event proxy trust, database URI
  handling, IPv6 redirect targets and Home Assistant quick-config origin.
- Clean image builds after Alpine package updates.
- Fresh installs from the deploy Compose file start the console: the Hub
  health check and console ingress run Node from `/usr/local/bin`.
- Agents stay enrolled past the token lifetime; each heartbeat extends the
  agent's token.
- Install-time agent settings such as `--docker-enabled true` are no longer
  replaced by Hub defaults when the agent connects, and the device's agent
  settings show the value the agent runs with.
- Container IDs from `labtether-cli docker ps` work for container logs,
  stats, start, stop and restart.
- `install.sh --purge` and `labtether agent purge` remove the Hub CA from the
  system trust store and the `labtether` helper.
- The Hub's default command allowlist includes read-only Windows commands:
  `whoami`, `hostname`, `ipconfig`, `ipconfig /all`, `systeminfo`,
  `tasklist`, `cmd /c ver` and `powershell -Command Get-Date`. Agents older
  than 1.7.1 refuse them with their own allowlist.
- A device delete refused because its agent is connected no longer removes the
  Hub SSH key from that device first.
- Disabling an agent credential (`DELETE /settings/agent-tokens/{id}`) first
  asks the connected agent to remove the Hub SSH key, then revokes it. When
  the agent cannot be reached, the response (`hub_ssh_key: "not_removed"`),
  the Connect Agents card and the `agent.token.revoked` audit event say the
  key is still on the device.
- The Linux installer's final check asks the agent on the port its service
  uses, not always 8090.
- SSO sign-in works on a plain-HTTP console.
- MCP reports the Hub's version instead of `1.0.0`.
- File uploads and downloads time out only when they stall. Staging files go
  to the data volume (`/data/spool`), not memory-backed `/tmp`.
- Agent file downloads start while the file is still arriving, so a download
  that takes more than 5 minutes no longer fails through the console.
- Home Assistant shows every entity, not the first 40.
- Each webhook has its own delivery queue, so one slow endpoint no longer
  delays or drops events for the others.
- Retention prunes in batches and carries on past a slow table. Pausing an
  alert rule resolves its open alerts.
- The Add Device Linux command passes Docker and file-scope flags only when
  you change them.
- `deploy/agents/windows/install-agent.ps1` sets the release-signing key, so
  agents it installs can self-update.
- Command results keep the device's real exit code instead of a made-up 0
  or 1. A command that exits 2 reports 2 in the v2 exec API (single and
  fleet), bulk service actions, MCP exec and saved action results, and is
  stored with terminal commands and action run steps (migration 108). When
  the code is unknown (an older agent, a timeout, a command that never ran)
  the API leaves `exit_code` out and `status` says `succeeded` or `failed`;
  the console shows Succeeded or Failed. The code itself needs agent 1.7.1.

### Changed

- Bounded browser event delivery, remote-write serialization, job-queue
  notification batching and passive console polling reduce Hub load.
- Agent file downloads have no `Content-Length`. A download that fails after
  it started ends with a network error instead of a JSON error.

## [1.4.0] - 2026-04-17

No Hub code changes since 1.3.0. This build bundles `labtether-agent` v1.4.0.

## [1.3.0] - 2026-04-17

### Security

- An admin can no longer reset the owner's password with
  `PATCH /auth/users/{id}`. Only the owner can change it.
- `agent-manifest.json` and `GET /api/v1/agent/releases/latest` include each
  agent binary's signature when the agent release has one. Agents with
  `LABTETHER_AUTO_UPDATE_TRUSTED_PUBLIC_KEY` set can check an update without
  contacting GitHub.

### Fixed

- Changing your own password (`POST /auth/me/password`) and deleting your own
  account (`DELETE /auth/account`, not available to the owner) work again. The
  routes were missing, so account settings in the console failed.

## [1.2.2] - 2026-04-16

### Fixed

- Signing in no longer redirects to a doubled language path such as `/en/en`,
  which showed a missing page.
- Demo: the sign-in page shows the demo credentials instead of a broken
  automatic redirect, and signing in works in the read-only demo.
- Demo: the demo compose file seeds 18 nodes, 7 days of metrics, incidents,
  logs and a topology layout.

## [1.2.1] - 2026-04-16

No Hub code changes. The release build gets more time for the multi-arch image.

## [1.2.0] - 2026-04-16

First public release.

### Added

- Apache-2.0 license.
- Local sign-in with `owner`, `admin`, `operator` and `viewer` roles.
- Optional single sign-on (OIDC) with role mapping and automatic account
  creation.
- Connectors for Proxmox VE, Proxmox Backup Server, TrueNAS, Docker, Portainer
  and Home Assistant.
- Hub support for the macOS menu bar app.
- Docs for install, upgrade, troubleshooting and day-to-day use.
- `KNOWN_ISSUES.md`, `SUPPORT.md`, `PRIVACY.md`, and `SECURITY.md` for
  reporting security issues privately.

### Notes

- The Home Assistant integration is supported. The Home Assistant add-on was
  experimental in this release.
- UniFi and TP-Link connectors are planned and not part of this release.

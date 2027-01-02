# Device logs

The Logs page shows warnings and errors from the system log of each Linux device with an agent. New lines arrive within a few seconds.

## What is collected

- Linux: the systemd journal, from the moment the agent connects. Only the priorities `emerg` to `warning`; lines with `notice`, `info` and `debug` stay on the device. A device without `journalctl` sends nothing.
- Windows and macOS: nothing.

Of each line the Hub keeps the time, the level, the program and the text. A text over 2 KB is cut off.

A device sends up to 300 lines at once and one line per second after that. When more come, the Logs page says how many were left out. While the Hub is out of reach, the agent keeps the newest 200 lines and sends them later. Lines written while the agent does not run are not sent.

An agent and a Hub of different versions work together. Without this feature on both sides there are no lines.

## What stays private

The agent replaces these with `[hidden]` before a line leaves the device:

- values after a name such as `password=`, `token:`, `api_key` or `--secret`
- `Authorization` and `Cookie` headers, and what follows `Bearer`
- the password in an address such as `postgres://app:password@db01`
- private keys, and tokens with a known start, such as `ghp_` or LabTether's own `lt_`

A program can write a secret in another form, and then it is not found. Turn the lines off for a device where that matters.

Operators and admins can read the lines, viewers cannot: a line can hold a password in a form that the agent does not know. An API key needs the scope `logs:read` and the role operator or admin.

## Turn it off

On the device, in `/etc/labtether/agent.env`:

```text
LABTETHER_LOG_STREAM_ENABLED=false
```

Then `sudo systemctl restart labtether-agent-rs`. Lines that the Hub has already stay until they are as old as the retention time, 30 days by default.

The app has no field for the retention time. An admin sets it through the API, from 1 to 3650 days:

```bash
curl --cacert ca.crt -X PATCH https://192.0.2.10:8443/api/v2/settings/storage.retention_days \
  -H "Authorization: Bearer $LABTETHER_API_TOKEN" -H 'Content-Type: application/json' \
  -d '{"value": {"type": "integer", "value": 14}}'
```

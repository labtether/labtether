# Move from LabTether 2.0 to v3

The new Hub reads the database of the old one and fills its own. The old Hub and its database stay as they are, so you can go back at any time.

The examples use `192.0.2.10` for the machine that runs both Hubs and `nas01` for a device.

## What moves

| Moves | Does not move |
| --- | --- |
| Accounts with their roles and passwords | The second factor of an account, and the settings of single sign-on |
| API keys | API keys that were limited to some devices |
| Devices with an agent, their names, groups and maintenance windows | Devices that were read over SSH or WinRM |
| Connections to Proxmox VE, Proxmox Backup Server, TrueNAS and Portainer with an API token | Connections with a password, Docker hosts and Home Assistant |
| Services that you added, HTTP and TCP health checks | DNS and certificate checks |
| Alert rules for CPU, memory and disk use, and silences | Other alert rules, notification channels, past alerts and incidents |
| Actions, schedules in UTC, webhooks | Schedules in another time zone |
| How long history is kept, how often pages refresh | Other settings |
| The audit log, the last 24 hours of measurements, the newest 1,000 log lines | Older measurements and log lines, session recordings |

The check in step 4 lists every record by name, and says why something does not move.

### Set up again in v3

v3 has these too, but they start empty. The check ends with the list for your Hub, under "To do in v3 after the move".

| What | Where in v3 |
| --- | --- |
| The agent on each device | [Step 6](#6-move-the-devices) |
| Notification channels: email, ntfy, Gotify, Slack, iPhone | Settings, Notification channels. Every channel says which alerts it sends. |
| Notification channels of the kind webhook | Webhooks |
| Two-factor sign-in, each person for their own account | Security |
| Single sign-on, with the [redirect addresses of v3](sign-in.md#single-sign-on) | Security. People get a new account at their first sign-in, beside the one that moved. |
| Docker hosts | Containers |
| Connections that 2.0 made with a password or without https | Settings, Connections |
| Schedules in another time zone than UTC | Schedules |
| Programs that receive webhooks | v3 sends other JSON and signs it in another way. |

A connection that 2.0 made without a check of the certificate does move, but v3 does not send its token to a server that it cannot check. Edit the connection under Settings, compare the fingerprint that it shows with the one on the server, and confirm it.

## 1. Bring the old Hub to 2.0

The move reads LabTether 2.0. Update an older Hub first and start it once.

## 2. Back up the old Hub

Find the name of the old Hub in the first column. It is `labtether` in the examples.

```bash
docker compose ls
```

Save its database and its encryption key:

```bash
OLD=labtether
umask 077
docker exec "$OLD-postgres-1" sh -c 'pg_dump -Fc -U "$POSTGRES_USER" "$POSTGRES_DB"' > labtether-2.0.dump
docker cp "$OLD-labtether-1:/data/install/secrets.json" labtether-2.0-secrets.json
ls -l labtether-2.0*
```

Keep both files private.

Check that the backup can be read. This lists what is in it and changes nothing:

```bash
docker exec -i "$OLD-postgres-1" pg_restore --list < labtether-2.0.dump | tail -3
```

## 3. Prepare the new Hub

Do steps 1 and 2 of [Set up LabTether](set-up-labtether.md) with these changes, and do not start the Hub yet:

- Use a new folder with another name than the old Hub, such as `labtether-v3`. Docker names the volumes after the folder, so the two Hubs never share data.
- Give the new Hub another port. The old one uses 8443, 8080 and 3000. After the block of step 2 has written `.env`, change its first line and add the second one:

  ```text
  LABTETHER_EXTERNAL_URL=https://192.0.2.10:8444
  LABTETHER_PORT=8444
  ```

- Delete the line `LABTETHER_ADMIN_PASSWORD`. Your accounts move with their passwords.

Then add the file that lets the new Hub read the old one, and the name of the old Hub from step 2:

```bash
curl -fsSL -o import-v2.yml https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/docker-compose.import-v2.yml
echo 'LABTETHER_V2_PROJECT=labtether' >> .env
```

If the `.env.deploy` of the old Hub has `LABTETHER_ENCRYPTION_KEY`, put its value in the new `.env` as `LABTETHER_V2_ENCRYPTION_KEY`.

## 4. Check

This writes nothing:

```bash
docker compose -f compose.yml -f import-v2.yml run --rm labtether-hub-rs import-v2 --check
```

When using PostgreSQL 19 instead of the default SQLite database, include `-f docker-compose.postgres.yml` in both `import-v2` commands and in `docker compose up -d`.

It lists what will move, what will not and why:

```text
Devices
  Will move: 2 (Big NAS, web01)
  Note: Device IDs: Big NAS = nas01, web01 = web01

Schedules
  Will move: 1 (Nightly update)
  Will not move: 1 (Morning report)
    It runs in the time zone Europe/Berlin, and v3 runs schedules in UTC.

To do in v3 after the move
  Install the v3 agent, each with its own token: Big NAS, web01
  Add the schedule on the Schedules page, with the time in UTC: Morning report
```

## 5. Move

The new database has to be empty, so run this before the first start of the new Hub:

```bash
docker compose -f compose.yml -f import-v2.yml run --rm labtether-hub-rs import-v2 | tee moved.txt
docker compose up -d
docker compose logs labtether-hub-rs
```

The list now says what was moved. Either everything in it was saved or nothing: after an error or an interruption the new database is still empty, and you can run the command again.

Changes that you make in the old Hub from now on do not reach the new one.

Open the new Hub in a browser or in the desktop app as in [Set up LabTether](set-up-labtether.md#4-open-labtether-in-a-browser), and sign in with your old name and password. Then go through the list "To do in v3 after the move" in `moved.txt`.

## 6. Move the devices

The 2.0 agent cannot talk to a v3 Hub. Replace it on one device after the other. Until then v3 lists the device with the status "No check-in yet", and it goes on working with the old Hub.

A device keeps its name, groups and history when the v3 agent connects with the same ID. The list in step 5 has the ID of each device, for example `Big NAS = nas01`. Nobody can connect under this ID without a token that an admin made for it. The shared `LABTETHER_AGENT_TOKEN` does not work for moved devices.

On the machine that runs the Hub, in the folder of the new Hub, make the token. It works once, for an hour:

```bash
docker compose exec labtether-hub-rs /usr/local/bin/labtether-hub-rs device-token nas01
```

### Linux

Turn the 2.0 agent off, keep its settings, and give the new agent the ID:

```bash
sudo systemctl disable --now labtether-agent
sudo mv /etc/labtether /etc/labtether-2.0
sudo install -d -m 0700 /etc/labtether
echo 'LABTETHER_ASSET_ID=nas01' | sudo tee /etc/labtether/agent.env
```

Install the v3 agent. Use the fingerprint from the log of the new Hub, and enter the token when it asks for one:

```bash
curl -fsSL https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/install-agent.sh |
  sudo bash -s -- --hub-url https://192.0.2.10:8444 --ca-fingerprint "2cf2 4dba ... 938b 9824"
```

### macOS

Quit the LabTether 2 app and remove it from the login items. The [LabTether Agent app](agent-app.md) takes its place in the menu bar. Then give the new agent the ID, and install it with the same command as on Linux:

```bash
sudo install -d -m 0700 /etc/labtether
echo 'LABTETHER_ASSET_ID=mac01' | sudo tee /etc/labtether/agent.env
```

### Windows

In PowerShell as an administrator. Quit the LabTether 2 tray app first if you use it. The [LabTether Agent app](agent-app.md) takes its place. The installer of the v3 agent removes the service of the 2.0 agent.

```powershell
Stop-Service LabTetherAgent -ErrorAction SilentlyContinue
Copy-Item C:\ProgramData\LabTether C:\ProgramData\LabTether-2.0 -Recurse
Set-Content C:\ProgramData\LabTether\agent.env "LABTETHER_ASSET_ID=win01"
$installer = Invoke-RestMethod https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/install-agent.ps1
& ([scriptblock]::Create($installer)) -HubUrl https://192.0.2.10:8444 -CaFingerprint "2cf2 4dba ... 938b 9824"
```

### Commands that you allowed

Actions and schedules move, but what a device may run is set on the device. Without a setting the v3 agent allows the same commands as the 2.0 agent did. If you had your own lists, copy their lines into the new `agent.env` and restart the agent. On Linux:

```bash
sudo grep -E '^LABTETHER_(SHELL_COMMAND|EXEC)_' /etc/labtether-2.0/agent.env | sudo tee -a /etc/labtether/agent.env
sudo systemctl restart labtether-agent-rs
```

The lists and their limits are in [Commands on devices](commands-on-devices.md).

### Check it

The device is listed once on the Devices page, with its old name and the status Online. If it is there twice, the new agent has another ID: put the right one in `LABTETHER_ASSET_ID` in `agent.env`, and run the installer again with a new token.

## 7. Turn the old Hub off

While both Hubs run, each of them sends its webhooks and runs its health checks. When every device has moved, stop the old Hub in its folder and keep its volumes:

```bash
docker compose --env-file .env.deploy -f docker-compose.deploy.yml stop
```

Then remove `LABTETHER_V2_PROJECT` and `LABTETHER_V2_ENCRYPTION_KEY` from the new `.env`, and delete `import-v2.yml`.

## Go back to 2.0

The old Hub still has everything it had. Stop the new one in its folder:

```bash
docker compose stop
```

Start the old one in its folder:

```bash
docker compose --env-file .env.deploy -f docker-compose.deploy.yml up -d
```

On each Linux device that already has the v3 agent, put the 2.0 agent back:

```bash
curl -fsSL https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/install-agent.sh | sudo bash -s -- --uninstall
sudo mv /etc/labtether /etc/labtether-v3
sudo mv /etc/labtether-2.0 /etc/labtether
sudo systemctl enable --now labtether-agent
```

On macOS, uninstall the v3 agent the same way and open the LabTether 2 app. On Windows, run the installer with `-Uninstall`, put the files of `C:\ProgramData\LabTether-2.0` back, and install the 2.0 agent again.

### Restore the backup

Only when the old database is damaged. Do this in the folder of the old Hub. The backup goes into a new database first, so a damaged backup changes nothing:

```bash
OLD=labtether
docker compose --env-file .env.deploy -f docker-compose.deploy.yml stop labtether
docker exec "$OLD-postgres-1" sh -c 'createdb -U "$POSTGRES_USER" restored'
docker exec -i "$OLD-postgres-1" sh -c 'pg_restore --exit-on-error --single-transaction -U "$POSTGRES_USER" -d restored' < labtether-2.0.dump
```

When the last command ends without an error, put the restored database in the place of the damaged one, and start the Hub:

```bash
docker exec "$OLD-postgres-1" sh -c 'psql -U "$POSTGRES_USER" -d postgres -c "ALTER DATABASE \"$POSTGRES_DB\" RENAME TO damaged" -c "ALTER DATABASE restored RENAME TO \"$POSTGRES_DB\""'
docker cp labtether-2.0-secrets.json "$OLD-labtether-1:/data/install/secrets.json"
docker compose --env-file .env.deploy -f docker-compose.deploy.yml up -d
```

## When the move is refused

| Message | What to do |
| --- | --- |
| The new Hub is not empty | The new Hub was started or filled already. `docker compose down -v` in the folder of the **new** Hub deletes all its data. Then start again with step 4. |
| Another program uses the new database | Run `docker compose stop labtether-hub-rs` in the folder of the new Hub. |
| This is not the encryption key of the old Hub | Use the `encryption_key` of the old `secrets.json`, or the `LABTETHER_ENCRYPTION_KEY` of the old `.env.deploy`. |
| The old database is not complete | A restore of the backup failed halfway. Restore it again into an empty database, as in [Restore the backup](#restore-the-backup). |
| The old Hub is older than LabTether 2.0 | Update it to 2.0, start it once, then run the command again. |

## Another setup

The command only needs these variables. Use them when the old Hub has an external database, was built from source or runs on another machine:

| Variable | What it is for |
| --- | --- |
| `DATABASE_URL` | The empty database of the new Hub (omit for default SQLite at `$LABTETHER_DATA_DIR/hub.db`, or set `postgres://...` for PostgreSQL) |
| `LABTETHER_V2_DATABASE_URL` | The database of the old Hub, `postgres://labtether@192.0.2.10:5432/labtether` |
| `LABTETHER_V2_DATABASE_PASSWORD_FILE` | A file with its password, when the address has none |
| `LABTETHER_V2_SECRETS_FILE` | The `install/secrets.json` in the data folder of the old Hub, for its encryption key |
| `LABTETHER_V2_ENCRYPTION_KEY` | The key itself, instead of the file |

```bash
labtether-hub-rs import-v2 --check
labtether-hub-rs import-v2
```

It ends with 0 when it worked, 1 when the move was refused or failed, and 2 when a setting is missing.

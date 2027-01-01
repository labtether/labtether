# Commands on devices

Actions, schedules and `POST /api/v2/agents/<device>/command` run a command on a device. The settings on the device decide which commands it runs. The Hub cannot change them. The rules are the same as in LabTether 2.0, on Linux, macOS and Windows.

On Linux and macOS the agent runs as root, on Windows as the system account. A command has the same rights.

## What runs without any setting

| System | Commands |
| --- | --- |
| Linux and macOS | `uptime`, `uname`, `df`, `du`, `free`, `ps`, `top`, `journalctl`, `systemctl status`, `docker ps`, `docker images`, `ls`, `cat`, `grep`, `tail`, `head`, `whoami`, and `hostname` without arguments. macOS has no `free`, `journalctl` and `systemctl`. |
| Windows | `systeminfo`, `tasklist`, `whoami`, `ipconfig`, `ipconfig /all`, `hostname`, `cmd /c ver`, `cmd /c echo` with plain words, `powershell -Command Get-Date` |

Examples: `df -h`, `du -sh /var/log`, `docker ps -a`, `journalctl -u nginx -n 50`.

For every command, also one that you allow yourself:

- It runs for at most 30 seconds. Then the agent stops it and everything it started.
- The Hub gets the first 64 KiB of what it prints, and its exit code.
- It gets a small environment (such as `PATH`, `HOME` and the language), without the settings of the agent.
- There is no shell. `|`, `>`, `<`, `&`, `;`, backticks and a second line are refused. Quotes keep words together.
- When the agent stops or loses the Hub, the command stops too.
- On macOS two things go on: a program that puts itself in a process group of its own, and a command whose agent was killed (`kill -9`) or crashed.
- `shutdown`, `reboot`, `halt`, `poweroff` and `init` are refused as words in a command. To restart a device, use the button on its page.

`cat`, `head`, `tail` and `grep` do not open password files, SSH keys, whole disks (`/dev/sda`), or the files with the access of the agent. On Windows, start the path with its drive, for example `C:/logs/app.txt`. They refuse `/c/logs/app.txt` and network folders. `journalctl` cannot delete logs.

A refused command says in the result of its run which setting is missing.

## Allow more

Two lists in `agent.env` on the device decide. A command needs a place in both.

| Setting | What it holds |
| --- | --- |
| `LABTETHER_SHELL_COMMAND_ALLOWLIST_PREFIXES` | The beginnings of the allowed commands. Whole words count: `zpool status` also allows `zpool status -x`, and not `zpool statusall`. With `=` in front, only that exact command. |
| `LABTETHER_EXEC_ALLOWED_BINARIES` | The programs that the agent may start at all |
| `LABTETHER_EXEC_BLOCKED_BINARIES` | Programs that it may never start. This one wins. Empty by default. |
| `LABTETHER_SHELL_COMMAND_BLOCKED_SUBSTRINGS` | Texts that no command may contain. By default `rm -rf /`, `mkfs`, `systemctl poweroff`, `systemctl reboot`, `systemctl halt` and a fork bomb. |

**Your list replaces the default list.** So copy the default and add to its end. Without the other programs in `LABTETHER_EXEC_ALLOWED_BINARIES`, the pages for services, updates, containers and the terminal of this device stop working too.

This example adds `zpool status` and `zpool scrub`:

```bash
LABTETHER_SHELL_COMMAND_ALLOWLIST_PREFIXES=cmd /c echo,uptime,uname,df,du,free,ps,top,journalctl,systemctl status,docker ps,docker images,ls,cat,grep,tail,head,whoami,=hostname,=ipconfig,=ipconfig /all,systeminfo,tasklist,=cmd /c ver,=powershell -Command Get-Date,zpool status,zpool scrub
LABTETHER_EXEC_ALLOWED_BINARIES=apk,apt,apt-get,ash,bash,brew,cat,choco,cmd,dash,defaults,df,dnf,docker,docker-compose,dpkg-query,dscl,du,ffmpeg,free,grep,gst-inspect-1.0,gst-launch-1.0,head,hostname,ifconfig,ip,ipconfig,istats,journalctl,launchctl,loginctl,log,ls,lscpu,netplan,netsh,netstat,networksetup,needs-restarting,nmcli,osascript,osx-cpu-temp,pacman,pbcopy,pbpaste,ping,plutil,powershell,ps,pwsh,route,rpm,sc,sensors,sh,sysctl,systeminfo,system_profiler,systemctl,schtasks,tailscale,tail,tasklist,tmux,top,uname,uptime,vncserver,tvnserver,wevtutil,winget,winvnc4,who,whoami,wl-copy,wl-paste,xvfb,x11vnc,xauth,xsetroot,xterm,yum,xclip,xdotool,xmodmap,labtether-x11-input,ydotool,xrandr,xsel,xset,zsh,zypper,zpool
```

The file is `/etc/labtether/agent.env`, on Windows `C:\ProgramData\LabTether\agent.env`. Restart the agent afterwards:

- Linux: `sudo systemctl restart labtether-agent-rs`
- macOS: `sudo launchctl kickstart -k system/com.labtether.agent`
- Windows: `Restart-Service LabTetherAgent`

### More than one command, or a pipe

Put it in a script on the device, such as `/usr/local/bin/backup-photos`, and allow `=backup-photos` in the first list and `backup-photos` in the second. Nobody except root may be able to change the script:

```bash
sudo chown 0:0 /usr/local/bin/backup-photos
sudo chmod 755 /usr/local/bin/backup-photos
```

A script that needs more than 30 seconds can start a service: `systemctl start --no-block backup-photos`. Allow it as `=systemctl start --no-block backup-photos`.

On Windows, put single quotes around a path: `'C:\Program Files\App\app.exe'`. Its folder must be in the `PATH` of the system.

## What the risk is

Everybody who may run actions on the Hub can run each allowed command on the device, as root.

- Allow the whole command with `=` where you can. `zpool` alone also allows `zpool destroy`.
- Do not allow `sh`, `bash`, `python`, `sudo`, `find`, `env` or an editor. They can start anything.
- Keep passwords out of commands. People who may read actions see them, and `ps` on the device shows them while a command runs. `ps` can also show the environment of other programs, so give the agent its token in a file and not in `LABTETHER_AGENT_TOKEN`.
- The audit log of the Hub has who ran what and how it ended, without what the command printed.

`LABTETHER_SHELL_COMMAND_ALLOWLIST_MODE=false` turns the first list off, and `LABTETHER_EXEC_ALLOWLIST_MODE=false` the second. Each works only together with `LABTETHER_SHELL_COMMAND_ALLOWLIST_ACCEPT_RISK=true` or `LABTETHER_EXEC_ALLOWLIST_ACCEPT_RISK=true`. Then a mistake, or somebody with a stolen account, can do anything on this device.

## Who may run commands

Operators and admins. Viewers cannot. An API key needs the scope `actions:run`, `schedules:run` or `shell:run`, and may be limited to some devices.

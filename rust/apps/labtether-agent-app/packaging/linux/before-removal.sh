#!/bin/sh
# dpkg says "remove" and rpm says 0 when the package goes for good, and not for an update.
case "${1:-}" in remove|0) ;; *) exit 0 ;; esac
[ -f /etc/systemd/system/labtether-agent-rs.service ] || exit 0
# The service is not a part of this package, and the Hub may need it.
cat <<'TEXT'
The LabTether agent still runs on this computer. To remove it, too:
  curl -fsSLO https://raw.githubusercontent.com/labtether/labtether/main/rust/deploy/install-agent.sh
  sudo bash install-agent.sh --uninstall
TEXT

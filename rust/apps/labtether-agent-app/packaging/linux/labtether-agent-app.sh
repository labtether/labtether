#!/bin/sh
# Starts the app that belongs to the installed agent. Updates of the agent replace that one, and
# never a file of this package. Before the first start there is only the one of the package.
unit=/etc/systemd/system/labtether-agent-rs.service
app="$(sed -n 's|^ExecStart=\(/.*/\)labtether-agent-rs$|\1labtether-agent-app|p' "${unit}" 2>/dev/null)"
[ -x "${app}" ] || app=/usr/lib/labtether-agent/labtether-agent-app
exec "${app}" "$@"

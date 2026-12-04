#!/bin/bash
# Used by CI after `stonewave revoke`: fails when anything of the agent user is still there.
# Prints the state first, so a red run shows what was left.
set -u
user=stonewave-agent
uid=$(id -u "$user")
echo "--- state of $user after revoke"
echo "processes:"; ps -o pid,ppid,stat,cmd -u "$user" || true
echo "sessions:"; loginctl list-sessions --no-legend || true
echo "user manager user@$uid.service: $(systemctl is-active "user@$uid.service" || true)"
echo "linger file: $(ls /var/lib/systemd/linger/ 2>/dev/null | tr '\n' ' ')"
echo "---"
if pgrep -u "$user" >/dev/null; then echo "FAIL: processes of $user are still running"; exit 1; fi
if loginctl list-sessions --no-legend | grep -q "$user"; then echo "FAIL: $user still has a login session"; exit 1; fi
if systemctl is-active --quiet "user@$uid.service"; then echo "FAIL: the user manager of $user is still running"; exit 1; fi
if [ -e "/var/lib/systemd/linger/$user" ]; then echo "FAIL: lingering is still on for $user"; exit 1; fi
echo "nothing of $user is left: no process, no session, no user manager, no lingering"

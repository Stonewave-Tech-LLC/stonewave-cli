# Security

This tool will give software agents scoped access to servers, so we take reports seriously.

- **Report privately** through GitHub: Security → "Report a vulnerability" in this repository. Please do not open a
  public issue for a vulnerability.
- Tell us what you found, how to reproduce it and what an attacker could do with it.
- We answer within a few working days and tell you when a fix is out.

## What is in scope

- `install.sh` and how it checks what it installs
- the `stonewave` binary: `doctor`, `connect`, `setup`, the daemon, the agent shell and the `agent` commands (key handling, files, service files)
- the release process (`scripts/release.sh`)

## Known limits

- **Frames from Wave to the server are not signed** (only TLS protects them). Someone inside the TLS connection can keep the
  daemon from holding a line, and cannot log in to anything. Details and the plan: [docs/relay-protocol.md](docs/relay-protocol.md)
  ("Known limit").

## The interim signer for agent certificates (`stonewave admin`)

Until Wave signs the short-lived agent certificates itself, an admin can sign them with a key on their own PC. What that is, and what it is not:

- **What `admin sign` can sign.** A user certificate for an agent's public key with principals from a fixed list in the program (`sw.health`, `sw.logs`, `sw.read`, `sw.restart@<id>`, `sw.deploy@<id>`, `sw.rollback@<id>`, the id checked). Never `sw.elevate`, never `sw.shell`, nothing else, no extensions, no critical options. At most 1 hour, 15 minutes by default; the cap is in the program and is not a flag.
- **The server does not take the signer's word for it.** sshd checks the signature, the time window, one matching principal and its revoked-keys file, once at login. The agent shell checks the certificate again on every call: the window of the certificate itself is at most 1 hour, every principal is on the list (sshd accepts a certificate when one of them matches), the signer is in the trust list now, the serial is not on the list of revoked certificates. A list it cannot read, or a damaged line in the list of revoked certificates, refuses the call. A certificate with a critical option that OpenSSH does not know is refused as well (sshd does the same at login); `force-command`, `source-address`, `verify-required` and any extension (for example one that names the server) are no reason to refuse. The signer may be an ed25519 or an ECDSA P-256 key (the two types the trust list takes). An admin who edits the trust list (`admin untrust`) or revokes a serial (`admin revoke-cert`) therefore cuts sessions that are already open.
- **The signing key.** A file in a folder of its own on the admin's PC, protected by a passphrase that `ssh-keygen` asks for on the terminal (the program never takes or passes one), readable by the user only (on Windows the folder is locked to the user with `icacls`). `admin init` removes the key again when it turns out to have no passphrase. `init` and `sign` refuse `--no-input`, a stdin that is not a terminal and agent mode.
- **The honest limit.** A file on a PC can be used by malware that runs as the same user, if it also gets the passphrase. Every `sign` asks for it and the certificates are short, but this is not a hardware or keychain store; that is a later step. Keep the PC clean, and untrust the key (`admin untrust`) if you doubt it.
- **Revocation.** One certificate: `admin revoke-cert <serial> --key <fingerprint>` (the plain list the agent shell reads, and sshd's own list). All certificates of a key: `admin untrust`. Both write an audit line.
- **Leaving the interim.** When Wave signs, `admin untrust` for the interim key is the whole step on the server.

## What the commands do

- `connect --demo` only plays the screens: it changes nothing and talks to no server.
- `connect` signs in to the Stonewave account with a device code (`POST /v1/device/code`, `POST /v1/device/token`,
  `GET /v1/cli/whoami`), makes a key for this server and registers it with Wave, then runs `setup`. It sends the host name,
  OS name and CLI version, which the admin sees on the confirmation page. The sign-in token is neither saved nor printed.
- `setup` (as root; `--dry-run` shows the plan first) creates the agent user, a second SSH that listens on 127.0.0.1 only
  and accepts certificates only, the daemon service and an audit log. It does not change the firewall and opens no port.
- The daemon connects outbound only. Its requests are signed with this server's key, and it reports a short health summary
  (the `doctor` checks and a few numbers) once a minute. On a Linux server it also reports which services run there (the list of
  `stonewave server services`, read only and with the daemon's own rights; see [docs/relay-protocol.md](docs/relay-protocol.md)).
- `server updates` reads the same things as `doctor --health` (`apt list --upgradable`, the age of the package lists, the reboot-required file). It installs
  nothing and runs no update; the commands an administrator would type are text.
- `server logs` runs `journalctl`, no shell, no sudo, in one fixed argument shape (the service name and the time are checked before they are written into it, other
  shapes are refused), with a deadline, an output cap, at most 200 lines and control characters replaced. It reads what the user running it may read.
- **What the agent can read: logs of our own service only.** `agent-shell logs` (role `sw.logs`, checked from the certificate) returns the journal of the units
  `stonewaved` and `stonewave-sshd` and the plain files in `/var/log/stonewave/` (no links, no other folders, the end of each file), the last 24 hours, at most 200
  lines each. The agent names no unit, path or option: anything but exactly `logs` or `logs errors` is refused. Tokens, keys and passwords of obvious shapes are blacked
  out before a line leaves the server (a net, not a guarantee: a secret in an unusual shape would pass). The audit log (`/var/log/stonewave/audit.jsonl`) gets one line for
  every call, answered or refused; when it cannot be written, no log lines are returned. **Exactly what it can read, in practice:** the three files `/var/log/stonewave/audit.jsonl`, `stonewaved.log` and `stonewave-sshd.log`, by these fixed names (no other file in the folder, no rotated copies), and the journal entries of the two units only if the agent user may read them. `setup` never gives the agent user the journal (never the group `systemd-journal` or `adm`), so that part stays empty and the answer says so in one line (`journal_note`). `stonewaved.log` and `stonewave-sshd.log` exist only after the **optional** own-logs step of `setup`: a question with *no* as the answer (`--yes` alone does not say yes, `--own-logs` does). It makes the daemon and the agent sshd write to those two files **instead of the journal**; `stonewave server logs` then shows those files (with `sudo`; without it one sentence says only root can read them). The files belong to root and are readable by root and the agent user's group only (mode 0640); they are rotated daily (seven copies, packed, in a folder only root can open; one over 5 MB is rotated at the next daily check). `revoke` removes the step again: the read right goes (the files become root-only, mode 0600), the files stay. A call reads at most the last 128 KiB of a file and 2000 journal lines, **blacks out first and cuts afterwards** (a key block that starts before the window is still caught), and returns the newest 200 lines per source. Besides the shapes above, the blacking out catches key-block lines without BEGIN/END, AWS access keys (`AKIA`, `ASIA`) and 40 character secrets, "the secret is X", and the `response` of a Digest login. The role is counted only when the certificate carries `sw.logs` **and** the server's own list (`/etc/stonewave/ssh/principals/stonewave-agent`, written by `setup`) still has it: an admin who removes it there cuts logs for every certificate. `SSH_USER_AUTH` is the path of a file; it is read with a size cap, without following links, and only if it belongs to the agent user or root. Logs of other services and the system journal are not readable by the agent.
- **`server logs` and `server updates` on a Windows PC** read only this user's own things. `server logs` opens exactly two files in `%LOCALAPPDATA%\stonewave\logs\`, `stonewaved.log` (and `stonewaved.log.old`) and `audit.jsonl`, by these fixed names: plain names only, the last 128 KiB, a link is opened as the link and refused (`FILE_FLAG_OPEN_REPARSE_POINT`), at most 200 lines, control characters replaced, and, as on Linux, `--since` and `--errors` choose the lines first and **every chosen line goes through the same redaction of secrets before the newest 200 lines are cut**. It reads no other folder, not the Windows event log, and runs no command. `server updates` reads the two registry keys of a pending restart (read only, `HKEY_LOCAL_MACHINE`, no administrator rights) and nothing else; it does not read the list of pending Windows updates, installs nothing and suggests no command for an administrator.
- **`revoke` on a Windows PC** takes the PC offline without administrator rights and without internet; nothing in it contacts anybody. In this order: (1) the marker file `revoked` is written, so the wrapper cannot start the daemon again; (2) `schtasks /End` and (4) `schtasks /Delete`, only for the task named `Stonewave-PC`; (3) the daemon and the wrapper are ended by the process ids and start times the wrapper recorded, each checked against its start time and program name first (a process that does not match is left alone; nothing is ended by name or pattern), and then looked at again; (5) `tunnel.json` records "stopped by you". Each step is one line in the PC's audit log (`%LOCALAPPDATA%` `stonewave` `logs` `audit.jsonl`, append only, no secret). **What it leaves:** the key and `server.json`, the logs and the audit log. `stonewave connect` clears the marker and starts the PC again with the same key. **What it does not do:** it does not tell Wave (the key stays valid there until the PC is removed in Wave), and it is no protection against somebody who can run commands as your Windows user: that person can run `connect` again, as you can. If a step cannot finish (for example a process is still alive after a short wait) it says so and exits 1.
- `revoke` (as root, on a Linux server) stops the daemon and the agent SSH, empties the trust list and locks the agent user, also without
  internet. It keeps the audit log. If a step cannot finish, it says so and exits with an error.
  **What it ends for the agent user, in this order:** (1) the way in is shut first (daemon and agent SSH stopped); (2) lingering
  is turned off if it was on (`loginctl disable-linger`), so no user manager stays or comes back without a login; (3) the
  systemd user manager of the agent (`user@<uid>.service`) is stopped, because it would start processes again; (4) the login
  sessions end (`loginctl terminate-user`); (5) only then `pkill -KILL -u stonewave-agent` (exactly this user, nothing else);
  (6) a bounded wait (up to 10 seconds) until `pgrep` finds no process. It reports only after looking at the real state again:
  no process, no login session, no running user manager. Every command is run without a shell (arguments, not a command line),
  and each step is one line in the audit log (`revoke: …`; a failed command is logged as `FAILED`, the last line says
  `agent sessions ended, nothing left` or `left after all steps: …`). **If anything survives** (a process, a session, the user
  manager), or cannot be looked at (`pgrep`, `loginctl` or `systemctl` fails, or the user id is not found; that never counts
  as "nothing there"), `revoke` does not say "revoked": the step "Agent sessions" says what is left (`still left of stonewave-agent: …;
  end them by hand`), the exit status is not 0, and the rest of the kill switch (trust list, locked user) has still run.
  CI checks this on a real Linux runner after a real agent login, four times in a row, and fails when anything is left.
- `agent connect` signs in with a device code (`purpose: "agent"`), then asks Wave once for the agent's key
  (`POST /v1/agent-connect/mint`, with the sign-in token as Bearer). The key comes back in that answer only. It is written to
  `<config>/wave/<agent>.key` (on Windows `%LOCALAPPDATA%\wave`, never the roaming `%APPDATA%`, so nothing secret roams to other machines; folder 0700, file 0600, atomically through a temporary file created exclusively and without
  following links; on Windows only your account is in the access list, set with `icacls`, which also removes SYSTEM and the Administrators group explicitly; the key of a PC enrolled with `connect` is kept the same way in `%LOCALAPPDATA%\stonewave\server`) and nowhere else: it is not printed, not put into a
  command line, an engine's configuration, the state file, a service file or a log, and every text that is shown is filtered for
  anything shaped like a key (`wak_...`). Claude Code and Grok are given the header `Authorization: Bearer ${WAVE_AGENT_KEY}` and Codex
  `bearer_token_env_var = "WAVE_AGENT_KEY"`, so the engine reads the key from its environment; `agent run` sets that variable for one
  child process. The key is sent to Wave only as a Bearer header, handed to `curl` on stdin. A Wave address that is not https is only
  accepted for this machine, and the MCP address Wave reports must be on the same host as the API address it was asked on.
  The agent commands refuse to run as root and never use sudo.
- `agent status` asks Wave (`GET /v1/agent-connect/status`) with the key; `agent rotate` gets a new key and Wave revokes the old one, while the absolute expiry of the binding stays (a stolen key cannot be renewed for ever; after 90 days a person binds again with `agent connect`);
  `agent disconnect` revokes the key first (`POST /v1/agent-connect/revoke`) and then removes exactly the entries, files and service
  recorded in `<config>/wave/<agent>.json`. It changes the Claude Code and Grok configuration only through their own `mcp add` and
  `mcp remove` commands, and `~/.codex/config.toml` only inside the marked block.
- The optional wake service runs `node` with the bundled `fleet-watch.mjs` as your user (systemd `--user`, a LaunchAgent, or a
  scheduled task at logon). It reads the key from the key file, asks Wave's MCP address for what was addressed to the agent, and writes
  one line per new thing to a private log. On Windows the task runs a small PowerShell wrapper written by this tool; the wrapper keeps node running and records, in a file
  next to it that holds no secret, its own process id and start time and node's. Stopping the service (`disconnect`, `rotate`, a
  repeated `connect`) ends exactly those two processes by id, node first, and only after checking that an id still belongs to the same
  process (same start time and the expected program name, `powershell` or `node`); an id that fails the check is left alone and
  reported as stale. No process is ever ended by its name or its command line, and on Linux and macOS only `systemctl --user` and
  `launchctl` are used on this tool's own unit or label.
- `login` signs in to the Stonewave account with a device code (`POST /v1/device/code` with `purpose: "cli"`, `POST /v1/device/token`) and then asks Wave who it
  is (`GET /v1/cli/me`). **Where the sign-in lives:** the token (and the renewal token, when the account sends one) is kept **only in the system's keychain**: Windows
  Credential Manager, macOS Keychain, the Secret Service on Linux (through the `keyring` crate, no `libdbus`, so the static Linux build stays static). It is never
  written to a file, an environment variable, a log, a command line or any output; the facts the menu shows (name, company, expiry) are a third keychain entry that holds no
  secret. The token is read-only (role `cli_read`, GET only), short-lived, and handed to `curl` on stdin like the other secrets. Where there is no keychain (a server
  without a session bus, a locked keychain that does not answer within 10 seconds, `STONEWAVE_KEYCHAIN=off`) nothing is stored: `login` says so, and `whoami` and
  `company show` sign in for that one call on a terminal and refuse to ask anybody else. When Wave answers 401 the CLI renews once with the renewal token
  (`POST /v1/auth/refresh`); a renewal token is used once and replaced. `logout` deletes the three entries first and then asks the account to end the sign-in
  (`POST /v1/auth/logout`, with the renewal token in the body, because the account ends a session only for that token; an access token that ran out is
  renewed first). Only a 200 or 204 counts as "ended"; a 401 or an unreachable account is reported as not ended, and the tokens then run out by themselves. `whoami` and `company show` only send `GET` to
  `/v1/cli/me` and `/v1/cli/company`; a 401 or 403 becomes one German sentence, never a code.
- `status` and `doctor` read local files and run report-only commands; `doctor` also opens one TCP connection to
  `account.stonewavetech.com:443` without sending data.

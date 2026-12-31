# stonewave

The Stonewave command line tool: one calm tool for all of Stonewave (Wave, Elara, Time and your servers), on Windows, Mac and Linux.
`stonewave` on a terminal opens a menu with the areas (coding agents, server, company, fleet, sign-in, the tool itself) and always
shows which key does what. Wave is one of those areas.

For servers it connects a company's Linux servers to [Wave](https://stonewavetech.com) (module "Systems"), so the company's dev
agent gets **safe, scoped hands** on them: short-lived SSH certificates, only the rights an admin gave, every action logged with
the person it was done for.

> **Early build.** `stonewave doctor` is read only and checks the computer it runs on (Linux, Windows, Mac; on a Windows PC `stonewave status` shows its state, `stonewave server logs` and `server updates` read its own files; `doctor --health`, `setup` and `agent-shell` are for Linux servers). `stonewave connect` signs in with a device code, registers the
> server with Wave and sets it up (needs sudo; `connect --sign-in-only` only signs in). On a Windows PC `connect` signs in, enrols the PC with Wave,
> keeps its key for your account only and starts a background task of your user (no administrator rights): the PC is then online in Wave while you are signed in to Windows, sends a health
> report every minute and **accepts nothing from Wave**. That whole path is tested with made-up servers and with the real Windows functions, but **not yet against the live Wave** (see below). `setup`, `revoke` and the daemon
> are real on Linux. The Wave side is not switched on for customers yet: the relay is for Stonewave's own servers first.
> `connect --demo` and `status --demo` only show how the finished CLI will look.
> `stonewave agent ...` connects a coding agent on this machine to Wave; see [agent](#agent-connect-a-coding-agent-to-wave).

![connect](media/connect.gif)

## How it will work

1. Wave shows an install command. Its checksum pins `install.sh`, and `install.sh` pins the binary.
2. `sudo stonewave connect` on the server shows a sign-in code. The admin enters it in Wave. (`stonewave` alone on a terminal opens the
   [menu](#menu-and-station); as root it shows only the server area.)
3. The admin's device makes its own key. **Each admin device is its own SSH certificate authority.** Only the public
   half goes to the server, and both sides show the same four words to compare.
4. A deterministic setup creates an agent user without sudo, a localhost-only SSH for that user (certificates only, a
   forced command), a small daemon that only connects **outbound**, an audit log and a health check. Every step checks
   first and keeps what is already in place. The server's own SSH stays untouched.
5. The agent gets certificates valid for at most one hour, signed by an admin device. Stonewave relays the
   connection but **cannot create access itself**. Right after connecting the agent may only read (logs, health).
   Critical actions (sudo, delete, firewall) always need a click in Wave, which signs a one-time certificate for
   exactly that command.
6. `sudo stonewave revoke` removes all agent access locally, also without internet. The audit log stays.

## doctor

```bash
stonewave doctor          # checks, shown on screen
stonewave doctor --json   # one JSON object, for agents and scripts (the rule for every --json output: docs/json.md)
```

One report about the computer it runs on: a Linux server, a Windows PC or a Mac. It only reads. It repairs, deletes, signs in and changes
nothing. Exit code 0 means no line is red. The report has the same four groups on every system:

| Group | What it looks at |
|---|---|
| **This machine** | free disk space, a pending restart, the clock, and the system's own checks (operating system, CPU; on a PC `curl.exe`; on a server root, systemd, OpenSSH and the firewall) |
| **Connection** | the account service and Wave, the sign-in with Stonewave (signed in, signed out, run out; never a name), on a PC whether it is connected and whether its background task runs |
| **Agents** | which agent programs are installed (Claude Code, Codex, Grok Build), whether Claude Code and Codex are signed in, and for every agent connected to Wave: whether its key is there and accepted, its `wave` entry, its wake service, the programs that one needs, and its last wake-up |
| **Stonewave CLI** | the version, whether typing `stonewave` starts this program, on a server whether it is set up |

A **yellow** line is worth a look, a **red** one means something does not work. Each of them says in one sentence what is wrong and in one
sentence what helps; nothing is repaired on its own. What cannot be found out is **unknown** (shown with `?`) and never green.

**Disk space** depends on the size of the volume: red below 5 GB; yellow below 10 % of the volume or 50 GB, whichever is smaller (a 931 GB
disk with 22 GB free is yellow, a 100 GB disk turns yellow below 10 GB). The volume is `/var` on a server, the drive of `%LOCALAPPDATA%` on
a PC and the home volume on a Mac.

**What it reads and whom it talks to.** It reads system files and asks commands that only report (on Linux `uname -m`, `sshd -V`,
`timedatectl show`, `df`; on a Mac `df`; on Windows the values come from Windows itself and `schtasks /Query`). It opens TCP connections to
`account.stonewavetech.com:443` and to Wave without sending anything. On a PC and a Mac it compares the clock with the `Date` header of one
`HEAD` request to the account service, without any credentials. For each connected agent it asks Wave for the agent's status with the agent's
key, as `stonewave agent status` does. It reads the plain facts of your Stonewave sign-in from the keychain, never a token.

**Sign-in of the agent programs.** Only their own status commands are asked (`claude auth status`, `codex login status`), and only when the
help of the program lists that command; their token and credential files are never opened, and nothing they print is kept. No such command,
no answer within 15 seconds or an answer that is not understood is "unknown". Grok Build has no such command here, so only whether it is
installed is said. Run as root, `doctor` starts no agent program and looks at no agent.

**The programs of a connected agent.** The line of a connected agent is yellow when its program (Claude Code, Codex, Grok Build) is not
installed: not on the PATH, and, with a wake service, not where the service would find it either (a PATH set in its definition, or the folder of
the Node.js it starts). It is also yellow when that Node.js is gone ("cannot wake up, program is missing"). When a registered wake service does
not say what it uses, the line is unknown (`?`). An installed agent without a wake service (and no running station) is green and says that it
does not wake up by itself. Agents of another kind are not judged.

**Last wake-up.** A station records when it woke its agent. The wake service writes news to its log without a time, so it is the time the log
was last written, when its last line is news. Anything else is "unknown".

**Not a Linux server (Windows PC, Mac, ...): exit code 4.** `connect` (also `connect --sign-in-only`), `status` and every `server ...` command check the platform first (plain `doctor` and `server check` run on a Windows PC and a Mac; on a Windows PC `connect`, `status`, `revoke`, `daemon`, `server logs` and `server updates` run too, see below). Elsewhere they print one calm German line and check nothing (no list, no red, no `sudo`): "Das ist ein Windows-PC. Server-Befehle sind
für Linux-Server; hier verbindest du Agenten (`stonewave agents`)." (a Mac says "Das ist ein Mac. ...", any other system "Das ist kein
Linux-Server. ..."). The exit code is **4**, "not for this machine here": not 1 (a finding or an error), not 2 (a wrong command line) and not 3
(`stonewave update` refused). A wrong command line is still 2 first. With `--json` the same: one object with the command's usual `schema` (where it
has one: `stonewave.doctor/1`, `stonewave.health/1`, `stonewave.status/1`, `stonewave.updates/1`, `stonewave.logs/1`, `stonewave.services/1`), `"applicable": false`,
`"reason": "not_linux"`, `"os"` (`windows`, `macos`, or the name of the other system) and `"message"` (the sentence). Every JSON output of these
commands on Linux gains `"applicable": true`; nothing else in them changed (except `server services`, whose object on Linux has exactly the keys `schema`, `ts`, `items` and `not_collected`). The demos (`status --demo`) and everything about agents work everywhere.

**On a Windows PC, `doctor`** is headed "Dieser Rechner · Windows-PC" (`This computer · Windows PC` with `--lang en`), needs no administrator rights, and has these checks of a PC next to the ones every system has:

| Check | What it looks at | Level |
|---|---|---|
| `os` | Windows version and build, from `RtlGetVersion` | ok for Windows 11 and Windows 10 build 17063 or later; older: warn (`curl.exe` is there from build 17063) |
| `arch` | the CPU this program was built for | ok for x86_64; anything else: warn ("no release build for this yet") |
| `curl` | `curl.exe` in the Windows system folder (sign-in needs it) | ok, or fail when it is missing |
| `outbound` | one TCP connection to `account.stonewavetech.com:443` (and to the relay, once the PC is connected), nothing is sent. `STONEWAVE_ACCOUNT_URL` and `STONEWAVE_RELAY_URL` change the address, here and on a Linux server, as they do for `connect` | ok; fail when blocked (warn when a proxy is set): "the background part of this PC only connects outbound" |
| `disk` | free space on the drive of `%LOCALAPPDATA%` | the rule for disk space above |
| `reboot_required` | the two registry keys of a pending restart | warn when a restart is pending |
| `connected` | whether `%LOCALAPPDATA%\stonewave\server\server.json` exists ("noch nicht verbunden" / "verbunden"; `connect` writes that file, see below) | info only |
| `task` | the background task `Stonewave-PC` (Windows says whether it exists; whether it runs is what the daemon itself shows: a fresh report, or a line that says connected) | info when the PC is not connected, stopped by Wave, or the task has no report yet; ok when it runs; **warn when the PC is connected but the task is missing**, or the line is not up (the calm sentence when Wave has not switched server connections on) |

There is no root, systemd, OpenSSH or firewall check on a PC.

**On a Mac** `doctor` shows the version of macOS, the CPU, the home volume, the clock, the connection, the agents and this program. Whether a
restart is pending is "unknown": macOS does not say. There is no build for a Mac yet and it has not been tried on one.

**On a Windows PC, `connect` runs** (also `connect --sign-in-only`). It needs no administrator rights and sets up nothing of the Linux server (no users, no SSH, no service). It does what the Linux connect does first: the device-code sign-in in the browser, then, after a question (`--yes` skips it), enrolling the PC with Wave under the name of the PC and "Windows 11 (26300)" (the version and build, at most 80 characters). The PC's own key and its identity are kept in `%LOCALAPPDATA%\stonewave\server\` (`server.key`, `server.json`; never the roaming `%APPDATA%`), and **only your account is in their access list**: the folder and both files get exactly your account through `icacls`, and SYSTEM and the Administrators group are taken out explicitly (by SID, so it works on every language of Windows).

After the key is stored, `connect` makes a **scheduled task `Stonewave-PC` of your user** (from a task definition, `RunLevel LeastPrivilege`, no elevation, no administrator rights) that starts at your logon and runs a small hidden PowerShell wrapper. The wrapper starts the installed `stonewave.exe daemon` (the absolute path of the program that ran `connect`), waits 20 seconds after it ended and starts it again, and records its own process id and the daemon's (with start times, no secrets) so that `revoke` can end exactly those two. It stops for good when the daemon exits with 78 (Wave cut the PC off), when the file `revoked` is there, and when the daemon exits with 0 after writing it. Then `connect` waits up to about 15 seconds for the line to Wave and says what is true: "Der PC ist online in Wave." (online as long as you are signed in to Windows), or that the PC is still connecting and that `stonewave doctor` shows whether the task runs. If the task cannot be made, the PC stays enrolled, the key stays, and `connect` says so calmly; run `connect` again, which then only sets up the task. A PC that is connected already is not enrolled twice: `connect` reuses the key (no sign-in) and only makes the task again (a PC that Wave cut off, marker `revoked`, is enrolled anew). If Wave has not switched server connections on for the company (error `relay_not_enabled`), `connect` says so in one sentence at enrolment, and the daemon says it (once, in its log) and in `doctor`'s `task` check when the line is refused later.

**On a Windows PC, `status` runs.** `stonewave status` (also `stonewave server status`) shows the real state of this PC, in calm German (`--lang en` for English), read only: it reads the files of the PC and asks Windows whether the task `Stonewave-PC` exists, and talks to nobody. It shows, in this order:

- **PC**: the name and the company from `server.json`. A PC that is not connected says "noch nicht verbunden" and that `stonewave connect` connects it.
- **Leitung zu Wave** (the line): "verbunden seit 3 Std." (connected since), "verbindet" with the calm reason (no answer, name not found, ...), "noch nicht freigeschaltet" when Wave has not switched server connections on for the company, "angehalten" (the saved address of Wave is not usable; `connect` sets it up again), "von Wave getrennt" (cut off by Wave: the marker `revoked`; `connect` connects the PC again), "keine Meldung" when the background part has said nothing for a while (the PC was shut down or you signed out of Windows), or "der Hintergrundteil hat sich noch nicht gemeldet". The daemon writes the state of the line only when it changes, so "connected" is believed only while its report keeps coming (written at most 150 seconds ago).
- **Hintergrundaufgabe** (the background task): running (the task is there and the daemon reported lately, or the processes recorded in the ledger are still the same processes: same id and start time), "da, läuft aber nicht" (there, not running; it starts when you sign in to Windows), or missing (`connect` makes it again). If Windows does not answer it says "unbekannt".
- **Letzter Bericht** (the last report): how long ago, free disk, free memory, uptime, and every check of the report that is not ok (for example `Neustart: ein Neustart ist nötig, um Updates abzuschließen`). The sentences the daemon wrote in English are said in German here; one that is not known comes after "Meldung des Dienstes:".

`stonewave status --json` on a Windows PC is one object with the fields of the Linux `status` where they mean the same (`stonewave`, `ts`, `readable`, `set_up`, `connected`, `access_revoked`, `server`, `line`, `daemon`, `health`), plus `"applicable": true`, `"os": "windows"` and `task` (`{"name": "Stonewave-PC", "state": "running|not_running|missing|unknown"}`). `daemon` is the task in the words of `systemctl is-active` (`active`, `inactive`, `missing`, `unknown`; `null` when the PC is not connected). A PC has no agent sshd and no admin devices, so `agent_ssh` and `trusted_devices` say `{"collected": false, "reason": ...}` instead of a state: never a made-up `active` or a count of zero. `health.metrics.load1` and `updates` are `null` (a PC has neither). No key, no token, no path of the profile; the same JSON in both languages. The exit code is 0 whenever a report could be made. The object has `"schema": "stonewave.status/1"` on every system.

**The daemon on a Windows PC** (`stonewave daemon`, started by the task; PC mode) keeps one outbound line to Wave and does two things with it: it sends the health report once a minute, and it **refuses every `open`** with `open_failed` at once. Structurally: the PC settings have no address to connect to and room for 0 channels, so the daemon never connects locally, whatever Wave sends (on a PC another program may listen on a local port: WSL, Docker, a development server). There is no OpenSSH of ours, no agent user and no port opened on a PC. What the PC has instead of the Linux files, all in `%LOCALAPPDATA%\stonewave\`:

| file | what |
|---|---|
| `server\server.key`, `server\server.json` | the key and the identity (`connect`) |
| `server\tunnel.json`, `server\health.json` | the state of the line and the last report (the daemon) |
| `server\revoked` | marker: Wave cut this PC off (the daemon ended with 78), or you disconnected it with `revoke` (its text starts with "Stopped by you"). At start the daemon sees it, logs one line and exits 0 without connecting; `connect` removes it |
| `server\stonewave-pc.ps1`, `.task.xml`, `.pids.json` | the wrapper, the task definition, the record of the process ids |
| `logs\audit.jsonl` | the audit log of `connect` and `revoke`, append only, never a secret |
| `logs\stonewaved.log` | the log of the daemon, in a private folder (same rights as the key folder). About 1 MB; then it is moved to `stonewaved.log.old` (once; one older file is kept) and a new one starts. Never a key, token or signed header |

The health report of a PC has the shape of the one of a server (`docs/relay-protocol.md`), with what exists on a PC: the metrics `disk_free_mb`, `disk_total_mb`, `mem_available_mb` (`GlobalMemoryStatusEx`), `mem_total_mb`, `uptime_s` (`GetTickCount64`); no `load1` and no `updates` (nothing is faked, an unreadable value is left out); `units` is empty; the checks are the ones of `doctor` on a PC plus `reboot_required` (the two registry keys of a pending restart, opened read only) and `task`. A test builds a real frame and checks it against the rules Wave applies when it rebuilds a frame.

Still exit code 4 on a Windows PC, said honestly: `server services` (what runs on a Linux server), `doctor --health` (a PC has no apt, RAID, SMART or open-port checks of the kind it asks), `setup` (the Linux server setup), `revoke --device` (an admin device of a Linux server) and `agent-shell` (the forced command of the agent sshd of a Linux server: no meaning on a PC). A **Mac** is still gated for every one of them, and for `connect`, `daemon`, `server logs` and `server updates`; of these commands only plain `doctor` runs there.

### What works on a Windows PC

| Command | On a Windows PC |
|---|---|
| `stonewave connect` | works: signs in, enrols the PC with Wave, keeps the key for your account, starts the background task (no administrator rights) |
| `stonewave status` | works: connected as ..., online since ..., last report |
| `stonewave doctor` | works: the report of this PC |
| `stonewave revoke` | works: disconnects the PC in one step, without internet |
| `stonewave server logs` | works: reads the own files of the PC (see below) |
| `stonewave server updates` | works: says whether Windows waits for a restart (see below) |
| the menu | works: connect, check, state, updates, logs, disconnect |

What stays Linux-only: `doctor --health`, `setup`, `agent-shell` and `revoke --device` (exit code 4 on a PC), the agent sshd, the agent user and everything that needs `sudo`. A **Mac** is gated for all of it but `doctor`.

What is **not proven**: there has been no live Wave run with a Windows PC yet. Everything above is tested with made-up servers and with the real Windows functions on a Windows machine, not against the live Wave, and not through a logon, a restart or a longer time. Do not rely on it as the finished product until a first real run has been made.

### Logs and updates on a Windows PC

`stonewave server logs [<service>] [--since 1h] [--errors] [--json]` has no journal on a PC. It reads **only** two files this program keeps in the private log folder of the PC (`%LOCALAPPDATA%\stonewave\logs\`), and nothing else:

- `stonewaved` is `stonewaved.log`, the log of the background task, and `stonewaved.log.old` when the window reaches back that far;
- `audit` is `audit.jsonl`, the audit log of `connect` and `revoke` (with `--errors`, the steps that ended with attention).

The files are read through the same safe reader as on Linux (plain names, the last 128 KiB, a link is not followed, at most 200 lines), every line that is kept goes through the redaction of secrets before the newest 200 lines are cut, and control characters become `?`. As on Linux, `--since` and `--errors` choose the lines first and the redaction runs on the chosen lines. `--since` has the same limits as on Linux (`30m`, `1h`, `2d`, at most `7d`). A service name is one of the two names above; any other name is a calm exit 2 with the list of what exists. Without any file yet (the PC was never connected) it says so in one sentence and exits 0. `--json` is the object of Linux (`stonewave.logs/1`, same field names) with `"os": "windows"`; the journal is a source that says `readable: false` with the reason, and `secrets_blacked_out` is `true`.

`stonewave server updates [--json]` says whether Windows waits for a restart ("Neustart nötig: ja/nein"), read only from the two registry keys Windows Update and servicing create. **Pending Windows updates are not collected**: Windows Update looks after them, and this program does not guess. It installs nothing, runs nothing and suggests no command for an administrator; the text points to Windows Update in the Settings. `--json` is the object of Linux (`stonewave.updates/1`, `installs_nothing: true`) with `"os": "windows"`; the `updates` part says `not_collected` with the reason, `reboot` says `collected` with `data.required`, or `not_collected` when Windows did not say. The exit code is 0 whenever the report could be made.

### Disconnecting a Windows PC: `revoke`

`stonewave revoke` takes the PC offline in one step. It needs no administrator rights and **no internet**: nothing in it talks to anybody. It looks first (is the PC connected, does the task `Stonewave-PC` exist, is the background part running according to the record of process ids). If nothing is there it says so calmly and exits 0. Otherwise it says in plain words what will happen and asks (`n` or Enter is no; `--yes` skips the question, `--dry-run` only shows the plan). Then, in this order, one line per step (`✓` fine, `✗` needs a look):

1. **Sperre** (block): the marker file `server\revoked` is written first, so that a restart of the wrapper cannot bring the daemon back.
2. **Aufgabe beenden**: `schtasks /End /TN Stonewave-PC`.
3. **Hintergrundteil**: the daemon and the wrapper are ended by the process ids and start times the wrapper recorded, each checked against its program name first; a process that is not the recorded one is left alone, and nothing is ever ended by its name. Then every recorded process is looked at again, ended by this run or not; "no answer from PowerShell" counts as unknown, not as gone. If one may still be running the row says so with its PID, the final line says plainly that the PC will not come back by itself (the block is set) but a process may still run, and the exit code is 1. A question to Windows that fails (for example access denied) is never taken as "no task": only a list of all tasks without the name means that, so it works in every Windows language. A state `revoked` in `tunnel.json` counts as Wave's cut-off even without the marker, for `revoke` and for `connect`.
4. **Aufgabe entfernen**: `schtasks /Delete /TN Stonewave-PC /F`.
5. **Zustand**: `tunnel.json` says "stopped" with the reason `revoked_local`, so `status` says "von dir getrennt" (disconnected by you), the menu says the same, and `status --json` shows `line.reason: "revoked_local"` and `access_revoked: true`.

Exit 0 when everything is gone, 1 with "Nicht ganz getrennt" when a step needs a look (for example a process that is still alive after a short wait). Running it again is safe.

```
  ◆ Diesen PC von Wave trennen?
    Hintergrundaufgabe: Stonewave-PC · da
    Hintergrundteil: läuft
  ...
    ✓ Sperre            gesetzt: Ohne `stonewave connect` startet nichts neu
    ✓ Aufgabe beenden   Stonewave-PC beendet
    ✓ Hintergrundteil   2 Prozess(e) beendet, nur die gemerkten
    ✓ Aufgabe entfernen Stonewave-PC entfernt
    ✓ Zustand           „von dir getrennt“

  Der PC ist getrennt. Er bleibt es, bis du `stonewave connect` startest.
```

**What stays:** the key and `server.json` (as on Linux), the logs and the audit log. `stonewave connect` clears the marker, makes the task again and starts it: the PC is back with the same key and no new sign-in (a PC that **Wave** cut off has a dead key and is enrolled anew; revoke does not overwrite Wave's marker). **What it does not do:** it does not tell Wave. The PC just stops reporting and Wave shows it offline; the key stays valid at Wave until you remove the PC there. It is not a lock against somebody with your Windows account, who can run `connect` again.

**Audit log.** Every step of `connect` and `revoke` on a PC is one JSON line in `%LOCALAPPDATA%\stonewave\logs\audit.jsonl` (`ts`, `event`, `result` `ok` or `attention`, a short English `detail`, `by`). Lines are only appended; nothing removes the file, and `revoke` leaves it; the only thing that reads it back is `stonewave server logs audit` (read only, redacted). It never holds a key, token or signed header. If it cannot be written, `revoke` still does its work and says so in an extra row, with exit 1.

**Not proven yet.** The PC path has been tested with made-up servers, the real Windows functions, a real PowerShell running the wrapper against a stand-in program, and the XML and `schtasks` arguments as text. It has **not** been run against the live Wave and **not** as a real scheduled task started by a real logon and a reboot; that waits for the Wave server (the relay must be switched on for the company) and a release check with a person at the PC. Windows 11 on x86_64 is the only system looked at.

**One language.** All text for people (`--help`, `status`, `doctor`, `server updates`, `server logs`, the calm line above) is German by default.
`--lang en` switches it to English, before or after the command (`stonewave --lang en doctor`, `stonewave doctor --lang en`). It is global:
`connect` and `agent connect` follow it too, and no longer guess from your locale. JSON does not change with it: the same keys and values in both languages. The help of `agent` (also `agent station`), `update`, `login`, `logout`, `whoami`, `company` and `fleet`, their screens and messages, and the mistakes of the command line ("unbekannte Option", "Hilfe: `stonewave --help`") follow it as well; the exit codes do not change.

`stonewave connect` (the server) and `agent connect` are German from the first line to the last (the sign-in, every question with its `j`/`n` hint, the key, the `wave` entry, the wake service, the success screen), and so are `setup`, `revoke` and `doctor --health`; `--lang en` makes each of them English from the first line to the last.

Still English, on purpose:
- **What is written for later and for other programs, not for the person at the screen:** the logs (`stonewaved`, the wake log `<agent>.wake.log`), the audit log `audit.jsonl` and its event names, the generated files (service units, the wake script, the state files, the lines in `sshd_config`), and the notes a station writes for the agent (the handover note, "Station note: ..." in the room). A log that changes language with a flag could not be searched, compared or handed to someone else.
- **Sentences that are not ours:** the error text of the system (a keychain, a file, a program that was started, the reason a process was left alone), and what Wave writes in a `message` of its own. They are shown as they came, after a German or English sentence of ours, never inside one.
- **The daemon's own words in its state files** (`tunnel.json`, the health report): `stonewave status` says the known ones in German and shows the rest after "Meldung des Dienstes:" (on a PC too: a test builds every sentence a check of a PC can make and checks that it has its German). The same for every JSON output: one set of English keys and values, in both languages.
- **The demos** (`--demo`, `stonewave banner`), which are made for recordings.
- **The last sentence of every refusal of `update`:** "Nichts wurde installiert." It is one fixed closing sentence, the same in both languages, so that a person or a script can rely on it (the tests pin it).

| Check | Fails when |
|---|---|
| System | no `/etc/os-release` (warns on systems not tested yet) |
| CPU | not x86_64 or aarch64 |
| systemd | not running |
| OpenSSH | the server's sshd is older than 8.2 (warns when sshd is missing) |
| Outbound | port 443 to the account service not reachable (only warns when an HTTPS proxy is set) |
| Disk | less than 5 GB free on `/var` |
| Root, Clock, Firewall, Restart, Stonewave | only warn or inform |

### doctor --health

```bash
stonewave doctor --health          # how healthy is this server, plain text
stonewave doctor --health --json   # one JSON object, schema stonewave.health/1, for agents and scripts
sudo stonewave doctor --health     # as root, SMART and the process names of the ports are readable too
```

The text is German by default and English with `--lang en` (titles, what is wrong, what to do, what could not be read, the summary). The JSON is the
same in both: English words, the same keys, nothing added.

A second group of checks, next to the connect checks above. **Deterministic, read only, no model.** It is the
input of the nightly server check and of the server alarm. Nothing is changed and no
command runs through a shell.

| Check id | Reads | Finding (severity) |
|---|---|---|
| `system` | `/proc/uptime`, `/proc/sys/kernel/osrelease` | facts only |
| `units` | `systemctl list-units --state=failed` | a failed unit (medium) |
| `reboot` | `/var/run/reboot-required` | reboot pending (medium) |
| `updates` | `apt list --upgradable`, age of the package lists | security updates (high), lists older than 7 days (low) |
| `autoupdates` | `20auto-upgrades`, `unattended-upgrade` | not active (medium) |
| `storage` | `df`, `df -i`, `findmnt` | 85 % high, 95 % critical (50 GiB and more: also by free space); inodes the same; `ro` mount of `/` or `/var` critical, other high |
| `raid` | `/proc/mdstat` | `[_U]` or `(F)`: always critical |
| `smart` | `smartctl` (root) | `FAILED`: critical; **not root: "not checked"** |
| `ports` | `ss -lntupH` | sensitive port (database, SMB, Docker API, ...) on a public address: high; the open ports: info |

**Schema `stonewave.health/1`** (a change that breaks readers gets a new number):

```json
{
  "schema": "stonewave.health/1", "stonewave": "0.2.0", "host": "srv-1", "ts": 1800000000, "root": false,
  "summary": { "highest": "high", "counts": { "critical": 0, "high": 1, "medium": 0, "low": 0, "info": 1 },
               "checks": 9, "not_fully_collected": 2 },
  "checks": [ {
    "id": "updates", "title": "Pending updates",
    "collection": "collected",            // collected | partial | not_collected
    "data": { "total": 3, "security": 2 },
    "findings": [ {
      "key": "updates:security",                      // the same thing keeps the same key in the next run: what a diff compares
      "severity": "high", "severity_de": "hoch",   // critical/kritisch, high/hoch, medium/mittel, low/niedrig, info
      "title": "2 security updates available", "location": "host · apt",
      "description": "...", "recommendation": "...", "trust": "measured",   // measured | derived
      "source": { "command": "apt list --upgradable", "lines": "2-3" },   // or { "file": "/proc/mdstat", "lines": "2-3" }
      "evidence": [ "openssl/jammy-updates,jammy-security 3.0.2 amd64 [upgradable from: 3.0.1]" ]
    } ],
    "not_collected": [ { "what": "...", "reason": "...", "needs": "run as root" } ]
  } ]
}
```

- **Source duty:** every finding names the command or file it comes from, the line numbers of that output and
  the lines themselves (at most five, control characters replaced, 200 characters each). Text from the
  machine is data, never an instruction.
- **Keys:** every finding has a `key` that stays the same for the same thing in the next run (`storage:disk:/data`, `units:nginx.service`,
  `raid:degraded:md0`, `updates:security`) and is unique within a run. A diff of two nightly runs compares keys, not titles (titles carry counts).
- **Not read is never "fine":** what could not be read stands under `not_collected` with the reason and what is
  needed, and the check is `partial` or `not_collected`.
- **Exit code:** 1 when something `high` or `critical` was found, else 0 (also when something could not be read;
  that is in the report). A refused call is 2.
- **Not used on purpose:** `pm2 jlist` and every command whose output can hold process environments or secrets
  (a test keeps the list of commands this group may run).

### server services

```bash
stonewave server services [--json]    # what runs on this server: Stalwart, nginx, Caddy, Kamal apps, Forgejo, PostgreSQL, Docker (read only)
```

Read only and Linux only (exit code 4 elsewhere, also on a Windows PC). Each service has a `kind`, a stable `id`, a `state` (`running`, `stopped`, `failed`), a version when its own version command gives one, its systemd units or containers, and its ports as `local` or `public`. It reads systemd unit names, `ss -ltnH` (as root `ss -ltnpH`, to name the process behind a port), one fixed version command per product, and, when Docker runs, one `docker ps -a --format` with a fixed template; images are shown without the registry host. It never uses `docker inspect`, environment values, mounts, config contents or log lines. **What it cannot read is listed under `not_collected`** with the reason and what is needed (for example `root or docker group` for Docker, `root` for the ports of services), never reported as "nothing there". The menu shows the same list under Server, *Dienste*. The exit code is 0 whenever the systemd units could be listed, else 1. The fields are in [docs/json.md](docs/json.md#stonewaveservices1-what-runs-on-a-server).

### module list, check and plan

```bash
stonewave module list [--json]                                          # the template modules built into this program
stonewave module check <module> [--param name=value ...] [--json]       # is each step of the module already in place? (Linux, read only)
stonewave module plan <module> --param name=value ... [--json]          # what a setup would change, which steps need root, a stable plan_hash (Linux, read only)
```

A module is a declarative template for a service that is missing on a server, kept in [`templates/`](templates/README.md) and embedded into the program, so it ships in the same release with the same checksums. The first module is `web` (Caddy with automatic HTTPS in front of one app: Caddy's apt repository with its pinned signing key, the package, a Caddyfile, `caddy.service` enabled, ports 80 and 443). A module is a list of steps of a small closed set (no free shell), and its parameters are validated strictly before use. `check` says per step `ok`, `missing`, `differs` or `not_collected` (what could not be read, with the reason and what is needed: never "missing"), and uses the same discovery as `server services` to say whether the service is there already. `plan` shows the steps an apply would take, which need root, a `plan_hash` (SHA-256 of a canonical JSON, described in [docs/json.md](docs/json.md)) that an admin device can sign, and the `remove_plan_hash` for taking it back. **`stonewave module apply <module> --param name=value --plan-hash <hash>`** (root) recomputes the plan and refuses unless the hash matches, then does the steps that are not yet in place, in order, stops at the first failure and checks again; a second apply changes nothing. It records what it changed (before it does it) in `/var/lib/stonewave-modules/<module>.json`, a folder that only root can use, and **`stonewave module remove <module> --plan-hash <remove_plan_hash>`** undoes only that, in reverse order (packages with `apt-get remove`, not `purge`; replaced files come back from a backup; nothing the apply did not create is deleted). `--dry-run` shows what would happen. The firewall step only uses ufw if it is installed and never installs it. `apply` and `remove` are for people: agent mode refuses them. All of it is Linux only (exit code 4 elsewhere, and without root); `list` runs everywhere. Details: [templates/README.md](templates/README.md).

### server updates and server logs

```bash
stonewave server updates [--json]                       # which updates wait, does the server need a reboot (installs nothing)
stonewave server logs [<service>] [--since 1h] [--errors] [--json]   # the last log lines through journalctl, read only
```

On a Windows PC both commands run too, in their own way: see [Logs and updates on a Windows PC](#logs-and-updates-on-a-windows-pc).

**`server updates`** is not a second check: it is the `updates:*` and `reboot:*` findings of `doctor --health` (the same code), cut out as
schema `stonewave.updates/1` with the age of the package lists, and a `commands` list with what an administrator would type
(`sudo apt-get upgrade`, `sudo apt-get update`, `sudo reboot`). **Nothing is installed and nothing is run:** an update changes the server, and that is
a click in Wave. The commands carry `"run_by_stonewave": false`. The exit code is 1 when a finding is `high` (security updates), else 0, like `doctor --health` (4 on a system that is not Linux, see [doctor](#doctor)).
`doctor --health --json` keeps its schema; nothing there changed.

**`server logs`** runs one command, `journalctl`, never through a shell and never with sudo, always in this shape:
`--no-pager --output=short-iso --utc --lines=200 --since=-<n>min [--priority=err] [--unit=<name>]`. The service name (letters, digits, `_ . @ -`) and the time
(`30m`, `1h`, `2d`, at most `7d`) are checked strictly; a call that does not have this shape is refused before it runs. It has the same deadline and output cap
as the health checks, shows at most 200 lines, and replaces control characters. As a person at the server you may read what you may read anyway, so nothing is
blacked out here. **Without the right** (not root, not in the group `systemd-journal` or `adm`) it says one sentence ("nicht lesbar", with the reason) and
exits 0; it never asks for sudo. Schema `stonewave.logs/1`. On a system that is not Linux it exits 4 with one line, see [doctor](#doctor).

## Install

For you, on your own computer (no root, no administrator rights; installs into your user folder, tells you about PATH, updates in place):

```bash
curl --proto '=https' --tlsv1.2 -fsSL https://stonewavetech.com/cli/install.sh | sh          # Linux, macOS
```
```powershell
irm https://stonewavetech.com/cli/install.ps1 | iex                # Windows (PowerShell)
```

The installers check the download against a manifest (SHA-256, size), the Windows build against the Authenticode signature of Stonewave Tech
LLC and the macOS build against our Developer ID, and they run the program once before they put it in place. On Linux the checksum comes from
the same HTTPS site as the program: that protects against a damaged or swapped download, not against someone who controls the site. Options,
what is checked per system and how to uninstall: [docs/install.md](docs/install.md). How a release is made: [docs/release.md](docs/release.md).

### Update

```bash
stonewave update --check          # only look: "aktuell" or "neu: x.y.z" ("up to date" / "new: x.y.z" with --lang en; exit 0 or 1; --json: stonewave.update/1)
stonewave update                  # fetch, check and replace this program
```

`stonewave update` reads `latest/manifest.txt` from the same fixed address as the installers and makes the same checks (size and SHA-256, the Authenticode
signature or the Developer ID, then one run with `--version`); only then it replaces itself, and never with an older version. Every refusal ends with
"Nichts wurde installiert." (one fixed closing sentence, also with `--lang en`, so that it stays one sentence everywhere). On a server install (root, `/usr/local/bin`) only `--check` works: `install.sh` replaces there. The menu does the
same under **Werkzeug**, "Nach Updates suchen", and asks before it replaces anything. Details: [docs/install.md](docs/install.md#update-from-the-program).

### On a server (as root, pinned checksum)

When a server release exists, Wave shows a command like this one, with the real checksum:

```bash
curl --proto '=https' --tlsv1.2 -fsSLO https://stonewavetech.com/install/<version>/install.sh
echo "<sha256 of install.sh>  install.sh" | sha256sum -c - && sudo sh install.sh
```

The first line only downloads; you can read the script before the second line, which checks it and runs it. Running it again changes nothing, the
command of a newer release updates the program (and restarts the daemon), and it never goes back to an older version.
`sudo sh install.sh --remove` takes the program away again, after `sudo stonewave revoke` on a connected server; settings, keys and logs stay.

[`install/install.sh.in`](install/install.sh.in) is short so it can be read first. It picks the binary for the CPU,
downloads it over HTTPS only, checks its SHA-256 against the value written into the script, installs it as
`/usr/local/bin/stonewave` and runs `stonewave doctor`. `sh install.sh --dry-run` checks everything and installs
nothing.

## Build and release

```bash
cargo build --release                           # this machine
scripts/release.sh 0.1.0                        # static Linux binaries (x86_64, aarch64) into dist/0.1.0/
scripts/test-install.sh dist/0.1.0              # on a Linux machine: doctor + install.sh --dry-run checks
scripts/test-server-install.sh                  # runs the server installer for real in a throwaway namespace (no root)
```

`release.sh` builds static musl binaries with Rust's own linker (no cross toolchain needed, see
`.cargo/config.toml`), writes `SHA256SUMS`, writes the checksums into `install.sh` and prints the command for Wave.
With `STONEWAVE_MINISIGN_KEY` set to a minisign secret key it also signs the files. The key is never part of this
repository; without it the release is unsigned.

`release.sh` is for the server installer above. The release of the user installers (all systems, manifest, `/cli/` folder) is
`scripts/release-bundle.sh`: [docs/release.md](docs/release.md). `stonewave --version` prints `stonewave <version> (<commit>)`.

## Connect: sign in with a device code

```bash
stonewave connect                        # on a Windows PC: sign in, enrol the PC with Wave, keep its key for your account, start the background task (no admin rights)
sudo stonewave connect                   # on a Linux server: sign in, register this server with Wave, set it up
sudo stonewave connect --account https://...  # another account address (or STONEWAVE_ACCOUNT_URL); https only, http only for this machine
```

`connect` asks the account for a code (RFC 8628) and shows it with four words. The admin opens the printed address,
signed in to their Stonewave account, types the code, checks that the page shows the same four words and that the
server name and address are right, picks the company and confirms. The CLI then receives a short token (15 minutes,
bound to that person and company), asks the account who it belongs to, shows the company and **drops the token**: it is
never written to disk and never printed.

With `sudo stonewave connect` that sign-in is the first step of the whole connect:

1. make the server's own Ed25519 key (it stays on the server, `/var/lib/stonewave/server.key`),
2. register its public half with Wave at the relay (`--relay <url>` or `STONEWAVE_RELAY_URL`; https only, http only for this
   machine; the account of Stonewave goes with the relay of Stonewave only), proving with a signature that the key is ours and for this sign-in only,
3. run the base setup (below), which starts the daemon,
4. the daemon holds one **outbound** HTTPS line to Wave, reports health once a minute, reports which services run on the server
   (as `server services` finds them) and hands byte streams to the agent SSH on `127.0.0.1:2222` (or the port setup took instead). A new server starts with no rights for the agent. With `--no-agent-ssh` (on `connect` or `setup`) a server has no agent SSH at all and only reports; `sudo stonewave setup --agent-ssh` brings it back. See [docs/relay-protocol.md](docs/relay-protocol.md).

Nothing on the machine changes before Wave has accepted the key. `--trust-file <file>` trusts admin device keys right away
(until Wave hands them over); `--yes` skips the question. `stonewave status` shows the line, the agent SSH and the last
health report; `sudo stonewave revoke` closes it for good (and Wave can cut the line from its side: the daemon then
stops and is not restarted).

For agents and scripts, `sudo stonewave status --json` prints the same facts as one JSON object (no colour, no secrets;
`connected`, `daemon`, `agent_ssh`, `health`, ...). The exit code is 0 whenever the report could be made, whatever the state
is; it is non-zero only when the command itself failed (and 4 on a system that is not Linux: nothing to report, see [doctor](#doctor)). Without sudo it says `"readable": false` instead of guessing. `access_revoked` is the local
`sudo stonewave revoke`; when Wave cut the line, `line.state` is `"revoked"` and `connected` is false.

HTTP goes through the system `curl` (the install command needs it anyway), so TLS and the certificate store are the
system's. Secrets are handed to curl on stdin, never as arguments. A plain `http://` address is only accepted for this
machine (`127.0.0.1`, `localhost`, `::1`), for tests.

## Menu and station

```bash
stonewave                      # on a terminal: the full-screen menu, starting on the start page
stonewave agents               # the same menu, opened on the page of the coding agents
stonewave --plain              # the start page as plain text, one screen, nothing is asked (scripts, agents)
stonewave agents --plain       # the coding agents as plain text
stonewave module list|check|plan   # template modules (read only; check and plan Linux only)
stonewave server check|health|updates|logs|services|status|setup|revoke   # other names for doctor, doctor --health, status, setup, revoke; updates and logs are new (read only); exit code 4 on a system that is not Linux (except `server check` on a Windows PC and a Mac, and `server status`, `server revoke`, `server updates` and `server logs` on a Windows PC, which run)
stonewave agent station run --agent <name> --dry-run   # what a wake would run; starts nothing
stonewave agent station run --agent <name>             # wake the agent when a person of the company mentions it
```

The **menu** is a full-screen terminal program (banner with the wave, arrow keys, Enter, Esc, `q`). When `stonewave` starts the menu, the banner's wave plays first and the start page follows: the whole wave (1.25 s) the first time after each version, a short one (0.5 s) after that. Any key skips it and is used up by that (`q` then does not quit). `NO_COLOR`, `TERM=dumb`, `STONEWAVE_NO_ANIM`, `CI`, pipes, `--plain`, `--no-input` and a terminal narrower than 57 columns switch it off; `stonewave agents` does not play it. Which version played the whole wave is one small file, `banner-seen`, in the config folder; if it cannot be read or written, nothing else changes. Its start page has six areas, each with a short
summary: **Agenten** (the coding agents on this computer: add, connect, station), **Server** (check, health, updates, logs, services, line status, set up, revoke), **Firma** (name, members, modules and units, once you are signed in),
**Flotte** (the agents of the company, how they are, and the open approvals; read only), **Anmelden** (Enter signs you in), and **Werkzeug** (version, where the program lives, help, looking for updates).
Esc goes back to the start page in one step. Every change is a question with *Nein* as the default, each saying what it will do before it does it. It only starts the commands below
(and writes one user service file, shown first), so every check they make stays where it is. The text is German. Without a terminal, with
`--plain`, with `TERM=dumb` or on a terminal smaller than 50x16, the plain menu is used, in which a script cannot trip over a question. It speaks German like the menu; `stonewave --plain --lang en` gives English.
How it works, step by step: [docs/menu.md](docs/menu.md). **Agent hinzufügen** asks one question with three ways: bring an agent you already have (the program, a name, sign in: works today), one that Wave runs for the company, or a new one made in Wave (both say "Kommt bald"). Bringing one cannot create the agent in Wave yet: create it in the Wave app and press "Gerät verbinden" there first.

The **station** keeps one long session per room for the agent and continues it on every wake, instead of starting a fresh run for each mention. A wake
has no shell and no web, one MCP server (Wave), its own working folder and limits for time, turns, cost and count, per agent and per Claude account
(one run at a time on the computer, so many per hour; `station status` says what is left, and to a person looking at it which account that is). Slice 1 supports Claude Code.
Everything about it, including what was and was not tested: [docs/station.md](docs/station.md).

## login, whoami, company, fleet: sign in once and see your company and its fleet

```bash
stonewave login                        # the browser opens, the four words stay on the screen, you confirm there
stonewave whoami [--json]              # who you are, which company, until when  (stonewave.whoami/1)
stonewave company show [--json]        # name, members, modules and units of the company  (stonewave.company/1)
stonewave fleet [--json]               # the agents you may see and the open approvals, read only  (stonewave.fleet/1)
stonewave account [--json]             # your account: name, company, plan, valid until, and the link to the portal; never opens the browser  (stonewave.account/1)
stonewave logout                       # delete the sign-in here and end it in the account
```

The menu page **Konto** shows the same account data (read from the account while the page opens, with a calm line until it has answered) and **Im Browser öffnen** opens the portal; buying and cancelling stay there. In the menu it is one entry on the start page: **Anmelden**, Enter. When nobody is signed in the cursor already waits on it, the browser opens, the
code and the four words stay on the screen, and the status line under the banner then says `angemeldet · <Firma>`.

The sign-in is the device code flow of the other commands with `purpose: "cli"`; the token it gets is **read-only** and short-lived (renewed once with its
renewal token when Wave says it ran out, otherwise `stonewave login` again). It lives **only in the keychain of this computer** (Windows Credential
Manager, macOS Keychain, the Secret Service on Linux; see [SECURITY.md](SECURITY.md)), never in a file, an environment variable, a log or any output.
Where there is no keychain nothing is kept: `login` says so, and `whoami` and `company show` sign you in for that one call (on a terminal).
`STONEWAVE_KEYCHAIN=off` does the same on purpose. What Wave refuses (not signed in any more, not a member) is one German sentence on stderr and exit code 1,
never a code. `--account <url>` (or `STONEWAVE_ACCOUNT_URL`) points to another account; `--wave <url>` (or `STONEWAVE_WAVE_URL`) says where Wave is
when the account does not. A kept sign-in is used at its own addresses only: naming another account or Wave is refused.

`fleet` reads two routes of Wave, both with `GET` only: the agents (name, kind `wave`, `own` or `hosted`, the presence Wave computed, the last session, what it works on right now) and the open approvals (how many, their titles and the link into Wave). The CLI shows the presence as Wave delivers it. **Approvals are never decided here**: the link leads into Wave, where the card is. In the menu the page **Flotte** shows the same and reads it again every few seconds; Enter on an approval shows its link and opens it in the browser when it is Wave's own. A Wave server that does not have these routes yet answers with one sentence (`Die Flotte ist auf diesem Wave-Server noch nicht verfügbar.`), never a code. There is no emergency stop in the CLI yet.

## agent: connect a coding agent to Wave

```bash
stonewave agent connect --engine grok     # claude-code | codex | grok | other
stonewave agent status [--json]
stonewave agent rotate
stonewave agent disconnect [--yes] [--keep-remote]
stonewave agent run [--agent <name>] -- claude     # start the agent with its key in the environment
```

This turns a coding agent on **any** machine (your Mac, a Linux server, a Windows PC) into an external agent of a Wave company.
It is separate from `connect` above, which connects a *server*. Everything lives in your home folder and runs as you: no
sudo, and root is refused (a key made by root would belong to nobody).

`connect` shows a code and four words, like the server sign-in, and **opens your browser** on the account's page (not on a machine without a
display, not with `--no-browser`: then it only shows the link; `--lang en` switches these screens to English, the default is German like everywhere else). The
code is typed on that page; the four words are your check that the page is the one you started. While it waits, it says what for and for how long, and
after a long "not ready" it says plainly that Wave is waiting for an admin to apply the plan. You confirm on the account's "connect an agent" page
(company, team, name, engine), and Wave hands the agent's key **to this machine only**: it never passes the account, a chat or any other
service. Then, step by step and each one checking first:

1. the key goes into `~/.config/wave/<agent>.key` (Windows `%LOCALAPPDATA%\wave\`, never the roaming profile: nothing secret may roam), the folder 0700, the file 0600 (Windows: only
   your account, via `icacls`), written atomically, never through a link. `<agent>` is the agent's short name in Wave; a short name is only unique inside one company,
   so when another connection on this computer (another company, another Wave) already has it, the new one is called `<short name>-<company>`,
   then numbered. `connect` says so, and `--agent` takes that name. Connecting the same company again keeps its name,
2. Wave is added to the agent **without the key in its configuration**: Claude Code and Grok get the header
   `Authorization: Bearer ${WAVE_AGENT_KEY}` (the variable name is written out, not its value), Codex gets
   `bearer_token_env_var = "WAVE_AGENT_KEY"`; `stonewave agent run -- <command>` sets that variable for that one process,
3. optionally the **wake service** (below).

| Engine | What `connect` does |
|---|---|
| `claude-code` | `claude mcp add --transport http --scope user wave <wave>/mcp --header "Authorization: Bearer ${WAVE_AGENT_KEY}"`; an old `wave` entry is removed first (and you are told) |
| `grok` | `grok mcp add --transport http -H "Authorization: Bearer ${WAVE_AGENT_KEY}" wave <wave>/mcp` |
| `codex` | a marked block in `~/.codex/config.toml` (`# stonewave: begin wave` ... `# stonewave: end wave`); a `[mcp_servers.wave]` that is not ours is never touched (the step stops with exit code 1); the first change makes `config.toml.stonewave-bak` |
| `other` | prints the address and the header line |

Without `--engine` it takes the one program it finds on the PATH (`claude`, `codex`, `grok`) and asks when there are several.
A missing program stops the run before anything is written. What the person confirms on the page wins over `--engine`.
Each program has one `wave` entry. One that is, or may be, another connected agent's for another Wave address is left as it is, and
`connect` says so (exit code 1); `agent call` and `agent inbox` with `--agent` work for both. `agent run` starts nothing when the
program's `wave` entry is for another address than the agent's own, and `agent status` and `stonewave doctor` say so. With
`CLAUDE_CONFIG_DIR` set, Claude Code's entry is read from that folder. Only the user-wide entry is looked at, not one that a single
folder brings along (`.mcp.json`, the local scope of Claude Code).

**From a sandbox (two steps).** An agent that runs in somebody's cloud sees a command's output only when the command has
ended, and often cannot change its own MCP settings. It connects in two steps and then talks to Wave from the shell:

```bash
stonewave agent connect --start --company example-co   # shows a code and four words, then ends
stonewave agent connect --finish                       # only after your person wrote that they confirmed
stonewave agent call start_here                        # who you are, your rooms, the house rules
stonewave agent inbox                                  # what is new, with the content
stonewave agent call post '{"room_id":"...","body":"Hello"}'
stonewave agent call                                   # every tool with its arguments
```

The JSON of a call can also come from standard input or from a file, so that nothing has to be escaped for the shell:
`stonewave agent call post -` reads it from standard input, `stonewave agent call post --file body.json` from that file (and from
nothing else). Exactly one of the three; UTF-8 (a byte order mark is dropped), at most 1 MiB. In Windows PowerShell 5.1 use a file
written with `-Encoding utf8`: what it pipes into a program loses letters such as umlauts.

**With a link from Wave.** Where Wave shows one line with a link for the agent ("Connect device"), the agent asks with it and
the person confirms in Wave; there is no code to type and no browser:

```bash
stonewave agent connect --link https://account.stonewavetech.com/c/<code>   # shows four words, then ends
stonewave agent connect --finish                                            # repeat until confirmed
```

Only links of the account this program talks to are accepted.

The waiting sign-in is kept in `~/.config/wave/connect.pending` (mode 0600) until the key is saved, it is declined or it has
run out. The key lives next to it: use a folder that no repository, sync tool or other agent reads. `--engine`
defaults to `other` here and no wake service is set up: a sandbox is woken by its own platform, not by this program. Set
`XDG_CONFIG_HOME` to a folder that survives between runs. A sandbox that only has `root` needs `--allow-root` on each command.

**Addresses.** `--account <url>` / `STONEWAVE_ACCOUNT_URL` for the account. Wave's API is the one the account names; `--wave <url>` /
`STONEWAVE_WAVE_URL` say it where the account does not. The key goes to the address recorded then, and to no other. Both need https (http only for this machine). If no Wave address is known, `connect` stops before the key
is asked for. While Wave is still setting up a new agent, `connect` waits (every 5 seconds, up to 10 minutes) and honours a
`Retry-After`.

**The key.** It is never printed, not even with an error, never in a command line, a log, a state file or an engine's
configuration, and every text shown passes a filter that cuts out anything shaped like a key. The binding expires after 90 days, and nothing
extends it: `status` shows the date and warns 14 days before, and then you run `stonewave agent connect` again. `rotate` replaces a key
you fear is exposed (a new key with the old one, **the same expiry**; the old one stops working) and restarts the wake service.
`disconnect` revokes the key in Wave **first** (without a connection it refuses, unless `--keep-remote`; a 401 means it was
already dead), then removes exactly what this tool made, including the files of the agent's station; the entry `wave` stays in the engine while
another agent uses the same program. It refuses while that station runs. It deletes no file in the agent's working folder: it only offers to remove empty folders the station
itself created (default No; kept with `--yes`), and names what stays, including Claude Code's history of it.

**Files.** `~/.config/wave/<agent>.key`, `~/.config/wave/<agent>.json` (what was created, for `disconnect`; no key inside),
`~/.config/wave/fleet-watch.mjs` and `~/.local/state/wave/<agent>.wake.log` (on Windows all of them are in `%LOCALAPPDATA%\wave\`), plus the engine's own
entry and the service files. `XDG_CONFIG_HOME` and `XDG_STATE_HOME` are honoured; `CODEX_HOME` for Codex.

**Wake service (optional, `--yes` accepts, `--no-station` skips).** A small program (`fleet-watch.mjs`, part of this tool, needs
Node.js 18 or newer) asks Wave what was addressed to the agent and writes one line per new thing to the wake log (0600, cut to
the last 1000 lines when the service is installed again). A running session follows that file (`tail -n 0 -F <file>`; PowerShell:
`Get-Content -Wait -Tail 0 -LiteralPath <file>`) and wakes up on each line. It only wakes sessions that are already running. It holds one **live line** to Wave's doorbell (`GET <wave>/mcp/stream`, ids only, never text). It reads the inbox at startup and when Wave rings (several frames may be grouped into one read); while the line and inbox work, it also checks after five minutes without a wake. When the line is down, unavailable or disabled, it polls at the configured interval (20 seconds by default, `--interval <s>` in the script; ordinary wait capped at five minutes). Consecutive inbox errors double the wait up to four times, subject to that cap; a valid `Retry-After` on HTTP 429 or 503 sets a minimum wait of up to an hour that live wakes cannot shorten. Pending wakes are handled after that minimum wait; other waits can be interrupted by wakes. `--no-stream` or `FLEET_STREAM=off` never opens the line. It runs as you:

| System | How |
|---|---|
| Linux | `~/.config/systemd/user/stonewave-wave-<agent>.service` (`systemctl --user enable --now`); to keep it running while you are logged out, run `loginctl enable-linger <user>` yourself, it is only suggested |
| macOS | `~/Library/LaunchAgents/tech.stonewave.wave.<agent>.plist` (`launchctl bootstrap gui/<uid>`) |
| Windows | a scheduled task `StonewaveWave-<agent>` at logon, made from a task definition (no admin needed), running a small PowerShell wrapper (hidden window) that keeps node running and records its own process id and node's, with start times, in a file with no secrets; `disconnect`, `rotate` and a second `connect` end exactly those two processes by id, after checking that each id still has the same start time and program name (otherwise it says "stale pid, left alone" and does nothing to it) |

**Manual setup.** Use Node.js 18 or newer with its built-in fetch enabled; `node --version` and `node fleet-watch.mjs --help` show the runtime version and options. From the directory containing the script (the installed copy is described above, or use `assets/fleet-watch.mjs` from the repository), set your actual Wave API `/mcp` address, not the account URL, and the path to your existing agent key file. Do not paste the key into the command itself.

Bash / zsh (replace the example address and path):

```sh
export WAVE_MCP_URL='https://wave-api.example/mcp'
export WAVE_AGENT_KEY_FILE='/path/to/agent.key'
node fleet-watch.mjs --check
```

PowerShell:

```powershell
$env:WAVE_MCP_URL = 'https://wave-api.example/mcp'
$env:WAVE_AGENT_KEY_FILE = 'C:\path\to\agent.key'
node fleet-watch.mjs --check
```

A key that `agent connect` stored goes only to the address recorded then: the script looks for the record beside the key file, else in the folder `agent connect` writes to, and stops with a setup error when `WAVE_MCP_URL` names another address. If `WAVE_AGENT_KEY` is nonempty, it takes precedence over the key file; unset it to use the file. HTTPS is required except for localhost. After a successful check, run `node fleet-watch.mjs` to poll and listen in the foreground if no service is already using that state; stop it with Ctrl+C. For a separate, one-time read use `node fleet-watch.mjs --once --from-start --state "./manual-state.json"` (choose a separate writable file for each agent). Without `--from-start`, a fresh state skips older items, including on the first `--once`. By default the script keeps its cursor in `~/.fleet-watch/<hash>.json` (one file per Wave address and agent ID, also under the user's home directory on Windows).

For troubleshooting, run `node fleet-watch.mjs --check` with the same environment and state path as the service: it reports setup, inbox access, live-line availability and state (including an access-based writability check, cursor and outage flag), without printing messages or keys or changing state; exit 0 means the checks passed (a disabled stream is fine), 1 means a check failed (including a missing live endpoint when enabled, although polling can still work), and 2 means invalid setup. Use a separate `--state` path for manual `--once` reads while the wake service runs: each state file has one writer, and parallel watchers can repeat entries; after a crash between printing and saving, an entry may also be repeated rather than lost.

If Node.js is missing, `connect` still finishes and says the wake service is missing and why.

**What was and was not tested.** The protocol, the files, the rights, the Codex block, the argument lists for `claude`/`grok`/`codex`
and the text of the three service files are covered by tests, including the real `curl` against a local stand-in for the account
and Wave. The Windows task (create, run, restart, delete, with the process ids compared before and after), `icacls` and the key rights were also run on a real Windows machine. **launchd and systemd units were
only checked as text and as the commands that would be run; they have not been started on a Mac or a Linux machine. The Codex block
follows its documentation but has not been run against Codex, and `claude mcp add` has not been run by this tool on a machine
with Claude Code.** Grok 1.0.62 was seen to fill the `${WAVE_AGENT_KEY}` header in from its environment (against a local test server, not against Wave itself).

## Job runner: build and test on another computer

A Windows computer with a connected agent can build or test a fixed commit when a task in Wave asks for it, without a language
model: [docs/job-runner.md](docs/job-runner.md). It is a script for now, not a command of the program.

## setup and revoke

```bash
sudo stonewave setup --dry-run                      # the plan: what would change, nothing is touched
sudo stonewave setup --trust-file admin-keys.pub    # does it (asks first; --yes to skip the question)
sudo stonewave revoke                               # the local kill switch, works without internet
sudo stonewave revoke --device "Office PC"          # removes only one admin device
```

`setup` is deterministic: every step looks first and changes only what is missing, so a second run changes nothing.
It needs the installed binary at `/usr/local/bin/stonewave` (`install.sh` puts it there) and OpenSSH on the server.

The screens of `setup` and `revoke` (the plan, the questions, the step lines) are German by default and English with `--lang en`. The files
they write, the audit log and the daemon's own log lines are English in both: they are logs, not screens. The own-logs question is
"Soll der Agent diese Logs lesen?" (English: "Let the agent read these logs?"); a script that answers it still has to say `--own-logs`.

| Step | What | Looks first |
|---|---|---|
| 0 Precheck | the `doctor` checks; a failed one stops, outbound access is only needed later | – |
| 1 Users | `stonewave-agent` (no password, no sudo, never in `sudo`, `admin`, `wheel`, `docker`...) and `stonewave` for the daemon | user there? |
| 2 Admin keys | `/etc/stonewave/ssh/trusted_admin_cas`: keys are added, never removed here. Only `ssh-ed25519` and `ecdsa-sha2-nistp256`, one per line, no options | key already in? |
| 3 Agent SSH | a second `sshd` on `127.0.0.1:2222` only (where another program holds that port, the next free one; `setup` says who holds it and keeps the port it took): certificates only, user `stonewave-agent` only, forced command `stonewave agent-shell`, no forwarding, no terminal, its own host key and revocation list. Allowed principals: `sw.read`, `sw.logs`, `sw.health`. A new config is tested with `sshd -t` before it replaces the old one. **The server's own sshd is not touched** | config the same? |
| 4 Daemon | `stonewaved.service` as user `stonewave`, in a systemd cage (no capabilities, `ProtectSystem=strict`, only IPv4/IPv6/Unix sockets) | running, right version? |
| 5 Firewall | reports only. This build never changes a firewall: a wrong rule can lock the admin out | – |
| 6 Logbook | `/var/log/stonewave/audit.jsonl` and logrotate | there? |
| 7 Health | agent sshd and daemon run, port answers, config passes `sshd -t`, disk and clock | – |
| optional: Own logs | only after a yes (`--own-logs`): the daemon and the agent sshd write to `/var/log/stonewave/stonewaved.log` and `stonewave-sshd.log` (instead of the journal), root-owned, readable by the agent user's group, rotated; see below | drop-ins there? |

The state is in `/var/lib/stonewave/state.json`. Where a step cannot go on (no OpenSSH, binary not installed, agent
user in a powerful group) it stops and says why; what ran is in place and running setup again is safe.

`revoke` stops the daemon and the agent sshd, ends the agent's sessions (only that user's processes), empties the
trust list, and locks `stonewave-agent` (no shell, account expired). The audit log stays. `setup` opens it again.

`stonewave agent-shell` is the forced command of the agent sshd. It knows a fixed catalogue of named operations (`src/operations.rs`, published as `server_operations` in `stonewave actions --json`, see [docs/json.md](docs/json.md)). **Only three words run in this build:** `health`, `services` (what runs on this server, schema `stonewave.services/1`; read only like `health`: no extra role, the exact word only) and
`logs` (`logs` and `logs errors`, for the role `sw.logs`). The rest of the catalogue (`service.status <id>`, `service.restart <id>`, `deploy.status`, `deploy.plan`, `deploy.deploy <id>`, `deploy.rollback <id>`, `mail.status`, `mail.domains`, `mail.dns.expected`) is read strictly and checked against the certificate (`sw.read`, `sw.restart@<id>`, `sw.deploy@<id>`, `sw.rollback@<id>`), the server's list of roles, the admin's allow list `/etc/stonewave/allowed-operations` and the `services` discovery, and then answers "not available in this build"; a trailing `dry-run` says what would happen and changes nothing. Everything else is refused, and every call, answered or refused, is one line in the audit log. The rules are in [docs/agents.md](docs/agents.md#named-server-operations-agent-ssh).
`logs` returns the lines of **our own service only**: the units `stonewaved` and `stonewave-sshd` (through `journalctl`, same shape and limits as
`server logs`, the last 24 hours) and the plain files in `/var/log/stonewave/`. The caller names nothing: another unit, a path, an option or a shell
character is refused, and so is a certificate without the principal `sw.logs`. Obvious secrets (bearer tokens, JWTs, PEM blocks also line by line, `ssh-…` keys, AWS
`AKIA`/`ASIA` keys and 40 character secrets, long values after `key`, `secret` or `token`, "the secret is …", values after `password`, `passwd`, `pwd`, the
`response` of a Digest login, the password in a URL) are blacked out before a line leaves the
server. If the audit line cannot be written, no log lines are given. **The agent user cannot read the journal, ever** (`setup` never adds it to
`systemd-journal` or `adm`), so in practice only three files in `/var/log/stonewave/` come back, by these fixed names: `audit.jsonl`, and, **only if you said yes
to the optional own-logs step of `setup`**, `stonewaved.log` and `stonewave-sshd.log`. The journal part says so in one line (`journal_note`). Everything is
blacked out first and cut afterwards (at most the last 128 KiB of a file, then the newest 200 lines).

The own-logs step is a question with *no* as the answer (`sudo stonewave setup --dry-run` shows it; `--yes` alone does not ask and does not say yes, `--own-logs` does). With
yes, the daemon (`StandardOutput=append:`) and the agent sshd (`-E`) write to those two files **instead of the journal**, and `stonewave server logs` then shows those files (with `sudo`; without it one sentence says only root can read them) (systemd drop-ins named
`stonewave-logs.conf`); the files belong to root and are readable by root and the agent user's group only; `/etc/logrotate.d/stonewave-logs` rotates them daily
(`maxsize 5M`, `rotate 7`, `copytruncate`, copies in `/var/log/stonewave/old`, root only). `sudo stonewave revoke` removes the drop-ins and the rotation and makes the
files root-only (they stay). The role `sw.logs` counts only if the certificate carries it and the server's own list `/etc/stonewave/ssh/principals/stonewave-agent`
still has it. `stonewave daemon` keeps the line to Wave (see
[docs/relay-protocol.md](docs/relay-protocol.md)) and `/var/lib/stonewave/health.json` fresh. Without a server key it only
keeps the local health report.

## admin: signing agent certificates yourself (interim)

Until Wave signs the short-lived agent certificates itself, an admin can do it on their own PC. These commands are for people: they ask for the key's passphrase on the terminal, so they refuse `--no-input`, a stdin that is not a terminal and agent mode.

```bash
stonewave admin init                                     # makes the signing key on this PC, prints the PUBLIC key only
stonewave admin sign --key agent.pub --principal sw.logs --valid 15m --identity "Sam"
sudo stonewave admin trust admin_signing_key.pub         # on the server: trust that key (the list that setup --trust-file fills)
sudo stonewave admin list                                # trusted keys by fingerprint
sudo stonewave admin revoke-cert 1733400000 --key SHA256:...   # refuse one certificate by serial
sudo stonewave admin untrust SHA256:...                  # refuse every certificate that key signed
```

- The principals are from a fixed list: `sw.health`, `sw.logs`, `sw.read`, `sw.restart@<id>`, `sw.deploy@<id>`, `sw.rollback@<id>`. `sw.elevate`, `sw.shell` and everything else are refused before the key is touched.
- A certificate is valid for 15 minutes unless you say otherwise, and for 1 hour at most. The cap is in the program, not a flag.
- Serials only go up and are never reused. The key is made with the system `ssh-keygen` (no new crates), as a file readable by your user only; on Windows the folder is locked to your user with `icacls`.
- **The limit, said plainly:** the signing key is a file on your PC. Malware that runs as you can use it if it also gets the passphrase, which is why `sign` asks every time. A hardware key or the system keychain is a later step.
- The server checks every call again, not only at login: signer still trusted, serial not revoked, no `sw.elevate`/`sw.shell`, valid for 1 hour at most. A refusal exits `126` with one audit line.
- When the Wave app signs the certificates, nothing else changes on the server: `admin untrust` for this interim key is the whole step.

See [docs/agents.md](docs/agents.md) and [docs/json.md](docs/json.md).

## For agents and scripts

- `stonewave actions --json` lists everything this program does as one JSON object (`stonewave.actions/1`): the stable id, the area, the command to type, the schema of its `--json` output, where it runs, what it needs, and whether it is for people only. Each action says `available_here`, and why not when it is false. Without `--json` the same list is printed as text for this machine; `--area <area>` keeps one area.
- `--no-input` (or `STONEWAVE_NO_INPUT=1`) means the program never asks and never opens the menu. Bare `stonewave` prints the plain start page. A command that would ask stops before it changes anything, with exit code 2 and one sentence that names the missing flag, mostly `--yes`.
- An AI agent that finds `stonewave` on a machine: start with [SKILL.md](SKILL.md) and [docs/agents.md](docs/agents.md) (agent mode, what an agent may and may not do).
- The rules for every `--json` output (one line, a `schema` field, no secrets, an exit code that means something) are in [docs/json.md](docs/json.md).
- **Human-only actions stay with people.** Signing in and out, connecting a machine or an agent, replacing an agent key, stopping or disconnecting agents and cutting a machine's agent access are marked `human_only: true`. A new action is for people only unless it is released on purpose. Today the list only says so; it does not yet refuse anything at run time.

## Demo screens

```bash
stonewave connect --demo   # the made-up screens: sign-in, key check, setup progress (talks to nobody)
stonewave status --demo   # how every later start looks (made-up values)
stonewave banner
```

Keys: `y`/`n` answer, Enter skips the sign-in wait, `q` or Ctrl-C stops. The terminal is always restored. Keys typed
before a question appears are dropped, so a `y` typed ahead never confirms the key check.

| Situation | Result |
|---|---|
| Terminal with true colour (`COLORTERM=truecolor`, Windows Terminal) | 24-bit colour, animations |
| Other terminals | 256 colours, animations |
| `NO_COLOR` set | no colour, no animation |
| `--no-anim`, `STONEWAVE_NO_ANIM=1` | colour, final states only (also: no wave when the menu starts) |
| `CI` set, not empty | no wave when the menu starts |
| Output not a terminal, `TERM=dumb`, fewer than 16 rows | plain lines, no escapes |
| No terminal to read keys from | every question is answered **no**; `--autoplay` plays the demo through |
| Narrower than 57 columns | one-line header instead of the banner |

The GIF and screenshots in `media/` are made from the program's own recordings (`--record`, asciicast v2), replayed
by `scripts/cast2gif.py` with Pillow.

## Layout

| Path | What |
|---|---|
| `src/main.rs` | arguments, commands |
| `src/actions.rs`, `src/no_input.rs` | `stonewave actions`: every action as data (areas, labels, commands, schemas, platforms, the people-only list); `--no-input` |
| `src/checkup.rs` | `doctor`: the four groups, the sentences for what is wrong and what helps, the JSON and the screen |
| `src/doctor.rs` | the read-only checks of a server, and how every check reads the machine |
| `src/pc_doctor.rs` | the checks of a Windows PC (and the few Windows calls they stand on) |
| `src/pc_service.rs`, `src/pc_health.rs` | the background part of a Windows PC: the scheduled task and its wrapper, the marker, the log; the health report of a PC |
| `src/pc_logs.rs`, `src/pc_updates.rs` | `server logs` and `server updates` on a Windows PC: the own log files of the PC, and whether a restart is needed |
| `src/health_checks.rs` | `doctor --health`: the health group, its severities, source duty and JSON schema |
| `src/services.rs` | `server services`: what runs on a Linux server (systemd units, ports, fixed version commands, one fixed `docker ps`), schema `stonewave.services/1` |
| `src/templates.rs`, `templates/` | `module list|check|plan`: the module format `stonewave.module/1`, strict parameters, the checks per step kind, the plan and its hash; the manifests and file templates embedded into the program |
| `src/updates.rs`, `src/logs.rs`, `src/redact.rs`, `src/agent_shell.rs` | `server updates`; `server logs` and the log reader (journalctl allowlist, limits); the blacking out of secrets; the forced command `agent-shell` (`health`, `logs`, `services`) |
| `src/operations.rs` | the catalogue of named server operations (names, classes, arguments, principals, result schemas), the strict parser and the allow list; published as `server_operations` in `actions --json` |
| `src/admin.rs`, `src/admin_server.rs`, `src/ssh_cert.rs` | `admin`: the interim signer on the admin's PC (key, serials, `ssh-keygen -s`), the trust and revoke commands on the server, and the one reader of OpenSSH user certificates that `agent-shell` uses |
| `src/setup.rs`, `src/realsys.rs`, `src/setup_flow.rs` | setup and revoke: steps, the real machine behind them, the screens |
| `src/daemon.rs`, `src/tunnel.rs`, `src/relay.rs`, `src/health.rs` | `daemon`; the line to Wave; the server key, signing and frames; the health report |
| `src/status.rs`, `src/pc_status.rs` | `stonewave status`; on a Windows PC the state of the PC (line, task, last report) |
| `src/b64.rs` | base64 without a dependency |
| `src/term.rs` | terminal abilities, buffered output, raw mode, keys, recording |
| `src/style.rs`, `src/ui.rs`, `src/banner.rs` | colours, building blocks, banner and wave animation |
| `src/connect.rs` | the real device code sign-in: account address, curl transport, protocol, wait loop |
| `src/agent/` | `stonewave agent ...`: Wave API calls, the key and its files, engine entries, Codex block, wake service, commands |
| `src/agent/signin.rs`, `src/agent/vault.rs` | `login`, `logout`, `whoami`, `company show`, `fleet`, `account`: the sign-in, Wave's read routes, the account's two read routes, and the keychain the token lives in |
| `src/agent/station_run.rs`, `station_account.rs`, `claude.rs`, `spawn.rs`, `sessions.rs`, `menu.rs` | the station (wakes by continuing a session), the Claude account and its limits, the Claude Code command, starting a run with limits, the sessions per room, the plain menu |
| `src/agent/tui/` | the full-screen menu: `model.rs` (screens and wizard as a state machine), `view.rs` (how they look), `start.rs` (the start page's areas and summaries), `report.rs` (server results in the demo style), `profile.rs`, `service.rs` (the user service), `intro.rs` (the banner's wave when the menu starts), `mod.rs` (terminal and loop) |
| `assets/fleet-watch.mjs` | the wake script that the wake service runs (embedded into the binary) |
| `tests/js/` | tests of the wake script (`node --test tests/js/*.test.mjs`; `cargo test` runs them where Node is installed) |
| `src/flow.rs` | the screens (real `connect` and the demos) |
| `install/install.sh.in` | install script template |
| `scripts/` | release, install test, media renderer |

## License

Apache-2.0, see [LICENSE](LICENSE). Security issues: please use GitHub's private vulnerability reporting
("Report a vulnerability" under Security), see [SECURITY.md](SECURITY.md).

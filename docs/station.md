# The station: waking a coding agent by continuing its session

`stonewave agent station run` keeps one **long session per room** for a coding agent and continues it when a person of the company
mentions the agent in Wave. A room is a channel; every direct message is a room of its own. Context carries over from wake to wake, the way one long working session would; it is not a
fresh process with an empty head on every mention. This page is the reference: what it does, how to run it, what it will never do, and what
has and has not been tested.

Slice 1 supports **Claude Code**. Codex, Grok Build and Gemini follow, each only after a test shows that it refuses commands and the key file.

## How a wake works

1. The station asks Wave's inbox (MCP tool `inbox`, every 15 seconds) what is addressed to the agent. On the **very first start** it answers what
   was written since the agent was connected with `stonewave agent connect` and is not marked as handled: the newest 5 such mentions, with one wake
   per room. What is older than the connection stays unanswered. An entry whose time Wave does not say is not answered (the station says so). For an
   agent without a connection record (its key only in the environment) the first start only notes where the inbox stands.
2. An item **wakes** the agent only if a **person of the company** wrote it (not an agent, not text of outside origin) and its room is one the agent
   **may write in** (Wave's `rooms` tool with `writable`). That includes rooms it is added to after the start; a room it is removed from no longer
   wakes it (the list is asked for again whenever a person's mention waits, and every 10 minutes while there are sessions). A mention in a room the agent can only **read** wakes nobody, since no
   answer could be posted there: `station status` counts such mentions of the last day ("1 seen, may not answer there"; a count, no text).
   `--rooms` is a voluntary restriction on top: an id, the exact name or short name, or the name without regard to capitals, spaces and hyphens when
   exactly one room matches that way. The names are turned into ids once at the start and only the ids count afterwards. Everything else is skipped,
   and the station says how many and why, never what.
3. For each room it continues that room's session: `claude -p <fixed text with ids> --resume <session>`. The first wake of a room starts a session,
   the next ones continue it. If Claude Code no longer has the session, one fresh run takes its place (fallback). A mention inside a **thread**
   belongs to the session of the room the thread is in: the station goes by the room id of the inbox entry only. Before a wake, the
   [limits](#limits-per-agent-and-per-claude-account) are looked at; what does not fit waits.
4. The run answers in Wave itself (tool `post`). A run that never got going (no turn at all) is tried once more; one that already worked and then hit a
   limit is not repeated (it may have answered). If a wake ends with an error or runs out of time, the station writes **one fixed line** into that room
   ("I could not finish ... Nothing was done. Mention me again") and moves on. A login problem, or a Claude Code that does not know a flag the station
   needs, stops the station instead (the mention is kept and asked for again once that is fixed).
5. After `--session-max-wakes` wakes (default 200) the room's session ends on purpose: the old session writes a short handover note into
   `notes/handover.md` in the room's folder, and the next wake starts a new session that reads it. If no fresh note comes (limit reached, the old
   session did not write it), the session simply goes on and the next wake tries again. A note is only asked for when the limits have room for two
   runs, the note and the wake; with a limit below 2 there is no handover.
6. An entry is woken for once: the station remembers the ids it has handled, so a page that is read again (because a room had to wait for a free
   slot) does not wake the same room twice. A room that waits is woken as soon as a slot is free.

One session per **room**, not one for everything: a shared session would carry what was said in a narrow room into answers in a wide one.

### When a room's session ends

- **The agent may no longer write in the room.** Once Wave's list of rooms says so, the session entry is dropped and never continued, also if the
  access comes back later: the next mention there starts a new session. Only a list that Wave has just sent counts; if Wave cannot be asked,
  nothing is dropped, and leaving a room out with `--rooms` drops nothing. Access that is taken away and given back between two looks at the list
  is not noticed.
- **30 days without a wake.** The session is not continued any more and the next mention starts a new one. No extra run is made for a handover
  note. A session file of an earlier version has no time of last use; its entries count from the first look of this version.

In both cases only the entry in `<agent>.sessions.json` goes. The room's folder and its files stay, and so does what Claude Code keeps about the
old session on this computer.

## What rooms share, and what they do not

**Shared** by all rooms of an agent:

- a `CLAUDE.md` in the working folder (or a folder above it): every room's session reads it. Put nothing there that not every room may know.
- the Claude account the runs use.
- the limits.

**Not shared:** the session (what was said and done in it) and the room's folder.

The folder boundary relies on Claude Code's restricted mode (`--restricted`) keeping a run's file tools inside the folder it was started in.
**This was not tested against a real Claude Code.** Claude Code's automatic memory, which its documentation says is shared by all folders of one
git repository, is turned off for every wake (`autoMemoryEnabled: false`); that it has this effect was not tested against a real Claude Code
either.

## Limits, per agent and per Claude account

| Limit | Default | Option |
|---|---|---|
| runs of one agent, all rooms together | 10 per hour, 50 in 24 hours | `--per-hour`, `--per-day` |
| runs of one Claude account, all agents on this computer together | 20 per hour | `--account-per-hour` |
| runs at the same moment on this computer, whatever the agent or account | **one** | |
| one run | 20 minutes, 40 turns | `--timeout-min`, `--max-turns` |

Every run counts for both: a wake, its second try, the fresh run after a lost session and the run that writes a handover note.

A limit that is reached never loses a mention, and neither does another agent's run going on. The mention stays in the inbox, mentions
that came after it wait behind it, and it is woken when a run fits. The running station says once why it waits and when the next wake fits.
The counts are in files, so they still hold after a restart.

**Which account.** The station asks `claude auth status`, with the same program and the same environment as a wake (without the agent's key). It
says so at the start and in `station status`, for example `runs on: Claude subscription pat@example.com` (the email address, else the
organisation's name). The name is never written into a file and never sent to Wave, and it is shown **only to a person who is looking**: on a
terminal, or in the menu. Through a pipe, into a file, in a service's log and in agent mode (an agent's key in `WAVE_AGENT_KEY` or given with
`--agent`/`--key-env`) the line reads `runs on: Claude subscription`. `station status` then starts no program at all, and it has no `--claude`
option (it is open to agents).

The running station writes down the short hash of organisation and email address it counts under, and nothing else about the account. `station
status` takes its numbers from that. If Claude Code is by now logged in differently, it says so and does not show that name as the station's.
When the status cannot be read, or it says neither organisation nor email address, the account counts as `unknown`, and all such agents on this
computer share one hourly limit.

**One run at a time** is counted for the whole computer, whatever the account: a station that cannot read its account can so never run beside
another agent of the same one. The hourly limit is counted per account. So a station that cannot read its account counts its hour under
`unknown`, apart from the others, until it can.

A time that lies in the future (the clock was set back) does not count against any limit.

"This computer" means the agents whose station uses the same state folder, that is, those of one user. Runs of the same account on another
computer, by another user, or started by hand are not counted. Each station applies its own numbers (`--account-per-hour`) to the shared count.

## What a wake can and cannot do

| | |
|---|---|
| Tools | Wave's tools (one MCP server, `wave`), and reading and changing files inside the working folder. **No shell, no web.** |
| How | `--restricted` and `--tools Read,Write,Edit,Glob,Grep` (only the file tools exist; Claude Code 2.1.259 or newer, which the station checks before it starts), `--strict-mcp-config` with a file that names the key variable, `--permission-mode dontAsk --permission-prompts none`, `--allowedTools`/`--disallowedTools`, `--max-turns`, `--max-budget-usd`. **Settings and hooks:** `--restricted` ignores the user, project and local settings files, `--settings '{"disableAllHooks":true,"autoMemoryEnabled":false}'` says no hook runs and no automatic memory is kept, writes to `.claude/`, `.mcp.json` and `CLAUDE.local.md` are denied, a room folder (or any folder above it up to the working folder) that carries one of them is not woken, and whatever of that kind a wake wrote is removed after it (a hook written in one wake would run as a shell command with the key in its environment on the next resume) |
| Folder | The agent's own folder (`--workdir`, default `~/wave-agents/<agent>`) and, inside it, **one folder per room** (`rooms/<room>`): a wake runs in its room's folder and sees only that one, so what one room's session writes is not in reach of another room's. Shared instructions go into a `CLAUDE.md` of the parent folder (Claude Code reads parent folders too). Refused: your home folder, the folders that hold keys or logins (`~/.config`, `~/.local`, `~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.docker`, `~/.claude`, the state folder), a path with `..`, a link that leads to one of them or out of the folder; places are compared by their real place, and checked again before every wake |
| Prompt | A fixed text with ids. **The text of a message never goes into a command.** The run reads it through Wave's tools, where text from outside the company comes wrapped |
| Environment | Only what the program needs to find its login and its network, plus `WAVE_AGENT_KEY`. Other keys, tokens and cloud credentials of the user stay out |
| Time | 20 minutes per wake (`--timeout-min`), then the run is asked to end (on Linux and macOS its whole process group; on Windows the program of the run), and after 30 seconds ended for good together with everything it started. Whatever a run leaves behind (in its group, on Windows in its job) is ended with it |
| Limits | 40 turns, 2 USD (an estimate by Claude Code; it can be exceeded), 10 wakes per hour and 50 per day per agent, 20 per hour per Claude account, one run at a time on the computer ([more](#limits-per-agent-and-per-claude-account)), and **one station per agent** (a lock file in the state folder; a second `station run` for the same agent is refused) |
| Stop | `stonewave agent station pause` (no new wake; a running one finishes), `resume`. Ctrl-C or SIGTERM (Linux, macOS) also ends a wake that is going, then the station stops; the mention it was working on stays and is picked up on the next start. On Windows Ctrl-C (or Ctrl-Break) does the same: the run gets it from the console too, and the station ends in order. Closing the window ends everything at once; the lock is then free all the same |

Why `--restricted` and not just `--allowedTools`: Claude Code runs a set of read-only commands (`cat`, `ls`, `git` ...) in every permission mode, so a run
could `cat` the key file. And why a strict MCP file: `claude -p` loads a project's `.mcp.json` without asking, and `${WAVE_AGENT_KEY}` is expanded in server
addresses and headers; a folder could bring a server that sends the key somewhere else.

**The working folder is where the agent takes instructions from.** Claude Code reads a `CLAUDE.md` there. The station warns when one is present; use a
folder you trust.

## Running it

```bash
# look first: the exact command of a wake, the folder, the limits. Starts nothing, asks nobody.
stonewave agent station run --agent <name> --dry-run

stonewave agent station run --agent <name>                        # stays running; Ctrl-C stops it
stonewave agent station run --agent <name> --rooms "Team room, Company room"   # only these rooms
stonewave agent station status --agent <name>                      # account, what is left of the limits, sessions
stonewave agent station pause --agent <name>                      # and `resume`
```

`--agent` takes the agent's short name or the name Wave shows (when only one connected agent has it). It can be left out when exactly one agent
was connected here with `stonewave agent connect`. The key then comes from that agent's key file.
The menu (`stonewave` on a terminal, see [menu.md](menu.md)) lists what is installed and connected and starts these commands.

### The key without a file (a server with a secret store)

```bash
<secret-store command that runs a program with secrets in its environment> -- \
  stonewave agent station run --agent demo \
    --wave https://<wave api> --key-env MY_AGENT_KEY \
    --workdir /home/<user>/demo-station/work
```

For an agent connected on this computer the station uses the recorded address, and `--wave` can only repeat it. It says where Wave is for a key that
was never connected here.

`--key-env NAME` reads the key from the environment variable `NAME` of the station's own process and never writes it to a disk. The station then hands
the run only its own copy under the name `WAVE_AGENT_KEY`.

### Keeping it running

A user service, as the same user that is logged in to Claude Code (no root). Linux, `~/.config/systemd/user/stonewave-station-demo.service`:

```ini
[Unit]
Description=Stonewave station for the Wave agent demo
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
Restart=on-failure
RestartSec=30
ExecStart=/usr/bin/env <secret-store command> -- /usr/local/bin/stonewave agent station run --agent demo --wave https://<wave api> --key-env MY_AGENT_KEY --workdir %h/demo-station/work

[Install]
WantedBy=default.target
```

then `systemctl --user daemon-reload && systemctl --user enable --now stonewave-station-demo`, and `loginctl enable-linger <user>` to keep it running
while nobody is logged in (the station never does that for you). How the secret-store command signs in on that server is the existing setup there; the station
only needs the variable.

`stonewave agent connect` does not install a service that runs the station: the wake service it offers only writes lines into a log file. The
menu does (Linux: a systemd user unit; macOS: a launchd agent; [menu.md](menu.md)): it shows the file first and writes the same options as above.

## Files

All in the same private folders as the key (`~/.config/wave`, `~/.local/state/wave`; Windows `%LOCALAPPDATA%\wave`), mode 0600:

| File | Holds |
|---|---|
| `<agent>.station.json` | the inbox position, the times of the wakes of the last day (for the limits), the limits the station was started with and the hash of the account it ran on (for `station status`), the ids of the entries already woken for (so a page that is read again does not wake twice) and of those that got their second try, the ids of the last day's mentions in rooms the agent may only read, the working folders used and the folders the station made (paths) |
| `<agent>.sessions.json` | per room: session id, number of wakes, handover note path, time of the last wake. **No text.** |
| `_account-<hash>.ledger` | the times of the runs of the last hour of one Claude account, over all agents. No name (an agent's name never starts with `_`) |
| `_account.lock` | locked at the system while a run of any agent is going; the empty file stays |
| `<agent>.mcp.json` | the MCP file of a wake: the address and the *name* of the key variable. **No key** |
| `<agent>.runs.log` | one line per run: time, room, how it ended, seconds, turns, estimated cost. **No text** |
| `<agent>.station.paused` | exists while paused |
| `<agent>.station.lock` | held by the running station (locked at the system, so it is free again however the station ends) and removed when it ends; holds the process id |
| `<agent>.station.child` | the process id of the wake that is going; a new station refuses to start while that process is still alive |

`stonewave agent disconnect` removes these files of the agent (and its profile), and refuses while its station runs. In the working
folder it removes no file at all: the station writes none there, so whatever is in it was written by the agent's runs or by someone else. It
offers to remove only folders that the station itself created, recorded, and that are empty now (default No; kept with `--yes` or without a
terminal). A folder that was there before, a link or junction, and a folder another agent works in are never removed. The working folder that
stays and Claude Code's session history are named, so you can delete them yourself. A station of an earlier version recorded nothing: then
nothing in the folder is touched. The entry `wave` stays in the
engine while another agent on this computer uses the same program.

A station service set up by the menu is not removed by the command `disconnect`. The menu's own "disconnect" stops that service first (and starts
it again if disconnecting fails), then removes it.

## What was tested, and what was not

Tested (`cargo test`; the Linux row also ran in a throw-away WSL as a normal user):

- the command of a wake (flags, no command tools, no key in any argument), the environment of a run, the time limit with children, the cap on output;
- who wakes (person yes; agent, outside text, other rooms, ids that are not plain: no), the first start, sessions per room, the fallback, limits, pause,
  rotation with a handover note, a refused key, an unreachable Wave;
- that a second room neither resumes the first one's session nor runs in its folder, sessions dropped for lost access and after 30 days, both limits
  keeping the mention (also across a restart and across two agents), an account lock held elsewhere, an account that cannot be read;
- the whole thing with the real binary, the real `curl`, a small Wave on the loopback address and a **stand-in for Claude Code** (a shell script
  that records how it was started): `tests/station_e2e.rs`, Unix only.

**Not tested, and not claimed:**

- **Not run against a real Claude Code and a real Wave.** The flags were checked against Claude Code 2.1.321's `--help` and the documentation only. In
  particular unverified: that `--restricted` together with `--mcp-config` and `--resume` behaves as documented, that a wake's `--allowedTools` entry
  `mcp__wave` admits Wave's tools, that `--restricted` still finds a subscription login, and that `${WAVE_AGENT_KEY}` is expanded inside a file given with
  `--mcp-config`. The first real run on a real machine decides these. The same holds for what `claude auth status` prints (the station reads it as
  the documentation describes it; tests use a stand-in).
- macOS and Windows: the station builds and its unit tests pass on Windows; the process-ending code on Windows (one job object per run) is tested with stand-in programs, and every
  wake on macOS has not run.
- The live line to Wave's doorbell (a wake in about a second instead of up to 15): slice 2.
- Codex, Grok, Gemini: slice 2.
- Commands for a wake (git, tests), the key proxy and a separate user or sandbox: slice 3. Until then a wake cannot run a command at all.

## Known limits of slice 1

- **At least once, not exactly once.** A mention whose wake was interrupted (the station was stopped, or a login problem stopped it) is woken again after the
  restart; the run may already have posted before it was interrupted. A mention that was woken for is remembered by its id (the last 300), so removing a
  mention and adding it back right away is not woken again.
- A folder that is not acceptable at wake time (for example a link that leads out of the working folder, brought by a cloned repository) stops only that
  room: the station writes one note into the room and goes on.
- The folder check is a deny-list of places that hold keys or logins (home, `~/.config`, `~/.ssh`, `~/.aws`, ...), not a list of places that are allowed.
  It is written for Linux; folders such as macOS `Library` and Windows `AppData` are guarded by name, other places are not.
- The lock is one file that the running station keeps locked at the system. A lock left behind by a station that is gone is taken over at once. A lock
  written by an earlier version of this program holds only a process id: it counts while that process exists and is this program. On Linux and macOS a
  new station also refuses to start while a wake left behind by a killed station is still running (it ends nothing itself: you decide); on Windows a wake ends
  together with its station, however the station ends.
- A mention in a room the agent may only read is never answered.
- The lock for "one run at a time" is held by the station. On Linux and macOS a run left behind by a killed station does not hold it, so another agent can start meanwhile.
- Agents do not take turns by any rule: whoever looks first when the computer is free runs next.

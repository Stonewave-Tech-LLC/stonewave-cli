# `--json`: the rule for machine-readable output

Agents and scripts read `--json`. People read the screens. So `--json` is a contract: a reader written today must still work after the next
release. This page is the rule for **every new** `--json` output, and says honestly which of today's outputs already follow it.

## The rule

1. **One object.** Exactly one JSON object on stdout, on one line, then a newline. Never an array at the top, never several objects, never text
   around it. Everything else (progress, warnings, errors) goes to stderr or is a field in the object.
2. **No colours, no cursor codes.** Nothing in the output depends on whether stdout is a terminal. `NO_COLOR`, `TERM` and the terminal width do
   not change it.
3. **No secrets.** No key, token, password or device code. A key may only be described (that it exists, when it expires),
   never shown. Text taken from the machine or the network is cleaned and cut before it goes in.
4. **A `schema` field.** `"schema": "stonewave.<area>/<n>"`, for example `stonewave.health/1`. `<area>` is the area of the tool (`health`, `status`,
   `agent`, ...), `<n>` a whole number starting at 1.
5. **An exit code that means something.** `0` when the command did its job and the report could be made. Say in the command's help what `1` means
   (a finding to act on, as `doctor --health` does for `high` and `critical`; or that the command itself failed). `2` is a wrong command line. `4` is "not for this
   machine" (the server commands on a Windows PC or a Mac, except `doctor`, `status`, `connect`, `revoke`, `server logs` and `server updates` on a Windows PC, which run there; `doctor --health`, `setup`, `agent-shell` and `revoke --device` stay `4` there): the object then says `"applicable": false`, `"reason"`, `"os"` and a `"message"`; on Linux
   the server commands' objects say `"applicable": true`. A
   command never exits `0` after printing something that is not the object described here.
6. **Breaking changes get a new number.** Adding a field is not breaking: readers must ignore fields they do not know. Removing or renaming a field,
   changing a type or a meaning, or changing what an exit code says is breaking: the schema becomes `stonewave.<area>/2`. While a reader may still
   depend on `/1`, `/1` stays available (for example behind its own flag), and the change is written in the release notes.
7. **What could not be read is said, never guessed.** A field that could not be collected says so (`null`, a `"readable": false`, or a list of what
   was not collected with the reason), instead of looking like "fine".
8. **A test per output** that runs the real binary, parses stdout as one JSON object, checks the schema and the field names, checks that the output has
   no escape codes, and checks the exit code.
9. **The language does not matter.** The text for people is German by default and English with the global `--lang en`; the JSON is the same
   in both: no key and no value changes with `--lang`. German sentences that are already in a JSON object (`*_de` fields, the `message` of
   `"applicable": false`, the `reason` of a log source, the `error` of `update --check --json`) stay German; the English sentences that are
   already in a JSON object (`warnings` and `remote.error` of `agent status --json`, its `reason`) stay English. `tests/lang.rs` checks this for
   `doctor`, `status`, `server updates`, `server logs` and `agent status`; `src/agent/flow_tests.rs` for a connected agent.

## The pattern: `stonewave.health/1`

`stonewave doctor --health --json` (`src/health_checks.rs`) is the model for new outputs:

- one object with `schema`, `stonewave` (the program's version), `host`, `ts` (seconds since the epoch) and a `summary` an agent can read first
  (`highest`, counts per severity, how many checks were not fully collected);
- the details as a list of `checks`, each with its own findings and a list `not_collected` (what, why, what would be needed);
- an exit code that means something: `1` when a finding is `high` or `critical`, otherwise `0`; gaps do not change it, they are in the report.

## Where today's outputs stand

| Output | `schema` | One object, no colours, no secrets | Exit code | Follows the rule? |
|---|---|---|---|---|
| `doctor --health --json` | `stonewave.health/1` | yes | `1` for `high`/`critical`, else `0` | yes, this is the pattern |
| `server updates --json` | `stonewave.updates/1` | yes | `1` when a finding is `high` (security updates), else `0`; on a Windows PC always `0` when the report could be made, with `"os": "windows"` added (see below); `4` on a Mac or any other machine that is not a Linux server or a Windows PC | yes |
| `server logs --json` | `stonewave.logs/1` | yes (a person's own read; the agent's `agent-shell logs` and a Windows PC black out secrets) | `0` also when the journal may not be read (that is `readable: false` with a `reason`) or a PC has no log file yet; `2` is a wrong command line (or a service name a PC does not have); `4` on a Mac or any other machine that is not a Linux server or a Windows PC; on a Windows PC the same, with `"os": "windows"` added (see below) | yes |
| `status --json` | no | yes (`status_json.rs` tests it) | `0` whenever the report could be made, whatever the state; non-zero only when the command itself failed; on a Windows PC the same, with the state of the PC and `"os": "windows"` added (see below); `4` on a Mac or any other machine that is not a Linux server or a Windows PC (`{"applicable": false, "reason": "not_linux", ...}`, rule 5) | partly: **no `schema` field yet** |
| `doctor --json` | no | yes | `0` when no check failed, `1` otherwise; on a Windows PC the same, with the checks of a PC and `"os": "windows"` added (see below); `4` on a Mac or any other machine that is not a Linux server or a Windows PC (`{"applicable": false, "reason": "not_linux", ...}`, rule 5) | partly: **no `schema` field yet** |
| `agent status --json` | no | yes | always `0`; "not connected" is `"connected": false` with a `reason` | partly: **no `schema` field yet** |
| `update --check --json` | `stonewave.update/1` | yes | `0` up to date (also when this program is newer), `1` a newer release exists, `3` it could not be checked (the object says why: `checked: false`, `error`); `2` is a wrong command line | yes |
| `whoami --json` | `stonewave.whoami/1` | yes: `person` {id, name, role}, `company` {id, name, slug}, `expires_at`; no email, no token | `0` when Wave answered; `1` with nothing on stdout and one German sentence on stderr when nobody is signed in or Wave refused | yes |
| `company show --json` | `stonewave.company/1` | yes: `id`, `name`, `slug`, `member_count`, `modules`, `units` [{id, name, parent_id}] | the same as `whoami --json` | yes |
| `fleet --json` | `stonewave.fleet/1` | yes: `agents` [{id, name, kind (`wave`, `own`, `hosted`), `presence` {state, last_active_at} as Wave computed it, `last_session_at`, `working_on` {room_name, label} or null}], `approvals` {open, items [{id, title, url}]}; no token | the same as `whoami --json`; a Wave server without the fleet routes gives exit `1`, nothing on stdout and one German sentence on stderr | yes |

`update --check --json` (`src/update.rs`): `current` and `latest` are `{version, commit}` (`latest` is `null` when the manifest could not be read), `update_available`, `relation` (`current`, `newer_available`, `ahead`, `other_build`: the same version from another commit, an own build; `update_available` is false then),
`checked`, `error`, `target` and `replace_allowed` (false on a server install, where `install.sh` replaces). The command line `update --json` without `--check` is refused (2).

`server updates --json` (`src/updates.rs`): `updates` and `reboot` each with `collection`, `data` and `not_collected` (the same `data` objects as the checks of the same name in `stonewave.health/1`), `findings` (the `updates:*` and `reboot:*` findings of `doctor --health`, word for word), `commands` (what an administrator would type; `run_by_stonewave` is always `false`), `installs_nothing: true` and `highest`.

`server updates --json` on a Windows PC (`src/pc_updates.rs`) is the same object, field by field where a field means the same (`schema` `stonewave.updates/1`, `applicable: true`, `stonewave`, `host`, `ts`, `installs_nothing: true`, `updates`, `reboot`, `findings`, `commands`, `highest`), plus `"os": "windows"`. What a PC does not have is said by rule 7: `updates` is `{"collection": "not_collected", "data": {}, "not_collected": [{"what": "windows_update", "reason": "...", "needs": null}]}` (English sentence: Windows Update looks after the updates; this program does not read what is pending). `reboot` is `{"collection": "collected", "data": {"required": true|false}, "not_collected": []}`, or `not_collected` with `data` `{}` when Windows did not say; `data` has no `packages` on a PC. `findings` holds one `reboot:required` (severity `medium`) when a restart is needed, else it is empty; `commands` is always `[]` (no command for an administrator is suggested). There is no `root` field on a PC. The exit code is `0` whenever the report could be made (a restart that is needed is a hint, not a failure); a Mac and any other system that is not Linux or Windows still exit `4`. A reader that handles both systems branches on `os` (absent on Linux). The same bytes come out in German and in English.

`doctor --json` on a Windows PC (`src/pc_doctor.rs`) is the object of the Linux doctor, field for field (`host`, `passed`, `checks` as a list of `id`, `level` and `detail`, `applicable: true`), plus `"os": "windows"`. The checks are `os`, `arch`, `curl`, `outbound`, `disk`, `connected` and `task` (the background task of the PC; a PC has no `root`, `systemd`, `openssh`, `clock`, `firewall` or `existing`). `level` is `ok`, `warn`, `fail` or `info`; `passed` is false and the exit code is `1` only when a check is `fail`. `detail` is English in both languages, and the object carries no secrets and no path of the user's profile. On Linux the object is unchanged and has no `os` field. On a Mac the command still exits `4`.

`status --json` on a Windows PC (`src/pc_status.rs`) is the object of the Linux status, field by field where a field means the same: `applicable: true`, `stonewave`, `ts`, `readable`, `set_up` (the PC is connected: `server.json` is there), `connected` (the line is up **and** the background part reported lately), `access_revoked` (Wave cut the PC off), `server` (`name`, `company`), `line` (`state`, `detail`, `ts`, `age_s`, as the daemon wrote them; after `stonewave revoke` on the PC `state` is `stopped` and `reason` is `revoked_local`, and `access_revoked` is `true`: the user ended the line, Wave did not), `daemon` (the background task in the words of `systemctl is-active`: `active`, `inactive`, `missing`, `unknown`; `null` when the PC is not connected) and `health` (rebuilt field by field, as on Linux), plus `"os": "windows"` and `task` (`{"name": "Stonewave-PC", "state": "running|not_running|missing|unknown"}`). **A reader that handles both systems must branch on `os` (absent on Linux, `"windows"` on a PC) or on `agent_ssh.collected` (absent on Linux, `false` on a PC)** before it reads `agent_ssh`. What a PC does not have is said by rule 7, never faked: `agent_ssh` and `trusted_devices` are `{"collected": false, "reason": "..."}` (English sentence). On Linux the number of trusted admin devices is `agent_ssh.trusted_devices` (inside `agent_ssh`); on a PC `trusted_devices` is a field of its own at the top level, and it only says "not collected" (it is never `0`). **`daemon` and `task`:** on a PC `daemon` is derived from `task.state` (`running` is `active`, `not_running` is `inactive`) so that the field of the Linux object is not missing, but the two are not the same thing as on Linux: `connected` can be `true` while `daemon` is `"missing"` (the task was deleted while the background part still runs until you sign out). **`task.state` is the exact truth on a PC;** read it, not `daemon`. `connected` itself rests on what the background part wrote lately (at most 150 seconds ago), and the metrics `load1` and `updates` of `health` are `null`. `line.detail` and the checks' `detail` are English as the daemon wrote them in both languages; the German of the screen is not in the JSON. No key, no token, no path of the profile. On Linux the object is unchanged and has no `os` field. `status` has no `schema` field yet on any system: adding one is its own change, so the Windows object has none either, and a reader that ignores unknown fields reads both. On a Mac the command still exits `4`.

`server logs --json` (`src/logs.rs`): `scope` (`system`, `unit:<name>`, or `own-service` for the agent), `since`, `errors_only`, `max_lines`, `secrets_blacked_out` and `sources[]`, each with `id`, `kind` (`journal` or `file`), `readable`, `reason` (German sentence, when not readable), `note`, `line_count`, `redacted_lines` and `lines`. The agent gets the same object inside `{"ts":…,"logs":{…}}` from `agent-shell logs`.

`server logs --json` on a Windows PC (`src/pc_logs.rs`) is the same object with the same field names, plus `"os": "windows"` (absent on Linux). The sources are `journal` (`kind` `journal`, always `readable: false`, with the German reason that Windows has no journal: rule 7), then `stonewaved.log` and `audit.jsonl` (`kind` `file`; `stonewaved.log` joins `stonewaved.log.old` when the window reaches back that far). With a service name (`stonewaved` or `audit`; any other name is a wrong command line, exit `2`) the scope is `unit:<name>` and only that file is a source. A file that is not there yet is `readable: true`, `line_count: 0` and `note: "Die Datei gibt es noch nicht."`; with no file at all the command still exits `0`. **`secrets_blacked_out` is `true` on a PC**: every line goes through the same redaction as the agent's read on Linux before the window is cut, and `journal_note` names why there is no journal. `--since`, `--errors` and `max_lines` are as on Linux (`--errors` keeps the lines that look like errors and, in `audit.jsonl`, the steps with `"result": "attention"`). A Mac and any other system that is not Linux or Windows still exit `4`. The same bytes come out in German and in English.

None of these three outputs is changed by the page you are reading: adding a `schema` field to them comes with its own change and its own review,
because readers exist. Until then they stay as they are, and are described only in the README.

## For a new `--json`

Start from the rule above and from `stonewave.health/1`. A new area is also shown as plain text with `--plain` (the same areas, nothing asked), so a
person and an agent see the same facts. Name the area in the schema after what the output is about, not after the command that happens to print it.

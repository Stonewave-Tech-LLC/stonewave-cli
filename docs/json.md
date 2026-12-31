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
   machine" (the server commands on a Windows PC or a Mac, except `doctor` on both, and `status`, `connect`, `revoke`, `server logs` and `server updates` on a Windows PC, which run there; `doctor --health`, `setup`, `agent-shell` and `revoke --device` stay `4` there): the object then says `"applicable": false`, `"reason"`, `"os"` and a `"message"`; on Linux
   the server commands' objects say `"applicable": true`. `4` is also what an agent key gets for a command that is not for it (see "Agent mode" below): the object then says `"applicable": false` and a `"reason"`. A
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
| `server services --json` | `stonewave.services/1` | yes: only names, ids, versions, states and ports (no paths, no environment values, no config contents) | `0` when the unit list could be read, also when parts of the report are listed under `not_collected`; `1` when not even the systemd units could be listed; `4` on anything that is not a Linux server (also a Windows PC: there is no PC variant) | yes |
| `module list --json` | `stonewave.module_list/1` | yes: the modules built into this program | `0`; runs on every system | yes |
| `module check <module> --json` | `stonewave.module_check/1` | yes: only fixed sentences, never a file content or command output | `0` whenever the check ran, whatever the steps say (read `summary`); `2` for an unknown module or a bad parameter; `4` on anything that is not a Linux server | yes |
| `module plan <module> --json` | `stonewave.module_plan/1` | yes: a generated secret is only described, never shown | `0` when the plan could be made; `2` for an unknown module, a bad or missing parameter; `4` on anything that is not a Linux server | yes |
| `module apply <module> --json` | `stonewave.module_apply/1` | yes: fixed sentences, and for a failed command its exit code and the last lines of its error output (cleaned and cut); never a secret | `0` applied or nothing to change, also for `--dry-run`; `1` a step failed or a step is not in the wanted state afterwards; `2` a wrong command line, a bad parameter or no `--plan-hash`; `3` the plan on this machine does not have the given hash (nothing changed); `4` not root (`"applicable": false`, `"reason": "needs_root"`) or not a Linux server | yes |
| `module remove <module> --json` | `stonewave.module_remove/1` | yes: as for `module apply` | `0` removed, or nothing to remove; `1` a step failed (what is left stays in the state file); `2`, `3`, `4` as for `module apply`, except that `--dry-run` needs root too (it has to read the state folder, which only root can enter) | yes |
| `server logs --json` | `stonewave.logs/1` | yes (a person's own read; the agent's `agent-shell logs` and a Windows PC black out secrets) | `0` also when the journal may not be read (that is `readable: false` with a `reason`) or a PC has no log file yet; `2` is a wrong command line (or a service name a PC does not have); `4` on a Mac or any other machine that is not a Linux server or a Windows PC; on a Windows PC the same, with `"os": "windows"` added (see below) | yes |
| `status --json` | `stonewave.status/1` | yes (`status_json.rs` tests it) | `0` whenever the report could be made, whatever the state; non-zero only when the command itself failed; on a Windows PC the same, with the state of the PC and `"os": "windows"` added (see below); `4` on a Mac or any other machine that is not a Linux server or a Windows PC (`{"applicable": false, "reason": "not_linux", ...}`, rule 5) | yes |
| `doctor --json` | `stonewave.doctor/1` | yes | `0` when no check failed, `1` otherwise; on a Windows PC and a Mac the same, with their checks and `"os": "windows"` or `"macos"` added (see below); `4` on a machine that is none of the three (`{"applicable": false, "reason": "not_linux", ...}`, rule 5) | yes |
| `agent status --json` | `stonewave.agent-status/1` | yes | always `0`; "not connected" is `"connected": false` with a `reason` | yes |
| `actions --json` | `stonewave.actions/1` | yes: a static table, no machine data except the system's name | always `0`; `2` is a wrong command line (an unknown `--area`) | yes |
| `update --check --json` | `stonewave.update/1` | yes | `0` up to date (also when this program is newer), `1` a newer release exists, `3` it could not be checked (the object says why: `checked: false`, `error`); `2` is a wrong command line | yes |
| `whoami --json` | `stonewave.whoami/1` | yes: `person` {id, name, role}, `company` {id, name, slug}, `expires_at`; no email, no token | `0` when Wave answered; `1` with nothing on stdout and one German sentence on stderr when nobody is signed in or Wave refused | yes |
| `company show --json` | `stonewave.company/1` | yes: `id`, `name`, `slug`, `member_count`, `modules`, `units` [{id, name, parent_id}] | the same as `whoami --json` | yes |
| `fleet --json` | `stonewave.fleet/1` | yes: `agents` [{id, name, kind (`wave`, `own`, `hosted`), `presence` {state, last_active_at} as Wave computed it, `last_session_at`, `working_on` {room_name, label} or null}], `approvals` {open, items [{id, title, url}]}; no token | the same as `whoami --json`; a Wave server without the fleet routes gives exit `1`, nothing on stdout and one German sentence on stderr | yes |
| `account --json` | `stonewave.account/1` | yes: `person` {name}, `company` {id, name}, `plan` (the plan id of the account), `subscription` (`null` without an active one, else {`plan_id`, `name` {de, en}, `status`, `started_at`, `renews_at`, `cancel_at_period_end`, `valid_until`, `grace_until`}), `portal_url`; no email, no account id, no token. `valid_until` is the end of what is paid or granted (a cancelled plan, one given by hand, or the end of the grace time after a failed payment) and `null` while the plan renews; every text from the account is cleaned of control characters | `0` when the account answered; `1` with nothing on stdout and one calm sentence on stderr (German, English with `--lang en`) when nobody is signed in, the sign-in is no longer valid, the person left the company (`not_member`), the sign-in is not the person's read-only one (`wrong_role`), the account cannot be reached, or it answered in a shape this version does not know (update the CLI); `4` in agent mode: for people only | yes |

`update --check --json` (`src/update.rs`): `current` and `latest` are `{version, commit}` (`latest` is `null` when the manifest could not be read), `update_available`, `relation` (`current`, `newer_available`, `ahead`, `other_build`: the same version from another commit, an own build; `update_available` is false then),
`checked`, `error`, `target` and `replace_allowed` (false on a server install, where `install.sh` replaces). The command line `update --json` without `--check` is refused (2).

`server updates --json` (`src/updates.rs`): `updates` and `reboot` each with `collection`, `data` and `not_collected` (the same `data` objects as the checks of the same name in `stonewave.health/1`), `findings` (the `updates:*` and `reboot:*` findings of `doctor --health`, word for word), `commands` (what an administrator would type; `run_by_stonewave` is always `false`), `installs_nothing: true` and `highest`.

`server updates --json` on a Windows PC (`src/pc_updates.rs`) is the same object, field by field where a field means the same (`schema` `stonewave.updates/1`, `applicable: true`, `stonewave`, `host`, `ts`, `installs_nothing: true`, `updates`, `reboot`, `findings`, `commands`, `highest`), plus `"os": "windows"`. What a PC does not have is said by rule 7: `updates` is `{"collection": "not_collected", "data": {}, "not_collected": [{"what": "windows_update", "reason": "...", "needs": null}]}` (English sentence: Windows Update looks after the updates; this program does not read what is pending). `reboot` is `{"collection": "collected", "data": {"required": true|false}, "not_collected": []}`, or `not_collected` with `data` `{}` when Windows did not say; `data` has no `packages` on a PC. `findings` holds one `reboot:required` (severity `medium`) when a restart is needed, else it is empty; `commands` is always `[]` (no command for an administrator is suggested). There is no `root` field on a PC. The exit code is `0` whenever the report could be made (a restart that is needed is a hint, not a failure); a Mac and any other system that is not Linux or Windows still exit `4`. A reader that handles both systems branches on `os` (absent on Linux). The same bytes come out in German and in English.

`doctor --json` (`src/checkup.rs`) is one object on a Linux server, a Windows PC and a Mac: `schema`, `host`, `passed`, `checks`, `applicable: true`, plus `"os": "windows"` or `"macos"` (a Linux object has no `os` field). `passed` is false and the exit code is `1` only when a check is `fail`. Every check has `id`, `level` (`ok`, `warn`, `fail` or `info`) and `detail` (one short English text, in both languages), as before, and:

| field | meaning |
|---|---|
| `group` | `machine`, `connection`, `agents` or `cli`; the checks come in that order |
| `unknown` | `true` when it could not be found out; such a check is never `ok`. Absent otherwise |
| `code` | a stable name for what was found, for example `disk_low` or `agent_key_refused` (not on every check) |
| `problem`, `help` | only on `warn` and `fail`: one English sentence each, what is wrong and what helps (`agent_program_missing` says what is wrong in two short ones) |
| `facts` | the values behind `code`, for example `{"free_mb": 22528, "total_mb": 953000, "volume": "C:"}`. Absent when there are none |

Look a check up by its `id`, not by its place in the list; new checks may be added. The ids:

- **machine**: `os`, `arch`, `disk`, `reboot_required`, `clock`; on a PC also `curl`; on a server also `root`, `systemd`, `openssh`, `firewall`. `disk` is `fail` below 5 GB free, `warn` below 10 % of the volume or 50 GB (whichever is smaller).
- **connection**: `outbound`, `account` (the Stonewave sign-in; no names), `wave`; on a PC also `connected` and `task` (the background task of the PC).
- **agents**: `agent_claude_code`, `agent_codex`, `agent_grok` (`facts`: `program`, `installed`, `signed_in` as `true`, `false` or `null` for unknown, `connected` with the names of the connected agents), one `wave_agent:<name>` per connected agent (`facts`: `agent`, `engine`, `key` (`accepted`, `refused`, `missing`, `unreadable`, `unknown`), `days_left`, `wake_service`, `last_wake_age_s` or `null`, `program_missing` (the agent's engine, `node` for the program of its wake service, or `null`), `program_unknown` and `wakes_by_itself` as `true` or `false`), or one `wave_agents` when there is none or they cannot be looked at.
- **cli**: `cli_version`, `cli_path`; on a server also `existing`.

The object carries no secrets and no path of the user's profile.

`status --json` on a Windows PC (`src/pc_status.rs`) is the object of the Linux status, field by field where a field means the same: `applicable: true`, `stonewave`, `ts`, `readable`, `set_up` (the PC is connected: `server.json` is there), `connected` (the line is up **and** the background part reported lately), `access_revoked` (Wave cut the PC off), `server` (`name`, `company`), `line` (`state`, `detail`, `ts`, `age_s`, as the daemon wrote them; after `stonewave revoke` on the PC `state` is `stopped` and `reason` is `revoked_local`, and `access_revoked` is `true`: the user ended the line, Wave did not), `daemon` (the background task in the words of `systemctl is-active`: `active`, `inactive`, `missing`, `unknown`; `null` when the PC is not connected) and `health` (rebuilt field by field, as on Linux), plus `"os": "windows"` and `task` (`{"name": "Stonewave-PC", "state": "running|not_running|missing|unknown"}`). **A reader that handles both systems must branch on `os` (absent on Linux, `"windows"` on a PC) or on `agent_ssh.collected` (absent on Linux, `false` on a PC)** before it reads `agent_ssh`. What a PC does not have is said by rule 7, never faked: `agent_ssh` and `trusted_devices` are `{"collected": false, "reason": "..."}` (English sentence). On Linux the number of trusted admin devices is `agent_ssh.trusted_devices` (inside `agent_ssh`), and on a server set up without agent SSH (`setup --no-agent-ssh`) `agent_ssh.state` is `off` and `agent_ssh.address` is `null`; on a PC `trusted_devices` is a field of its own at the top level, and it only says "not collected" (it is never `0`). **`daemon` and `task`:** on a PC `daemon` is derived from `task.state` (`running` is `active`, `not_running` is `inactive`) so that the field of the Linux object is not missing, but the two are not the same thing as on Linux: `connected` can be `true` while `daemon` is `"missing"` (the task was deleted while the background part still runs until you sign out). **`task.state` is the exact truth on a PC;** read it, not `daemon`. `connected` itself rests on what the background part wrote lately (at most 150 seconds ago), and the metrics `load1` and `updates` of `health` are `null`. `line.detail` and the checks' `detail` are English as the daemon wrote them in both languages; the German of the screen is not in the JSON. No key, no token, no path of the profile. On Linux the object is unchanged and has no `os` field. `status` has `"schema": "stonewave.status/1"` on every system, the Windows object too. On a Mac the command still exits `4`.

`server logs --json` (`src/logs.rs`): `scope` (`system`, `unit:<name>`, or `own-service` for the agent), `since`, `errors_only`, `max_lines`, `secrets_blacked_out` and `sources[]`, each with `id`, `kind` (`journal` or `file`), `readable`, `reason` (German sentence, when not readable), `note`, `line_count`, `redacted_lines` and `lines`. The agent gets the same object inside `{"ts":…,"logs":{…}}` from `agent-shell logs`.

`server logs --json` on a Windows PC (`src/pc_logs.rs`) is the same object with the same field names, plus `"os": "windows"` (absent on Linux). The sources are `journal` (`kind` `journal`, always `readable: false`, with the German reason that Windows has no journal: rule 7), then `stonewaved.log` and `audit.jsonl` (`kind` `file`; `stonewaved.log` joins `stonewaved.log.old` when the window reaches back that far). With a service name (`stonewaved` or `audit`; any other name is a wrong command line, exit `2`) the scope is `unit:<name>` and only that file is a source. A file that is not there yet is `readable: true`, `line_count: 0` and `note: "Die Datei gibt es noch nicht."`; with no file at all the command still exits `0`. **`secrets_blacked_out` is `true` on a PC**: every line goes through the same redaction as the agent's read on Linux before the window is cut, and `journal_note` names why there is no journal. `--since`, `--errors` and `max_lines` are as on Linux (`--errors` keeps the lines that look like errors and, in `audit.jsonl`, the steps with `"result": "attention"`). A Mac and any other system that is not Linux or Windows still exit `4`. The same bytes come out in German and in English.

### `stonewave.services/1`: what runs on a server

`server services --json` (`src/services.rs`) is read only. It looks at four things: the names and states of systemd units, the listening ports of `ss -ltnH` (as root `ss -ltnpH`, to map a port to its process), one fixed version command per product, and, when Docker runs, one `docker ps -a --format` with a fixed template (container name, image, state and the labels `service`, `role`, `destination`, `com.docker.compose.project`, `com.docker.compose.service`, and how long ago it was made). It never uses `docker inspect`, environment values, mounts, other labels, config contents, log lines, user or mailbox names or the paths of configs. Images are reported without the registry host.

```json
{
  "schema": "stonewave.services/1",
  "ts": 1800000000,
  "items": [
    {
      "kind": "caddy",
      "id": "systemd:caddy.service",
      "name": "caddy",
      "version": "2.7.6",
      "state": "running",
      "units": ["caddy.service"],
      "ports": [{"port": 443, "scope": "public"}, {"port": 2019, "scope": "local"}]
    },
    {
      "kind": "forgejo",
      "id": "container:git-1",
      "name": "forgejo/forgejo:7",
      "version": null,
      "state": "running",
      "units": ["compose:example-stack/git", "container:git-1"],
      "ports": []
    },
    {
      "kind": "kamal_app",
      "id": "kamal:app-1:web",
      "name": "app-1",
      "version": null,
      "state": "running",
      "units": ["container:app-1-web-abc123"],
      "ports": []
    }
  ],
  "not_collected": [
    {"what": "docker", "reason": "no access to the Docker socket", "needs": "root or docker group"},
    {"what": "ports of containers", "reason": "the fixed docker ps template reads only name, image, state and labels", "needs": "nothing: not read on purpose"}
  ]
}
```

- `kind` is a fixed list: `stalwart`, `nginx`, `caddy`, `kamal_app`, `deploy_service`, `forgejo`, `postgres`, `docker`. `deploy_service` is reserved: no rule recognises it yet. A unit or container that fits no rule is not listed.
- `id` is the same from run to run, so two runs can be compared: `systemd:<unit>`, `container:<name>`, or `kamal:<service>:<role>[:<destination>]` for a Kamal app (its container names change with every deploy, so they are only in `units`).
- `name` is the unit name without `.service`, the image without registry host and digest for a container, or the Kamal service. `version` comes only from the product's own version command and is `null` for containers and apps.
- `state` is `running`, `stopped` or `failed`. A container that exited is always `stopped` (the fixed template has no exit code).
- `postgres` has `version: null`: `psql --version` would be the client, not the running server.
- `ports[].scope` is `local` when the port is bound to loopback only and `public` otherwise (a private address counts as `public`; what a firewall lets through is not seen). Ports are only given for services that run as a systemd unit and only when the process behind a port can be named (as root).
- Kamal apps are recognised by a `kamal-proxy` container plus the labels `service` and `role`. Forgejo and PostgreSQL are recognised as systemd units and as containers (by their image name); the Debian `postgresql.service` is not a database of its own when `postgresql@<cluster>.service` units exist.
- Not found, and not reported as a gap: Docker from a snap or a rootless install (its unit is not `docker.service`), and Kamal worker-only hosts that have no `kamal-proxy` container.
- At most 200 items and 20 `units` per item are listed; the cut is a `not_collected` entry (`services`, `units of services`). Rows that could not be read are counted in an entry too (`units`, `containers`).
- The entry with `what` `ports of containers` is a **standing** one: it is there whenever containers are listed, because the fixed `docker ps` template has no ports. Readers may whitelist it.
- The object has no `applicable` key on a Linux server (the key set is fixed); on any other system the command exits `4` with `"applicable": false`, so a missing key means `true`.
- `not_collected` lists what could not be read, each with `what`, `reason` and `needs`. A part that is listed there is never to be read as "nothing there".

### `stonewave.module_list/1`, `stonewave.module_check/1`, `stonewave.module_plan/1`, `stonewave.module_apply/1` and `stonewave.module_remove/1`: template modules

`module list`, `module check` and `module plan` (`src/templates.rs`) are read only. A module is a declarative manifest in `templates/<name>/module.json` (format `stonewave.module/1`, see [templates/README.md](../templates/README.md)), embedded into the program. These three commands never set anything up and never remove anything. `module apply` and `module remove` (`src/apply.rs`, described at the end of this section) change the machine and need root.

`module list --json`:

```json
{ "schema": "stonewave.module_list/1",
  "modules": [ { "name": "web", "version": "1", "description": "Web server (Caddy) ...", "service_kind": "caddy",
                 "params": [ { "name": "domain", "type": "domain", "required": true, "default": null, "description": "..." } ] } ] }
```

`module check <module> [--param name=value ...] --json` (Linux only, exit `4` elsewhere with `"applicable": false`):

```json
{ "schema": "stonewave.module_check/1", "ts": 1800000000, "module": "web", "version": "1",
  "params": { "domain": "app.example.com", "upstream": "127.0.0.1:8080" },
  "service": { "kind": "caddy", "found": true, "id": "systemd:caddy.service", "state": "running", "version": "2.8.4" },
  "steps": [ { "id": "caddyfile", "kind": "file", "status": "differs", "detail": "the content differs from the template",
               "reason": null, "needs": null, "check_needs_root": false, "touches": ["path:/etc/caddy/Caddyfile"] } ],
  "summary": { "ok": 5, "missing": 0, "differs": 1, "not_collected": 0, "all_ok": false } }
```

- `service` comes from the same discovery as `server services`. `found` is `true`, `false`, or `null` when the systemd unit list could not be read (then it is not known).
- `status` of a step is `ok`, `missing`, `differs` or `not_collected`. For `ok`, `missing` and `differs`, `detail` is a fixed sentence (or `null` for a plain `ok`). **`not_collected`** means the step could not be looked at (no root for `ufw status`, a file that is there but not readable, a command that did not answer, a required parameter that was not given): `reason` says why and `needs` what is missing; it is never to be read as `ok` or `missing`. `check` does not require every parameter, a file step that needs one that was not given is `not_collected`.
- Nothing from the machine is copied into the output: no file content, no command output, no names of users.
- A path that cannot be looked at (no right to enter a folder on the way) is `not_collected` with `needs: root`, never `missing`; only "no such path" is `missing`.
- `apt_package` is `ok` only for `install ok installed`; `deinstall ok config-files` (removed, not purged) is `missing`, any other state is `differs`. A unit that systemd answers with `not-found` (systemd 255 prints that on stdout) is `missing`.
- `apt_repo` is `ok` only when the source list holds exactly the wanted source line (comments and blank lines may be there, any other `deb` or `deb-src` line makes it `differs`) and the key file holds exactly one primary key, the pinned one (another key in the file, or an expired or revoked pinned key, is `differs`). The pin is a fingerprint of the primary key; whether apt accepts the repository (an expired signing subkey) is not seen.
- `gpg --show-keys` reads the key file only, and runs with a throw-away `GNUPGHOME` (a new folder of mode 0700 under `/tmp`, removed afterwards), so a check never creates or changes `~/.gnupg`. A key file with a secret key (`sec`, `ssb`) or a certificate record, or with a primary key without a fingerprint, is not the pinned key (`differs`). The check has no other write.
- `firewall_allow` reads `ufw status` rows in the forms `80/tcp`, `80`, `80,443/tcp` and `8000:9000/tcp`, with their "From" column. A rule counts as open only when it allows the port for IPv4 from `Anywhere`: a rule for one source is `differs` ("only from certain sources"), a row that exists only as `(v6)` is `missing`, `ALLOW OUT` and `ALLOW FWD` rows are not inbound and do not count, `LIMIT` counts as allowed, and a `DENY` or `REJECT` from `Anywhere` is `differs`. A comment at the end of a row (`80/tcp ALLOW Anywhere # web`) is cut off before the row is read, so it is never taken for a source. A row whose "To" column is an app profile or any other form is not understood and does not count as a match; if the port is then not allowed by another row, the `missing` detail says so. Whether ufw is installed is asked with `presence`: a folder that cannot be entered is `not_collected`, not "not installed".
- `touches` lists `path:`, `package:`, `unit:` and `port:` entries of the step. `check_needs_root` says whether the check needs root to see the whole truth.
- Fixed commands only, all through the read-only `Probe`: `systemctl is-enabled|is-active <unit>`, `dpkg-query -W -f=${Status} <package>`, `gpg --show-keys --with-colons <keyring>`, `stat -c %a:%U:%G <path>`, `ufw status`, plus those of `server services`. The names and paths come from the manifest, never from the machine and never from a parameter.

`module plan <module> --param name=value ... --json` (Linux only; every required parameter has to be given):

```json
{ "schema": "stonewave.module_plan/1", "ts": 1800000000, "module": "web", "version": "1",
  "params": { "domain": "app.example.com", "upstream": "127.0.0.1:8080" },
  "plan_hash": "<64 lower case hex digits>",
  "remove_plan_hash": "<64 lower case hex digits>",
  "service": { "...": "as in check" },
  "needs_root": true,
  "steps": [ { "id": "package", "kind": "apt_package", "status": "missing", "detail": "the package is not installed", "reason": null, "needs": null,
               "needs_root": true, "touches": ["package:caddy"], "generated_secret": false, "would_change": true,
               "change": "install package caddy", "on_remove": "uninstall" } ],
  "summary": { "ok": 0, "missing": 5, "differs": 0, "not_collected": 1, "all_ok": false } }
```

- A step with `would_change: false` is already in the wanted state. `not_collected` counts as `would_change: true` (an apply would do it again, and does it safely twice). `needs_root` at the top is `true` when a step that needs root would change something.
- `on_remove` says what `module remove` does with this step when the apply set it up (data stays). `remove_plan_hash` is the hash that `module remove` takes: see below.
- A secret that the server generates itself (`generated_secret: true`) is only described: it is never shown, never in the hash, and a check does not read it.

**The exact `plan_hash` input.** `plan_hash` is the SHA-256, as 64 lower case hex digits, of the UTF-8 bytes of this canonical JSON text:

```text
{"module":<name>,"params":{<every declared parameter that has a value, defaults filled in, optional ones without a value left out>},
 "schema":"stonewave.plan/1","steps":[<every step in manifest order>],"version":<module version>}
```

- Canonical JSON: object keys sorted bytewise, no whitespace at all, strings escaped as `serde_json` does (`\"`, `\\`, `\b \f \n \r \t`, other control characters as `\u00xx` in lower case, everything else as plain UTF-8), numbers are integers only.
- A step is an object with `id`, `kind`, `on_remove` and the fields of its kind: `apt_repo` has `key_url`, `key_fingerprint`, `keyring_path`, `list_path`, `list_content`; `apt_package` has `package`; `file` has `path`, `mode` (four octal digits as a string), `owner` and either `content` (the template with the values put in, whole) or `secret` (`{"bytes":n,"encoding":"hex"}`); `systemd_unit_enabled` has `unit` and `start`; `firewall_allow` has `port` and `proto`. Descriptions are not part of it.
- The check results, the time and the state of the machine are **not** part of it: the hash says what is to be done, so the same module, version and parameters always give the same hash, on every machine. A changed parameter, version or step gives another one. `module plan` prints the hash; a test pins the structure of the input.

`module apply <module> [--param name=value ... | name=value ...] --plan-hash <sha256> [--dry-run] --json` (root, Linux only) and `module remove <module> --plan-hash <sha256> [--dry-run] --json`. Both print one object; `--plan-hash` is the `plan_hash` of `module plan` (for `remove` the `remove_plan_hash`). A wrong hash, a missing root, a bad state file: `result` is `refused`, `reason` and `message` say why, nothing was changed.

```json
{ "schema": "stonewave.module_apply/1", "ts": 1800000000, "module": "web", "version": "1",
  "params": { "domain": "app.example.com", "upstream": "127.0.0.1:8080" },
  "plan_hash": "<64 hex>", "dry_run": false, "result": "applied", "reason": null, "message": null,
  "steps": [ { "id": "package", "kind": "apt_package", "before": "missing", "outcome": "applied", "note": null, "error": null } ],
  "after": { "ran": true, "steps": [ { "id": "package", "status": "ok" } ],
             "summary": { "ok": 6, "missing": 0, "differs": 0, "not_collected": 0, "all_ok": true } } }

{ "schema": "stonewave.module_remove/1", "ts": 1800000000, "module": "web", "version": "1",
  "remove_plan_hash": "<64 hex>", "dry_run": false, "result": "removed", "reason": null, "message": null,
  "steps": [ { "id": "package", "kind": "apt_package", "before": null, "outcome": "removed", "note": null, "error": null } ],
  "kept_backups": [] }
```

- `result` of an apply: `applied` (something changed and every step is `ok` afterwards), `unchanged` (nothing needed doing), `planned` (`--dry-run`), `failed` (a step failed, or a step is not `ok` in the check afterwards), `refused`. Of a remove: `removed`, `nothing_to_remove` (there is no state file: nothing was set up by this program), `planned`, `failed`, `refused`.
- `reason` of a refusal: `plan_hash_missing` (exit `2`), `plan_hash_mismatch` (exit `3`), `needs_root` (exit `4`, with `"applicable": false`), `params_missing` (exit `2`), `path_not_allowed`, `state_unreadable`, `state_other_version`, `state_dir_unsafe` (the state folder is not a plain folder owned by root with mode 0700, in a folder only root can write to), `state_invalid` (the state file names a path, backup, owner or mode this module could not have recorded: it is not trusted, nothing is touched), `busy` (another apply or remove holds the lock) (exit `1`). `message` is a fixed English sentence.
- `steps[].outcome`: `unchanged` (already in the wanted state), `applied`, `would_change` (`--dry-run`), `skipped` (a firewall step where ufw is not installed: the `note` says that no firewall is managed; this is not a failure), `failed` (`error` says why), `not_run` (an earlier step failed). For a remove: `removed`, `kept`, `left_in_place` (a file that is not what the apply wrote any more, or one that is gone), `would_remove`, `failed`, `not_run`. `before` is what the check said right before the step (apply only). `error` is a fixed sentence and, for a command that failed, its exit code and the last lines of its error output with control characters removed, cut at 500 characters. Output of a successful command is never shown.
- `after` is the `check` of every step after the apply (`ran: false` when it did not run).
- No secret is ever in the output: a generated secret is not printed, hashed, logged or stored in the state file.
- `kept_backups` (remove only): backups that stay in `/var/lib/stonewave-modules/<module>.backups/`: the original of a file that was left in place, and copies of hand edits that a later apply overwrote. Everything else the apply backed up is deleted when it has been put back.
- State: an apply records what it changed in `/var/lib/stonewave-modules/<module>.json` (mode 0600, schema `stonewave.module_state/1`; not an output of the program), in a folder that only root can use (it is not below the service user's `/var/lib/stonewave`). `module remove` reads it and validates every entry first. The state file and the backups it points to are described in [templates/README.md](../templates/README.md).
- **The remove-plan hash** is the SHA-256, as 64 lower case hex digits, of the canonical JSON (same canonical form as above) of `{"module": <name>, "schema": "stonewave.remove_plan/1", "steps": [<every step in REVERSE manifest order: {"id", "kind", "on_remove", "touches"}>], "version": <module version>}`. It does not depend on parameters, the machine or the state file.

### `stonewave.admin_init/1`, `stonewave.admin_sign/1`, `stonewave.admin_trust/1`, `stonewave.admin_untrust/1`, `stonewave.admin_list/1` and `stonewave.admin_revoke_cert/1`: the interim signer

The `admin` commands (`src/admin.rs`, `src/admin_server.rs`) are for people only: the actions `this_computer.admin_*` carry `human_only: true`, so agent mode refuses them (exit `4`). The ones that make a certificate (`init`, `sign`) ask for the key's passphrase on the terminal, so they also refuse `--no-input` and a stdin that is not a terminal with exit `2` and, under `--json`, `{"schema": "stonewave.error/1", "error": "needs_terminal", "command": ..., "message": ...}`. No output holds a passphrase, a private key or a token.

| Command | `schema` | Fields | Exit code |
|---|---|---|---|
| `admin init --json` | `stonewave.admin_init/1` | `public_key` (the one-line public key), `fingerprint` (`SHA256:...`), `key_file`, `public_file` (paths) | `0`; `1` failed (key exists, passphrase left empty, `ssh-keygen` failed); `4` no `ssh-keygen` |
| `admin sign --json` | `stonewave.admin_sign/1` | `certificate` (path), `serial`, `key_id`, `principals`, `valid_after` (a minute before the moment of signing, for a server clock that is a little behind), `valid_before` (unix seconds; `valid_before - valid_after` is exactly what `--valid` asked for), `valid_after_iso`, `valid_before_iso`, `valid_seconds`, `signer` (the admin key's fingerprint), `agent_key` (the agent key's fingerprint) | `0`; `1` failed; `2` a bad request (a principal that is not allowed, more than 1 hour, no terminal); `4` no `ssh-keygen` |
| `admin trust --json` | `stonewave.admin_trust/1` | `result` (`trusted`, `would_trust`, `already_trusted`), `dry_run`, `changed`, `fingerprint`, `name`, `notes`, `warning` | `0`; `1` when `warning` is set (the change was made, a follow-up step failed) or when the command failed (a file that is not exactly one public key, a trust list stonewave cannot read; nothing is changed); `2` is only a wrong command line; `4` not a Linux server or not root |
| `admin untrust --json` | `stonewave.admin_untrust/1` | `result` (`untrusted`, `would_untrust`), and the fields of `trust` | as for `trust`. A key that is not in the trust list is a failure, not a result: exit `1`, and nothing on stdout. Under `--json` stderr holds one `stonewave.error/1` object (`error: admin_failed`, `exit_code`, `message`); otherwise one sentence |
| `admin list --json` | `stonewave.admin_list/1` | `ts`, `keys` [{`fingerprint`, `type`, `name`}], `unreadable_lines` (line numbers of the trust list), `revoked_certificates` [{`serial`, `signer`}], `revoked_unreadable_lines` (line numbers of the list of revoked certificates; while there is one, the agent access refuses every call) | `0`; `4` not a Linux server or not root |
| `admin revoke-cert --json` | `stonewave.admin_revoke_cert/1` | `result` (`revoked`, `would_revoke`, `already_revoked`), the fields of `trust`, and `serial` | as for `trust`. Exit `1` also when the list of revoked certificates has a line stonewave cannot read (nothing is changed) |

Every change of the server's lists (`trust`, `untrust`, `revoke-cert`) writes one line to the audit log (`admin-trust`, `admin-untrust`, `admin-revoke-cert`). With `--dry-run` nothing is written and the result says `would_...`.

In the audit log, every line of `agent-shell` for a call with a certificate also has `cert_serial`, `cert_key_id`, `cert_signer` (the fingerprint of the signing key) and `cert_valid_before`. A refusal because of the certificate has `"result": "refused"` and a `reason`, and exits `126`.

### The schema of `status`, `doctor` and `agent status`

Each of the three carries a `schema` field. Adding it was not breaking (rule 6): readers ignore fields they do not know.

- `status --json`: `stonewave.status/1`, on a Linux server and, with `"os": "windows"`, on a PC. The object of a machine where the command is not for
  (exit `4`) carries the same `schema`.
- `doctor --json` (and `server check --json`): `stonewave.doctor/1`, on a Linux server, a Windows PC and a Mac. This is not the health report:
  `doctor --health --json` (and `server health --json`) is `stonewave.health/1`, a different object with its own exit codes. The two never share a schema name.
- `agent status --json`: `stonewave.agent-status/1`, connected or not.

## `actions --json`: everything the program does, as data

`stonewave actions --json` (`src/actions.rs`) prints the one list the menu, the help, the search and the agents are built from, as one object
`stonewave.actions/1`: `schema`, `stonewave`, `os` (`linux`, `windows`, `macos`, or the system's own name), `area` (the `--area` asked for, or `null`),
`human_only_groups` (the six groups of people-only things: `id`, `label_de`, `label_en`), `server_operations` (the catalogue of named server operations, see below) and `actions`. It lists **all** actions, also those that do
not run on this machine; each one has:

| field | meaning |
|---|---|
| `id` | stable, `<area>.<name>`, for example `this_computer.logs` |
| `area` | `overview`, `account`, `this_computer`, `agents`, `wave`, `apps`, `elara`, `time` or `connections` |
| `label_de`, `label_en` | three to five plain words |
| `command` | the argv after `stonewave`, or `null` for an announced area; it already contains `--json` when `json` is set |
| `json` | the schema name of its `--json` output, or `null` |
| `platforms` | where it runs: `linux`, `windows`, `macos`; checked by a test against the same gates the commands use |
| `needs` | `none`, `sign_in` (a person signed in with `stonewave login`), `root` (a Linux server) or `agent_key` (an agent connected on this computer) |
| `human_only` | for people only. **True unless the action was released on purpose, or is `agent_self`.** Agent mode refuses it (see "Agent mode" below) |
| `human_only_group` | when `human_only`: the group (`sign_in_security`, `mandates`, ...) or `not_released`; `null` otherwise |
| `agent_self` | `true` for the three reads an agent answers with its own key (`account.whoami`, `account.company`, `agents.fleet`); the `json` column of these entries names the schema a person gets (`/1`), an agent gets `stonewave.whoami/2`, `stonewave.company/2`, `stonewave.fleet/2` (see "Agent mode" below); for these `human_only` is `false` and `human_only_group` is `null` in this list, because agent mode serves them rather than refusing them. `false` for everything else |
| `risky` | the menu asks before it acts |
| `state` | `available`, or `coming` for an announced area that has one placeholder and no command |
| `available_here` | this system can run it now |
| `reason` | when `available_here` is false: `not_for_this_system` or `coming`; otherwise `null` |

`--area <area>` keeps one area. The same bytes come out in German and in English. Without `--json` the command prints a grouped text of what
works on this machine (German, English with `--lang en`).

### `server_operations`: the catalogue of named server operations

`stonewave actions --json` also has the key `server_operations`, its own object with its own version: `stonewave.server_operations/1` (`src/operations.rs`, the single source; the object `stonewave.actions/1` only gained this key, nothing else in it changed). It does not depend on the system, the language or the `--area` filter. It is what `stonewave agent-shell` accepts over the agent SSH, so another system can map the classes to its own approvals without keeping a second list.

| key | meaning |
|---|---|
| `schema` | `stonewave.server_operations/1` |
| `classes` | all classes in the order of weight: `read`, `internal`, `critical`, `lowers` |
| `operations` | the entries, in a fixed order |

Each entry of `operations` has exactly these keys:

| key | meaning |
|---|---|
| `name` | the fixed words, one or two, single spaces (`service.restart`, `logs errors`) |
| `class` | `read` (reads only), `internal` (reversible, allowed per service by the admin), `critical` (always needs a person's approval; no entry has it yet) or `lowers` (takes rights away or restores an earlier state) |
| `human_only` | `true` when only a person may start it. No entry sets it yet |
| `args` | the arguments after the name, in order; `[]` for none. An argument is never free text. Today the only kind is `{"name":"id","kind":"service_id","must_be_discovered":true,"must_be_allow_listed":<bool>}`: an `id` as `server services` names it, which must be in the current discovery and, when `must_be_allow_listed` is `true`, on the admin's allow list |
| `principals` | the certificate principals that are **all** needed; `<id>` stands for the argument; `[]` when no role is needed |
| `supports_dry_run` | whether a trailing word `dry-run` is understood: it runs every check, writes the audit line and answers what would happen, and changes nothing |
| `result_schema` | the schema name and version of the answer (for `health`, `services` and `logs` the schema inside the answer; for the others a name reserved for the day they run) |
| `runs_in_this_build` | `true` only for `health`, `services`, `logs` and `logs errors`. Every other operation passes the checks and then answers "not available in this build" |

Adding an entry, an argument kind or a class does not change the version and is listed here; removing or renaming one, or changing what a key means, needs `stonewave.server_operations/2`. A reader that maps classes or operations to approvals must treat an unknown class, and any operation it does not know, as the most restrictive (a person decides), never as `read`. The rights, the allow list and the order of the checks are in [agents.md](agents.md#named-server-operations-agent-ssh).

## Agent mode: the same commands with an agent's own key

The guide written for agents, with the commands, exit codes and examples in one place, is [agents.md](agents.md).

An agent uses this program with **its own agent key** (`wak_...`), never with a person's sign-in. The program is in agent mode when

- `--agent <name>` is given (the key from the private key file `agent connect` wrote), or
- `--key-env <NAME>` is given (the key from that environment variable; the name goes on the command line, never the key), or
- `WAVE_AGENT_KEY` is in the environment: `stonewave agent run -- <program>` puts it there, so a program started that way is in agent mode on its
  own.

An empty or whitespace-only `WAVE_AGENT_KEY` is **not** agent mode: the program then runs as for a person. A caller that must never run as a person should pass
`--agent <name>` or `--key-env <NAME>`, which fail with exit `1` when the key is missing instead of falling back.

`--agent` and `--key-env` are global (before or after the command), except behind `stonewave agent`, where `--agent` already names the agent of that
command. Agent mode switches `--no-input` on: no menu opens and nothing is asked.

**It never falls back to a person's sign-in.** The code of agent mode has no path to the keychain, and a test reads its source to keep it so. A
person who is signed in on the same machine changes nothing for the agent.

**Reads go over Wave's MCP endpoint** (`POST /mcp`, JSON-RPC, `Authorization: Bearer <agent key>`), the tools the agent has anyway, so they have exactly
the agent's rights and are narrower than a person's view:

| command | MCP tool | schema in agent mode | what is narrower |
|---|---|---|---|
| `whoami --json` | `whoami` | `stonewave.whoami/2` | an agent and its team, not a person (no role, no `expires_at`) |
| `fleet --json` | `whoami`, then `agents`, then `approvals` | `stonewave.fleet/2` | only agents in rooms the agent shares, not the whole fleet; open approvals only when Wave offers the `approvals` tool to agents, else `"approvals": {"available": false}` |
| `company show --json` | `whoami`, then `company` (and `units`, when `company` has no `units` of its own) | `stonewave.company/2` | what Wave tells an agent: a field Wave does not send is `null` and named in `missing` |

`stonewave.whoami/2` (agent mode only; a person still gets `/1`, unchanged): `schema`, `"as": "agent"`, `agent` {`id`, `key`, `name`, `kind` (`wave`, `own`,
`hosted`), `status`, `purpose`}, `team` {`id`}, `company` {`id`, `name`, `slug`} and `"personal": false`. A reader that handles both people and agents
branches on `schema` (or on `as`, which `/1` does not have).

`stonewave.fleet/2` (agent mode only; a person still gets `/1`): `schema`, `"as": "agent"`, `"scope": "shared_rooms"`, `agents` [{`id`, `name`, `label`
(`Example Agent · Sam` for a person's own agent), `kind`, `status`, `purpose`, `reachable`, `owner` {`name`} or `null`, `team` {`id`, `name`}, `last_seen_at`,
`shared_rooms` [{`id`, `name`, `kind`}]}], `approvals` {`"available": false`, `"reason": "no_tool_for_agents"`} and `narrower` (the list of what is narrower
than a person's fleet: `agents_in_shared_rooms_only`, and `approvals_not_listed` while `approvals` is not available). The agent itself is not in the list. The text for people says the same in
words.

`approvals` is read only (no decide, no token) and has two shapes. The program asks the `approvals` tool once per `fleet`; Wave's answer "unknown tool" means it does not
offer it (yet) to agents, so this program works before and after Wave has it, without asking `tools/list`:

- `{"available": false, "reason": "no_tool_for_agents"}`: Wave offers no such tool to this agent; `"reason": "refused_by_wave"`: Wave refused the tool (`forbidden` or `not_found`); `"reason": "wave_error"`: Wave reported any other error from the tool (`internal_error`, `result_too_large`, ...): a fault, not a decision, and the text says "Freigaben: Wave hat gerade einen Fehler gemeldet" / "Approvals: Wave reported an error". In all three cases `fleet` still exits `0`, because the agents part stands. A lost connection, a rejected key or a malformed answer from the tool still fail the whole command (`1`).
- `{"available": true, "open": n, "items": [{"id", "title", "status", "action", "created_at", "url"}]}`: `url` is a web link, or `null` while Wave has no link to a single
  card. A link that is not `http(s)` or is longer than 400 characters is `null` too: a link is never cut. In the text, an item without a link says "in Wave öffnen" / "open in Wave"; `null` is never printed.

`stonewave.company/2` (agent mode only; a person still gets `/1`): `schema`, `"as": "agent"`, `id`, `name`, `slug` (or `null`), `modules` (the names; Wave's `{module, version}` objects
are reduced to `module`), `units` [{`id`, `name`, `parent_id`}], `member_count` and `missing`. **A field Wave does not send to agents is never made up:** it is `null` (an empty
list is a real answer) and its name is in `missing` (`["member_count"]`, `["units"]`, `["modules"]`; `[]` when nothing is missing). The text says "noch nicht für Agenten
verfügbar" / "not available for agents yet" for it. Only a real refusal of the `company` tool (`forbidden`, `not_found`, or an unknown tool) is exit `4` and, with `--json`, one
`stonewave.error/1` object with `"reason": "refused_by_wave"`. Any other error Wave reports from `company` or `units` (`internal_error`, `result_too_large`, another JSON-RPC error) is a fault of Wave: exit `1`, and with `--json` a `stonewave.error/1` object with `"error": "wave_error"` and `"reason": "wave_error"` on stdout, one sentence on stderr without `--json`. A key Wave does not accept stays `1`. If only `units` is refused (`forbidden`, `not_found`, unknown tool), the company is answered with `units` missing; any other fault of `units` fails the command, units are never dropped silently. Units the agent cannot see (`"visible": false` in Wave's list) are left out; a unit without the field is kept. The key
of the agent is the only credential: there is no fallback to a person's sign-in or to the REST routes.

Exit codes in agent mode: `0` done; `1` with nothing on stdout and one sentence on stderr when the key is missing or Wave does not accept it (as for a person);
`2` a wrong command line; `4` for what is not for this caller (below).

**What only a person may do is refused before anything happens.** `src/actions.rs` is the one list: an action that is `human_only` there answers, in
agent mode, with exit code `4` and one sentence ("Das darf nur ein Mensch." / "Only a person may do this."); with `--json` it is one object on stdout:

```json
{"schema": "stonewave.error/1", "error": "not_allowed", "reason": "human_only", "applicable": false, "action": "account.logout", "group": "sign_in_security", "as": "agent", "message": "Only a person may do this."}
```

`action` is the id in the list (`null` for a command that is not in the list at all, and for a command line the program cannot read: an unknown or unlisted command is never released by accident), `group`
the group of `human_only_groups` (or `not_released`). The `message` is English in both languages (rule 9). The three commands that read with a
person's sign-in in the list (`whoami`, `company show`, `fleet`) are the exception: in agent mode they read with the agent's own key as above.

**Personal agents are refused for now.** If `whoami` shows an owner (`owner_member_id` is set), or does not say whether there is one, `whoami` and `fleet`
answer with exit code `4`, one sentence ("Persönliche Agenten können die CLI nutzen, sobald Wave sie auf die Rechte ihres Besitzers begrenzt." / "Personal agents
can use the CLI once Wave limits them to their owner's rights.") and, with `--json`, `{"schema": "stonewave.error/1", "error": "not_allowed", "reason":
"personal_agent" | "owner_unknown", "applicable": false, "as": "agent", "message": ...}`. Nothing else is asked of Wave after that.

Where Wave is: the address `agent connect` recorded for this agent. `--wave <url>` or `STONEWAVE_WAVE_URL` may name it again; when one of them names
another, nothing is sent (exit `1`, one sentence). Only for a key that was never connected on this computer do `--wave <url>`, else
`STONEWAVE_WAVE_URL`, say where Wave is.

`stonewave actions --json` still lists the person's schemas for `whoami` and `fleet` (`/1`); with an agent key the same commands answer `/2`. A reader
that must handle both branches on `schema`.

## `--no-input`: never ask

`--no-input` (also `STONEWAVE_NO_INPUT=1`, global like `--lang`) means: never ask a question, never open the menu. Bare `stonewave` prints the
plain start page, as `--plain` does. A command that would ask stops **before it changes anything**, with exit code `2` and one sentence on stderr
that names the flag that is missing, mostly `--yes`: `connect`, `setup` and `revoke` (unless `--dry-run` or `--sign-in-only`), `agent connect`
(unless `--no-station`) and `agent disconnect`. `--no-input` only matters where the CLI would otherwise ask: a command that never asks, such as
`logout` and `update` on the command line, behaves exactly as without it (only the menu asks for those, and no menu opens).
The same fact also has a JSON form, for a command that has `--json` and would ask: one object on stdout, `{"schema": "stonewave.error/1",
"error": "needs_flag", "command", "missing", "message"}` (the message is English in both languages), exit code `2`. None of the commands above
accepts `--json` today, so no command prints it yet.

## For a new `--json`

Start from the rule above and from `stonewave.health/1`. A new area is also shown as plain text with `--plain` (the same areas, nothing asked), so a
person and an agent see the same facts. Name the area in the schema after what the output is about, not after the command that happens to print it.

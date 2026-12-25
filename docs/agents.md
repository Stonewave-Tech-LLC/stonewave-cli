# Using `stonewave` as an agent

This is the one file an AI agent needs to use the `stonewave` command line correctly. It is for Claude Code, other coding agents, and hosted
agents. Every command, flag, schema and example in it is checked against the real program by `tests/agent_docs.rs`. The short version is
`SKILL.md` at the root of this repository. The rule for every `--json` output is in [json.md](json.md).

## Two ways to use the CLI

**(a) On a person's machine, without a key of your own.** You use only the local, read-only commands: `actions`, `status`, `doctor`,
`server updates`, `server logs` and `update --check`, all with `--json` and `--no-input` (the table says which run on this system). They read this
computer or the public release list. They never use a person's sign-in to read Wave data for you: `whoami`, `company show` and `fleet` are not
for an agent on a person's sign-in. For anything in Wave, use your own key (way b) or ask the person. Anything that changes something, or that
asks the person to confirm, waits for the person: you do not run it, you tell them.

**(b) With your own agent key.** You are an agent connected to Wave. You have a key (`wak_...`). The CLI is in agent mode when:

- `--agent NAME` is given: the key comes from the private key file `stonewave agent connect` wrote for that agent; or
- `--key-env NAME` is given: the key comes from that environment variable (you pass the name, never the key); or
- `WAVE_AGENT_KEY` is in the environment. `stonewave agent run -- <program>` sets it, so a program started that way is in agent mode on its own.

An empty or blank `WAVE_AGENT_KEY` is **not** agent mode. The CLI then runs as for a person. If you must never run as a person, pass `--agent NAME`
or `--key-env NAME`. They fail closed: exit `1` when the key is missing, no fallback.

In agent mode the CLI uses only your key. It never opens a person's sign-in, even if a person is signed in on the same machine. It never asks a
question and never opens a menu: agent mode switches `--no-input` on.

## Discover what is possible

```sh
stonewave actions --json --no-input
```

This prints one object, `stonewave.actions/1`. It lists every action, including ones that do not run on this machine. Read these fields:

| field | meaning |
|---|---|
| `id` | stable name, `<area>.<name>` |
| `command` | the words after `stonewave`. It already holds `--json` when the action has JSON output |
| `json` | the schema of the output, or `null` |
| `platforms`, `available_here`, `reason` | where it runs. `reason` is `not_for_this_system` or `coming` when `available_here` is false |
| `needs` | `none`, `sign_in` (a person), `root` (a Linux server) or `agent_key` |
| `human_only` | **if true, the CLI refuses it for you** (exit 4) |
| `human_only_group` | why: see below |
| `agent_self` | true for `whoami`, `company show` and `fleet`: with your key you get the `/2` schema instead of the `/1` one in this list |
| `risky` | a person is asked to confirm before it acts |
| `state` | `available`, or `coming` for an announced area with nothing to run yet |

`human_only_groups` at the top of the object explains the groups. Before you run anything, find its `id` and check `human_only`. If it is true, stop.

## The rules

1. **Always `--json` and `--no-input`.** One JSON object on one line on stdout. Nothing else on stdout.
2. **Never parse the human text.** It is German by default, English with `--lang en`, and it changes between releases. The JSON does not
   change with the language.
3. **Read `schema` first.** It looks like `stonewave.<area>/<n>`. Ignore fields you do not know. A new number means a breaking change.
4. **Read the exit code.**

| exit | meaning |
|---|---|
| `0` | The command did its job. Stdout is the answer. |
| `1` | A finding or a failure. For `doctor --health` and `server updates`: a high finding. For agent mode: no key found, or Wave does not accept it, or Wave reported a fault. Usually nothing on stdout and one sentence on stderr. |
| `2` | A wrong command line, or the command would have asked a question. The sentence on stderr names the flag that is missing. Nothing was changed. |
| `3` | Only `update`: it could not check, or it refused. Nothing was installed. |
| `4` | Not for this caller. Read `reason` in the object (below). |
| `78` | Only the background daemon: Wave cut this computer off and the daemon must not restart. No read command returns it. |

5. **Exit 4 comes with a `reason`.** With `--json` it is one object:

<!-- example: human-only -->
```json
{
  "action": "account.logout",
  "applicable": false,
  "as": "agent",
  "error": "not_allowed",
  "group": "sign_in_security",
  "message": "Only a person may do this.",
  "reason": "human_only",
  "schema": "stonewave.error/1"
}
```

A `stonewave.error/1` object has `schema`, `error`, `reason` and `message` (English in both languages), and `applicable: false` when exit 4 says
"not for you". The reasons you can meet in it:

| `reason` | meaning |
|---|---|
| `human_only` | the action is for people only. `action` is its id (`null` when the command is not in the table at all), `group` says why |
| `personal_agent`, `owner_unknown` | you are a personal agent, see below |
| `refused_by_wave` | Wave refused the read for your key (`company show`) |

Exit 4 on a system a command is not for is a different thing. It is not a `stonewave.error/1`. With `--json` the command prints its own usual
object (its own `schema`) with `"applicable": false`, `"reason": "not_linux"`, `"os"` and `"message"`; without `--json` it prints one sentence.
Check `applicable` before you read the other fields.

A `stonewave.error/1` object with `"error": "needs_flag"` and exit 2 is the JSON form of "this command would ask a question". Add the flag it names in `missing`
only when a person told you to.

6. **Never retry a refusal.** Exit 4 does not go away when you try again.

## What only a person may do

The table in `src/actions.rs` is the one list. A new action is for people only unless someone releases it on purpose. In agent mode the CLI
reads the command line with the same parser as the program itself. A command that is not in the table is refused, and so is a command line
the program cannot read.

The groups, in plain words:

- **Approvals and decisions.** A person approves, never an agent.
- **Approval modes, mandates and the kill switch.** What an agent may do alone, and stopping or cutting off agents.
- **Signing in and own security.** Login, logout, keys, mailbox and OAuth connections.
- **Team, roles, company settings and billing.** Invitations, roles, the company's settings, payment.
- **Data protection.** Deletion and access requests, lifting an opt-out.
- **Own profile.** One's own name and picture.

Some groups have no CLI command today. They are listed so that a new command is put in the right group and is not released by accident.
Some commands are human-only only because nobody has decided an agent may do them (`not_released`), for example replacing the program itself.

The commands that are for people only today are these. The test compares the list with the table:

<!-- human-only:start -->
- Sign-in and own security: `account.login`, `account.logout`, `this_computer.connect_server`, `this_computer.connect_pc`, `this_computer.admin_init`, `agents.connect`, `agents.rotate`, `agents.run`
- Team, company and billing: `account.show`
- Mandates and the kill switch: `this_computer.setup_server`, `this_computer.revoke_server`, `this_computer.disconnect_pc`, `this_computer.admin_sign`, `this_computer.admin_trust`, `this_computer.admin_untrust`, `this_computer.admin_list`, `this_computer.admin_revoke_cert`, `agents.disconnect`, `agents.station_run`, `agents.station_pause`, `agents.station_resume`
- Not released: `this_computer.update_install`, `this_computer.module_apply`, `this_computer.module_remove` (they install software, write files and open ports; a person gives the plan hash)
<!-- human-only:end -->

In words: `login`, `logout`, `account`, `connect`, `setup`, `revoke`, `update` (without `--check`), `module apply`, `module remove`, every `admin` command, `agent connect`, `agent rotate`, `agent run`, `agent disconnect`
and `agent station run|pause|resume`. Everything else the table lists reads only.

## Company agents and personal agents

A **company agent** belongs to a company's team. It may use the CLI in agent mode.

A **personal agent** has an owner (a person). **Personal agents are refused for now**: the CLI cannot yet limit them to their owner's rights.
`whoami`, `fleet` and `company show` answer exit 4, one sentence, and nothing else is asked of Wave. If Wave does not say whether you have an owner, you are refused
too (`owner_unknown`).

<!-- example: personal-agent -->
```json
{
  "applicable": false,
  "as": "agent",
  "error": "not_allowed",
  "message": "Personal agents can use the CLI once Wave limits them to their owner's rights.",
  "reason": "personal_agent",
  "schema": "stonewave.error/1"
}
```

## The commands for agent mode

These three read with your own key, over Wave's MCP endpoint. They have exactly your rights. Their answers are **narrower** than a person's, and
say so.

```sh
stonewave whoami --json --no-input   # stonewave.whoami/2
stonewave fleet --json --no-input   # stonewave.fleet/2
stonewave company show --json --no-input   # stonewave.company/2
stonewave fleet --json --no-input --key-env WAVE_AGENT_KEY   # stonewave.fleet/2
```

A person who runs the same commands gets the `/1` schemas. Branch on `schema` (or on `"as": "agent"`, which `/1` does not have).

### `stonewave.whoami/2`

Fields: `schema`, `as` (`"agent"`), `agent` (`id`, `key`, `name`, `kind` = `wave`, `own` or `hosted`, `status`, `purpose`), `team` (`id`),
`company` (`id`, `name`, `slug`), `personal` (always `false` here, a personal agent is refused). No role, no expiry date.

<!-- example: whoami -->
```json
{
  "agent": {
    "id": "00000000-0000-4000-8000-0000000000aa",
    "key": "example-agent",
    "kind": "own",
    "name": "Example Agent",
    "purpose": null,
    "status": "active"
  },
  "as": "agent",
  "company": {
    "id": "c-1",
    "name": "Example Co",
    "slug": "example"
  },
  "personal": false,
  "schema": "stonewave.whoami/2",
  "team": {
    "id": "u-ops"
  }
}
```

### `stonewave.fleet/2`

Fields: `schema`, `as`, `scope` (`"shared_rooms"`), `agents`, `approvals` and `narrower`.

- `agents`: only agents in rooms you share, not the whole fleet, and not you. Each has `id`, `name`, `label`, `kind`, `status`, `purpose`,
  `reachable`, `owner` (`{name}` or `null`), `team`, `last_seen_at` and `shared_rooms`.
- `narrower` lists what is less than a person sees: `agents_in_shared_rooms_only`, and `approvals_not_listed` while approvals are not available.
- `approvals` has two shapes. Check `available` first.

When Wave offers no approvals list to agents (the common case today):

<!-- example: fleet -->
```json
{
  "agents": [
    {
      "id": "a-1",
      "kind": "wave",
      "label": "Example Helper",
      "last_seen_at": null,
      "name": "Example Helper",
      "owner": null,
      "purpose": null,
      "reachable": true,
      "shared_rooms": [
        {
          "id": "r-1",
          "kind": "team",
          "name": "Ops"
        }
      ],
      "status": "active",
      "team": {
        "id": "u-ops",
        "name": "Ops"
      }
    }
  ],
  "approvals": {
    "available": false,
    "reason": "no_tool_for_agents"
  },
  "as": "agent",
  "narrower": [
    "agents_in_shared_rooms_only",
    "approvals_not_listed"
  ],
  "schema": "stonewave.fleet/2",
  "scope": "shared_rooms"
}
```

`"available": false` has three reasons: `no_tool_for_agents` (Wave does not offer the list to agents yet), `refused_by_wave`, and `wave_error` (Wave
reported a fault). In all three `fleet` still exits `0`. Unavailable is not the same as "no open approvals": do not read it as zero.

When the list is available, `approvals` is `{"available": true, "open": n, "items": [...]}` and `narrower` has no `approvals_not_listed`. An
item has `id`, `title`, `status`, `action`, `created_at` and `url`. **`url` is `null` while Wave has no link to a single card.** A link that is not
`http` or `https`, or is longer than 400 characters, is `null` too. Never invent a link.

<!-- example: fleet-approvals -->
```json
{
  "agents": [
    {
      "id": "a-1",
      "kind": "wave",
      "label": "Example Helper",
      "last_seen_at": null,
      "name": "Example Helper",
      "owner": null,
      "purpose": null,
      "reachable": true,
      "shared_rooms": [
        {
          "id": "r-1",
          "kind": "team",
          "name": "Ops"
        }
      ],
      "status": "active",
      "team": {
        "id": "u-ops",
        "name": "Ops"
      }
    }
  ],
  "approvals": {
    "available": true,
    "items": [
      {
        "action": "publish",
        "created_at": "2026-12-05T10:00:00Z",
        "id": "ap-1",
        "status": "open",
        "title": "Publish the Example Co newsletter",
        "url": null
      }
    ],
    "open": 1
  },
  "as": "agent",
  "narrower": [
    "agents_in_shared_rooms_only"
  ],
  "schema": "stonewave.fleet/2",
  "scope": "shared_rooms"
}
```

Approvals are read only. You cannot decide one, and the CLI has no command that does.

### `stonewave.company/2`

Fields: `schema`, `as`, `id`, `name`, `slug`, `modules` (names only), `units` (`id`, `name`, `parent_id`), `member_count` and `missing`.

**A field that Wave does not send to agents is never made up.** It is `null`, and its name is in `missing` (`member_count`, `units` or `modules`). An empty list is
a real answer. `missing` is `[]` when nothing is missing. Units you cannot see are left out.

<!-- example: company-missing -->
```json
{
  "as": "agent",
  "id": "c-1",
  "member_count": null,
  "missing": [
    "member_count"
  ],
  "modules": [
    "chat",
    "board"
  ],
  "name": "Example Co",
  "schema": "stonewave.company/2",
  "slug": "example",
  "units": [
    {
      "id": "u-ops",
      "name": "Ops",
      "parent_id": null
    },
    {
      "id": "u-dev",
      "name": "Dev",
      "parent_id": "u-ops"
    }
  ]
}
```

When Wave sends everything, `missing` is `[]` and `member_count` is a number:

<!-- example: company -->
```json
{
  "as": "agent",
  "id": "c-1",
  "member_count": 7,
  "missing": [],
  "modules": [
    "chat",
    "board"
  ],
  "name": "Example Co",
  "schema": "stonewave.company/2",
  "slug": "example",
  "units": [
    {
      "id": "u-ops",
      "name": "Ops",
      "parent_id": null
    }
  ]
}
```

Errors of `company show`: a refusal of Wave for your key (`forbidden`, `not_found`, or the tool is unknown) is exit `4` with `"reason": "refused_by_wave"`.
Any other fault Wave reports is exit `1` with `"error": "wave_error"`. A key Wave does not accept is exit `1` with one sentence on stderr.

### Where Wave is

A key that `agent connect` stored goes to the address recorded then, and to no other. `--wave URL` or `STONEWAVE_WAVE_URL` may name that address
again; when one of them names another, one sentence says so and nothing is sent. An agent without a usable record on this computer sends nothing:
connect it again. `agent run` checks `WAVE_MCP_URL`, which the program it starts inherits, in the same way. For a command that names no coding agent (a start script), it looks at the `wave` entry of every coding agent, and also starts nothing when another agent on this computer set up a program's `wave` entry for another Wave address and that entry is not read to point at this one. A key that was never connected here (a variable filled from a secret store) has no record: `--wave URL`, else `STONEWAVE_WAVE_URL`,
says where Wave is.

## What the CLI will not do

- **It will not decide approvals.** `fleet` lists them, read only. A person decides them in Wave.
- **It will not use your key for anything else.** There is no REST workaround. If a read has no MCP tool for agents, the CLI says so (`missing`,
  `available: false`). It does not fall back to a person's sign-in or to Wave's REST routes. You must not do that by hand either.
- **It will not run human-only actions for you**, and it will not run an unknown command. Exit 4.
- **It will not show a secret.** No key, token or device code is ever in the output.
- **It will not ask you a question.** If it would, it stops with exit 2 before it changes anything.
- **It will not guess.** What could not be read is `null`, `"readable": false` or listed as not collected.

If a task needs something on the list above, tell the person what you need and why.

## Other read commands

These are free for agents. They read this computer, or the public release list. They change nothing.

```sh
stonewave status --json --no-input
stonewave doctor --json --no-input
stonewave doctor --health --json --no-input
stonewave server updates --json --no-input
stonewave server logs --json --no-input
stonewave server services --json --no-input
stonewave update --check --json --no-input
stonewave agent status --json --no-input
```

Each prints the schema named in `actions --json`. Where they run is in `platforms` of the table. `actions`, `update --check` and `agent status` run
everywhere. `doctor` runs on Linux, Windows and a Mac. `status`, `server updates` and `server logs` run on Linux and Windows and exit `4` with `"applicable": false` on a Mac.
`doctor --health` and `server services` are Linux only: they exit `4` on Windows and on a Mac. `server services` says what runs on a server (Stalwart, nginx, Caddy, Kamal apps, Forgejo, PostgreSQL, Docker; schema `stonewave.services/1`, see [json.md](json.md)); what it cannot read without root or without access to Docker is listed under `not_collected`, never left out silently. Through the agent SSH the same report is the operation `services` of `agent-shell` (the exact word, no extra role, one audit line per call). The other named operations of `agent-shell` are described in "Named server operations" below. On Windows the other commands run with their own checks and exit `0` or `1`.
See [json.md](json.md) for their fields and for the exit codes of each.

`stonewave agent station status` and `stonewave agents --plain` have no JSON and print German text. They are for people. Do not use them.

## Template modules

`module list`, `module check` and `module plan` are read-only commands. In `stonewave actions --json` they are CLI actions (`this_computer.module_list`, `this_computer.module_check`, `this_computer.module_plan`), released for agents like the other reads; they are **not** operations of `agent-shell`. `module apply` and `module remove` change the machine (they install software, write files, open ports) and need root and a `--plan-hash` that a person has seen: they are the CLI actions `this_computer.module_apply` and `this_computer.module_remove`, marked `risky: true` and **`human_only: true`**. Agent mode refuses every `module apply` and `module remove` line (exit 4, reason `human_only` or `not_released`, nothing happens), and neither is an operation of `agent-shell`. The argv of `module_check` and `module_plan` in the catalogue (`web`, `domain=example.com`) is only a placeholder that shows the shape: call the read-only ones with the module and parameters you mean (`stonewave module list` shows them). The argv of `module_apply` and `module_remove` is a placeholder that shows the shape (the hash is made of zeros).

## Interim certificate signing (`admin`, people only)

Until Wave signs the short-lived agent certificates itself, an admin can sign them on their own PC with the system `ssh-keygen`. This is a set of commands for people. In `stonewave actions --json` they are CLI actions with `human_only: true` (`this_computer.admin_init`, `admin_sign`, `admin_trust`, `admin_untrust`, `admin_list`, `admin_revoke_cert`). Agent mode refuses every one of them (exit 4), and they refuse `--no-input` and a stdin that is not a terminal (exit 2), because `ssh-keygen` asks for the key's passphrase on the terminal.

- `admin init` makes an Ed25519 signing key in its own directory on the admin's PC and prints only the public half. It never overwrites a key. If the key has no passphrase it is removed again.
- `admin sign` signs an agent's public key. The principals come from a fixed list (`sw.health`, `sw.logs`, `sw.read`, `sw.restart@<id>`, `sw.deploy@<id>`, `sw.rollback@<id>`); `sw.elevate`, `sw.shell` and anything else are refused before the key is touched. A certificate is valid for 15 minutes by default, for 2 minutes at least and for 1 hour at most; that cap is not a flag. The window starts 60 seconds before the moment of signing (so that a server clock that is a little behind does not refuse a fresh certificate); its length is exactly what `--valid` says, and the certificate is over that much later than it started.
- `admin trust`, `admin untrust`, `admin list` and `admin revoke-cert` run as root on a Linux server. `trust` adds the admin's public key to the same list that `setup --trust-file` fills; `untrust` takes it out again, and then every certificate that key signed is refused.

**The honest limit.** The signing key is a file on the admin's PC. A person or a program that can read that file and knows the passphrase can sign. The passphrase is the protection against malware on that PC, which is why every `sign` asks for it. A hardware key or the system keychain is a later step.

**Who checks what.** sshd checks the signature against the trusted keys, the time window, one matching principal and its list of revoked keys, and only when a session opens. The agent shell checks the same certificate again on every call: it must be a user certificate, valid now, valid for at most 1 hour, carry only allowed principals (never `sw.elevate` or `sw.shell`, none unknown), be signed by a key that is still trusted, and not be on the list of revoked serials. A list it cannot read refuses the call. Every refusal exits `126` and writes one audit line with the serial, the key id and the signer's fingerprint.

**Leaving the interim.** When Wave signs the certificates, nothing else on the server changes: `admin untrust` for the interim key is the whole step.

## Named server operations (agent SSH)

Through the agent SSH (`stonewave agent-shell`, the forced command) there is no shell. An operation is a fixed word from one catalogue; `stonewave actions --json` lists it under `server_operations` (schema `stonewave.server_operations/1`, see [json.md](json.md#server_operations-the-catalogue-of-named-server-operations)). The line is read strictly: single spaces, the fixed words, at most one service `id` and an optional trailing `dry-run`. A path, an option, a shell character, a second word or an `id` of the wrong shape is refused.

**Only `health`, `services`, `logs` and `logs errors` run in this version.** Every other operation (`service.status <id>`, `service.restart <id>`, `deploy.status`, `deploy.plan`, `deploy.deploy <id>`, `deploy.rollback <id>`, `mail.status`, `mail.domains`, `mail.dns.expected`) goes through all the checks below and then answers `not available in this build`, which is audited too. `dry-run` answers what would happen and changes nothing. Nothing in this version restarts a service, deploys, or touches mail. (`runs_in_this_build` in the catalogue says it per operation.)

**Rights.** A call needs every principal of its entry in the certificate **and** in the server's own list `/etc/stonewave/ssh/principals/stonewave-agent` (the ceiling: an admin who takes a role out of that file cuts it, whatever the certificate says). Principal names, in the style of `sw.logs`:

| principal | for |
|---|---|
| none | `health`, `services` |
| `sw.logs` | `logs`, `logs errors` |
| `sw.read` | `service.status`, `deploy.status`, `deploy.plan`, `mail.status`, `mail.domains`, `mail.dns.expected` |
| `sw.restart@<id>` | `service.restart <id>` |
| `sw.deploy@<id>` | `deploy.deploy <id>` (the staging target) |
| `sw.rollback@<id>` | `deploy.rollback <id>` |

`<id>` is the id exactly as `stonewave server services` names it (for example `systemd:caddy.service`, or a templated unit such as `systemd:postgresql@16-main.service`; an id may contain `@` but not start with it and not contain `@@`). The principal is compared as a whole string, never as a prefix: `sw.restart@container:app` does not authorise `container:app-1`. A role for one service is no role for another. The server's list holds each of them by exact name; there is no wildcard.

**Allow list.** An operation of class `internal` that takes an `id` (`service.restart`, `deploy.deploy`) also needs the admin's allow list: `/etc/stonewave/allowed-operations`, root-owned and not writable by anyone else (a link, a file of another owner or a file others can write is not read). One line per allowed pair, `<operation> <id>`:

```
# Example Co
service.restart systemd:caddy.service
deploy.deploy kamal:app:web:staging
```

Empty lines and lines starting with `#` are skipped; any other line that is not exactly an operation of that kind and a valid `id` is ignored, so a broken file allows less, never more. A missing file allows nothing. Creating and removing entries (`service allow` and `service deny`) is not part of this version: the admin edits the file.

**The order of every call.** 1. read the line strictly; 2. **the certificate as a whole** (a user certificate that is valid now and was never valid for more than 1 hour; every principal is allowed, never `sw.elevate` or `sw.shell`, none unknown; the signer is in the trust list now; the serial is not on the list of revoked certificates; both lists can be read), which is refused with exit `126` and one audit line that names the serial, the key id and the signer; 3. the principals in the certificate (the roles of this call); 4. the server's list of roles; 5. the allow list; 6. the `id` has to be in the current `services` discovery; 7. **the audit line is written**; 8. only then something runs. The first thing that is wrong is the refusal (exit code 126, a sentence on stderr, nothing run, one audit line with `"result":"refused"` and the `reason`). If the audit line cannot be written, nothing runs and nothing is answered (exit code 1). Audit results of the new operations: `refused`, `dry-run`, `unavailable` (not in this build) and `accepted` (followed by an `agent-command-done` line when it ran). `health` and `services` keep their old behaviour (answer, then one audit line); `logs` is withheld when its audit line cannot be written. They take no `dry-run`.

**`deploy.rollback` has no allow-list gate, on purpose.** It is the way back, so it needs fewer gates than `deploy.deploy`: a line `sw.rollback@<id>` in the certificate and in the server's list of roles, and an `id` that `services` discovers, but no line in the allow list. An admin who lists `sw.rollback@<id>` therefore enables the rollback of that service even if `deploy.deploy` was never allowed for it.

**What a call answers.**

- `dry-run` prints one line: `{"ts":<unix seconds>,"dry_run":{"operation":"service.restart","class":"internal","id":"<id or null>","would":"<fixed sentence>","result_schema":"stonewave.service_restart/1","runs_in_this_build":false,"changes_nothing":true}}` and exits `0`. It ran every check and wrote its audit line; nothing else happened.
- Exit code `126` covers both a refusal and "not available in this build". Tell them apart by stderr (`stonewave agent-shell: <reason>` or `stonewave agent-shell: \`<name>\` is not available in this build`) or by the audit `result`: `refused` or `unavailable`. Exit code `1` means the audit line could not be written (nothing ran) or a run failed.
- Each call is one line of JSON in the audit log (`/var/log/stonewave/audit.jsonl`), `"event":"agent-command"`, with `ts`, `command` (cut to 200 characters), `result`, `from` and `certified`. `result` is `ok` (the classic words `health`, `services`, `logs`), or for the named operations `refused`, `dry-run`, `unavailable` or `accepted`. A refusal has `reason`. Once the line was read successfully, the line of a named operation also has `operation`, `class`, `id` (or `null`) and `dry_run`, also when it was refused; a line that did not parse has none of them. An `accepted` call that ran is followed by a second line `{"ts":…,"event":"agent-command-done","operation":…,"result":"ok"|"failed"}`.

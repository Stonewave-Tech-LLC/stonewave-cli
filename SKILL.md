---
name: stonewave-cli
description: Use the `stonewave` command line to read the state of this computer, check for updates, and read your own Wave identity, company and fleet. Use it when you find `stonewave` on the machine, when a task mentions Wave, Stonewave, an agent key or `WAVE_AGENT_KEY`, or when you need machine-readable facts about this computer's connection to Wave. It is read-only for agents. Anything that signs in, connects, changes access or decides something belongs to a person and the CLI refuses it for you.
---

# stonewave CLI for agents

Read `docs/agents.md` in this repository for the full guide. This file is the short version.

## When to use

- You need to know who you are in Wave, which company you belong to, or which agents you share rooms with.
- You need the state of this computer: connection, health, logs, pending updates, and on a Linux server which services run on it.
- You need to know what the CLI can do at all.

Do not use it to change anything. It will not let you.

## The commands

Always put `--json` and `--no-input` on. `whoami`, `fleet` and `company show` need your own agent key: from `WAVE_AGENT_KEY` (set by `stonewave agent run`), from `--key-env NAME`, or from `--agent NAME`. Without a key, use only the local commands (`actions`, `status`, `doctor`, `server logs`, `update --check`, `agent status`) and ask the person for anything in Wave.

```sh
stonewave actions --json --no-input
stonewave whoami --json --no-input   # stonewave.whoami/2
stonewave fleet --json --no-input   # stonewave.fleet/2
stonewave company show --json --no-input   # stonewave.company/2
stonewave status --json --no-input
stonewave doctor --json --no-input
stonewave server logs --json --no-input
stonewave server services --json --no-input
stonewave module list --json --no-input
stonewave module check web --param domain=app.example.com --json --no-input   # Linux servers only
stonewave module plan web --param domain=app.example.com --json --no-input   # Linux servers only
stonewave update --check --json --no-input
stonewave agent status --json --no-input
```

- `actions` lists everything the CLI does and who may do it. Start here when unsure.
- `whoami`, `fleet`, `company show` use your own key. In agent mode they answer with `/2` schemas.
- `server services` lists what runs on a Linux server (Stalwart, nginx, Caddy, Kamal apps, Forgejo, PostgreSQL, Docker) and says under `not_collected` what it could not read; it exits 4 on anything that is not a Linux server.
- `module list|check|plan` read template modules (for example `web`, a Caddy web server): what the module sets up, whether each step is already in place (`ok`, `missing`, `differs`, `not_collected`) and a plan with a stable `plan_hash`. They only read. `module apply` and `module remove` change the machine (root, `--plan-hash` from `module plan`): they are for people, agent mode refuses them with exit 4, do not try them. `check` and `plan` exit 4 on anything that is not a Linux server.
- `actions --json` has a `server_operations` list: the named operations the agent SSH of a server accepts (class, arguments, principals). Today only `health`, `services` and `logs` run; the others answer "not available in this build".
- `status`, `doctor`, `server logs` and `update --check` read this computer. `status` and `server logs` exit 4 on a Mac (their own object with `"applicable": false`).
- `doctor --json` checks this computer on Linux, Windows and a Mac: disk, restart, clock, connection, agent programs and connected Wave agents. Each `warn` or `fail` check has a `problem` and a `help` sentence; `"unknown": true` means it could not be found out. It repairs nothing.

If you must never run as a person, pass `--agent NAME` or `--key-env NAME`. They fail when the key is missing. An empty `WAVE_AGENT_KEY` is not agent mode.

## Reading the result

- Stdout is one JSON object on one line. Read its `schema` first (`stonewave.<area>/<n>`). Ignore fields you do not know.
- Never parse the human text. It is German by default and changes.
- Exit codes:
  - `0`: done, the object is the answer.
  - `1`: a finding or a failure. Often nothing on stdout and one sentence on stderr (no key, key refused).
  - `2`: wrong command line, or the command would have asked a question (add the flag it names).
  - `3`: `update` could not check, or refused.
  - `4`: not for you. In a `stonewave.error/1` object read `reason`: `human_only`, `personal_agent`, `owner_unknown`, `refused_by_wave`. A command on a system it is not for prints its own object with `"applicable": false` and `"reason": "not_linux"`.
  - On exit 4: stop, tell the person, do not retry.
  - `78`: only the background daemon (Wave cut this computer off). Not for you.
- A field that is `null` and named in `missing`, or `"available": false`, means Wave does not tell agents that yet. Do not guess it.

## Hard rules

1. Never run a human-only action. `login`, `logout`, `account`, `connect`, `setup`, `revoke`, `update` (without `--check`), every `admin` command, `agent connect`, `agent rotate`, `agent disconnect`, `agent run`, `agent station run|pause|resume`. The CLI refuses them with exit 4. Do not look for a way around it.
2. Never decide an approval. `fleet` lists open approvals and may give a `url`. Show it to the person.
3. Never use the agent key for anything but this CLI. Never print it. Never call Wave's REST routes with it.
4. Always `--no-input`. Never answer a prompt for a person.
5. Personal agents (an agent that has an owner) are refused for now: `whoami`, `fleet` and `company show` exit 4.

More: `docs/agents.md`. The rules of every `--json` output: `docs/json.md`.

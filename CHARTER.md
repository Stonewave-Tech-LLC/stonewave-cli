# Charter: the stonewave CLI

This is the ship's charter for this repository: what the tool is for, what "good enough" means here, and who does what.
It sits under the company's product principles and never contradicts them; a conflict goes up, it is not solved quietly
here. The repository is public, so this file names roles, not people, agents, rooms or servers.

## The goal

One tool, one menu, for everything a company does from a terminal with Wave: sign in, connect and create agents (local
and hosted), look after servers, see the company and its agents. In the founder's words (December 2026, translated):
*"build the stonewave CLI into the big tool: connect agents, maintain servers, simply a great tool, and it must be
usable through a visual interface (the banner and demos already exist)"*, and earlier: creating and connecting agents
through a light visual menu instead of typed commands, *"it has to be easy"*.

## What it is

- **A single binary** (`stonewave`) for Linux, macOS and Windows, installed without admin rights for a person, and as
  root with a pinned checksum on a server.
- **A full-screen menu** (`stonewave` on a terminal): the banner with the wave, arrow keys, Enter, Esc. The menu's
  screens are German (the server setup steps are still English); code, docs and commits are English.
- **Typed commands behind every menu entry.** The menu only starts commands that also exist typed, as separate
  processes, and never bypasses their checks (`docs/menu.md`, "What it never does").
- **A stable interface for agents.** Today `doctor`, `status` and `agent status` take `--json` (one object, no colours,
  no secrets) and `stonewave --plain` prints the menu's lists without asking anything. The rule for every new area:
  `--json` with `schema: "stonewave.<area>/1"` and an exit code that means something, and `--plain` showing the same
  areas as text.

## Who uses it

- **People at a company using Wave**, on their own computer: connect a coding agent, run its station, sign in.
- **Admins of the company's servers**: check a server, connect it to Wave, set up and revoke agent access, read health.
- **Agents themselves**, through `--json` and the restricted `agent-shell` on a connected server.

## The parts

| Area | Commands today | Code |
|---|---|---|
| Sign in and company | `login`, `logout`, `whoami [--json]`, `company show [--json]` | `src/agent/signin.rs`, `src/agent/vault.rs` (the keychain) |
| Menu | `stonewave`, `--plain`, `banner` | `src/agent/tui/`, `src/banner.rs`, `src/ui.rs` |
| Agents | `agent connect / status / rotate / disconnect / run`, `agent station …` | `src/agent/` |
| Servers | `doctor`, `server updates`, `server logs`, `connect`, `setup`, `revoke`, `status`, `daemon`, `agent-shell` | `src/doctor.rs`, `src/setup*.rs`, `src/relay.rs`, `src/tunnel*`, `src/daemon.rs` |
| Install and release | one-line installers, release bundle, `stonewave update` | `install/`, `scripts/`, `docs/install.md`, `docs/release.md` |

One start page for all areas exists (`stonewave`), and signing in and the company page work (the token lives only in the keychain). The fleet exists too, read only (`stonewave fleet` and the Flotte page: agents, how they are, open approvals; approvals are decided in Wave). Planned: the emergency stop (M-cli-003c),
creating agents including hosted ones.
`stonewave server updates` and `server logs` exist (read only; the agent reads the logs of our own service only).
`stonewave update [--check] [--json]` exists (also under Werkzeug).

## Shields: what a PR must pass before it is merged

- **Tests green on Linux, Windows and macOS:** `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test` (the
  menu's pseudo-terminal tests run on Linux and macOS only). Where an automatic check covers a system, it must be green;
  where none does yet, the run is done by hand and the PR says where and with what result.
- **An independent reviewer** who did not write the PR checks every claim of the PR against its mission: *proven*,
  *disproven* or *not proven*. A PR with "disproven" or "not proven" is not merged. The reviewer reruns the tests
  instead of trusting the report.
- **The missing system was used.** A change that only matters on a system the author did not run (Linux for server
  checks, Unix for the menu's terminal tests, macOS for the installer) is run there, by CI or by hand, and the PR says
  how.
- **Merged at the reviewed head only:** `gh pr merge <n> --squash --match-head-commit <sha>`. After a rebase,
  `git range-diff` shows that nothing unreviewed came in.
- **Honest screens.** No screen, help text or demo shows a command that does not exist. What is missing is said in one
  plain sentence, never a dead button.
- **No labyrinth.** Every page is one Esc away from the start page.
- **Nothing changes without a yes.** Every step that changes a system is a question with *Nein* as the default.
- **Secrets stay out.** No key, token or password is typed, printed, logged or committed; keys live only in the private
  files the CLI makes. Tests use made-up secrets.
- **Neutral names.** No internal agent, room, server or variable names in code, tests, examples or docs.
- **Shortcuts are written down** in the same PR, as a debt with a reason and a plan.

## Who does what

- **The captain** (a maintainer session) owns this charter, cuts missions, starts one build session per mission (one
  worktree, one PR, one mission report), gets the independent reviewer and is **the only one who merges** here.
- **Build sessions** build one mission each and never merge, release or change things outside their mission.
- **Releases and publishing** (GitHub releases, the public `/cli/` folder, server binaries) happen only after the
  company's explicit approval, done by operations. The captain prepares the release notes and the upload order, and
  never publishes.
- **Shared parts** (the Wave API contract, the account service, shared UI) belong to their owners. When the CLI needs
  something there, it asks for it as a mission and builds against a fake until then.

## Current fronts (3 December 2026)

1. **Solid ground:** automatic checks on three systems; the open PRs for the installers (#20), `doctor --health` (#21)
   and "Agent hinzufügen" (#22) run on the system each one is missing, then merged or closed with a reason.
2. **Honest texts:** help and demos only claim what is real, `--plain` in German like the full-screen menu,
   `docs/json.md` for the `--json` rule.
3. **One menu for everything:** one start page for all areas, with the server area complete.
4. **Then:** sign in, company and fleet (read only); creating agents (own and hosted).

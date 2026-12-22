# Job runner: let another Windows computer build and test for you

`scripts/fleet/job-runner.ps1` waits for tasks in Wave and builds or tests a fixed commit. No language model is involved. It uses
the agent commands of this program ([agents.md](agents.md)) and needs no new release of it.

**State:** tested on Windows PowerShell 5.1 with a made-up Wave (`tests/job_runner.rs`). Not yet run against the live Wave, and the
setup script has not installed anything on a fresh computer yet. Linux is not covered.

## Set it up (on the computer that will do the work)

1. In Windows settings, add a **standard** user account (no administrator) for jobs and sign in with it. Builds run code from the
   repository as this account, so the account is what keeps your own files apart.
2. Install the program:
   ```powershell
   irm https://stonewavetech.com/cli/install.ps1 | iex
   ```
3. Install Git, Rust, the Microsoft build tools and the runner. The script also warns when this account can read another user's
   folder.
   ```powershell
   irm https://raw.githubusercontent.com/Stonewave-Tech-LLC/stonewave-cli/main/scripts/fleet/setup-windows.ps1 | iex
   ```
4. In Wave, connect an agent for this computer (a company agent, one per computer) and copy its link. Then, in a new window, run
   the first command, confirm in Wave, and run the second. No coding agent needs to be installed, whichever program the Wave
   dialog shows. Add the agent to the channel where its jobs will be.
   ```powershell
   stonewave agent connect --link <link from Wave>
   ```
   ```powershell
   stonewave agent connect --finish
   ```
5. Start the runner. The first time it asks who may give jobs.
   ```powershell
   powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\wave\job-runner\job-runner.ps1"
   ```

It runs while the window is open and the account is signed in. It does not start by itself.

## Give a job

A task in a channel, assigned to the computer's agent, with exactly this title:

```text
job test stonewave-cli <full 40-character commit id>
job build stonewave-cli <full 40-character commit id>
```

The runner claims the task, fetches the repository, runs the command and posts the result, the last lines and the whole log in the
channel. The task becomes **done** when the command succeeded and **stuck** when it failed, ran too long or could not be run.
To run it again, set the task back to open.

## What decides what runs

The config file `%LOCALAPPDATA%\wave\job-runner\config.json`:

| Field | Meaning |
|---|---|
| `allow` | ids of the people and agents whose tasks are run (`-Allow <id>` adds one) |
| `repos` | name to address of each repository; a name that is not here is refused |
| `jobs` | the command for `build` and `test` (default: `cargo build --locked`, `cargo test --locked`) |
| `timeout_minutes`, `poll_seconds`, `agent` | limit per job (60), pause between looks (30), agent name when several are connected |

- Only the title is read, and only in the exact form above. Text from Wave never becomes a command.
- Only commits that are on a branch of the listed repository are run, never one from a fork.
- The task has to be created by somebody on `allow`. **Anybody who may edit the task in Wave can change which commit of a listed
  repository it names.**
- The default repository is public, so the computer needs no GitHub sign-in. For a private one, use a read-only deploy key for that
  repository only.

## What the job can reach

The command runs as the job account. It can read what that account can read, **including this agent's own Wave key** in
`%LOCALAPPDATA%\wave`, and it has the network. So list only repositories whose contributors you trust with that, never keep
production, signing or release keys in this account, and give the agent no rights beyond its channel. Keys that look like tokens are
blanked in the log before it is posted; that is a safety net, not a guarantee.

## Take it away again

- In Wave, on the agent: **Trennen** (disconnect). This revokes every key of this agent at once.
- On the computer: `stonewave agent disconnect`, then delete the job account.
- Delete any deploy key at the repository.

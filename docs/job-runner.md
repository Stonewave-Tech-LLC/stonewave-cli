# Job runner: let another Windows computer build and test for you

`scripts/fleet/job-runner.ps1` waits for tasks in Wave and builds or tests a fixed commit. No language model is involved. It uses
the agent commands of this program ([agents.md](agents.md)) and needs no new release of it.

**State:** tested on Windows 11 with Windows PowerShell 5.1 and a made-up Wave (`tests/job_runner.rs`), and once with a real
`cargo test` of this repository. Not yet run against the live Wave. The installing and connecting parts of the setup script have
not run on a fresh computer yet. Priority on battery and during use, and staying awake, are not covered by the tests. Linux is not
covered.

## Five steps (on the computer that will do the work)

1. In Windows settings, add a **standard** user account (no administrator) for jobs and sign in with it. Builds run code from the
   repository as this account, so the account is what keeps your own files apart.
2. Open PowerShell and run the setup. It installs what is missing (the program, Git, Rust, the Microsoft build tools; Windows asks
   for an administrator for some of it), puts a shortcut **Job runner** on the desktop, and connects this computer: when asked,
   connect an agent for it in Wave (a company agent, one per computer), paste the link, confirm in Wave. No coding agent needs to
   be installed, whichever program the Wave dialog shows. The script warns when this account can read another user's folder.
   ```powershell
   irm https://raw.githubusercontent.com/Stonewave-Tech-LLC/stonewave-cli/main/scripts/fleet/setup-windows.ps1 | iex
   ```
3. In Wave, add the new agent to the channel where its jobs will be.
4. Double-click **Job runner**. The first time it asks who may give jobs: answer with their numbers.
5. Only for a private repository: run the line below, and add the key it prints to that repository on GitHub, without write
   access.
   ```powershell
   powershell -ExecutionPolicy Bypass -File "$env:LOCALAPPDATA\wave\job-runner\job-runner.ps1" -AddRepo <owner/name>
   ```

It runs while its window is open and the account is signed in (switching to another account is fine). It does not start by itself.
**Stop:** Ctrl+C, or close the window; what it started ends with it.

## Give a job

A task in a channel, assigned to the computer's agent, with exactly this title:

```text
job test <repository> <full 40-character commit id>
job build <repository> <full 40-character commit id>
```

`<repository>` is its name in the config file (`stonewave-cli` is there from the start). The runner claims the task, clones the
repository afresh, shows in its window which branch the commit is on and who wrote it, runs the command and posts the result,
branch and author, a count of the tests, the last lines and the log in the channel. The author is what the commit says and
is not checked.

| What happened | The task | The message starts with |
|---|---|---|
| the command succeeded | done | `PASSED` |
| it failed | stuck | `FAILED` |
| over the time or disk limit, or the computer slept | stuck | `NOT FINISHED` |
| it could not be run (unknown commit, changed title, ...) | stuck | `NOT RUN` or `Not run` |
| somebody closed the task or gave it away while it ran | left as it is | `STOPPED` |
| somebody set it to waiting while it ran | left waiting | the result, and that the task was not changed |
| somebody changed its title while it ran | stuck | the result for the old title; the new one is not run |

To run it again, set the task back to open. Whoever may write in the channel can do that with a finished task too, so a job
should do nothing that must not happen twice. For another commit, create a new task. Jobs run one after another.

While a job runs, the claim on the task lasts five minutes and is renewed. If the computer sleeps, loses power or the window is
closed, the claim runs out and Wave shows the task as open again, not as running.

## What decides what runs

The config file `%LOCALAPPDATA%\wave\job-runner\config.json`:

| Field | Meaning |
|---|---|
| `allow` | ids of the people and agents whose tasks are run (`-Allow <id>` adds one) |
| `repos` | name to `url` of each repository (and `key` for a private one, `jobs` for its own commands); other names are refused |
| `jobs` | the command for `build` and `test` (default: `cargo build` and `cargo test`, each with `--workspace --locked`) |
| `timeout_minutes`, `max_gb` | limits per job (60 minutes, 30 GB in the job's own folder) |
| `poll_seconds`, `agent` | pause between looks (30), agent name when several are connected |

- Only the title is read, and only in the exact form above. Text from Wave never becomes a command.
- Only commits that are on a branch of the listed repository are run, never one from a fork.
- The task has to be created by somebody on `allow`, by the id Wave's server records, not by a name. Other agents in the channel
  can create tasks for this computer; they are left alone. They cannot change a task that is assigned to it.
- A task whose title differs from what this computer saw first is refused. **Still, a person who may edit a task before this
  computer first sees it can change which commit it names.** So list only repositories whose branches you control, and let into
  the channel for the jobs only people you trust with that.

## Limits, and what stays on the computer

Each job gets its own folder, which is removed afterwards (links inside it are removed, not followed). Everything the command
starts ends with the job. A job needs 5 GB free to begin and is ended when less than 2 GB are left. On battery, while somebody has
typed or moved the mouse in the last five minutes, or while another account is in front, the job runs with lower priority. On mains
power the computer does not go to sleep by itself during a job. Logs stay under `job-runner\logs`; Rust's download cache stays in
the account.

## What a job can reach

The command runs as the job account. It can read and change what that account can, **including the runner's own files, this agent's
Wave key and the repository keys**, and it has the network. The guards above assume that the code of earlier jobs was not hostile.
So list only repositories whose contributors you trust with that, never keep production, signing or release keys in this account,
and give the agent no rights beyond its channel. Things that look like keys are blanked in the log before it is posted; that is a
safety net, not a guarantee.

## Take it away again

- In Wave, on the agent: **Trennen** (disconnect). This revokes every key of this agent at once.
- At each private repository: delete the deploy key.
- On the computer: `stonewave agent disconnect`, then delete the job account.

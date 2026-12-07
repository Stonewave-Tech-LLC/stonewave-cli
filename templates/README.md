# Templates

Each folder here is one **module**: a declarative recipe for a service that a server may be missing. `stonewave module list` shows them, `stonewave module check <module>` says what is already in place, and `stonewave module plan <module> --param name=value` shows what a setup would change. `stonewave module apply <module> --param name=value --plan-hash <hash>` does it.

The manifests are embedded into the program (`src/templates.rs`), so they ship in the same signed release with the same checksums. `stonewave module apply` sets a module up and `stonewave module remove` takes back what the apply set up (both need root, see "Apply and remove" below); `list`, `check` and `plan` only read.

## Rules

- **Templates are public.** They contain no host names, no addresses (only `127.0.0.1`, `192.0.2.x`, `198.51.100.x`, `203.0.113.x`), no names of people and no secrets. Examples use `example.com`.
- **No free shell.** A module is a list of steps, and every step is one kind of a small closed set (below). A manifest with another kind, an unknown key, a path that is not on the module's list, or a template that uses an undeclared parameter does not load.
- **No free text reaches a step.** Parameters have a type and are validated strictly (lower case, plain characters); text with `;`, spaces, newlines, `{{`, `..` or a `/` where none belongs is refused. A value is only ever put into a file template, never into a command.
- **Secrets are generated on the server.** A file can be marked as a secret: the server makes random bytes itself and writes them once with mode `0600`. They are never printed, never part of a plan or its hash, and a check never reads them.

## The manifest (`module.json`, `stonewave.module/1`)

| Key | Meaning |
|---|---|
| `schema` | `stonewave.module/1` |
| `name`, `version` | lower case name; the version is digits and dots |
| `description` | `{"en": ..., "de": ...}`, one plain line each |
| `service_kind` | the `kind` of `stonewave server services` that tells whether the service is already there (`caddy`, `stalwart`, ...) |
| `allowed_paths` | every path any step of this module may touch; each is below `/etc/` or `/usr/share/keyrings/` |
| `params` | `name`, `type` (`domain`, `port`, `email`, `host_port`, `word`, `bool`), `required`, optional `default`, `description` |
| `steps` | the steps, in order |

A required parameter is used outside blocks only; a block `{{?name}}` is on an optional parameter (otherwise a missing value would be skipped silently, and the manifest does not load).

A template file (next to `module.json`) may use `{{name}}` for a declared parameter. A line pair `{{?name}}` ... `{{/}}` (each alone on its line) keeps the lines in between only when the parameter has a value. An optional parameter without a default may only be used inside such a block.

## The step kinds

Every step has `id`, `kind`, `description` (`en` and `de`) and `on_remove`. `on_remove` says what `module remove` does with what the apply set up (data always stays): `keep`, or one value per kind.

| Kind | Fields | Check (read only) | Needs root to apply | Touches |
|---|---|---|---|---|
| `apt_repo` | `key_url`, `key_fingerprint` (40 hex, pinned), `keyring_path`, `list_path`, `list_content` | the key file and the list line are there, and the primary key has the pinned fingerprint (`gpg --show-keys`) | yes | the two paths |
| `apt_package` | `package` | `dpkg-query -W -f=${Status}` | yes | the package |
| `file` | `path`, `mode`, `owner`, and `template` or `secret` (`{"bytes": 32, "encoding": "hex"}`) | content equals the rendered template; `stat` for mode and owner. A secret is only checked for existing with the right mode | yes | the path |
| `systemd_unit_enabled` | `unit`, `start` | `systemctl is-enabled`, and with `start` also `is-active` | yes | the unit |
| `firewall_allow` | `port`, `proto` | `ufw status`: only ufw is managed; where ufw is absent or inactive nothing blocks the port. A rule counts only when it allows the port for IPv4 from everywhere (`Anywhere`): a rule for one source, an IPv6-only row, `ALLOW OUT` and `ALLOW FWD` do not. `LIMIT` counts as allowed | yes | the port |

`on_remove` values: `apt_repo` keep/delete, `apt_package` keep/uninstall, `file` keep/delete (a secret: keep), `systemd_unit_enabled` keep/disable, `firewall_allow` keep/delete_rule.

`apt_repo` is only `ok` when the list holds exactly the wanted source line (any other `deb` or `deb-src` line is `differs`) and the key file holds exactly the one pinned primary key (not expired or revoked). A path that cannot be looked at is `not_collected` (needs root), never `missing`. `gpg --show-keys` runs with a throw-away `GNUPGHOME` (a new folder of mode 0700 under `/tmp`, removed afterwards), so a check never creates or changes `~/.gnupg`; there is no other write. A key file with a secret key or certificate record, or a primary key without a fingerprint, is not the pinned key.

A check gives each step `ok`, `missing`, `differs` or `not_collected`. `not_collected` means it could not be looked at (no root, a command that did not answer, a missing parameter) and is never "ok" and never "missing".

## Apply and remove

`stonewave module apply <module> [--param name=value ...] --plan-hash <sha256>` (root, Linux only):

1. It recomputes the plan on this machine and **refuses unless its hash is the one given** (exit `3`, nothing changed). So the person, or the device that signs the hash, applies exactly the plan they saw. Without root it refuses too (exit `4`). `--dry-run` prints the plan and changes nothing; the hash is then optional. (`module remove --dry-run` has to read the state folder, which only root can enter, so it needs root too and says so with exit `4`.)
2. It walks the steps in manifest order. Right before each step it looks at the machine (an earlier step changes what a later one finds) and does only what is not yet in the wanted state. It stops at the first failure with an error, and the steps after it are `not_run`. It ends with a `check` of every step and reports it.
3. A second apply changes nothing.

What each step kind does:

| Kind | Apply |
|---|---|
| `apt_repo` | Downloads the key with `curl -fsSL --proto =https --proto-redir =https` into a temp file in a new folder of mode 0700, with a **throw-away `GNUPGHOME`** in that folder (never `~/.gnupg`). `gpg --show-keys --with-colons` must show **only** primary keys equal to the pinned fingerprint (any other primary key, two primaries, an expired or revoked one, or no key at all fails the step before anything is installed). Only then `gpg --dearmor`, the result is checked again, and written atomically (temp file and rename) to `keyring_path` with mode 0644. The list file is written exactly as `list_content`, mode 0644. Then **`apt-get update`**: if it fails the step fails (an expired signing subkey shows up only here). The temp folder is deleted in every case. |
| `apt_package` | `DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends -o DPkg::Lock::Timeout=120 -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold <package>` (every `apt-get` this program runs waits up to two minutes for the dpkg lock, and keeps a configuration file the admin changed instead of asking). |
| `file` | Renders the template and writes it atomically with the manifest mode and owner, only to a path on `allowed_paths`. A secret is generated on the machine, written once with mode 0600 and never printed, hashed, logged or stored in the state file; a secret file with the wrong mode only gets its mode repaired, its content is never written again. |
| `systemd_unit_enabled` | `systemctl enable --now <unit>` (`enable` when `start` is false). When a file step changed a file and the unit already runs, `systemctl reload-or-restart <unit>` instead. |
| `firewall_allow` | If ufw is not installed it does **not** install it: the step is `skipped` with the note that no firewall is managed, and does not fail. If ufw is installed, `ufw allow <port>/<proto>`. |

Every command is a fixed argument list built from manifest fields, with no shell. A parameter only ever reaches the content of a file. A changing command runs with a cleared environment: a fixed `PATH`, `LC_ALL=C`, `LANG=C` and what the step names (`DEBIAN_FRONTEND`, `GNUPGHOME`), so a proxy, `HOME`, `APT_CONFIG` or `CURL_*` of the caller never reaches it; `curl` is started with `-q` (no `.curlrc`). The read-only probes (`stat`, `systemctl`, `dpkg-query`, `ufw`, `gpg`, in a check and inside apply and remove) run the same way on a real Linux machine: looked up in the same fixed folders and started with the cleared environment, so the caller's `PATH` does not choose the program and its locale does not change the words that are parsed (a program that is in none of them counts as not run). Only one apply or remove runs at a time (an exclusive `flock` on `/var/lib/stonewave-modules/lock`; the kernel drops it when the process ends, so a run that was killed leaves no stale lock; a second run is refused with `busy`). A path of the module that is a **symbolic link** is not followed and not replaced: the step fails and the link stays. Files are written with the owner and mode set on the open file (`fchown`/`fchmod`), never by path.

**State.** An apply writes what **it** changed to `/var/lib/stonewave-modules/<module>.json` (mode 0600, root; schema `stonewave.module_state/1`): the packages it installed (not those that were already there), the files it created or replaced, the ufw rules it added (a rule that ufw says it already had is not recorded), and the units it enabled or started. The record is written **before** the command that does it (the intent) and corrected when the command did not do it, so an apply that is killed in the middle can still be removed; `remove` therefore looks at the real state of a package, unit or rule before it undoes anything (a package that is not installed is not removed, a unit that is not enabled is not disabled, a rule that is not there is not deleted; the one corner is a cut-off `ufw allow` of a rule that already existed in a form `ufw status` does not show). What an earlier run recorded is never taken back by a later one. `remove` acts on what an apply recorded, so if an admin re-creates the same package, unit or rule by hand after the apply created it, `remove` removes that one too. A run that changes nothing writes nothing.

**Where it lives.** The folder is `/var/lib/stonewave-modules/` (root, mode 0700), deliberately **not** below `/var/lib/stonewave`, which belongs to the unprivileged service user: whoever can write the folder that holds the state could make a later root `remove` delete or overwrite other files. Every use checks that the folder is a plain folder (not a link) owned by root with no access for group or others, in a folder that is owned by root and not writable by others; otherwise both commands refuse (`state_dir_unsafe`) and change nothing. The same folder holds the lock file and `<module>.backups/`. A remove leaves the empty lock file there (deleting a lock file that another run may have open or be about to open is racy, so it stays), and a backup folder that still holds something it was told to keep.

**Backups.** The old content of a file an apply replaces is copied to `<module>.backups/<step id>-<hash of the path>.<n>` (mode 0600) before the file is touched, once per file. The name is taken from the first free number, so a backup is never overwritten (a run that was cut off cannot make a later run lose or swap one). If a later apply has to repair a file that is not what the module wrote last (somebody edited it), the edit is copied first (`edits` in the state) and that copy is never deleted by `remove`.

**What `remove` trusts.** The state file is read back as untrusted input. Before anything is touched every entry is validated: it belongs to a step of this module with the same kind; every file `path` is one that step touches and is on the module's `allowed_paths` (no `..`); every backup is `<module>.backups/<step id>-…` with a plain name; `orig_owner` has the manifest's `user:group` form; `orig_mode` has no set-id bits; a hash is 64 hex digits. Anything else refuses the whole remove (`state_invalid`, exit `1`) and changes nothing.

`stonewave module remove <module> --plan-hash <sha256>` (root) undoes **only what the state file says**, in reverse manifest order, and then deletes the state file and the backups of the files it put back or deleted. Its hash is the **remove-plan hash**, which `module plan` prints next to `plan_hash` (and `module remove --dry-run` too, as root). It is the SHA-256 of a canonical JSON of the manifest's steps in reverse order (`id`, `kind`, `on_remove`, `touches`); it does not depend on parameters, the machine or the state file, so it can be signed before anything is set up. Per kind, following the step's `on_remove`:

- a file the apply created is deleted, a file it replaced is restored from the backup with its old mode and owner; a file that is not what the apply wrote any more (changed by hand since) is **left in place** and said so, and the backup of the original stays and is listed (`kept_backups`); a generated secret is never deleted;
- a package the apply installed is removed with **`apt-get remove`, not `purge`**: configuration files the package keeps stay (dpkg then says `deinstall ok config-files`, which the check reads as "not installed"), as do packages it pulled in (no `autoremove`). `apt-get remove -y` can also remove packages that depend on the module's package; that is apt's normal behaviour. Debian packages mask their services when they are removed, so the units the module manages are unmasked again (`systemctl unmask`), and the machine looks as it did before for the check;
- a unit the apply enabled is disabled, one it started is stopped;
- a ufw rule the apply added is deleted with `ufw --force delete allow <port>/<proto>`;
- `on_remove: keep` leaves the step alone.

It never deletes anything the apply did not create. With no state file it says **"nothing to remove"** (exit `0`), so a second remove changes nothing. If a step fails, what is not yet undone stays in the state file, and a second `remove` finishes the job.

## Pins and what they do not promise

The `web` module pins Caddy's primary signing key fingerprint `65760C51EDEA2017CEA2CA15155B6D79CA56EA34`. It is corroborated by public sources (<https://github.com/caddyserver/dist/issues/83>, <https://caddy.community/t/cloudsmith-debian-repository-signing-key-expired/33954>) and was compared with the key file served at the module's `key_url` (fetched over TLS, inspected with `gpg --show-keys --with-colons` in a throw-away `GNUPGHOME`): the only primary key in it has this fingerprint. Caddy's install page does not print a fingerprint, so anyone who relies on the pin should repeat that comparison from a machine that is not the target. The pin protects against a swapped key; it does not promise that apt accepts the repository (the signing subkey has expired before).

`upstream` accepts any IPv4 address or lower case host name with a port: it is a proxy target chosen by whoever supplies the parameter, so whoever approves a plan should read it.

## The plan hash

`module plan` prints a `plan_hash`: SHA-256 over a canonical JSON of the schema name, module, version, the resolved parameters and every step with its content already rendered. The exact bytes are described in [docs/json.md](../docs/json.md). It does not depend on the machine, so an admin device can sign it before anything is set up. `module plan` also prints the `remove_plan_hash` that `module remove` takes (see "Apply and remove").

## Adding a module

1. Create `templates/<name>/module.json` and the template files next to it. Use only the step kinds above and only placeholders (`example.com`, `127.0.0.1:8080`).
2. Cite the official source of anything you pin (repository URL, key fingerprint) in a comment of the pull request; the manifest itself is plain JSON.
3. Add the module to `EMBEDDED` in `src/templates.rs` (`include_str!` for the manifest and each file). A test checks that every file in the folder is embedded and that every manifest parses and validates.
4. Add tests with made-up servers for the checks that are new. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test`.

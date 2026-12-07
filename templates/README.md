# Templates

Each folder here is one **module**: a declarative recipe for a service that a server may be missing. `stonewave module list` shows them, `stonewave module check <module>` says what is already in place, and `stonewave module plan <module> --param name=value` shows what a setup would change.

The manifests are embedded into the program (`src/templates.rs`), so they ship in the same signed release with the same checksums. There is no `apply` and no `remove` command in this version: modules are described, checked and planned, nothing more.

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

Every step has `id`, `kind`, `description` (`en` and `de`) and `on_remove`. `on_remove` says what a later removal would do (data always stays): `keep`, or one value per kind.

| Kind | Fields | Check (read only) | Needs root to apply | Touches |
|---|---|---|---|---|
| `apt_repo` | `key_url`, `key_fingerprint` (40 hex, pinned), `keyring_path`, `list_path`, `list_content` | the key file and the list line are there, and the primary key has the pinned fingerprint (`gpg --show-keys`) | yes | the two paths |
| `apt_package` | `package` | `dpkg-query -W -f=${Status}` | yes | the package |
| `file` | `path`, `mode`, `owner`, and `template` or `secret` (`{"bytes": 32, "encoding": "hex"}`) | content equals the rendered template; `stat` for mode and owner. A secret is only checked for existing with the right mode | yes | the path |
| `systemd_unit_enabled` | `unit`, `start` | `systemctl is-enabled`, and with `start` also `is-active` | yes | the unit |
| `firewall_allow` | `port`, `proto` | `ufw status`: only ufw is managed; where ufw is absent or inactive nothing blocks the port | yes | the port |

`on_remove` values: `apt_repo` keep/delete, `apt_package` keep/uninstall, `file` keep/delete (a secret: keep), `systemd_unit_enabled` keep/disable, `firewall_allow` keep/delete_rule.

`apt_repo` is only `ok` when the list holds exactly the wanted source line (any other `deb` or `deb-src` line is `differs`) and the key file holds exactly the one pinned primary key (not expired or revoked). A path that cannot be looked at is `not_collected` (needs root), never `missing`. `gpg --show-keys` can create an empty `~/.gnupg` of the calling user on a machine where gpg never ran; there is no other write.

A check gives each step `ok`, `missing`, `differs` or `not_collected`. `not_collected` means it could not be looked at (no root, a command that did not answer, a missing parameter) and is never "ok" and never "missing".

## Pins and what they do not promise

The `web` module pins Caddy's primary signing key fingerprint `65760C51EDEA2017CEA2CA15155B6D79CA56EA34`. It is **corroborated by public sources** (<https://github.com/caddyserver/dist/issues/83>, <https://caddy.community/t/cloudsmith-debian-repository-signing-key-expired/33954>), **not yet verified against the key file**. Caddy's install page does not print a fingerprint. A human has to compare it with a key file they fetched over TLS and inspected (`gpg --show-keys --with-colons`) before any apply relies on it. The pin protects against a swapped key; it does not promise that apt accepts the repository (the signing subkey has expired before).

`upstream` accepts any IPv4 address or lower case host name with a port: it is a proxy target chosen by whoever supplies the parameter, so whoever approves a plan should read it.

## The plan hash

`module plan` prints a `plan_hash`: SHA-256 over a canonical JSON of the schema name, module, version, the resolved parameters and every step with its content already rendered. The exact bytes are described in [docs/json.md](../docs/json.md). It does not depend on the machine, so an admin device can sign it before anything is set up.

## Adding a module

1. Create `templates/<name>/module.json` and the template files next to it. Use only the step kinds above and only placeholders (`example.com`, `127.0.0.1:8080`).
2. Cite the official source of anything you pin (repository URL, key fingerprint) in a comment of the pull request; the manifest itself is plain JSON.
3. Add the module to `EMBEDDED` in `src/templates.rs` (`include_str!` for the manifest and each file). A test checks that every file in the folder is embedded and that every manifest parses and validates.
4. Add tests with made-up servers for the checks that are new. Run `cargo fmt`, `cargo clippy --all-targets -- -D warnings` and `cargo test`.

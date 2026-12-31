# Relay protocol

How the Stonewave daemon (`stonewaved`, started as `stonewave daemon`) on your server talks to Wave. The daemon only connects **outbound** (HTTPS, port 443). Nothing listens for Wave on your server.

What the relay can do with this line: carry bytes to the **agent SSH on `127.0.0.1:2222`** of your server (or the free port `setup` took where that one was taken), and cut the line. What the agent may then do is decided by that SSH with certificates, not by Wave. The relay holds no key that is trusted on your server. The daemon cannot run a command; it opens a TCP connection to its fixed local address and copies bytes.

## The server key

`stonewave connect` makes an Ed25519 key on the server (`/var/lib/stonewave/server.key`, mode 600, owner `stonewave`). The private half never leaves the server. The public half is registered with Wave when the server enrols.

## Enrolment: `POST /v1/relay/enrol`

`Authorization: Bearer <one-time token of the sign-in>` (valid 15 minutes). JSON body `{public_key, proof, host, os, version}`:

- `public_key`: the 32 raw bytes of the Ed25519 public key, base64url without padding.
- `proof`: an Ed25519 signature (base64url) over `"sw-enrol1\n" + sha256hex(token) + "\n" + public_key`. Only the holder of the key can enrol it, and only for this token.

The answer is `{server_ref, server_id, name, status, company}`. `server_ref` (`<company id>.<server id>`) is not a secret; it is saved in `/var/lib/stonewave/server.json` with the relay address.

## Signed requests

Every other request carries:

| Header | Value |
|---|---|
| `Authorization` | `Stonewave-Server <server_ref>` |
| `X-SW-Time` | unix time in milliseconds (at most 60 s off) |
| `X-SW-Nonce` | 16 random bytes, base64url, used once |
| `X-SW-Sig` | Ed25519 signature, base64url |
| `X-SW-Session` | the session from the stream's `hello` (only for `/up`) |

The signature is over these lines joined by `\n`:

```
SW1
<METHOD>
<path and query as sent>
<X-SW-Time>
<X-SW-Nonce>
<sha256 hex of the body; of the empty string for GET>
<server_ref>
<session, or - for the stream request>
```

A signature for one request is worthless for any other. `src/relay.rs` has a test vector (`signs_exactly_like_the_relay_expects`) that the relay's own tests check too.

## `GET /v1/relay/stream` (Wave to server)

A response that does not end: one JSON object per line. One stream per server; a new one replaces the old. It ends after at most 10 minutes (`bye`) and the daemon reconnects with a growing pause (1 s up to 30 s). The daemon treats 90 s of silence as a dead line.

| Frame | Meaning |
|---|---|
| `{"t":"hello","session",...,"heartbeat_s"}` | first line; the session goes into `X-SW-Session` |
| `{"t":"ping"}` | every 20 s |
| `{"t":"open","ch"}` | connect a channel to the agent SSH (at most 4 at a time) |
| `{"t":"data","ch","d"}` | bytes for the SSH (`d` base64url, at most 16 KiB before encoding) |
| `{"t":"close","ch"}` | end the channel |
| `{"t":"bye","reason"}` | `revoked`: Wave cut this server off for good. The daemon closes the line, waits 20 s and asks again on a new connection; if Wave says it a second time (and no healthy line came up in between), it exits with status 78 and systemd does not restart it. Other reasons: reconnect |

`open` carries a channel number and nothing else. Frame types this version does not know are ignored.

**Known limit.** What Wave sends down is protected by TLS only; the frames carry no signature of Wave's own and the daemon does not pin the relay's certificate. Someone who sits inside the TLS connection (an inspecting proxy that the server trusts) could send frames. The two-step `revoked` above stops a single injected frame from ending the daemon for good. It does not stop a proxy that keeps answering: one that sends `hello` and then `bye revoked` on every connection starts the two steps over each time (a healthy `hello` resets the count), so the daemon reconnects every 20 s and the line never stays up. That is a denial of service, not access: it gains nobody a login. If the proxy answers `revoked` on every connection without any `hello`, the daemon does stop after two tries. What an `open` or `data` frame can reach is still limited by the agent SSH, which wants a certificate the admin's device signed. Signed down-frames (or a pinned relay key) need a key of Wave's own in the contract; until then this stays a known limit. Signing at least the control frames (`bye`) is the intended fix.

## `POST /v1/relay/up` (server to Wave)

NDJSON body, at most 256 KiB and 64 frames. Frames are sent in batches (frames that come close together share one request), except `services`, which always has a request of its own:

- `{"t":"opened","ch"}`, `{"t":"open_failed","ch"}`, `{"t":"close","ch"}`
- `{"t":"data","ch","d"}`
- `{"t":"health","v":{ts, version, checks[{id, level, detail}], metrics{...}, units{...}}}` once a minute: the `stonewave doctor` checks and a few fixed numbers (disk, memory, load, uptime, pending updates, whether the two SSH services run).
- `{"t":"services","v":{schema, ts, items[{kind, id, name, version, state, units[], ports[{port, scope}]}], not_collected[{what, reason, needs}]}}`: which services run on a Linux server (below).

Nothing else is ever sent: no file names, no process list, no logs.

### The services report

**What.** The report of `stonewave server services` (`schema` `stonewave.services/1`, fields in [json.md](json.md), `ts` in unix seconds), collected by the daemon with its own rights: user `stonewave`, no sudo, nothing is read that the command does not read. It holds the names of the recognised services, their systemd units or containers (images without the registry host), versions, states and ports; no file contents, paths, environment values or log lines. What it cannot look at is listed in `not_collected` (as a rule: which process holds which port needs root, and Docker needs access to its socket). Only a Linux server sends it, never a Windows PC.

**When.** The daemon looks once a minute. It sends the report once the line is up after its start, when the content has changed (the time of the look alone does not count), and else at most every 15 minutes, also across new lines. Because a report replaces what Wave knows, a look that could not see something the last one sent could (the service list, the stopped services, the containers) is not sent at once: only when it stays that way for 15 looks in a row. A single value that could not be read, such as a version, is sent as `null`.

**How.** One request with exactly this one frame: never together with bytes of a channel, `opened`, `close` or `health`. It is collected and posted beside the line, so a slow look or a slow request holds up nothing, and a failed one does not end the line.

| Answer to that request | What the daemon does |
|---|---|
| `200` | waits for a change, or 15 minutes |
| `400 bad_frame` | sends no services report for a day, then tries again (a Wave that does not know the frame yet answers this); says so once in its log |
| no answer, `5xx`, `409 no_stream` | tries again at the next look |
| any other refusal, `server_revoked` included | waits for a change, or 15 minutes; the stream and `health` decide about the line |

**Made to fit.** Wave refuses the whole report when one value is off, so the daemon sends only what fits:

| Value | Rule | What does not fit |
|---|---|---|
| `items` | at most 64, `id` unique | the server's own services stay first, then Kamal apps, then single containers; the rest is left out. A single container (`container:<name>`) with a name the daemon has not sent since its start is sent only once it was made at least ten minutes ago, so that throwaway containers do not become services; one that was sent before is sent again at once, also when it was made anew |
| `id` | 1 to 100 of `A-Za-z0-9._:@-`, starting with a letter or digit | the item is left out (an id is never shortened) |
| `name` | 1 to 80 of letters, digits, spaces, `._:@+()/-`, starting with a letter or digit | other characters are removed, then cut; if nothing is left, the `kind` |
| `version` | `null`, or 1 to 40 of `0-9A-Za-z.+~:_-`, starting with a letter or digit | `null` |
| `units` | at most 8, each 1 to 100 of `A-Za-z0-9@:._-`; `compose:<project>/<service>` is written `compose:<project>:<service>` | left out |
| `ports` | at most 16, `port` 1 to 65535, `scope` `local` or `public` | open to the outside are kept first |
| `not_collected` | at most 16; `what` 1 to 40 of `a-z0-9_.:-` (the spaces of the command's words become `_`); `reason` 1 to 200 and `needs` 1 to 120 characters (UTF-16 units); all of it at most 8000 bytes as compact JSON with a blank after each `:` and `,` | text is cut; too many entries are replaced by one that says so |

Whenever services, units or ports are left out, `not_collected` says so, so a cut list is not taken for a complete one.

## A Windows PC (PC mode)

On a Windows PC the same daemon (`stonewave daemon`, started by a scheduled task of the signed-in user, no administrator rights) uses the same two requests, with these differences:

- **Health only, every `open` refused.** The PC sends the health report and nothing else. A `{"t":"open"}` is answered with `{"t":"open_failed"}` at once and **nothing is connected locally**: the settings of a PC have no address to connect to and no room for a channel (`Settings::pc`), so it holds even if the address were set by mistake. `data` for a channel that was never opened finds no channel. There is no agent sshd, no agent user and no open port on a PC. A test puts a real listener where a Linux server would connect and shows it never gets a connection.
- **The report** has the same shape and the rules Wave applies when it rebuilds a frame (relay/protocol.ts: ids `^[a-z_]{1,24}$`, at most 20 checks, detail at most 200 characters, `version` `^[0-9A-Za-z.+-]{1,24}$`, at most one frame per 20 s; the daemon sends one a minute). Metrics: `disk_free_mb`, `disk_total_mb`, `mem_available_mb`, `mem_total_mb`, `uptime_s`; no `load1`, no `updates`, and a value that cannot be read is left out. `units` is `{}` (Wave keeps only sshd units). The checks are the `stonewave doctor` checks of a PC (`os`, `arch`, `curl`, `outbound`, `disk`, `connected`, `task`) plus `reboot_required`.
- **`bye` revoked** is believed after the same two steps. After the second the daemon writes the marker file `revoked` next to the key and exits with 78. (`stonewave revoke` on a PC writes the same file first, with a text that starts "Stopped by you"; `status` tells the two apart, and `connect` reuses the key only after the user's own marker.) The wrapper of the task stops on 78 and whenever the marker is there; the daemon itself exits 0 without connecting when it starts with the marker present. `stonewave connect` (a new key) removes the marker.
- **`403 relay_not_enabled`** on the stream (the company has no server connections switched on) is logged once in a calm sentence and shown by the `task` check of `doctor`; the daemon keeps asking with the usual pauses.
- **Files:** everything lives under `%LOCALAPPDATA%\stonewave\`: `server\` (key, identity, `tunnel.json`, `health.json`, `revoked`, the wrapper and the record of process ids) and `logs\stonewaved.log` (about 1 MB, then one `.old`). Both folders are private to the user.
- **Known limit, as on Linux:** nothing Wave sends is signed. Two injected `bye revoked` can stop the daemon for good (a denial of service, no access: the PC takes nothing in).

## Sizes and limits

The daemon posts with the system's `curl` (one request per batch). Config goes to curl on stdin, so signatures never show in a process list. Plain `http://` addresses are accepted only for the local machine (`127.0.0.1`, `localhost`, `::1`), for tests.

## On the server

`stonewave status` shows the line (`/var/lib/stonewave/tunnel.json`), the agent SSH and the last health report. `sudo stonewave revoke` stops the daemon and the agent SSH, empties the trust list and locks the agent user, also without internet. `sudo stonewave setup` opens it again.

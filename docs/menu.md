# The menu

`stonewave` on a terminal opens a full-screen menu: one home page that says how things stand and what can be done. It is the one tool for all of
Stonewave (Wave, Elara, Time and your servers): the place to see the account and this computer, to connect a coding agent and set up its station, to
check and set up a server, and to see the company and its fleet.

```
stonewave                       # the full-screen menu on the home page (a terminal is needed)
stonewave agents                # the same menu, opened on the page of the coding agents (Esc leads to the home page)
stonewave --lang en             # the home page, the search and the help in English
stonewave --plain               # the start page as plain text: the same areas and summaries, nothing is asked (German, like the menu)
stonewave --plain --lang en     # the same page in English
stonewave agents --plain        # the coding agents as plain text
stonewave actions               # every action the menu offers, as a list (also `--json`, for scripts and agents)
```

## The home page

```
 ≈ stonewave  v0.7.0                                      ● angemeldet · Example Co
┌ Bereiche ────────────────────────────┬ Dieser Computer ──────────────────────────┐
│   Übersicht                          │ Windows-PC · desktop-1                    │
│   Konto                   ● angemeldet│                                           │
│ › Dieser Computer             ● online│ Wave           ● online                   │
│   Agenten                 2 verbunden │ Programm       Version 0.7.0              │
│   Wave                          kommt │                                           │
│   Apps                          kommt │ Das kannst du tun                         │
│   Elara                         kommt │   Zustand dieses Computers zeigen         │
│   Time                          kommt │   Diesen Computer prüfen                  │
│   Verbindungen                  kommt │   …                                       │
│                                      │                                           │
│                                      │ Als Befehl: stonewave status --json       │
└──────────────────────────────────────┴───────────────────────────────────────────┘
 ↑↓ wählen   Enter öffnen   / suchen   ? Hilfe   q beenden
```

Left, the areas of this computer, each with a state as a symbol **and** a word (`● angemeldet`, `○ nicht angemeldet`, `! abgelaufen`; never colour alone).
Right, what the selected area says (its state, read from the same files and facts the menu always read: the sign-in in the keychain, this computer,
the agents on it, the last read of the fleet, the version of the program; nothing is made up), **Das kannst du tun** (the actions of that area from
`stonewave actions` that exist on this computer), **Als Befehl** (the typed command of the selected action) and, when one is clear, a **Nächster
Schritt** (for example "Anmelden" before anybody is signed in; when there is none, nothing is said).

| Area | What it is | Enter opens |
|---|---|---|
| **Übersicht** | how things stand: account, this computer, agents, fleet, the program | a page that lists the company, the fleet and the program's update |
| **Konto** | signed in or not, who, which company | the Konto page below (signed out: Enter signs in at once) |
| **Dieser Computer** | what this computer is (Linux server, Windows PC, Mac) and its state | the server area below (a Mac: one calm sentence) |
| **Agenten** | the coding agents connected here | the agents page below |
| **Wave**, **Apps**, **Elara**, **Time**, **Verbindungen** | announced, not built yet: dim, with `kommt` | one honest sentence and Esc; **Wave** also has "In Wave öffnen" (the address of the sign-in, else `STONEWAVE_WAVE_URL`, else the address the wizard proposes) |

What this computer has decides what is shown: a **Linux server** shows no Apps, Elara or Time (they have nothing for a server); **as root** only
*Dieser Computer* is shown (the agent commands refuse root anyway).

## The wave

When `stonewave` opens the menu, the banner's wave plays first and the home page follows at once. The first start after each version plays the whole wave (1.25 s), later starts a short one (0.5 s). Any key skips it, and that key is used up: `q` does not quit and Enter does not open anything (Ctrl-C still quits). The fleet is read right after the first picture, so the wave delays nothing. It is off with `NO_COLOR`, `TERM=dumb`, `STONEWAVE_NO_ANIM` or `CI` set (and not empty), on a terminal narrower than 57 columns, and with `--plain` and `--no-input`; `stonewave agents` opens without it. The version that has played the whole wave is noted in the file `banner-seen` in the config folder (next to the keys); a note that cannot be read or written is ignored.

## Keys

| Key | Does |
|---|---|
| ↑ ↓ (or `j` `k`) | choose |
| Enter or → | open the area, or run the picked action |
| Tab / Shift-Tab | pick an action on the right (↑ ↓ then choose among them, Enter runs it, Esc or ← goes back to the list) |
| Esc, ← or `q` | **one level back**, always; on the home page Esc and `q` leave the menu |
| `/` | the search, from every page (not in a text field, where it is a letter) |
| `?` or F1 | the help of the page (F1 works in a text field too; the question mark needs Shift on a German keyboard) |
| `c` | shows the typed command of the picked action; this program has no way to the clipboard, so it says so and does not copy |
| Ctrl-C | quits, anywhere |

Every page ends with one quiet line of at most five keys that work there. The search and the help lie over the page, which is **dimmed** behind them.

## The search

`/` opens it over any page. It lists every action of this computer (the list of `stonewave actions`) and filters as you type: a plain,
case-insensitive substring of the German label, the English label or the command, and umlauts match with and without their spelled-out form
(`prüfen`, `pruefen`, `prufen`). Each result shows the typed command on the right, with the match marked. Enter runs the action the way its menu
entry does, or opens its page (what it opens lies on top of the page you came from, so Esc is one step back); Esc closes the search. Actions that are
announced but not built yet are found too and open their "kommt" page.

## Narrow windows

Under **70 columns** the home page is one list with the state on every row, and Enter opens the detail of the area as a page of its own (then Enter
opens the area, ↑ ↓ pick an action). The menu still needs 50×16; below that the plain menu is shown with a line saying why.

## Language and colour

The home page, the search, the help and the footers speak the language of `--lang` (German by default, English with `--lang en`). The pages below the
home page (the agents wizard, the server area, the fleet, ...) are German for now; the **Konto** page speaks both languages. Colour is the menu's own palette: one cyan accent, green, amber,
grey. With `NO_COLOR` there is no colour at all: the states keep their symbol and word, the selected row is reverse video and the dimmed page is the
"faint" attribute. 256-colour terminals get indexed colours; true colour is used only where the terminal says so (`COLORTERM`, Windows Terminal).
The menu never rings the bell.

## The Konto page

Signed in, **Konto** shows what the account says about you, the same facts as `stonewave account` (`--json`: `stonewave.account/1`, see [json.md](json.md)):

```
  ≈ stonewave  v0.7.0 · Konto

  ● Konto

  Person      Sam
  Firma       Example Co
  Plan        Example Plan
  Gültig bis  2027-01-31
  Anmeldung   bis 2099-01-01

  › Im Browser öffnen
    Neu anmelden
    Abmelden …

  https://account.example.com/portal

  ↑↓ wählen · Enter öffnen · Esc oder q zurück
```

- **The page opens at once.** Person and company come from the sign-in on this computer. Plan and end date are read from the account beside the menu (two
  `GET`s with the person's own, read-only sign-in; a token that ran out is renewed once). Until the answer is there the page says `Dein Konto wird gelesen …`;
  after eight seconds it says that the account is slow and keeps reading. Esc works all the time.
- **Gültig bis** is shown when the subscription has an end: it was cancelled to the end of the period, it was granted by hand, or it is in the grace time after
  a failed payment. A plan that renews shows **Verlängert am** instead. Without a subscription the page says `kein aktives Abo`.
- **Im Browser öffnen** opens the portal of the account that issued the sign-in (`<account>/portal`) and shows the link on the page. Buying, changing and
  cancelling happen there; the CLI has no checkout. The command `stonewave account` only prints the link, it never opens a browser.
- **When the account says no, the page says it in one calm sentence** and stays usable (the sign-in entries are still there; `r` reads again): you are no longer
  in this company (`not_member`), please sign in again (`wrong_role`, or a sign-in that is no longer valid), the account cannot be reached, or the account
  answered in a way this version does not know, so update the CLI. Never a code, never a trace.
- It keeps working at 80×24 and at 60×16 (the sign-in date and the spare lines go first), without colour (`NO_COLOR`) and with `--lang en`, when the page
  speaks English (`Account`, `Company`, `Plan`, `Valid until`, `Open in the browser`).
- Everything that comes from the account is cleaned of control characters before it is shown, and clipped to the line.
- The search finds the page as **Konto, Plan und Abo zeigen** (`account.show`).

## What it never does

The menu **only starts commands that exist**: `stonewave agent connect`, `agent status`, `agent disconnect`, `agent station run|status|pause|resume`,
and, in the server area, `doctor [--health] --json`, `server updates --json`, `server logs --errors --since 1h --json`, `server services --json`, `status --json`, `setup [--dry-run]` and `revoke [--dry-run]`,
as separate processes with separate arguments (never through a shell). It does not bypass what they check: the limits, the folder checks, the lock and
the restrictions of the wake command are all in `station run`, and the preview is that command's own `--dry-run`.

- The agent's **key is never typed, shown or written** by the menu. A key from a sign-in goes into the private file `agent connect` makes. For an agent
  whose key lives in a secret store, the menu asks for the *name* of the environment variable (a value that looks like a key is refused as a name), and
  the station reads the variable of its own process.
- Every step that changes something is a question with **Nein** as the default; Enter on it does nothing. The service file is shown whole before it is
  written.
- The only files the menu writes by itself are `<agent>.profile.json` (what the wizard decided: rooms, folder, where the key comes from) and, when you
  say yes, the user service file.

## The pages below the home page

These are the pages the home page opens (and the search, and the overview page): the agents page (area *Agenten*), the server area (*Dieser Computer*),
the sign-in page (*Konto*), and, from the overview page or the search, the company, the fleet and the tool page (version, help, "Nach Updates suchen").
The summaries they show are cheap: files of this user and the plain facts of the sign-in in the keychain (never the token itself), no network, no
root. Where a page would need a sign-in it says "nicht angemeldet". The home page reads them again every few seconds.

| Page | Summary (example) | What the page does |
|---|---|---|
| **Agenten** | `2 verbunden · Station läuft` | the agents page below |
| **Server** | on a Windows PC `dieser Rechner · Windows-PC · online` (or `· nicht verbunden`, `· verbindet`, `· angehalten`, `· von Wave getrennt`, `· von dir getrennt`, `· offline`, `· noch keine Meldung`; read from the PC's own files, no program is started), on a Mac `dieser Rechner · Mac` (not a server yet), on Linux `dieser Rechner · nicht eingerichtet` / `eingerichtet` (and, after a check, `· 1 Warnung`) | the server area below |
| **Firma** | `<Firma>` when signed in, else `nicht angemeldet` | signed in: runs `stonewave company show` and shows name, members, modules and units; not signed in: one sentence and Enter signs in |
| **Flotte** | `6 Agenten · 2 aktiv · 1 Freigabe offen` (signed in; `stonewave fleet` until it was read, `noch nicht verfügbar` when the Wave server lacks the routes) or `nicht angemeldet` | signed in: the agents (name, kind, how they are as Wave says it, what they work on, last session) and the open approvals below them; the page is read again every few seconds. Up and Down choose an approval, **Enter shows its link** (and opens it in the browser when it is Wave's own); approvals are decided in Wave, never here. Not signed in: one sentence and Enter signs in. A server without the routes: one sentence, nothing to press. Nothing on this page changes anything (only `GET`) |
| **Konto** | the person's name, or `nicht angemeldet` | not signed in: **Enter signs in at once** (runs `stonewave login`, no page in between). Signed in: the page **Konto** with who, which company, **Plan** and **Gültig bis**, and three entries: *Im Browser öffnen*, *Neu anmelden* and *Abmelden …* (a question with *Nein* as the default, runs `stonewave logout`). See "The Konto page" below |
| **Werkzeug** | `Version 0.2.0` | version with commit, where the program lives, the help text (`stonewave --help`), and **Nach Updates suchen**: it runs `stonewave update --check` and shows the answer; when there is a newer release it asks *Jetzt aktualisieren?* (*Nein* is the default) and only then starts `stonewave update` with the terminal handed over, so its checks and refusals are seen as they are |

When nobody is signed in (and this computer has a keychain, and the menu does not run as root) the cursor of the home page already waits on **Konto**: signing in is
one key, Enter. The menu steps aside while `stonewave login` has the terminal (the browser opens, the code and the four words stay on the screen) and comes
straight back when it worked. On a computer without a keychain the Anmelden, Firma and Flotte pages say so in one sentence and offer nothing; `stonewave whoami`,
`stonewave company show` and `stonewave fleet` then sign in for that one call.

Esc on any of these pages is one step back; the home page is left with `q` or Esc. **As root** the home page shows only
*Dieser Computer* (the agent commands refuse root anyway).

## The server area

On a Mac the area is one page with one calm sentence (the one `status` and `server …` print there: "Das ist ein Mac. Server-Befehle sind für Linux-Server; hier verbindest du Agenten (`stonewave agents`)."), taken from the same place as the commands. There is no list, no command starts, and Esc or q goes back; if a captured command still says "not here" (exit code 4, or JSON with `"applicable": false`) the menu shows its sentence on a normal page, never as a failure.

**On a Windows PC** the area is a list of six entries, the ones that work on a PC, with the same words and the same page style as the Linux list (under "Dieser Rechner · Windows-PC · online"):

| Entry | Starts | Typed | Asks first |
|---|---|---|---|
| Verbinden … | `connect` (in the terminal, the menu steps aside) | `stonewave connect` | yes: one page that says what it does (sign-in in the browser, no administrator rights, a background task of your user that sends a report every minute and takes nothing from Wave), then "Ja" starts the command, which asks again |
| Prüfen | `doctor --json` | `stonewave server check` | no |
| Zustand | `status --json` | `stonewave server status` | no |
| Updates | `server updates --json` | `stonewave server updates` | no |
| Logs | `server logs --errors --since 1h --json` | `stonewave server logs` | no |
| Trennen … | `revoke --yes` (in the terminal, the menu steps aside) | `stonewave revoke` | yes: one page that says what it does (the PC goes offline in Wave, the task `Stonewave-PC` is ended and removed, the key stays, `stonewave connect` brings it back; no administrator rights, no internet), **Nein** is the default and Esc goes back; "Ja" runs `revoke --yes`, because this page was the question |

Prüfen, Zustand, Updates and Logs are read-only pages in the style of the demos, in German (the sentences of the JSON, which is English, are said in German by the same table `stonewave status` uses). **Updates** on a PC shows two rows: the pending Windows updates are "nicht gelesen: Windows Update kümmert sich darum", and "Neustart nötig" says ja or nein; the menu installs nothing. **Logs** shows the errors of the last hour from the two own files of the PC (the log of the background task and the audit log, secrets blacked out), newest first, "Alles ruhig." when there are none, and one sentence when the PC has no log yet. There is no Gesundheit (it is for Linux servers and still says exit 4 on a PC), no Einrichten and no Zugang sperren (Trennen is the revoke of a PC). Nothing here asks for administrator rights. The rest of this section is the Linux server.

Seven entries, each the menu's way to start a command that also exists typed (`stonewave server …` is another name for the old command):

| Entry | Starts | Typed | Needs root |
|---|---|---|---|
| Prüfen | `doctor --json` | `stonewave server check` | no |
| Gesundheit | `doctor --health --json` | `stonewave server health` | no (some checks say so with ○) |
| Updates | `server updates --json` | `stonewave server updates` | no |
| Logs | `server logs --errors --since 1h --json` | `stonewave server logs` | no (without the right to read the journal it says one sentence: "nicht lesbar", with the reason, and the typed `sudo` command) |
| Zustand der Leitung | `status --json` | `stonewave server status` | no (without root it says it cannot read the state and names the sudo command) |
| Einrichten … | `setup --dry-run`, then (after "Ja") `setup` | `stonewave server setup` | yes |
| Zugang sperren … | `revoke --dry-run`, then (after two "Ja") `revoke` | `stonewave server revoke` | yes |

Results are shown in the style of the demo screens: one mark per check (✓ fine, ● for your information, ◆ worth a look, ✗ failed, ○ not checked), the
label on the left, what it found on the right, one sentence of verdict below.

- **Changes are questions with *Nein* as the default.** `setup` always shows its own `--dry-run` preview first, whole, then the question; Enter on it
  changes nothing. `revoke` shows its preview and asks twice. After a "Ja" the real command gets the terminal and asks its own questions as well
  (the menu never passes `--yes`, with one exception: on a Windows PC "Trennen" runs `revoke --yes` after its own confirm page, which says what happens and has **Nein** as the default).
- **sudo:** a command that needs root is not started without root. The menu does not call sudo; it shows the exact typed command
  (`sudo stonewave server setup`) and that `sudo stonewave` opens the whole menu as root.
- A result that is not the expected JSON is shown as the command printed it.
- **Updates** shows what waits (security updates, other updates, the age of the package lists, a pending reboot) and, as rows marked ●, the command an
  administrator would type. **The menu installs nothing and starts nothing that changes the server**; Enter or Esc on the page goes back. **Logs** shows the
  errors of the last hour, newest first (↑↓ scroll); with nothing to show it says "Alles ruhig."; without the right to read the journal it says one sentence and
  the typed command with sudo. Both pages end with the typed command, so the same thing can be done in a terminal.

**`admin` is not in the menu.** The interim signer (`stonewave admin init`, `sign`, `trust`, `untrust`, `list`, `revoke-cert`) has no page: `ssh-keygen` asks
for the passphrase on the terminal, and a menu page must not stand between a person and that question. The six actions are in `stonewave actions --json`
(`human_only`), and the menu shows none of them. When Wave signs the certificates, the page that replaces them belongs here.

## The agents page

What the main screen was before the start page existed. It is unchanged; it opens with the cursor on "Agent hinzufügen". The agents on this computer (name, program, where the key comes from, whether the station runs, is paused, or only has a service), then **Agent
hinzufügen**, **Agent verbinden**, **Status** and **Beenden**. The lists are read again every few seconds.

An agent's page offers what fits its state: status of the station, a check of the line to Wave, running the station here (in the foreground; Ctrl-C ends
it and brings you back), pause / resume, stopping or starting the service, setting up or removing the service, and disconnecting.

## "Agent hinzufügen"

The first entry under the agents. Arrow keys and Enter, German screens, Esc goes back one step. It starts with one question and three plain ways:

- **Einen Agenten mitbringen, den ich schon habe**: the flow below. It works today.
- **Einen Agenten, den Wave für mich betreibt** (for example a Gemini agent): one sentence, "Kommt bald: Wave bereitet das gerade vor. Bis dahin richtet Stonewave gehostete Agenten für dich ein.", and Esc.
- **Einen neuen Agenten in Wave erstellen**: one sentence, "Kommt bald: Das Anlegen in Wave wird gerade gebaut.", and Esc.

Bringing one:

1. **Kind**: Claude Code, Codex, Grok Build; the programs found on this computer come first. With exactly one program found the question is skipped. A program that is not installed here says so and how to install it; nothing goes on.
2. **Name**: a suggestion made of the program and this computer ("Claude Code (box)"), changeable, 1 to 30 characters (Wave keeps 30). The name is
   only **a suggestion for Wave's page** (`stonewave agent connect --name`); the person confirms the agent there. It
   is never a right, and the menu reads back what the agent is really called. Typing it is optional: Enter keeps the suggestion.
3. **Sign in**: the wizard's sign-in step (see below), with the program and the name chosen. Enter starts `stonewave agent connect --engine <program>
   --name <name> --no-station --lang de`.

**What it cannot do yet:** the menu cannot create the agent in Wave. Create it in the Wave app (Team, Agent hinzufügen) and press "Gerät verbinden"
there first (the connect window stays open for a short time); the sign-in page offers only such agents. The screen says so before Enter. Hosted agents
are not available from the CLI yet: the second and third way above say so and start nothing.

## The wizard "Agent verbinden"

### The simple way (for every normal computer)

The first entry, "Neuen Agenten anmelden", is the default. A first connect is a few screens:

1. **Program**: the one that is installed (Claude Code, Codex, Grok Build); with several, a short list. Nothing else is asked: **no name is typed**. The
   agent is the one the person picks in Wave, and the menu reads its name back afterwards. Enter starts `stonewave agent connect --engine <program>
   --no-station --lang de`.
2. **Sign in**: the menu steps aside and the sign-in runs in the terminal, in German: the **browser is opened** on the account's page (not on a server
   without a display, not with `--no-browser`; then the link is shown), the **code and the four words stay on the screen** (the person checks that the
   page shows the same words), and while it waits it says what for and how long: "Warte auf deine Bestätigung im Browser · 0:42 vergangen · der Code gilt
   noch 9:18", then "Wave richtet den Agenten ein · 0:35 von höchstens 10:00". After 90 seconds of "not ready" it says plainly "Wave wartet auf einen
   Admin, der den Plan anwendet" and, at the end of the ten minutes, what to do (tell an admin; the confirmation stays valid; run it again afterwards).
3. **Station?**: "Später" is the default, and ends the wizard: the agent is connected (**Fertig**). After a sign-in that worked the menu comes straight back (no "press Enter" pause; after a failure the pause stays so the message can be read), and "Später" ends with one status line on the agents page instead of a screen of its own. "Ja, jetzt mit den üblichen Einstellungen" goes on:
   - **Defaults** (one screen): Wave's address (the one the sign-in made), the rooms (**all** the agent may write in, also ones it is added to
     later; it is only woken where a person mentions it; `r` changes the choice), the folder (`~/wave-agents/<name>`, `o`), the limits (20 minutes and 40 turns, 2 USD estimate, 10 per hour,
     50 per day, 20 per hour per Claude account, one session per room, only people of the company, no command tools; shown, not changed here), `w` changes the address. Enter sets it
     up: the preview (`station run ... --dry-run`, nothing started, nothing created) must be **clean before anything is remembered**; then the profile is
     saved.
   - **Service** (Linux, macOS): the whole file is shown, *Nein* is the default, Enter installs nothing. Details below.

The test run (looking into the inbox once, `--once`) and everything else (pause, service, other rooms) are on the agent's page.

### "Mehr …": a server with a secret store

Behind "Mehr …" there is "Auf einem Server mit Secret-Store", for an agent that exists in Wave already and whose key is in a secret store (typical for a
server). It says on every screen what it is for and how to leave it. It is the long way, with numbered steps: program, name, Wave address, key source
(the name of the environment variable, and for a service the command of the secret store), rooms (all chosen at first), folder, limits, preview, test
(`--once`), service.

### Details that apply to both

- **Wave address** (server way, or `w` on the defaults): proposed from the address the sign-in made, then `STONEWAVE_WAVE_URL`, the address of another
  agent here, else `https://wave-dev.preview.stonewavetech.com`. Editable; `https` only (plain `http` only for this machine).
- **Service**: the whole file is shown (it scrolls above the answers on a small terminal), then *Nein* or *Ja*, and **the cursor starts on Nein**: Enter
  without a choice installs nothing. The same question appears on the agent's page.
  - Linux: a systemd user unit `stonewave-station-<name>.service`, no root. `loginctl enable-linger` is mentioned, never done.
  - macOS: a launchd agent `~/Library/LaunchAgents/tech.stonewave.station.<name>.plist` (loaded with `launchctl bootstrap gui/<uid>`, started at login,
    started again after an error, unloaded by "Station stoppen"). launchd has no journal, so the station's output (ids and counts, never message text)
    goes to a private log file next to the other state files. `gui/<uid>` needs a logged-in graphical session. **Not run on a real Mac yet.**
  - Both hold the same options as the commands above, the launcher words in front, the full path of Claude Code and the PATH of the shell the menu runs
    in (a service has a short PATH; relative and empty entries are left out). Neither ever holds the key.
  - Windows has no service installer yet: the menu says so and the station is started from the agent's page.

## A server with a secret store (for example the main server over ssh)

Start the menu through the secret-store command so the key is in its environment, and name the variable in the wizard:

```bash
<secret-store command that runs a program with secrets in its environment> -- stonewave
```

For the service, give the same command (its words) in the wizard's key source step. How the secret-store command signs in on that server is the
existing setup there.

## What was and was not tested

Tested: every screen and step of the wizard by pressing keys against a scripted machine (`src/agent/tui/tests.rs`), and the real binary on a real
pseudo-terminal (`tests/menu_pty.rs`, Unix): opening, navigating, leaving with `q`, Ctrl-C, SIGTERM and SIGHUP with the terminal given back, `--plain`,
`dumb`, a small terminal, the default Wave address, and the simple way against a small account and Wave (the browser opener, the German sign-in, the name read back, the key file) and the whole server way for an agent with a key in the environment (rooms from a small Wave on the loopback address, the preview, a real `--once`
test with a stand-in for Claude Code, no key written anywhere).

**Not tested:** a real Claude Code, a real Wave, the sign-in step with the real account service, writing the service on a real systemd or launchd (the
calls and the files are checked with a recording stand-in), a real Mac, the panic hook (a panic is not provoked), and Windows beyond the unit tests (the terminal code compiles and its screens are tested; no real Windows
console session was driven).

The home page, the search, the help, the narrow layout and English are tested by keys against a scripted machine and drawn as text at 100×30, 80×24
and 60×16 and without colour (`src/agent/tui/home_tests.rs`), including a walk that opens every reachable screen and presses Esc until the home
page is back (no dead end, never the end of the menu). The real binary is driven on a **real pseudo-terminal with real key bytes** (arrows, Enter,
Esc, `/`, typed text, `?`, F1, `q`) and the screen is checked after each step (`tests/menu_pty.rs`, Unix; it runs in CI on Linux and macOS). The
server area and the other pages are tested by keys against a scripted machine (`src/agent/tui/tests.rs`, `src/agent/tui/report.rs`).

**Not tested:** a run in Windows Terminal or any other real Windows console (the pseudo-terminal tests are Unix only; on Windows the home page is
drawn and driven by the unit tests, and the key mapping is crossterm's), a real Mac (CI has one for the tests, nobody has used it), the server area
of a Windows PC against a live Wave, and the server area against a real server where `setup` and `revoke` actually change something (their
previews and questions are tested with a stand-in; the commands themselves are tested in their own modules).

//! Agent mode: the CLI with an agent's own key, never with a person's sign-in.
//!
//! An agent uses this program with **its own agent key**. Then it may do through the CLI exactly what its key already allows in Wave, and
//! not more. The sign-in of a person (kept in the keychain by `stonewave login`) is never handed to an agent and never used for one.
//!
//! ## How the program knows
//!
//! - `--agent <name>`: the key of that agent, from the private key file `agent connect` wrote;
//! - `--key-env <VAR>`: the key from that environment variable (the name, never the key, is on the command line);
//! - or neither, but `WAVE_AGENT_KEY` is in the environment: that is what `stonewave agent run` puts into the child it starts, so a program
//!   started there is in agent mode on its own.
//!
//! (`--agent` and `--key-env` are global except behind `stonewave agent`, where `--agent` already names the agent of that command.)
//!
//! ## What changes
//!
//! Nothing here opens the keychain. This file does not name the keychain, the vault or a sign-in session at all, and a test reads the source to
//! keep it that way: there is no code path from agent mode to a person's sign-in, so there is nothing to fall back to.
//!
//! - **Reads** go over Wave's MCP endpoint (`POST /mcp`, JSON-RPC, `Authorization: Bearer <agent key>`), the same tools the agent has
//!   anyway, through the same curl as every other call. A tool has exactly the agent's rights. `whoami` is the tool `whoami`; `fleet` is the
//!   tool `agents` (and `approvals`, when Wave offers it); `company show` is the tool `company` (and `units`). Their answers are narrower than a
//!   person's and say so (`stonewave.whoami/2`, `stonewave.fleet/2`, `stonewave.company/2`, see `docs/json.md`).
//! - **People-only actions** are refused before anything happens: the table in [`crate::actions`] says which ones, and this file reads that
//!   table instead of keeping a second list. Exit code 4, `{"schema":"stonewave.error/1", "reason":"human_only", ...}` with `--json`.
//! - **Personal agents** (an agent with an owner) are refused for now: Wave does not yet limit them to their owner's rights.
//! - **Nothing asks**: agent mode switches `--no-input` on, so no menu opens and no question is put.
//!
//! What no MCP tool gives an agent today (`company show`: units and members; the list of open approvals) is said, never worked around.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};

use super::dirs::Dirs;
use super::key::{Key, read_key_file, scrub};
use super::state::{self, State};
use super::wave;
use crate::actions::{ACTIONS, Action, NOT_ACTIONS, Reason, human_only_reason};
use crate::connect::{Account, Curl, Http, tame};
use crate::lang::Lang;

/// The environment variable `stonewave agent run` puts the key into.
pub const KEY_VAR: &str = super::engine::KEY_VAR;

/// Exit code of "not for this caller": here the key, in the machine's rule 5 of `docs/json.md` the machine.
pub const EXIT_NOT_FOR_YOU: u8 = 4;

/// More agents than this are cut (a broken answer must not flood the screen).
const MAX_ITEMS: usize = 200;

/// A link longer than this is not shown (never cut).
const MAX_LINK: usize = 400;

/// The three read commands that need a person's sign-in and that an agent does with its own key. Everything else the table marks as people-only
/// is refused. `account.company` is the MCP tools `company` and `units`.
///
/// These ids are the only place agent mode looks at besides the table; the table marks the same ids `agent_self` and a test ties the two lists.
/// (In the table they are people-only because they read with a person's sign-in; they are not released for agents, only answered differently.)
pub const OWN_KEY_READS: &[&str] = &["account.whoami", "account.company", "agents.fleet"];

/// What stands before the command and is harmless without one: the plain start page, help and the version.
const SAFE_BARE_FLAGS: &[&str] = &["--plain", "-h", "--help", "-V", "--version", "--no-anim"];

// ------------------------------------------------------------------ which agent

/// What the command line said about the agent key.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Explicit {
    pub agent: Option<String>,
    pub key_env: Option<String>,
}

/// Where the agent key comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// `--agent <name>`: the key file of that agent.
    Named(String),
    /// `--key-env <VAR>`.
    KeyEnv(String),
    /// `WAVE_AGENT_KEY` in the environment (what `agent run` sets).
    Ambient,
}

impl Source {
    /// How agent mode was entered, for the one sentence that says so.
    fn how(&self) -> String {
        match self {
            Source::Named(n) => format!("--agent {n}"),
            Source::KeyEnv(v) => format!("--key-env {v}"),
            Source::Ambient => KEY_VAR.to_owned(),
        }
    }
}

/// Takes `--agent <name>` and `--key-env <VAR>` out of the words, wherever they stand and never after a bare `--`. Behind `stonewave agent` the
/// words are left alone: `--agent` is an option of those commands.
pub fn take(raw: Vec<String>, lang: Lang) -> Result<(Vec<String>, Explicit), String> {
    let first_word = raw
        .iter()
        .take_while(|a| a.as_str() != "--")
        .find(|a| !a.starts_with('-'));
    if first_word.map(String::as_str) == Some("agent") {
        return Ok((raw, Explicit::default()));
    }
    let mut rest = Vec::with_capacity(raw.len());
    let mut ex = Explicit::default();
    let mut it = raw.into_iter();
    while let Some(a) = it.next() {
        if a == "--" {
            rest.push(a);
            rest.extend(it.by_ref());
            break;
        }
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_owned(), Some(v.to_owned())),
            _ => (a.clone(), None),
        };
        if flag != "--agent" && flag != "--key-env" {
            rest.push(a);
            continue;
        }
        let value = inline.or_else(|| it.next()).ok_or_else(|| {
            lang.pick(
                format!("{flag} braucht einen Wert"),
                format!("{flag} needs a value"),
            )
        })?;
        if flag == "--agent" {
            ex.agent = Some(value);
        } else {
            ex.key_env = Some(value);
        }
    }
    Ok((rest, ex))
}

/// The key source asked for: an explicit one, else `WAVE_AGENT_KEY` in the environment, else none (the program runs as for a person).
pub fn select(
    ex: &Explicit,
    get: &dyn Fn(&str) -> Option<String>,
    lang: Lang,
) -> Result<Option<Source>, String> {
    match (&ex.agent, &ex.key_env) {
        (Some(_), Some(_)) => Err(lang
            .pick(
                "--agent und --key-env gehören nicht zusammen: nimm eins von beiden",
                "--agent and --key-env do not go together: use one of them",
            )
            .into()),
        (Some(n), None) => Ok(Some(Source::Named(n.clone()))),
        (None, Some(v)) => Ok(Some(Source::KeyEnv(v.clone()))),
        (None, None) => Ok(get(KEY_VAR)
            .filter(|v| !v.trim().is_empty())
            .map(|_| Source::Ambient)),
    }
}

// ------------------------------------------------------------------ what the machine gives

/// Everything agent mode needs from the machine, in one place so a test can replace it.
pub struct Machine<'a> {
    /// `None` when the home folder cannot be found: then only a key from the environment can work.
    pub dirs: Option<&'a Dirs>,
    pub get: &'a dyn Fn(&str) -> Option<String>,
    pub http_for: &'a dyn Fn(&Account) -> Box<dyn Http>,
    pub lang: Lang,
}

/// What agent mode did with a command line.
#[derive(Debug, PartialEq, Eq)]
pub enum Entered {
    /// A command an agent may run as it is (it never reads a person's sign-in): the program goes on.
    Continue,
    /// Answered here: print `out` on stdout and `err` on stderr, exit with `code`.
    Done { code: u8, out: String, err: String },
}

impl Entered {
    fn out(code: u8, out: String) -> Entered {
        Entered::Done {
            code,
            out,
            err: String::new(),
        }
    }

    fn err(code: u8, err: String) -> Entered {
        Entered::Done {
            code,
            out: String::new(),
            err,
        }
    }
}

static ON: AtomicBool = AtomicBool::new(false);

/// Whether this run is in agent mode, for commands that go on as they are and have to hold something back from an agent. True as well for a
/// bare `WAVE_AGENT_KEY` in the environment, before or without [`main_gate`].
pub fn on() -> bool {
    ON.load(Ordering::Relaxed) || std::env::var_os(KEY_VAR).is_some_and(|v| !v.is_empty())
}

/// The real thing for `main`: looks at the environment and the machine, answers what is agent mode's to answer. `None`: not in agent mode, or
/// a command that goes on as it is (agent mode has then switched `--no-input` on).
pub fn main_gate(raw: &[String], ex: &Explicit, lang: Lang) -> Option<ExitCode> {
    let get = |k: &str| std::env::var(k).ok();
    let src = match select(ex, &get, lang) {
        Ok(Some(s)) => s,
        Ok(None) => return None,
        Err(e) => {
            eprintln!("stonewave: {e}");
            return Some(ExitCode::from(2));
        }
    };
    // an agent is never asked and never gets the menu, whatever the terminal is
    crate::no_input::set(true);
    ON.store(true, Ordering::Relaxed);
    let dirs = Dirs::system().ok();
    let http_for = |a: &Account| -> Box<dyn Http> {
        Box::new(Curl {
            allow_plain_http: !a.is_https(),
        })
    };
    let m = Machine {
        dirs: dirs.as_ref(),
        get: &get,
        http_for: &http_for,
        lang,
    };
    match enter(raw, &src, &m) {
        Entered::Continue => None,
        Entered::Done { code, out, err } => {
            print!("{out}");
            eprint!("{err}");
            Some(ExitCode::from(code))
        }
    }
}

// ------------------------------------------------------------------ the table, read for agents

/// One row of the table, as agent mode needs it.
struct Row {
    action: &'static Action,
    /// The words of the command (`server updates` is `server-updates`, as the program rewrites it).
    words: Vec<String>,
    /// The options that choose between two actions of the same words (`--health`, `--check`); `--json` and `--plain` do not.
    modes: Vec<String>,
}

fn canonical(argv: &[String]) -> Option<Vec<String>> {
    crate::expand_server(argv.to_vec(), Lang::En).ok()
}

fn rows() -> Vec<Row> {
    ACTIONS
        .iter()
        .filter(|a| !a.argv.is_empty())
        .filter_map(|a| {
            let argv: Vec<String> = a.argv.iter().map(|s| (*s).to_owned()).collect();
            let c = canonical(&argv)?;
            Some(Row {
                action: a,
                words: c.iter().filter(|w| !w.starts_with('-')).cloned().collect(),
                modes: c
                    .iter()
                    .filter(|w| w.starts_with('-') && !matches!(w.as_str(), "--json" | "--plain"))
                    .cloned()
                    .collect(),
            })
        })
        .collect()
}

/// What agent mode makes of a command line.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Nothing but the plain start page, help or the version.
    Bare,
    /// These actions of the table (several when two have the same command, as `connect` on a server and on a PC).
    Actions(Vec<&'static str>),
    /// Not in the table: refused (an unknown or unlisted command is never released by accident).
    Unlisted,
    /// The words are not a command line the program accepts (its own parser answers with exit 2); nothing runs.
    Malformed,
}

/// The words of a command line that name the command: everything that is not an option, and not behind the bare `--` of `agent run`.
fn classify(raw: &[String]) -> Verdict {
    // behind `agent run --`, the words belong to the program that is started
    let own: Vec<String> = {
        let words_before: Vec<&str> = raw
            .iter()
            .take_while(|a| a.as_str() != "--")
            .filter(|a| !a.starts_with('-'))
            .map(String::as_str)
            .collect();
        if words_before.starts_with(&["agent", "run"]) {
            raw.iter()
                .take_while(|a| a.as_str() != "--")
                .cloned()
                .collect()
        } else {
            raw.to_vec()
        }
    };
    let Some(canon) = canonical(&own) else {
        return Verdict::Malformed;
    };
    let flags: Vec<&str> = canon
        .iter()
        .filter(|w| w.starts_with('-'))
        .map(String::as_str)
        .collect();
    // `help` is a word the parser takes as the help flag, and the next word is still the command (`help connect` is `connect`)
    let words: Vec<&str> = canon
        .iter()
        .filter(|w| !w.starts_with('-') && w.as_str() != "help")
        .map(String::as_str)
        .collect();
    if words.is_empty() {
        // no command: the plain start page, help, the version. Any other option would let the program fall back to `connect`.
        return if flags.iter().all(|f| SAFE_BARE_FLAGS.contains(f)) {
            Verdict::Bare
        } else {
            Verdict::Unlisted
        };
    }
    if words.iter().any(|w| NOT_ACTIONS.contains(w)) {
        return Verdict::Unlisted;
    }
    // `stonewave agent` alone is the help of the agent commands
    if words == ["agent"] {
        return Verdict::Bare;
    }
    let table = rows();
    // the commands whose words stand in the line, longest first: `agent connect` is not also `connect`
    let mut groups: Vec<&Vec<String>> = Vec::new();
    for r in &table {
        if !r.words.is_empty() && contains_run(&words, &r.words) && !groups.contains(&&r.words) {
            groups.push(&r.words);
        }
    }
    let inner = |g: &Vec<String>| {
        groups
            .iter()
            .any(|o| o.len() > g.len() && o.windows(g.len()).any(|win| win == g.as_slice()))
    };
    let groups: Vec<&Vec<String>> = groups.iter().copied().filter(|g| !inner(g)).collect();
    let mut hit: Vec<&'static str> = Vec::new();
    for g in groups {
        let same: Vec<&Row> = table.iter().filter(|o| &o.words == g).collect();
        let fits = |o: &&&Row| o.modes.iter().all(|m| flags.contains(&m.as_str()));
        let best = same.iter().filter(fits).map(|o| o.modes.len()).max();
        match best {
            // the most specific rows whose options are all there
            Some(n) => hit.extend(
                same.iter()
                    .filter(fits)
                    .filter(|o| o.modes.len() == n)
                    .map(|o| o.action.id),
            ),
            // no row fits: every one of them counts (the strictest reading)
            None => hit.extend(same.iter().map(|o| o.action.id)),
        }
    }
    // the command is the first word: a table word further along that is only the value of an option cannot make another command free
    let first_ok = table.iter().any(|r| {
        hit.contains(&r.action.id) && r.words.first().map(String::as_str) == Some(words[0])
    });
    if hit.is_empty() || !first_ok {
        return Verdict::Unlisted;
    }
    Verdict::Actions(hit)
}

/// Whether `run` stands in `words` as consecutive words.
fn contains_run(words: &[&str], run: &[String]) -> bool {
    !run.is_empty()
        && words
            .windows(run.len())
            .any(|w| w.iter().zip(run).all(|(a, b)| *a == b.as_str()))
}

fn action(id: &str) -> &'static Action {
    ACTIONS
        .iter()
        .find(|a| a.id == id)
        .expect("an id of the table")
}

// ------------------------------------------------------------------ the gate

/// Decides what happens to a command line in agent mode: refused (people only), answered here with the agent's own key, or let through.
pub fn enter(raw: &[String], src: &Source, m: &Machine<'_>) -> Entered {
    let json = raw
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--json");
    let how = src.how();
    match classify(raw) {
        Verdict::Bare => Entered::Continue,
        Verdict::Malformed => Entered::Continue,
        Verdict::Unlisted => refuse_people_only(None, "not_released", &how, json, m.lang),
        Verdict::Actions(ids) => {
            let human: Vec<&Action> = ids
                .iter()
                .map(|i| action(i))
                .filter(|a| a.human_only)
                .collect();
            let own_key = !ids.is_empty() && ids.iter().all(|i| OWN_KEY_READS.contains(i));
            if own_key {
                return serve(ids[0], raw, src, json, m);
            }
            match human.first() {
                Some(a) => refuse_people_only(
                    Some(a.id),
                    human_only_reason(a.id).map_or("not_released", Reason::id),
                    &how,
                    json,
                    m.lang,
                ),
                None => Entered::Continue,
            }
        }
    }
}

/// "Only a person may do this." Nothing has happened yet.
fn refuse_people_only(id: Option<&str>, group: &str, how: &str, json: bool, lang: Lang) -> Entered {
    if json {
        return Entered::out(
            EXIT_NOT_FOR_YOU,
            format!(
                "{}\n",
                json!({
                    "schema": "stonewave.error/1",
                    "error": "not_allowed",
                    "reason": "human_only",
                    "applicable": false,
                    "action": id,
                    "group": group,
                    "as": "agent",
                    "message": "Only a person may do this.",
                })
            ),
        );
    }
    Entered::err(
        EXIT_NOT_FOR_YOU,
        format!(
            "stonewave: {}\n",
            lang.pick(
                format!("Das darf nur ein Mensch. (Agenten-Modus: {how}; nichts wurde getan.)"),
                format!("Only a person may do this. (Agent mode: {how}; nothing was done.)"),
            )
        ),
    )
}

// ------------------------------------------------------------------ the reads

/// The options of `whoami` and `fleet` in agent mode.
struct ReadOpts {
    wave: Option<String>,
}

fn read_opts(raw: &[String], lang: Lang) -> Result<ReadOpts, String> {
    let mut o = ReadOpts { wave: None };
    let mut it = raw.iter();
    while let Some(a) = it.next() {
        let (flag, inline) = match a.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_owned())),
            _ => (a.as_str(), None),
        };
        match flag {
            "--json" => {}
            "--wave" => {
                o.wave = Some(inline.or_else(|| it.next().cloned()).ok_or_else(|| {
                    lang.pick("--wave braucht einen Wert", "--wave needs a value")
                        .to_owned()
                })?);
            }
            f if f.starts_with('-') => {
                return Err(lang.pick(
                    format!("unbekannte Option {f} (im Agenten-Modus gibt es --json und --wave)"),
                    format!("unknown option {f} (in agent mode there are --json and --wave)"),
                ));
            }
            _ => {}
        }
    }
    Ok(o)
}

fn serve(id: &str, raw: &[String], src: &Source, json: bool, m: &Machine<'_>) -> Entered {
    let lang = m.lang;
    let opts = match read_opts(raw, lang) {
        Ok(o) => o,
        Err(e) => {
            return Entered::err(2, format!("stonewave: {e}\n"));
        }
    };
    let reach = match resolve(src, opts.wave.as_deref(), m) {
        Ok(r) => r,
        Err(p) => return Entered::err(1, format!("stonewave: {}\n", p.text(lang))),
    };
    let http = (m.http_for)(&reach.wave);
    let mcp = Mcp {
        http: http.as_ref(),
        url: &reach.mcp_url,
        key: &reach.key,
    };
    let me = match mcp.call("whoami").and_then(|v| parse_me(&v)) {
        Ok(me) => me,
        Err(f) => return Entered::err(1, format!("stonewave: {}\n", f.sentence(lang))),
    };
    // a personal agent has an owner: until Wave limits it to its owner's rights it sees more than its owner, so it stays out
    if me.owner != Owner::Company {
        return refuse_personal(&me.owner, json, lang);
    }
    if id == "account.whoami" {
        return Entered::out(
            0,
            if json {
                format!("{}\n", whoami_json(&me))
            } else {
                whoami_text(&me, lang)
            },
        );
    }
    if id == "account.company" {
        return company(&mcp, json, lang);
    }
    let fleet = match mcp.call("agents").and_then(|v| parse_agents(&v)) {
        Ok(f) => f,
        Err(f) => return Entered::err(1, format!("stonewave: {}\n", f.sentence(lang))),
    };
    // Wave may not offer the approvals tool (yet): "unknown tool" is then the whole answer, not an error of the fleet
    let approvals = match mcp.call("approvals") {
        Ok(v) => match parse_approvals(&v) {
            Ok(a) => a,
            Err(f) => return Entered::err(1, format!("stonewave: {}\n", f.sentence(lang))),
        },
        Err(McpFail::NoTool) => Approvals::Unavailable("no_tool_for_agents"),
        Err(f) if f.is_refusal() => Approvals::Unavailable("refused_by_wave"),
        Err(f) if f.is_wave_error() => Approvals::Unavailable("wave_error"),
        Err(f) => return Entered::err(1, format!("stonewave: {}\n", f.sentence(lang))),
    };
    Entered::out(
        0,
        if json {
            format!("{}\n", fleet_json(&fleet, &approvals))
        } else {
            fleet_text(&me, &fleet, &approvals, lang)
        },
    )
}

// ------------------------------------------------------------------ company

#[derive(Debug, Clone, PartialEq, Eq)]
struct Unit {
    id: String,
    name: String,
    parent_id: Option<String>,
}

/// What Wave said about the company. A field Wave did not send is `None` and named in [`Company::missing`]; it is never made up.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Company {
    id: String,
    name: String,
    slug: Option<String>,
    modules: Option<Vec<String>>,
    units: Option<Vec<Unit>>,
    member_count: Option<u64>,
}

impl Company {
    fn missing(&self) -> Vec<&'static str> {
        let mut m = vec![];
        if self.modules.is_none() {
            m.push("modules");
        }
        if self.units.is_none() {
            m.push("units");
        }
        if self.member_count.is_none() {
            m.push("member_count");
        }
        m
    }
}

/// Modules come as `{module, version}` objects (or, tolerated, as plain names); the answer is the names.
fn parse_modules(v: &Value) -> Option<Vec<String>> {
    let items = v.as_array()?;
    Some(
        items
            .iter()
            .take(MAX_ITEMS)
            .filter_map(|m| match m {
                Value::String(s) if !s.is_empty() => Some(tame(s, 60)),
                Value::Object(_) => opt(m, "module", 60),
                _ => None,
            })
            .collect(),
    )
}

/// Units come as a list, or (as the `units` tool answers) as `{items: [...]}`.
fn parse_units(v: &Value) -> Option<Vec<Unit>> {
    let items = v.as_array().or_else(|| v.get("items")?.as_array())?;
    Some(
        items
            .iter()
            .take(MAX_ITEMS)
            // Wave lists units the agent cannot see too, marked `visible: false`: those are not shown
            .filter(|u| u.get("visible").and_then(Value::as_bool) != Some(false))
            .filter_map(|u| {
                Some(Unit {
                    id: tame(u.get("id")?.as_str()?, 80),
                    name: tame(u.get("name")?.as_str()?, 120),
                    parent_id: opt(u, "parent_id", 80),
                })
            })
            .collect(),
    )
}

fn parse_company(v: &Value, units: Option<Vec<Unit>>) -> Result<Company, McpFail> {
    Ok(Company {
        id: tame(text(v, "id")?, 80),
        name: tame(text(v, "name")?, 120),
        slug: opt(v, "slug", 60),
        modules: v.get("modules").and_then(parse_modules),
        units,
        member_count: v.get("member_count").and_then(Value::as_u64),
    })
}

/// `company show` with the agent's key: the tools `company` and, when `company` has no units of its own, `units`.
fn company(mcp: &Mcp<'_>, json: bool, lang: Lang) -> Entered {
    // what Wave refuses is "not for you" (4); a broken key, a lost connection or a strange answer stay what they are everywhere (1)
    let fail = |f: McpFail| {
        if f.is_refusal() {
            company_refused(&f, "refused_by_wave", 4, json, lang)
        } else if f.is_wave_error() {
            company_refused(&f, "wave_error", 1, json, lang)
        } else {
            Entered::err(1, format!("stonewave: {}\n", f.sentence(lang)))
        }
    };
    let answer = match mcp.call("company") {
        Ok(v) => v,
        Err(f) => return fail(f),
    };
    let mut units = answer.get("units").and_then(parse_units);
    if units.is_none() {
        match mcp.call("units") {
            Ok(v) => units = parse_units(&v),
            // the company is shown without its units, and says so
            Err(f) if f.is_refusal() => {}
            // any other fault of Wave is not "no units": the command fails
            Err(f) => return fail(f),
        }
    }
    let co = match parse_company(&answer, units) {
        Ok(c) => c,
        Err(f) => return fail(f),
    };
    Entered::out(
        0,
        if json {
            format!("{}\n", company_json(&co))
        } else {
            company_text(&co, lang)
        },
    )
}

/// A `company show` Wave did not answer: `refused_by_wave` (exit 4) or `wave_error` (exit 1); with `--json` the object is on stdout either way.
fn company_refused(f: &McpFail, reason: &str, code: u8, json: bool, lang: Lang) -> Entered {
    if json {
        Entered::out(
            code,
            format!(
                "{}\n",
                json!({
                    "schema": "stonewave.error/1",
                    "error": if code == EXIT_NOT_FOR_YOU { "not_allowed" } else { "wave_error" },
                    "reason": reason,
                    "applicable": false,
                    "as": "agent",
                    "message": f.sentence(Lang::En),
                })
            ),
        )
    } else {
        Entered::err(code, format!("stonewave: {}\n", f.sentence(lang)))
    }
}

fn company_json(c: &Company) -> Value {
    json!({
        "schema": "stonewave.company/2",
        "as": "agent",
        "id": c.id,
        "name": c.name,
        "slug": c.slug,
        "modules": c.modules,
        "units": c.units.as_ref().map(|us| us.iter().map(|u| json!({
            "id": u.id, "name": u.name, "parent_id": u.parent_id,
        })).collect::<Vec<_>>()),
        "member_count": c.member_count,
        "missing": c.missing(),
    })
}

fn company_text(c: &Company, lang: Lang) -> String {
    let slug = c
        .slug
        .as_ref()
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    let nope = lang.pick(
        "noch nicht für Agenten verfügbar",
        "not available for agents yet",
    );
    let mut o = lang.pick(
        format!("Firma „{}“{slug}, wie ein Agent sie sieht:\n", c.name),
        format!("Company “{}”{slug}, as an agent sees it:\n", c.name),
    );
    let modules = match &c.modules {
        None => nope.to_owned(),
        Some(m) if m.is_empty() => lang.pick("keine", "none").to_owned(),
        Some(m) => m.join(", "),
    };
    o.push_str(&format!("{}: {modules}\n", lang.pick("Module", "Modules")));
    let members = c
        .member_count
        .map_or_else(|| nope.to_owned(), |n| n.to_string());
    o.push_str(&format!(
        "{}: {members}\n",
        lang.pick("Mitglieder", "Members")
    ));
    let head = lang.pick("Einheiten", "Units");
    match &c.units {
        None => o.push_str(&format!("{head}: {nope}\n")),
        Some(us) if us.is_empty() => {
            o.push_str(&format!("{head}: {}\n", lang.pick("keine", "none")));
        }
        Some(us) => {
            o.push_str(&format!("{head} ({}):\n", us.len()));
            for u in us {
                let under = u.parent_id.as_ref().map(|p| {
                    let name = us
                        .iter()
                        .find(|x| &x.id == p)
                        .map_or(p.as_str(), |x| x.name.as_str());
                    format!(" · {} {name}", lang.pick("gehört zu", "under"))
                });
                o.push_str(&format!(
                    "  {} ({}){}\n",
                    u.name,
                    u.id,
                    under.unwrap_or_default()
                ));
            }
        }
    }
    o.push_str(lang.pick(
        "Das ist die Sicht des Agenten und enger als die einer Person: Er sieht nur, was sein Schlüssel in Wave erlaubt.\n",
        "This is the agent's view and narrower than a person's: it sees only what its key allows in Wave.\n",
    ));
    o
}

// ------------------------------------------------------------------ approvals

#[derive(Debug, Clone, PartialEq, Eq)]
struct Approval {
    id: String,
    title: String,
    status: String,
    action: Option<String>,
    created_at: Option<String>,
    /// A link to the card, when Wave has one (it has none for single cards yet).
    url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Approvals {
    /// Wave does not offer the list to agents (or refused it): the reason as a word.
    Unavailable(&'static str),
    Open {
        open: u64,
        items: Vec<Approval>,
    },
}

/// A web link as Wave sent it, whole: one that is not http(s) or longer than the cap is no link (a cut link would point somewhere else).
fn link(v: Option<&Value>) -> Option<String> {
    let u = v?.as_str()?;
    let web = u.starts_with("https://") || u.starts_with("http://");
    (web && u.len() <= MAX_LINK).then(|| tame(u, MAX_LINK))
}

fn parse_approvals(v: &Value) -> Result<Approvals, McpFail> {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .ok_or(McpFail::Shape)?;
    let items: Vec<Approval> = items
        .iter()
        .take(MAX_ITEMS)
        .map(|a| {
            Ok(Approval {
                id: tame(text(a, "id")?, 80),
                title: tame(text(a, "title")?, 200),
                status: tame(text(a, "status")?, 20),
                action: opt(a, "action", 80),
                created_at: opt(a, "created_at", 40),
                // only a web link is shown as one
                url: link(a.get("url")),
            })
        })
        .collect::<Result<_, McpFail>>()?;
    let open = v
        .get("open")
        .and_then(Value::as_u64)
        .unwrap_or(items.len() as u64);
    Ok(Approvals::Open { open, items })
}

fn approvals_json(a: &Approvals) -> Value {
    match a {
        Approvals::Unavailable(reason) => json!({ "available": false, "reason": reason }),
        Approvals::Open { open, items } => json!({
            "available": true,
            "open": open,
            "items": items.iter().map(|i| json!({
                "id": i.id, "title": i.title, "status": i.status, "action": i.action,
                "created_at": i.created_at, "url": i.url,
            })).collect::<Vec<_>>(),
        }),
    }
}

fn refuse_personal(owner: &Owner, json: bool, lang: Lang) -> Entered {
    let (reason, de, en) = match owner {
        Owner::Unknown => (
            "owner_unknown",
            "Wave sagt nicht, ob dieser Agent einer Person gehört. Solange das offen ist, nutzt die CLI den Agenten-Modus nicht.",
            "Wave does not say whether this agent belongs to a person. Until that is clear, the CLI does not use agent mode.",
        ),
        _ => (
            "personal_agent",
            "Persönliche Agenten können die CLI nutzen, sobald Wave sie auf die Rechte ihres Besitzers begrenzt.",
            "Personal agents can use the CLI once Wave limits them to their owner's rights.",
        ),
    };
    if json {
        Entered::out(
            EXIT_NOT_FOR_YOU,
            format!(
                "{}\n",
                json!({
                    "schema": "stonewave.error/1",
                    "error": "not_allowed",
                    "reason": reason,
                    "applicable": false,
                    "as": "agent",
                    "message": en,
                })
            ),
        )
    } else {
        Entered::err(
            EXIT_NOT_FOR_YOU,
            format!("stonewave: {}\n", lang.pick(de, en)),
        )
    }
}

// ------------------------------------------------------------------ key and address

/// A reason the agent's key or Wave's address could not be found: one sentence in both languages.
#[derive(Debug, PartialEq, Eq)]
struct Problem {
    de: String,
    en: String,
}

impl Problem {
    fn new(de: impl Into<String>, en: impl Into<String>) -> Problem {
        Problem {
            de: scrub(&de.into()),
            en: scrub(&en.into()),
        }
    }

    fn text(&self, lang: Lang) -> String {
        lang.pick(self.de.clone(), self.en.clone())
    }
}

struct Reach {
    key: Key,
    wave: Account,
    mcp_url: String,
}

/// The agent id inside a key: `wak_<agent id>_<secret>`.
pub(super) fn key_agent_id(key: &Key) -> Option<&str> {
    let body = key.expose().strip_prefix(super::key::KEY_PREFIX)?;
    body.split_once('_')
        .map(|(id, _)| id)
        .filter(|i| !i.is_empty())
}

fn env_name_ok(v: &str) -> bool {
    !v.is_empty()
        && v.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && !v.starts_with(|c: char| c.is_ascii_digit())
}

/// The key, and where Wave is. The key is only ever the agent's own: from its key file, or from the environment.
fn resolve(src: &Source, wave_flag: Option<&str>, m: &Machine<'_>) -> Result<Reach, Problem> {
    let (key, state): (Key, Option<State>) = match src {
        Source::Named(name) => {
            // the name Wave shows counts too, when only one connected agent has it
            let name = &m
                .dirs
                .and_then(|d| super::manage::pick_agent(d, Some(name), true, Lang::En).ok())
                .unwrap_or_else(|| name.clone());
            if !crate::connect::is_agent_slug(name) {
                return Err(Problem::new(
                    format!(
                        "`{}` ist kein Agentenname (Kleinbuchstaben, Ziffern und Bindestriche)",
                        tame(name, 40)
                    ),
                    format!(
                        "`{}` is not an agent name (lower case letters, digits and dashes)",
                        tame(name, 40)
                    ),
                ));
            }
            let dirs = m.dirs.ok_or_else(no_home)?;
            let path = dirs.key_file(name);
            let key = read_key_file(&path).map_err(|e| {
                Problem::new(
                    format!(
                        "{} (Agent `{}`; `stonewave agent connect` verbindet einen)",
                        e.text(Lang::De),
                        tame(name, 40)
                    ),
                    format!(
                        "{} (agent `{}`; `stonewave agent connect` connects one)",
                        e.text(Lang::En),
                        tame(name, 40)
                    ),
                )
            })?;
            (key, State::load(&dirs.state_file(name)).ok())
        }
        Source::KeyEnv(var) => {
            if !env_name_ok(var) {
                return Err(Problem::new(
                    "--key-env: der NAME einer Umgebungsvariable (Großbuchstaben, Ziffern, Unterstriche), nicht der Schlüssel",
                    "--key-env: the NAME of an environment variable (capital letters, digits, underscores), not the key",
                ));
            }
            (from_env(var, m)?, None)
        }
        Source::Ambient => (from_env(KEY_VAR, m)?, None),
    };
    // where Wave is: the address `agent connect` recorded for this agent (checked then), else `--wave`, else STONEWAVE_WAVE_URL
    let state = state.or_else(|| {
        let dirs = m.dirs?;
        let id = key_agent_id(&key)?;
        state::list(&dirs.config)
            .into_iter()
            .find_map(|(_, p)| State::load(&p).ok().filter(|s| s.agent_id == id))
    });
    let bad_address = |e: &dyn std::fmt::Display| {
        Problem::new(
            format!("die Wave-Adresse ist nicht brauchbar: {e}"),
            format!("the Wave address is not usable: {e}"),
        )
    };
    let (wave, mcp_url) = match (wave_flag, &state) {
        (Some(w), _) => {
            let a = Account::parse_as("Wave", w).map_err(|e| bad_address(&e))?;
            let u = wave::mcp_address(&a, None).map_err(|e| bad_address(&e))?;
            (a, u)
        }
        (None, Some(st)) => {
            let a = Account::parse_as("Wave", &st.wave_url).map_err(|e| bad_address(&e))?;
            let u = wave::mcp_address(&a, Some(&st.mcp_url)).map_err(|e| bad_address(&e))?;
            (a, u)
        }
        (None, None) => {
            let w = (m.get)("STONEWAVE_WAVE_URL")
                .filter(|v| !v.is_empty())
                .ok_or_else(|| {
                    Problem::new(
                        "Ich finde nicht, wo Wave ist: für diesen Schlüssel gibt es hier keine Verbindungsdatei. Nimm --wave <url> oder STONEWAVE_WAVE_URL.",
                        "I cannot tell where Wave is: there is no connection record for this key here. Use --wave <url> or STONEWAVE_WAVE_URL.",
                    )
                })?;
            let a = Account::parse_as("Wave", &w).map_err(|e| bad_address(&e))?;
            let u = wave::mcp_address(&a, None).map_err(|e| bad_address(&e))?;
            (a, u)
        }
    };
    Ok(Reach { key, wave, mcp_url })
}

fn no_home() -> Problem {
    Problem::new(
        "Ich finde deinen Home-Ordner nicht, also auch keine Schlüsseldatei. Nimm --key-env <NAME>.",
        "I cannot find your home folder, so no key file either. Use --key-env <NAME>.",
    )
}

fn from_env(var: &str, m: &Machine<'_>) -> Result<Key, Problem> {
    let v = (m.get)(var).ok_or_else(|| {
        Problem::new(
            format!("die Umgebungsvariable {var} ist nicht gesetzt"),
            format!("the environment variable {var} is not set"),
        )
    })?;
    Key::parse(&v).ok_or_else(|| {
        Problem::new(
            format!("in {var} steht kein Agenten-Schlüssel (er beginnt mit wak_)"),
            format!("{var} does not hold an agent key (it starts with wak_)"),
        )
    })
}

// ------------------------------------------------------------------ MCP

/// One MCP endpoint of Wave and the agent's key. The only thing that talks to Wave in agent mode.
struct Mcp<'a> {
    http: &'a dyn Http,
    url: &'a str,
    key: &'a Key,
}

/// Why a tool call did not give an answer. [`McpFail::sentence`] is what is shown.
#[derive(Debug, PartialEq, Eq)]
enum McpFail {
    Network,
    /// 401: the key is wrong, revoked or ran out.
    Unauthorized,
    /// 403 with Wave's code (`not_external`: Wave runs this agent itself).
    Forbidden(String),
    RateLimited,
    /// Wave does not offer this tool to the caller (JSON-RPC "unknown tool"): it is not there, or not for this agent.
    NoTool,
    /// The tool answered with an error (`not_found`, `forbidden`, ...).
    Tool(String),
    Other(u16),
    Shape,
}

impl McpFail {
    /// Wave said no (not for this agent, or not offered to it). Any other error of a tool is a fault of Wave, not a decision.
    fn is_refusal(&self) -> bool {
        match self {
            McpFail::Forbidden(_) | McpFail::NoTool => true,
            McpFail::Tool(c) => c == "forbidden" || c == "not_found",
            _ => false,
        }
    }

    /// An error Wave reported from a tool that is neither a refusal nor a broken key or connection.
    fn is_wave_error(&self) -> bool {
        matches!(self, McpFail::Tool(_)) && !self.is_refusal()
    }

    fn sentence(&self, lang: Lang) -> String {
        match self {
            McpFail::Network => lang.pick("Wave ist gerade nicht erreichbar. Prüfe deine Verbindung und versuche es noch einmal.", "Wave cannot be reached right now. Check your connection and try again.").into(),
            McpFail::Unauthorized => lang.pick("Wave nimmt den Schlüssel des Agenten nicht an (falsch, widerrufen oder abgelaufen). `stonewave agent status` zeigt mehr.", "Wave does not accept the agent's key (wrong, revoked or expired). `stonewave agent status` shows more.").into(),
            McpFail::Forbidden(c) if c == "not_external" => lang.pick("Wave führt diesen Agenten selbst aus; sein Schlüssel öffnet die CLI nicht.", "Wave runs this agent itself; its key does not open the CLI.").into(),
            McpFail::Forbidden(c) => lang.pick(
                format!("Wave erlaubt dem Agenten das nicht ({})", tame(c, 40)),
                format!("Wave does not allow the agent to do this ({})", tame(c, 40)),
            ),
            McpFail::RateLimited => lang.pick("Wave bittet, einen Moment zu warten (zu viele Anfragen).", "Wave asks you to wait a moment (too many requests).").into(),
            McpFail::NoTool => lang.pick("Wave bietet dem Agenten das nicht an (das Werkzeug ist unbekannt).", "Wave does not offer this to the agent (the tool is unknown).").into(),
            McpFail::Tool(c) if c == "not_found" => lang.pick("Wave bietet dem Agenten das nicht an (Wave antwortet: nicht gefunden).", "Wave does not offer this to the agent (Wave answers: not found).").into(),
            McpFail::Tool(c) => lang.pick(
                format!("Wave hat mit einem Fehler geantwortet ({})", tame(c, 40)),
                format!("Wave answered with an error ({})", tame(c, 40)),
            ),
            McpFail::Other(s) => lang.pick(
                format!("Wave hat unerwartet geantwortet (HTTP {s}). Versuche es später noch einmal."),
                format!("Wave answered unexpectedly (HTTP {s}). Try again later."),
            ),
            McpFail::Shape => lang.pick("Wave hat anders geantwortet, als diese Version der CLI es erwartet. Installiere die neueste Version und versuche es noch einmal.", "Wave answered differently than this version of the CLI expects. Install the newest version and try again.").into(),
        }
    }
}

impl Mcp<'_> {
    /// `tools/call` with no arguments (the two reads need none). Returns the JSON object the tool's last text part holds.
    fn call(&self, tool: &str) -> Result<Value, McpFail> {
        let body = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": {} },
        })
        .to_string();
        let r = self
            .http
            .send("POST", self.url, Some(self.key.expose()), Some(&body))
            .map_err(|_| McpFail::Network)?;
        let parsed: Option<Value> = serde_json::from_str(&r.body).ok();
        match r.status {
            200 => {}
            401 => return Err(McpFail::Unauthorized),
            403 => {
                let code = parsed
                    .as_ref()
                    .map(crate::connect::error_code)
                    .unwrap_or_default();
                return Err(McpFail::Forbidden(code));
            }
            429 => return Err(McpFail::RateLimited),
            s => return Err(McpFail::Other(s)),
        }
        let v = parsed.ok_or(McpFail::Shape)?;
        if let Some(e) = v.get("error") {
            // a JSON-RPC error: the tool is unknown (not offered), or the call was wrong
            let code = e.get("code").and_then(Value::as_i64).unwrap_or(0);
            let unknown = e
                .get("message")
                .and_then(Value::as_str)
                .is_some_and(|m| m.starts_with("unknown tool"));
            if code == -32602 && unknown {
                return Err(McpFail::NoTool);
            }
            return Err(McpFail::Tool(format!("rpc {code}")));
        }
        let result = v.get("result").ok_or(McpFail::Shape)?;
        let content = result
            .get("content")
            .and_then(Value::as_array)
            .ok_or(McpFail::Shape)?;
        // notices may come first; the answer is the last text part that is a JSON object
        let answer = content
            .iter()
            .rev()
            .filter(|c| c.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|c| c.get("text").and_then(Value::as_str))
            .find_map(|t| {
                serde_json::from_str::<Value>(t)
                    .ok()
                    .filter(Value::is_object)
            })
            .ok_or(McpFail::Shape)?;
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            let code = crate::connect::error_code(&answer);
            return Err(McpFail::Tool(code));
        }
        Ok(answer)
    }
}

// ------------------------------------------------------------------ whoami

/// Whose agent it is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Owner {
    /// The company's: no owner.
    Company,
    /// A person's own agent.
    Person,
    /// Wave's answer does not say.
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentMe {
    id: String,
    key: String,
    name: String,
    /// `wave`, `own` or `hosted`, as the fleet names them.
    kind: String,
    status: String,
    purpose: Option<String>,
    unit_id: String,
    company_id: String,
    company: String,
    slug: String,
    owner: Owner,
}

fn text<'a>(v: &'a Value, k: &str) -> Result<&'a str, McpFail> {
    v.get(k).and_then(Value::as_str).ok_or(McpFail::Shape)
}

/// `managed` is a Wave agent, `external` an own one, `hosted` a hosted one: the names of the fleet.
fn kind_of(engine: &str) -> String {
    match engine {
        "managed" => "wave".into(),
        "external" => "own".into(),
        "hosted" => "hosted".into(),
        other => tame(other, 20),
    }
}

fn parse_me(v: &Value) -> Result<AgentMe, McpFail> {
    if v.get("kind").and_then(Value::as_str) != Some("agent") {
        return Err(McpFail::Shape);
    }
    let a = v.get("agent").ok_or(McpFail::Shape)?;
    let c = v.get("company").ok_or(McpFail::Shape)?;
    let owner = match a.get("owner_member_id") {
        Some(Value::Null) => Owner::Company,
        Some(Value::String(s)) if !s.is_empty() => Owner::Person,
        _ => Owner::Unknown,
    };
    Ok(AgentMe {
        id: tame(text(a, "id")?, 80),
        key: tame(text(a, "key")?, 80),
        name: tame(text(a, "name")?, 120),
        kind: kind_of(text(a, "engine")?),
        status: tame(text(a, "status")?, 20),
        purpose: a
            .get("purpose")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| tame(s, 200)),
        unit_id: tame(text(a, "unit_id")?, 80),
        company_id: tame(text(c, "id")?, 80),
        company: tame(text(c, "name")?, 120),
        slug: tame(text(c, "slug")?, 60),
        owner,
    })
}

fn whoami_json(me: &AgentMe) -> Value {
    json!({
        "schema": "stonewave.whoami/2",
        "as": "agent",
        "agent": {
            "id": me.id, "key": me.key, "name": me.name, "kind": me.kind,
            "status": me.status, "purpose": me.purpose,
        },
        "team": { "id": me.unit_id },
        "company": { "id": me.company_id, "name": me.company, "slug": me.slug },
        "personal": false,
    })
}

fn whoami_text(me: &AgentMe, lang: Lang) -> String {
    let mut o = lang.pick(
        format!(
            "Agent „{}“ ({}) in {}, mit dem eigenen Schlüssel des Agenten.\n",
            me.name,
            kind_in(&me.kind, lang),
            me.company
        ),
        format!(
            "Agent “{}” ({}) in {}, with the agent's own key.\n",
            me.name,
            kind_in(&me.kind, lang),
            me.company
        ),
    );
    if let Some(p) = &me.purpose {
        o.push_str(&format!("{}: {p}\n", lang.pick("Aufgabe", "Purpose")));
    }
    o.push_str(lang.pick(
        "Das ist die Sicht des Agenten, nicht die einer Person: Er sieht nur, was sein Schlüssel in Wave erlaubt.\n",
        "This is the agent's view, not a person's: it sees only what its key allows in Wave.\n",
    ));
    o
}

fn kind_in(kind: &str, lang: Lang) -> &'static str {
    match (kind, lang) {
        ("wave", Lang::De) => "von Wave",
        ("own", Lang::De) => "eigener",
        ("hosted", Lang::De) => "gehostet",
        (_, Lang::De) => "andere Art",
        ("wave", Lang::En) => "from Wave",
        ("own", Lang::En) => "own",
        ("hosted", Lang::En) => "hosted",
        (_, Lang::En) => "other kind",
    }
}

// ------------------------------------------------------------------ fleet

#[derive(Debug, Clone, PartialEq, Eq)]
struct Room {
    id: String,
    name: String,
    kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Colleague {
    id: String,
    name: String,
    label: String,
    kind: String,
    status: String,
    purpose: Option<String>,
    owner: Option<String>,
    team_id: String,
    team: String,
    reachable: Option<bool>,
    last_seen_at: Option<String>,
    rooms: Vec<Room>,
}

fn opt(v: &Value, k: &str, max: usize) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| tame(s, max))
}

fn parse_agents(v: &Value) -> Result<Vec<Colleague>, McpFail> {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .ok_or(McpFail::Shape)?;
    let mut out = Vec::new();
    for a in items.iter().take(MAX_ITEMS) {
        let team = a.get("team").ok_or(McpFail::Shape)?;
        let rooms = a
            .get("shared_rooms")
            .and_then(Value::as_array)
            .map(|rs| {
                rs.iter()
                    .take(20)
                    .filter_map(|r| {
                        Some(Room {
                            id: tame(r.get("id")?.as_str()?, 80),
                            name: tame(r.get("name")?.as_str()?, 120),
                            kind: opt(r, "kind", 20).unwrap_or_default(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.push(Colleague {
            id: tame(text(a, "id")?, 80),
            name: tame(text(a, "name")?, 120),
            label: opt(a, "label", 120)
                .unwrap_or_else(|| tame(a["name"].as_str().unwrap_or(""), 120)),
            kind: kind_of(text(a, "engine")?),
            status: tame(text(a, "status")?, 20),
            purpose: opt(a, "purpose", 200),
            owner: a
                .get("owner")
                .filter(|o| o.is_object())
                .map(|o| opt(o, "name", 120).unwrap_or_default()),
            team_id: tame(text(team, "unit_id")?, 80),
            team: tame(text(team, "name")?, 120),
            reachable: a.get("reachable").and_then(Value::as_bool),
            last_seen_at: opt(a, "last_seen_at", 40),
            rooms,
        });
    }
    Ok(out)
}

fn fleet_json(f: &[Colleague], approvals: &Approvals) -> Value {
    json!({
        "schema": "stonewave.fleet/2",
        "as": "agent",
        "scope": "shared_rooms",
        "agents": f.iter().map(|a| json!({
            "id": a.id, "name": a.name, "label": a.label, "kind": a.kind,
            "status": a.status, "purpose": a.purpose, "reachable": a.reachable,
            "owner": a.owner.as_ref().map(|n| json!({"name": n})),
            "team": { "id": a.team_id, "name": a.team },
            "last_seen_at": a.last_seen_at,
            "shared_rooms": a.rooms.iter().map(|r| json!({"id": r.id, "name": r.name, "kind": r.kind})).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
        "approvals": approvals_json(approvals),
        "narrower": match approvals {
            Approvals::Open { .. } => vec!["agents_in_shared_rooms_only"],
            Approvals::Unavailable(_) => vec!["agents_in_shared_rooms_only", "approvals_not_listed"],
        },
    })
}

fn fleet_text(me: &AgentMe, f: &[Colleague], approvals: &Approvals, lang: Lang) -> String {
    let mut o = lang.pick(
        format!(
            "Flotte, wie der Agent „{}“ sie sieht: {}\n",
            me.name,
            count_de(f.len())
        ),
        format!(
            "Fleet, as the agent “{}” sees it: {}\n",
            me.name,
            count_en(f.len())
        ),
    );
    for a in f {
        let mut line = format!(
            "  {} ({}) · {}",
            a.label,
            kind_in(&a.kind, lang),
            match (a.reachable, lang) {
                (Some(true), Lang::De) => "erreichbar",
                (Some(false), Lang::De) => "nicht erreichbar",
                (None, Lang::De) => "unbekannt",
                (Some(true), Lang::En) => "reachable",
                (Some(false), Lang::En) => "not reachable",
                (None, Lang::En) => "unknown",
            }
        );
        if let Some(t) = &a.last_seen_at {
            line.push_str(&format!(
                " · {} {}",
                lang.pick("zuletzt gesehen", "last seen"),
                super::timefmt::date_of(t)
            ));
        }
        if !a.rooms.is_empty() {
            let names: Vec<&str> = a.rooms.iter().map(|r| r.name.as_str()).collect();
            line.push_str(&format!(" · {}", names.join(", ")));
        }
        o.push_str(&line);
        o.push('\n');
    }
    o.push('\n');
    match approvals {
        Approvals::Open { open, items } => {
            o.push_str(&lang.pick(
                format!("Offene Freigaben: {open}\n"),
                format!("Open approvals: {open}\n"),
            ));
            for i in items {
                let link = i
                    .url
                    .clone()
                    .unwrap_or_else(|| lang.pick("in Wave öffnen", "open in Wave").to_owned());
                o.push_str(&format!("  {} · {} · {link}\n", i.title, i.status));
            }
            o.push_str(lang.pick(
                "\nDas ist die Sicht des Agenten und enger als die einer Person: nur Agenten aus gemeinsamen Räumen. Freigaben werden in Wave entschieden, nie hier.\n",
                "\nThis is the agent's view and narrower than a person's: only agents from shared rooms. Approvals are decided in Wave, never here.\n",
            ));
        }
        Approvals::Unavailable("wave_error") => {
            o.push_str(lang.pick(
                "Freigaben: Wave hat gerade einen Fehler gemeldet
",
                "Approvals: Wave reported an error
",
            ));
            o.push_str(lang.pick(
                "
Das ist die Sicht des Agenten und enger als die einer Person: nur Agenten aus gemeinsamen Räumen.
",
                "
This is the agent's view and narrower than a person's: only agents from shared rooms.
",
            ));
        }
        Approvals::Unavailable(_) => o.push_str(lang.pick(
            "Das ist die Sicht des Agenten und enger als die einer Person: nur Agenten aus gemeinsamen Räumen, und offene Freigaben zeigt Wave Agenten hier noch nicht.\n",
            "This is the agent's view and narrower than a person's: only agents from shared rooms, and Wave does not show agents the open approvals here yet.\n",
        )),
    }
    o
}

fn count_de(n: usize) -> String {
    match n {
        0 => "keine Agenten".into(),
        1 => "1 Agent".into(),
        n => format!("{n} Agenten"),
    }
}

fn count_en(n: usize) -> String {
    match n {
        0 => "no agents".into(),
        1 => "1 agent".into(),
        n => format!("{n} agents"),
    }
}

#[cfg(test)]
mod tests;

//! The two guides for agents (`SKILL.md` and `docs/agents.md`) must say what the program does. This test reads them and checks them against
//! the real program, so a guide can never name a command, a flag, a schema or an output that does not exist.
//!
//! The conventions the two files follow:
//!
//! - A fenced block tagged `sh` holds commands. Every line that starts with `stonewave ` is a command a reader may run. Its command words
//!   (the words before the first flag) must be those of an action in `stonewave actions --json`, or a known non-action; every flag must be
//!   in one of the help texts.
//! - A command line that ends in `# stonewave.<area>/<n>` is run against a made-up Wave on this machine, with a test key. It must exit 0
//!   and print one JSON object with that schema.
//! - `<!-- example: NAME -->` right before a `json` block: the block must equal what the real program prints in the scenario NAME.
//! - `<!-- human-only:start -->` ... `<!-- human-only:end -->` lists action ids: exactly the ones the table marks `human_only`.
//! - Every `stonewave.<area>/<n>` named anywhere must be in the source. Every action id named must be in the table.
//!
//! Nothing here reaches a live host: Wave is a loopback listener, and the key is a test key.

mod common;

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

const KEY: &str = "wak_00000000-0000-4000-8000-0000000000aa_testKeyOnlyTestKeyOnly";

/// The commands that exist but are not in the table: the program's own, or for another caller than an agent.
const NON_ACTIONS: &[&[&str]] = &[
    &["banner"],
    &["daemon"],
    &["agent-shell"],
    &["agent"],
    &["server"],
];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(rel: &str) -> String {
    std::fs::read_to_string(root().join(rel))
        .unwrap_or_else(|e| panic!("{rel}: {e}"))
        .replace("\r\n", "\n")
}

const DOCS: [&str; 2] = ["SKILL.md", "docs/agents.md"];

struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!(
            "swagentdocs-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&p).unwrap();
        Home(p)
    }

    fn command(&self) -> Command {
        let mut c = common::stonewave();
        c.env("HOME", &self.0)
            .env("USERPROFILE", &self.0)
            .env("APPDATA", self.0.join("roaming"))
            .env("LOCALAPPDATA", self.0.join("local"))
            .env("STONEWAVE_KEYCHAIN", "off")
            .env("STONEWAVE_NO_ANIM", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("XDG_STATE_HOME")
            .env_remove("NO_COLOR")
            .env_remove("WAVE_AGENT_KEY");
        c
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Whether `curl` is there. Where the `CI` variable is set, a missing `curl` fails the test instead of skipping it, so CI never skips silently.
fn have_curl() -> bool {
    let ok = Command::new("curl")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    assert!(
        ok || std::env::var_os("CI").is_none(),
        "curl is missing, and with CI set these tests must run"
    );
    ok
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// What the made-up Wave offers beyond `whoami` and `agents`; a tool left out is one Wave does not offer ("unknown tool").
#[derive(Clone, Default)]
struct Offers {
    company: Option<Value>,
    units: Option<Value>,
    approvals: Option<Value>,
}

/// A made-up Wave on this machine: answers `count` requests of the MCP endpoint, the tool by its name.
fn wave(
    count: usize,
    owner: Option<&'static str>,
    offers: Offers,
) -> (String, std::thread::JoinHandle<()>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = format!("http://{}", l.local_addr().unwrap());
    let h = std::thread::spawn(move || {
        for _ in 0..count {
            let (s, _) = l.accept().unwrap();
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            let mut len = 0usize;
            loop {
                let mut h = String::new();
                rd.read_line(&mut h).unwrap();
                if h.trim().is_empty() {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
            }
            let mut b = vec![0; len];
            rd.read_exact(&mut b).unwrap();
            let tool = serde_json::from_slice::<Value>(&b)
                .ok()
                .and_then(|v| v["params"]["name"].as_str().map(str::to_owned))
                .unwrap_or_default();
            let offered = match tool.as_str() {
                "company" => offers.company.is_some(),
                "units" => offers.units.is_some(),
                "approvals" => offers.approvals.is_some(),
                _ => true,
            };
            let payload = match tool.as_str() {
                "company" => offers.company.clone().unwrap_or(json!({})),
                "units" => offers.units.clone().unwrap_or(json!({})),
                "approvals" => offers.approvals.clone().unwrap_or(json!({})),
                "whoami" => {
                    let mut agent = json!({
                        "id": "00000000-0000-4000-8000-0000000000aa", "key": "example-agent", "name": "Example Agent",
                        "engine": "external", "unit_id": "u-ops", "status": "active", "purpose": null,
                    });
                    agent["owner_member_id"] = owner.map_or(Value::Null, |o| json!(o));
                    json!({ "kind": "agent",
                        "company": { "id": "c-1", "slug": "example", "name": "Example Co", "modules": [] },
                        "agent": agent })
                }
                "agents" => json!({ "items": [
                    { "id": "a-1", "name": "Example Helper", "label": "Example Helper", "engine": "managed", "status": "active",
                      "purpose": null, "owner": null, "team": { "unit_id": "u-ops", "name": "Ops" },
                      "reachable": true, "last_seen_at": null,
                      "shared_rooms": [ { "id": "r-1", "name": "Ops", "kind": "team" } ] } ] }),
                _ => json!({}),
            };
            let reply = if offered {
                json!({ "jsonrpc": "2.0", "id": 1, "result": { "isError": false, "content": [
                    { "type": "text", "text": payload.to_string() } ] } })
                .to_string()
            } else {
                json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -32602, "message": format!("unknown tool {tool}") } })
                    .to_string()
            };
            let mut s = s;
            write!(
                s,
                "HTTP/1.1 200 X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
        }
    });
    (addr, h)
}

fn company_offers(with_extras: bool) -> Offers {
    let mut co = json!({ "id": "c-1", "slug": "example", "name": "Example Co",
        "modules": [ { "module": "chat", "version": "1.0.0" }, { "module": "board", "version": "2.1.0" } ] });
    if with_extras {
        co["member_count"] = json!(7);
        co["units"] = json!([ { "id": "u-ops", "name": "Ops", "parent_id": null } ]);
    }
    Offers {
        company: Some(co),
        units: Some(json!({ "items": [
            { "id": "u-ops", "name": "Ops", "parent_id": null },
            { "id": "u-dev", "name": "Dev", "parent_id": "u-ops" } ] })),
        ..Offers::default()
    }
}

fn approvals_offers() -> Offers {
    Offers {
        approvals: Some(json!({ "open": 1, "items": [
            { "id": "ap-1", "title": "Publish the Example Co newsletter", "status": "open",
              "action": "publish", "created_at": "2026-12-05T10:00:00Z", "url": null } ] })),
        ..Offers::default()
    }
}

/// Runs `argv` (after the program name) in agent mode with the test key against a made-up Wave that answers `count` requests.
fn run_agent(argv: &[&str], count: usize, owner: Option<&'static str>, offers: Offers) -> Output {
    let home = Home::new();
    let (addr, server) = wave(count, owner, offers);
    let mut c = home.command();
    c.env("STONEWAVE_WAVE_URL", common::loopback(&addr))
        .env("WAVE_AGENT_KEY", KEY)
        .args(argv);
    let out = c.output().unwrap();
    if count > 0 {
        server.join().unwrap();
    }
    out
}

/// How many requests of the made-up Wave a documented command makes, by its command words.
fn requests_for(words: &[String]) -> usize {
    match words.join(" ").as_str() {
        "whoami" => 1,
        "fleet" | "company show" => 3,
        other => panic!(
            "the guide runs `{other}` against the made-up Wave, but this test does not know it"
        ),
    }
}

fn json_of(o: &Output) -> Value {
    let out = stdout(o);
    assert!(
        out.ends_with('\n') && !out[..out.len() - 1].contains('\n') && !out.contains('\u{1b}'),
        "not one plain line: {out:?}"
    );
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out:?}"))
}

/// The scenario a `json` example block is checked against.
fn scenario(name: &str) -> Value {
    let o = match name {
        "whoami" => run_agent(&["whoami", "--json"], 1, None, Offers::default()),
        "fleet" => run_agent(&["fleet", "--json"], 3, None, Offers::default()),
        "fleet-approvals" => run_agent(&["fleet", "--json"], 3, None, approvals_offers()),
        "company" => run_agent(
            &["company", "show", "--json"],
            2,
            None,
            company_offers(true),
        ),
        "company-missing" => run_agent(
            &["company", "show", "--json"],
            3,
            None,
            company_offers(false),
        ),
        "personal-agent" => run_agent(&["whoami", "--json"], 1, Some("m-0001"), Offers::default()),
        "human-only" => run_agent(
            &["--lang", "en", "logout", "--json"],
            0,
            None,
            Offers::default(),
        ),
        other => panic!("unknown example scenario {other:?}"),
    };
    json_of(&o)
}

// ---- reading the guides

struct Block {
    tag: String,
    /// The line of the opening fence, 1-based.
    line: usize,
    lines: Vec<String>,
    /// The `<!-- example: NAME -->` right before the block, if any.
    example: Option<String>,
}

fn blocks(text: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let mut cur: Option<Block> = None;
    let mut last_comment: Option<String> = None;
    for (i, l) in text.lines().enumerate() {
        if let Some(b) = cur.as_mut() {
            if l.trim_start().starts_with("```") {
                out.push(cur.take().unwrap());
            } else {
                b.lines.push(l.to_owned());
            }
        } else if let Some(tag) = l.trim_start().strip_prefix("```") {
            cur = Some(Block {
                tag: tag.trim().to_owned(),
                line: i + 1,
                lines: vec![],
                example: last_comment.take(),
            });
        } else if let Some(n) = l
            .trim()
            .strip_prefix("<!-- example:")
            .and_then(|r| r.strip_suffix("-->"))
        {
            last_comment = Some(n.trim().to_owned());
        } else if !l.trim().is_empty() {
            last_comment = None;
        }
    }
    assert!(cur.is_none(), "a code block is never closed");
    out
}

/// A command line of an `sh` block: the words after `stonewave`, and the schema it ends with (`# stonewave.x/1`), if any.
struct Cmd {
    file: &'static str,
    line: usize,
    tokens: Vec<String>,
    schema: Option<String>,
}

fn commands() -> Vec<Cmd> {
    let mut v = Vec::new();
    for file in DOCS {
        for b in blocks(&read(file)).into_iter().filter(|b| b.tag == "sh") {
            for (i, l) in b.lines.iter().enumerate() {
                let l = l.trim();
                if !l.starts_with("stonewave ") {
                    continue;
                }
                let (code, comment) = match l.split_once(" # ") {
                    Some((c, k)) => (c, Some(k.trim())),
                    None => (l, None),
                };
                let schema = comment
                    .filter(|k| k.starts_with("stonewave.") && !k.contains(' '))
                    .map(str::to_owned);
                v.push(Cmd {
                    file,
                    line: b.line + 1 + i,
                    tokens: code.split_whitespace().skip(1).map(str::to_owned).collect(),
                    schema,
                });
            }
        }
    }
    v
}

/// The words before the first flag.
fn words(tokens: &[String]) -> Vec<String> {
    tokens
        .iter()
        .take_while(|t| !t.starts_with('-'))
        .cloned()
        .collect()
}

fn actions() -> Value {
    let o = common::stonewave()
        .args(["actions", "--json"])
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0));
    json_of(&o)
}

fn action_words(a: &Value) -> Vec<String> {
    let cmd: Vec<String> = a["command"]
        .as_array()
        .map(|c| c.iter().map(|w| w.as_str().unwrap().to_owned()).collect())
        .unwrap_or_default();
    words(&cmd)
}

/// The flags every command takes, in the words of the main help (`--help` lists them once, for all commands).
const GLOBAL_FLAGS: &[&str] = &[
    "--no-input",
    "--lang",
    "--plain",
    "--agent",
    "--key-env",
    "--wave",
    "--json",
    "--help",
];

/// The help of one command: `stonewave <words> --help`. A flag that only another command has is not found here.
fn help_of(words: &[String]) -> String {
    let o = common::stonewave()
        .args(words)
        .arg("--help")
        .output()
        .unwrap();
    format!("{}{}", stdout(&o), String::from_utf8_lossy(&o.stderr))
}

fn source_text(dir: &Path, out: &mut String) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            source_text(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push_str(&std::fs::read_to_string(&p).unwrap());
        }
    }
}

fn mentions(text: &str, prefix: &str, is_tail: impl Fn(char) -> bool) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut rest = text;
    while let Some(i) = rest.find(prefix) {
        let before_ok = rest[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == '.'));
        let tail: String = rest[i..].chars().take_while(|c| is_tail(*c)).collect();
        if before_ok {
            found.insert(tail.clone());
        }
        rest = &rest[i + prefix.len().max(1)..];
    }
    found
}

// ---- the tests

#[test]
fn both_guides_exist_and_skill_is_short_with_the_agent_skills_header() {
    let skill = read("SKILL.md");
    assert!(skill.starts_with("---\nname: stonewave-cli\ndescription: "));
    let header_end = skill[4..]
        .find("\n---\n")
        .expect("the frontmatter is closed");
    let header = &skill[4..4 + header_end];
    assert!(
        header
            .lines()
            .all(|l| l.starts_with("name:") || l.starts_with("description:")),
        "the description is one line"
    );
    assert!(
        skill.lines().count() <= 120,
        "SKILL.md is {} lines",
        skill.lines().count()
    );
    assert!(skill.contains("docs/agents.md"));
    assert!(read("docs/agents.md").contains("WAVE_AGENT_KEY"));
    assert!(read("README.md").contains("docs/agents.md"));
    assert!(read("docs/json.md").contains("agents.md"));
}

#[test]
fn every_runnable_command_names_a_real_command_and_real_flags() {
    let table = actions();
    let known: Vec<Vec<String>> = table["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(action_words)
        .chain(
            NON_ACTIONS
                .iter()
                .map(|w| w.iter().map(|s| s.to_string()).collect()),
        )
        .collect();
    let cmds = commands();
    assert!(
        cmds.len() >= 8,
        "the guides hold runnable commands: found {}",
        cmds.len()
    );
    for c in &cmds {
        let w = words(&c.tokens);
        // `stonewave agent station status`-style words: the table has the whole path, so match on equality, or a known parent
        assert!(
            known.contains(&w) || (w.is_empty() && c.tokens.iter().all(|t| t.starts_with('-'))),
            "{}:{}: `stonewave {}` is not a command (words {w:?})",
            c.file,
            c.line,
            c.tokens.join(" ")
        );
        let help = help_of(&w);
        for t in c
            .tokens
            .iter()
            .filter(|t| t.starts_with("--") && t.len() > 2)
        {
            assert!(
                GLOBAL_FLAGS.contains(&t.as_str()) || help.contains(t.as_str()),
                "{}:{}: the flag {t} is neither global nor in the help of `stonewave {}`",
                c.file,
                c.line,
                w.join(" ")
            );
        }
    }
}

#[test]
fn every_schema_and_action_id_the_guides_name_exists() {
    let mut src = String::new();
    source_text(&root().join("src"), &mut src);
    let table = actions();
    let ids: BTreeSet<String> = table["actions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["id"].as_str().unwrap().to_owned())
        .collect();
    let areas = [
        "overview",
        "account",
        "this_computer",
        "agents",
        "wave",
        "apps",
        "elara",
        "time",
        "connections",
    ];
    for file in DOCS {
        let text = read(file);
        let schemas = mentions(&text, "stonewave.", |c| {
            c.is_ascii_alphanumeric() || "-./_".contains(c)
        });
        let mut n = 0;
        for s in schemas {
            let s = s.trim_end_matches('.');
            let Some((name, ver)) = s.rsplit_once('/') else {
                continue;
            };
            if ver.is_empty() || !ver.chars().all(|c| c.is_ascii_digit()) {
                continue;
            }
            n += 1;
            assert!(
                src.contains(&format!("\"{name}/{ver}\""))
                    || src.contains(&format!("{name}/{ver}")),
                "{file}: {s} is not in the source"
            );
        }
        assert!(n > 0 || file == "SKILL.md", "{file} names no schema");
        for area in areas {
            for id in mentions(&text, &format!("{area}."), |c| {
                c.is_ascii_lowercase() || c == '_' || c == '.'
            }) {
                let id = id.trim_end_matches('.');
                if id.len() <= area.len() + 1 || ids.contains(id) {
                    continue;
                }
                // a word like `wave.example` in prose is only a problem when it looks like an id of this area in backticks
                assert!(
                    !text.contains(&format!("`{id}`")),
                    "{file}: `{id}` is not an action id"
                );
            }
        }
    }
}

#[test]
fn the_human_only_list_is_the_table() {
    let text = read("docs/agents.md");
    let start = text
        .find("<!-- human-only:start -->")
        .expect("start marker");
    let end = text.find("<!-- human-only:end -->").expect("end marker");
    let section = &text[start..end];
    let listed: BTreeSet<String> = section
        .split('`')
        .skip(1)
        .step_by(2)
        .filter(|s| s.contains('.') && !s.contains(' '))
        .map(str::to_owned)
        .collect();
    let want: BTreeSet<String> = actions()["actions"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["human_only"] == true && a["state"] == "available")
        .map(|a| a["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        listed, want,
        "docs/agents.md and the action table disagree about what is for people only"
    );
}

#[test]
fn the_json_examples_are_what_the_program_prints() {
    if !have_curl() {
        return;
    }
    let mut seen = BTreeSet::new();
    for file in DOCS {
        for b in blocks(&read(file)).into_iter().filter(|b| b.tag == "json") {
            let Some(name) = b.example.clone() else {
                panic!(
                    "{file}:{}: a json block needs `<!-- example: NAME -->` before it",
                    b.line
                )
            };
            let doc: Value = serde_json::from_str(&b.lines.join("\n"))
                .unwrap_or_else(|e| panic!("{file}:{}: {e}", b.line));
            assert_eq!(
                doc,
                scenario(&name),
                "{file}:{}: the example {name} is not what the program prints",
                b.line
            );
            seen.insert(name);
        }
    }
    for n in [
        "whoami",
        "fleet",
        "fleet-approvals",
        "company",
        "company-missing",
        "personal-agent",
        "human-only",
    ] {
        assert!(seen.contains(n), "docs/agents.md has no example for {n}");
    }
}

#[test]
fn the_agent_commands_of_the_guides_run_against_a_made_up_wave() {
    if !have_curl() {
        return;
    }
    let mut ran = BTreeSet::new();
    for c in commands().iter().filter(|c| c.schema.is_some()) {
        let want = c.schema.clone().unwrap();
        let w = words(&c.tokens);
        let argv: Vec<&str> = c.tokens.iter().map(String::as_str).collect();
        // `--key-env NAME` reads the key from the variable of that name: the test puts it in the one it sets
        let offers = if w == ["company", "show"] {
            company_offers(false)
        } else {
            Offers::default()
        };
        let o = run_agent(&argv, requests_for(&w), None, offers);
        assert_eq!(
            o.status.code(),
            Some(0),
            "{}:{}: {}",
            c.file,
            c.line,
            String::from_utf8_lossy(&o.stderr)
        );
        let v = json_of(&o);
        assert_eq!(v["schema"], want, "{}:{}", c.file, c.line);
        assert!(!stdout(&o).contains("wak_"));
        ran.insert(w.join(" "));
    }
    for need in ["whoami", "fleet", "company show"] {
        assert!(
            ran.contains(need),
            "SKILL.md or docs/agents.md must hold a runnable `{need}` line with its schema"
        );
    }
}

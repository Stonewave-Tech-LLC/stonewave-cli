use std::collections::HashMap;
use std::rc::Rc;

use super::*;
use crate::actions::ACTIONS;
use crate::agent::key::testdir::TempDir;
use crate::agent::state::sample;
use crate::agent::testkit::{FakeHttp, Shared, reply};

const KEY: &str = "wak_11111111-2222-4333-8444-555555555555_testKeyTestKeyTestKey";
const MCP: &str = "https://wave.test/mcp";

fn w(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| (*s).to_owned()).collect()
}

/// What an MCP tool answers: a JSON-RPC result whose last text part is the JSON the tool gives.
fn tool_answer(payload: &Value) -> String {
    json!({
        "jsonrpc": "2.0", "id": 1,
        "result": { "content": [
            { "type": "text", "text": "Wave: please call the tool start_here first." },
            { "type": "text", "text": payload.to_string() },
        ] },
    })
    .to_string()
}

fn me_payload(owner: Option<Value>) -> Value {
    let mut agent = json!({
        "id": "11111111-2222-4333-8444-555555555555", "key": "agent-demo", "name": "Example Agent",
        "engine": "external", "unit_id": "u-ops", "status": "active", "purpose": "reads the board",
    });
    if let Some(o) = owner {
        agent["owner_member_id"] = o;
    }
    json!({
        "kind": "agent",
        "company": { "id": "c-1", "slug": "acme", "name": "Acme GmbH", "modules": [] },
        "agent": agent, "visible_unit_ids": ["u-ops"], "home_unit_id": "u-ops", "features": {},
    })
}

fn agents_payload() -> Value {
    json!({ "items": [
        { "id": "a-1", "name": "Helper Agent", "label": "Helper Agent", "engine": "managed", "status": "active",
          "purpose": null, "owner": null, "team": { "unit_id": "u-ops", "name": "Ops" },
          "reachable": true, "last_seen_at": "2026-12-05T10:00:00Z",
          "shared_rooms": [ { "id": "r-1", "name": "Ops", "kind": "team" } ] },
        { "id": "a-2", "name": "Example Agent", "label": "Example Agent · Sam", "engine": "external", "status": "active",
          "purpose": "notes", "owner": { "member_id": "m-1", "name": "Sam" },
          "team": { "unit_id": "u-ops", "name": "Ops" }, "reachable": false, "last_seen_at": null,
          "shared_rooms": [] },
    ] })
}

struct Rig {
    _tmp: TempDir,
    dirs: Dirs,
    env: HashMap<String, String>,
    http: Rc<FakeHttp>,
}

impl Rig {
    fn new(replies: Vec<Result<crate::connect::Reply, crate::connect::ConnectError>>) -> Rig {
        let tmp = TempDir::new("agentmode");
        let dirs = Dirs::under(tmp.path());
        Rig {
            _tmp: tmp,
            dirs,
            env: HashMap::new(),
            http: Rc::new(FakeHttp::new(replies)),
        }
    }

    fn with_state(self, agent: &str) -> Rig {
        std::fs::create_dir_all(&self.dirs.config).unwrap();
        let mut st = sample(agent);
        st.agent_id = "11111111-2222-4333-8444-555555555555".into();
        st.save(&self.dirs.state_file(agent)).unwrap();
        self
    }

    fn with_env(mut self, k: &str, v: &str) -> Rig {
        self.env.insert(k.into(), v.into());
        self
    }

    fn run(&self, raw: &[&str], src: &Source, lang: Lang) -> Entered {
        let get = |k: &str| self.env.get(k).cloned();
        let http = self.http.clone();
        let http_for = move |_: &Account| -> Box<dyn Http> { Box::new(Shared(http.clone())) };
        let m = Machine {
            dirs: Some(&self.dirs),
            get: &get,
            http_for: &http_for,
            lang,
        };
        enter(&w(raw), src, &m)
    }
}

fn done(e: Entered) -> (u8, String, String) {
    match e {
        Entered::Done { code, out, err } => (code, out, err),
        Entered::Continue => panic!("expected an answer, the program went on"),
    }
}

fn one_line_json(out: &str) -> Value {
    assert!(
        out.ends_with('\n') && !out[..out.len() - 1].contains('\n'),
        "{out:?}"
    );
    serde_json::from_str(out).expect("one JSON object")
}

// ------------------------------------------------------------------ the words

#[test]
fn the_flags_are_taken_out_but_not_behind_agent_or_after_the_bare_double_dash() {
    let (rest, ex) = take(w(&["whoami", "--agent", "bot", "--json"]), Lang::En).unwrap();
    assert_eq!(rest, w(&["whoami", "--json"]));
    assert_eq!(ex.agent.as_deref(), Some("bot"));
    let (rest, ex) = take(w(&["--key-env=BOT_KEY", "fleet"]), Lang::En).unwrap();
    assert_eq!(rest, w(&["fleet"]));
    assert_eq!(ex.key_env.as_deref(), Some("BOT_KEY"));
    // `--agent` belongs to the agent commands
    let words = w(&["agent", "status", "--agent", "bot"]);
    assert_eq!(
        take(words.clone(), Lang::En).unwrap(),
        (words, Explicit::default())
    );
    // and to the program an agent run starts
    let words = w(&["whoami", "--", "tool", "--agent", "x"]);
    assert_eq!(
        take(words.clone(), Lang::En).unwrap(),
        (words, Explicit::default())
    );
    assert!(take(w(&["whoami", "--agent"]), Lang::En).is_err());
}

#[test]
fn the_key_comes_from_the_flag_the_variable_or_the_environment_and_never_from_two_at_once() {
    let none = |_: &str| None;
    let env = |k: &str| (k == KEY_VAR).then(|| KEY.to_owned());
    let ex = Explicit::default();
    assert_eq!(select(&ex, &none, Lang::En).unwrap(), None);
    assert_eq!(select(&ex, &env, Lang::En).unwrap(), Some(Source::Ambient));
    let empty = |k: &str| (k == KEY_VAR).then(String::new);
    assert_eq!(
        select(&ex, &empty, Lang::En).unwrap(),
        None,
        "an empty variable is none"
    );
    let named = Explicit {
        agent: Some("bot".into()),
        key_env: None,
    };
    assert_eq!(
        select(&named, &none, Lang::En).unwrap(),
        Some(Source::Named("bot".into()))
    );
    let both = Explicit {
        agent: Some("bot".into()),
        key_env: Some("K".into()),
    };
    assert!(select(&both, &none, Lang::En).is_err());
}

// ------------------------------------------------------------------ the table is the one source

#[test]
fn every_command_in_the_table_is_found_again_by_the_classifier() {
    for a in ACTIONS.iter().filter(|a| !a.argv.is_empty()) {
        let argv: Vec<String> = a.argv.iter().map(|s| (*s).to_owned()).collect();
        match classify(&argv) {
            Verdict::Bare => assert_eq!(a.id, "overview.start", "{}", a.id),
            Verdict::Actions(ids) => assert!(ids.contains(&a.id), "{} -> {ids:?}", a.id),
            other => panic!("{}: {other:?}", a.id),
        }
    }
}

#[test]
fn the_own_key_reads_are_actions_of_the_table_that_need_a_sign_in() {
    for id in OWN_KEY_READS {
        let a = ACTIONS.iter().find(|a| a.id == *id).expect(id);
        assert_eq!(a.needs, crate::actions::Needs::SignIn, "{id}");
        assert!(a.json.is_some(), "{id}");
    }
}

#[test]
fn every_people_only_action_is_refused_in_agent_mode_before_anything_happens() {
    let mut tried = 0;
    for a in ACTIONS
        .iter()
        .filter(|a| a.human_only && !a.argv.is_empty() && !OWN_KEY_READS.contains(&a.id))
    {
        for lang in [Lang::De, Lang::En] {
            // an answer would be a request: the fake has none to give
            let rig = Rig::new(vec![]);
            let argv: Vec<&str> = a.argv.to_vec();
            let (code, out, err) = done(rig.run(&argv, &Source::Ambient, lang));
            assert_eq!(code, 4, "{}", a.id);
            assert!(out.is_empty(), "{}: nothing on stdout without --json", a.id);
            let sentence = lang.pick("Das darf nur ein Mensch.", "Only a person may do this.");
            assert!(err.contains(sentence), "{}: {err}", a.id);
            assert!(rig.http.seen().is_empty(), "{}: no request", a.id);
            assert!(!rig.dirs.config.exists(), "{}: nothing was written", a.id);

            // the same with --json: one object, the same in both languages
            let mut with_json = argv.clone();
            with_json.push("--json");
            let (code, out, err) = done(rig.run(&with_json, &Source::Ambient, lang));
            assert_eq!(code, 4, "{}", a.id);
            assert!(err.is_empty(), "{}: {err}", a.id);
            let v = one_line_json(&out);
            assert_eq!(v["schema"], "stonewave.error/1", "{}", a.id);
            assert_eq!(v["reason"], "human_only", "{}", a.id);
            // two actions may share a command (`connect` on a server and on a PC): the answer names one of them
            let same: Vec<&str> = ACTIONS
                .iter()
                .filter(|o| o.argv == a.argv)
                .map(|o| o.id)
                .collect();
            assert!(
                same.contains(&v["action"].as_str().unwrap()),
                "{}: {}",
                a.id,
                v["action"]
            );
            assert_eq!(v["message"], "Only a person may do this.");
            assert!(!out.contains("\u{1b}"));
        }
        tried += 1;
    }
    assert!(
        tried >= 15,
        "the table has many people-only commands: {tried}"
    );
}

#[test]
fn people_only_stays_so_with_the_options_a_person_would_add() {
    for argv in [
        &["login", "--no-browser"][..],
        &["logout"],
        &["connect", "--yes"],
        &["connect", "--sign-in-only"],
        &["setup", "--yes", "--dry-run"],
        &["revoke", "--device", "x", "--yes"],
        &["update", "--yes"],
        &["update"],
        &["agent", "connect", "--engine", "codex", "--yes"],
        &["agent", "rotate", "--agent", "bot"],
        &["agent", "disconnect", "--yes", "--keep-remote"],
        &["agent", "run", "--agent", "bot", "--", "claude"],
        &["agent", "station", "run", "--key-env", "K"],
        &["agent", "station", "pause"],
        &["agent", "station", "resume"],
        &["server", "setup"],
        &["server", "revoke"],
    ] {
        let rig = Rig::new(vec![]);
        let (code, _, err) = done(rig.run(argv, &Source::Ambient, Lang::En));
        assert_eq!(code, 4, "{argv:?}");
        assert!(
            err.contains("Only a person may do this."),
            "{argv:?}: {err}"
        );
    }
}

#[test]
fn the_free_actions_go_on_as_they_are() {
    for a in ACTIONS
        .iter()
        .filter(|a| !a.human_only && !a.argv.is_empty())
    {
        let rig = Rig::new(vec![]);
        let argv: Vec<&str> = a.argv.to_vec();
        assert_eq!(
            rig.run(&argv, &Source::Ambient, Lang::En),
            Entered::Continue,
            "{}",
            a.id
        );
    }
    for argv in [
        &["--plain"][..],
        &[],
        &["--version"],
        &["-V"],
        &["--help"],
        &["help"],
        &["agents"],
        &["agent"],
        &["agent", "status", "--agent", "bot"],
        &["server", "check"],
        &["server", "health"],
        &["server", "updates"],
        &["server", "logs", "stonewaved"],
        &["server", "status"],
        &["update", "--check", "--json"],
        &["actions", "--area", "agents"],
        &["doctor", "--health", "--json"],
    ] {
        let rig = Rig::new(vec![]);
        assert_eq!(
            rig.run(argv, &Source::Ambient, Lang::En),
            Entered::Continue,
            "{argv:?}"
        );
    }
}

#[test]
fn a_people_only_command_cannot_hide_behind_help_options_or_another_word() {
    for argv in [
        &["--help", "connect"][..],
        &["help", "connect"],
        &["connect", "--help"],
        &["--since", "status", "connect"],
        &["--yes"],
        &["--sign-in-only"],
        &["--demo"],
        &["banner"],
        &["daemon"],
        &["agent-shell"],
        &["status", "banner"],
        &["frobnicate"],
        &["company"],
        &["agent", "station"],
        &["agent", "--help", "connect"],
    ] {
        let rig = Rig::new(vec![]);
        let (code, _, err) = done(rig.run(argv, &Source::Ambient, Lang::En));
        assert_eq!(code, 4, "{argv:?}");
        assert!(
            err.contains("Only a person may do this."),
            "{argv:?}: {err}"
        );
        assert!(rig.http.seen().is_empty());
    }
}

#[test]
fn the_refusal_says_how_agent_mode_was_entered() {
    let rig = Rig::new(vec![]);
    let (_, _, err) = done(rig.run(&["logout"], &Source::Named("bot".into()), Lang::En));
    assert!(err.contains("--agent bot"), "{err}");
    let (_, _, err) = done(rig.run(&["logout"], &Source::Ambient, Lang::De));
    assert!(
        err.contains("WAVE_AGENT_KEY") && err.contains("Das darf nur ein Mensch."),
        "{err}"
    );
}

// ------------------------------------------------------------------ the reads

#[test]
fn whoami_in_agent_mode_asks_the_mcp_tool_with_the_agents_own_key() {
    let rig = Rig::new(vec![reply(
        200,
        &tool_answer(&me_payload(Some(Value::Null))),
    )])
    .with_state("agent-demo")
    .with_env(KEY_VAR, KEY);
    let (code, out, err) = done(rig.run(&["whoami", "--json"], &Source::Ambient, Lang::En));
    assert_eq!((code, err.as_str()), (0, ""));
    let v = one_line_json(&out);
    assert_eq!(v["schema"], "stonewave.whoami/2");
    assert_eq!(v["as"], "agent");
    assert_eq!(v["agent"]["name"], "Example Agent");
    assert_eq!(v["agent"]["kind"], "own");
    assert_eq!(v["company"]["slug"], "acme");
    assert_eq!(v["team"]["id"], "u-ops");
    assert_eq!(v["personal"], false);
    assert!(v.get("person").is_none(), "an agent is not a person");
    assert!(!out.contains("wak_"), "no key in the output");

    let seen = rig.http.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].method, "POST");
    assert_eq!(seen[0].url, MCP, "the address `agent connect` recorded");
    assert_eq!(seen[0].bearer.as_deref(), Some(KEY));
    let b: Value = serde_json::from_str(seen[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(b["jsonrpc"], "2.0");
    assert_eq!(b["method"], "tools/call");
    assert_eq!(b["params"]["name"], "whoami");
}

#[test]
fn whoami_text_says_it_is_the_agents_view_in_both_languages() {
    for (lang, want) in [(Lang::De, "Sicht des Agenten"), (Lang::En, "agent's view")] {
        let rig = Rig::new(vec![reply(
            200,
            &tool_answer(&me_payload(Some(Value::Null))),
        )])
        .with_state("agent-demo")
        .with_env(KEY_VAR, KEY);
        let (code, out, _) = done(rig.run(&["whoami"], &Source::Ambient, lang));
        assert_eq!(code, 0);
        assert!(
            out.contains(want) && out.contains("Example Agent") && out.contains("Acme GmbH"),
            "{out}"
        );
    }
}

#[test]
fn fleet_in_agent_mode_uses_the_agents_tool_and_says_what_is_narrower() {
    let rig = Rig::new(vec![
        reply(200, &tool_answer(&me_payload(Some(Value::Null)))),
        reply(200, &tool_answer(&agents_payload())),
    ])
    .with_state("agent-demo")
    .with_env(KEY_VAR, KEY);
    let (code, out, _) = done(rig.run(&["fleet", "--json"], &Source::Ambient, Lang::En));
    assert_eq!(code, 0);
    let v = one_line_json(&out);
    assert_eq!(v["schema"], "stonewave.fleet/2");
    assert_eq!(v["as"], "agent");
    assert_eq!(v["scope"], "shared_rooms");
    assert_eq!(v["agents"].as_array().unwrap().len(), 2);
    assert_eq!(v["agents"][0]["kind"], "wave");
    assert_eq!(v["agents"][1]["kind"], "own");
    assert_eq!(v["agents"][1]["owner"]["name"], "Sam");
    assert_eq!(v["agents"][0]["shared_rooms"][0]["name"], "Ops");
    assert_eq!(v["approvals"]["available"], false);
    assert!(v["narrower"].as_array().unwrap().len() == 2);
    let names: Vec<String> = rig
        .http
        .seen()
        .iter()
        .map(|s| {
            let b: Value = serde_json::from_str(s.body.as_ref().unwrap()).unwrap();
            assert_eq!(s.bearer.as_deref(), Some(KEY));
            b["params"]["name"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(names, ["whoami", "agents"]);
}

#[test]
fn fleet_text_names_the_limits_in_german_and_english() {
    for (lang, want) in [
        (Lang::De, "nur Agenten aus gemeinsamen Räumen"),
        (Lang::En, "only agents from shared rooms"),
    ] {
        let rig = Rig::new(vec![
            reply(200, &tool_answer(&me_payload(Some(Value::Null)))),
            reply(200, &tool_answer(&agents_payload())),
        ])
        .with_state("agent-demo")
        .with_env(KEY_VAR, KEY);
        let (_, out, _) = done(rig.run(&["fleet"], &Source::Ambient, lang));
        assert!(out.contains(want), "{out}");
        assert!(out.contains("Helper Agent") && out.contains("Example Agent · Sam"));
    }
}

#[test]
fn company_show_is_not_available_for_agents_yet() {
    let rig = Rig::new(vec![]);
    let (code, out, err) =
        done(rig.run(&["company", "show", "--json"], &Source::Ambient, Lang::En));
    assert_eq!(code, 4);
    assert!(err.is_empty());
    let v = one_line_json(&out);
    assert_eq!(v["schema"], "stonewave.company/1");
    assert_eq!(v["applicable"], false);
    assert_eq!(v["reason"], "not_available_for_agents");
    assert!(
        v["message"].as_str().unwrap().contains("Agenten"),
        "rule 9: German"
    );
    assert!(rig.http.seen().is_empty());
    let (code, out, err) = done(rig.run(&["company", "show"], &Source::Ambient, Lang::En));
    assert_eq!(code, 4);
    assert!(
        out.is_empty() && err.contains("Not available for agents yet"),
        "{err}"
    );
}

#[test]
fn a_personal_agent_is_refused_after_its_own_whoami_and_nothing_else_is_asked() {
    for lang in [Lang::De, Lang::En] {
        for command in [&["whoami"][..], &["fleet"]] {
            let rig = Rig::new(vec![reply(
                200,
                &tool_answer(&me_payload(Some(json!("m-1111")))),
            )])
            .with_state("agent-demo")
            .with_env(KEY_VAR, KEY);
            let (code, out, err) = done(rig.run(command, &Source::Ambient, lang));
            assert_eq!(code, 4, "{command:?}");
            assert!(out.is_empty());
            let want = lang.pick(
                "Persönliche Agenten können die CLI nutzen",
                "Personal agents can use the CLI",
            );
            assert!(err.contains(want), "{err}");
            assert_eq!(
                rig.http.seen().len(),
                1,
                "only whoami: no agents were listed"
            );
        }
    }
    let rig = Rig::new(vec![reply(
        200,
        &tool_answer(&me_payload(Some(json!("m-1111")))),
    )])
    .with_state("agent-demo")
    .with_env(KEY_VAR, KEY);
    let (code, out, _) = done(rig.run(&["whoami", "--json"], &Source::Ambient, Lang::En));
    assert_eq!(code, 4);
    let v = one_line_json(&out);
    assert_eq!(v["schema"], "stonewave.error/1");
    assert_eq!(v["reason"], "personal_agent");
}

#[test]
fn an_answer_that_does_not_say_whose_agent_it_is_is_refused_not_guessed() {
    // no owner_member_id at all
    let rig = Rig::new(vec![reply(200, &tool_answer(&me_payload(None)))])
        .with_state("agent-demo")
        .with_env(KEY_VAR, KEY);
    let (code, out, _) = done(rig.run(&["whoami", "--json"], &Source::Ambient, Lang::En));
    assert_eq!(code, 4);
    assert_eq!(one_line_json(&out)["reason"], "owner_unknown");
}

#[test]
fn what_wave_refuses_becomes_one_sentence_and_exit_1() {
    for (status, body, want_de) in [
        (
            401,
            r#"{"error":{"code":"invalid_token"}}"#,
            "nimmt den Schlüssel des Agenten nicht an",
        ),
        (
            403,
            r#"{"error":{"code":"not_external"}}"#,
            "führt diesen Agenten selbst aus",
        ),
        (
            429,
            r#"{"error":{"code":"rate_limited"}}"#,
            "zu viele Anfragen",
        ),
        (502, "<html>", "HTTP 502"),
    ] {
        let rig = Rig::new(vec![reply(status, body)])
            .with_state("agent-demo")
            .with_env(KEY_VAR, KEY);
        let (code, out, err) = done(rig.run(&["whoami", "--json"], &Source::Ambient, Lang::De));
        assert_eq!(code, 1, "{status}");
        assert!(
            out.is_empty(),
            "nothing on stdout, like the person's command: {out}"
        );
        assert!(err.contains(want_de), "{status}: {err}");
        assert!(!err.contains("wak_"));
    }
    // a tool Wave does not offer, and a tool that answers an error
    let rpc = r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32602,"message":"unknown tool"}}"#;
    let rig = Rig::new(vec![reply(200, rpc)])
        .with_state("agent-demo")
        .with_env(KEY_VAR, KEY);
    let (code, _, err) = done(rig.run(&["whoami"], &Source::Ambient, Lang::En));
    assert_eq!(code, 1);
    assert!(err.contains("refused the tool"), "{err}");
    let nf = json!({"jsonrpc":"2.0","id":1,"result":{"isError":true,"content":[{"type":"text","text":"{\"error\":{\"code\":\"not_found\"}}"}]}});
    let rig = Rig::new(vec![reply(200, &nf.to_string())])
        .with_state("agent-demo")
        .with_env(KEY_VAR, KEY);
    let (code, _, err) = done(rig.run(&["whoami"], &Source::Ambient, Lang::En));
    assert_eq!(code, 1);
    assert!(err.contains("does not offer this to the agent"), "{err}");
}

// ------------------------------------------------------------------ the key

#[test]
fn a_named_agent_reads_its_own_key_file_and_nothing_else() {
    let rig = Rig::new(vec![reply(
        200,
        &tool_answer(&me_payload(Some(Value::Null))),
    )])
    .with_state("bot");
    std::fs::write(rig.dirs.key_file("bot"), format!("{KEY}\n")).unwrap();
    // another key in the environment must not be used: the named agent's file decides
    let rig = rig.with_env(KEY_VAR, "wak_other-agent_notThisKeyNotThisKey");
    let (code, _, _) = done(rig.run(&["whoami"], &Source::Named("bot".into()), Lang::En));
    assert_eq!(code, 0);
    assert_eq!(rig.http.seen()[0].bearer.as_deref(), Some(KEY));
}

#[test]
fn a_key_env_variable_is_read_by_name_and_a_key_in_the_name_is_refused() {
    let rig = Rig::new(vec![reply(
        200,
        &tool_answer(&me_payload(Some(Value::Null))),
    )])
    .with_state("bot")
    .with_env("BOT_KEY", KEY);
    let (code, _, _) = done(rig.run(&["whoami"], &Source::KeyEnv("BOT_KEY".into()), Lang::En));
    assert_eq!(code, 0);
    assert_eq!(rig.http.seen()[0].bearer.as_deref(), Some(KEY));
    // somebody put the key itself where the name goes: refused, and never printed
    let rig = Rig::new(vec![]);
    let (code, out, err) = done(rig.run(&["whoami"], &Source::KeyEnv(KEY.into()), Lang::En));
    assert_eq!(code, 1);
    assert!(out.is_empty() && !err.contains("testKey"), "{err}");
    assert!(rig.http.seen().is_empty());
}

#[test]
fn a_missing_key_says_so_and_does_not_ask_for_a_sign_in() {
    for (src, env) in [
        (Source::Named("bot".into()), None),
        (Source::KeyEnv("NOPE".into()), None),
        (Source::Ambient, Some("not a key")),
    ] {
        let mut rig = Rig::new(vec![]);
        if let Some(v) = env {
            rig = rig.with_env(KEY_VAR, v);
        }
        let (code, out, err) = done(rig.run(&["whoami"], &src, Lang::En));
        assert_eq!(code, 1, "{src:?}");
        assert!(out.is_empty());
        assert!(
            !err.contains("login"),
            "agent mode never points at a person's sign-in: {err}"
        );
        assert!(rig.http.seen().is_empty());
    }
}

#[test]
fn without_a_connection_record_wave_comes_from_the_flag_or_the_environment_only() {
    let rig = Rig::new(vec![]).with_env(KEY_VAR, KEY);
    let (code, _, err) = done(rig.run(&["whoami"], &Source::Ambient, Lang::En));
    assert_eq!(code, 1);
    assert!(err.contains("--wave"), "{err}");
    // the environment gives the address when no record exists
    let rig = Rig::new(vec![reply(
        200,
        &tool_answer(&me_payload(Some(Value::Null))),
    )])
    .with_env(KEY_VAR, KEY)
    .with_env("STONEWAVE_WAVE_URL", "http://127.0.0.1:9");
    let (code, _, _) = done(rig.run(&["whoami"], &Source::Ambient, Lang::En));
    assert_eq!(code, 0);
    assert_eq!(rig.http.seen()[0].url, "http://127.0.0.1:9/mcp");
    // but the address the agent was connected with wins over the environment: the key is not sent anywhere else
    let rig = Rig::new(vec![reply(
        200,
        &tool_answer(&me_payload(Some(Value::Null))),
    )])
    .with_state("bot")
    .with_env(KEY_VAR, KEY)
    .with_env("STONEWAVE_WAVE_URL", "https://elsewhere.test");
    let (code, _, _) = done(rig.run(&["whoami"], &Source::Ambient, Lang::En));
    assert_eq!(code, 0);
    assert_eq!(rig.http.seen()[0].url, MCP);
    // an address that is not https and not this machine is refused
    let rig = Rig::new(vec![]).with_env(KEY_VAR, KEY);
    let (code, _, err) = done(rig.run(
        &["whoami", "--wave", "http://wave.example.com"],
        &Source::Ambient,
        Lang::En,
    ));
    assert_eq!(code, 1);
    assert!(err.contains("https"), "{err}");
}

#[test]
fn an_unknown_option_is_a_wrong_command_line() {
    let rig = Rig::new(vec![]).with_env(KEY_VAR, KEY);
    let (code, _, err) = done(rig.run(
        &["whoami", "--account", "https://x.test"],
        &Source::Ambient,
        Lang::En,
    ));
    assert_eq!(code, 2);
    assert!(err.contains("--account"), "{err}");
}

// ------------------------------------------------------------------ no way back to a person's sign-in

/// By construction: this file has no code that could reach a person's sign-in. The words below name every way into the keychain; none may
/// appear in the code of agent mode (comments may explain why).
#[test]
fn agent_mode_has_no_path_to_the_persons_sign_in() {
    let src = include_str!("../agent_mode.rs");
    let code: String = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let code = code.split("#[cfg(test)]").next().unwrap().to_lowercase();
    for word in [
        "vault", "keychain", "keyring", "signin", "sign_in", "session", "refresh", "/v1/cli/",
    ] {
        assert!(
            !code.contains(word),
            "agent_mode.rs must not mention {word:?}"
        );
    }
    // and the only way it speaks to Wave is the MCP endpoint
    assert!(code.contains("tools/call"));
}

#[test]
fn requests_carry_only_the_agent_key_whatever_a_fake_keychain_holds() {
    // This proves little on its own: agent mode cannot even name a vault, so a fake one is only a witness that its content never shows up
    // in a request or an answer. The real guard is the source scan above and the binary tests in tests/agent_mode.rs.
    use crate::agent::vault::{MemVault, Vault};
    // a whole person's sign-in sits in the keychain (a fake one) ...
    let vault = MemVault::new();
    let token = "person-sign-in-token-must-never-be-used-0123456789";
    vault.set("access", token).unwrap();
    vault
        .set(
            "info",
            r#"{"v":1,"account":"https://account.test","wave":"https://wave.test","person":"Ada","company":"Acme","expires_at":"2099-01-01T00:00:00Z","renewable":true}"#,
        )
        .unwrap();
    // ... and the agent has no key: nothing is asked of Wave, and nothing points at the sign-in
    let rig = Rig::new(vec![]).with_state("bot");
    let (code, out, err) = done(rig.run(
        &["whoami", "--json"],
        &Source::Named("bot".into()),
        Lang::En,
    ));
    assert_eq!((code, out.as_str()), (1, ""));
    assert!(!err.contains("login") && !err.contains("Ada"), "{err}");
    assert!(rig.http.seen().is_empty());
    // with a key, every request carries the agent's key and nothing of the person's
    let rig = Rig::new(vec![
        reply(200, &tool_answer(&me_payload(Some(Value::Null)))),
        reply(200, &tool_answer(&agents_payload())),
    ])
    .with_state("bot")
    .with_env(KEY_VAR, KEY);
    let (code, out, _) = done(rig.run(&["fleet", "--json"], &Source::Ambient, Lang::En));
    assert_eq!(code, 0);
    assert!(!out.contains("Ada"));
    for s in rig.http.seen() {
        assert_eq!(s.bearer.as_deref(), Some(KEY));
        assert!(!s.url.contains("/v1/cli/") && s.url == MCP, "{}", s.url);
        assert!(!s.body.unwrap_or_default().contains(token));
    }
    // the fake keychain was never opened by agent mode: its entries are still the only thing in it
    assert_eq!(vault.get("access").unwrap().as_deref(), Some(token));
}

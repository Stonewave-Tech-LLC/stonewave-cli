//! The commands against scripted answers: what they ask, what they write, what they say.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use serde_json::{Value, json};

use super::connect_flow::{ConnectOpts, Step, connect, connect_step, finish};
use super::dirs::{Dirs, Os};
use super::engine::Engine;
use super::exec::fake::{Fake, failed, ok_out};
use super::key::testdir::TempDir;
use super::manage::{self, DisconnectOpts};
use super::report::{Clock, JsonUi};
use super::state::{self, State};
use super::station_run;
use super::testkit::{FakeHttp, FakePace, Shared, TestUi, reply};
use super::tui::profile::Profile;
use super::ui::Kind;
use super::{Ctx, Timing};
use super::{cli, talk};
use crate::connect::{Account, ConnectError, Http, Pace, Reply};
use crate::flow::Outcome;
use crate::lang::Lang;

pub const KEY: &str = "wak_0a1b2c3d-0000-4000-8000-000000000001_s3cretS3cretS3cret";
pub const KEY2: &str = "wak_0a1b2c3d-0000-4000-8000-000000000001_n3wN3wN3wN3wN3w";
const SECRET_PART: &str = "s3cretS3cret";
const TOKEN: &str = "aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc";

const STARTED: &str = r#"{"device_code":"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG","user_code":"WAVE-7K4Q-X2MP","verification_uri":"https://account.test/link","expires_in":600,"interval":5,"words":["amber","river","cedar","fox"]}"#;

fn approved(extra: Value) -> String {
    let mut v = json!({
        "access_token": TOKEN, "token_type": "Bearer", "expires_in": 900, "scope": "agent:connect",
        "company": "acme", "company_name": "Acme GmbH",
        "team": "ops", "team_name": "Ops",
        "agent": "agent-demo", "agent_name": "Grok (Mac)", "engine": "grok",
        "wave_url": "https://wave.test"
    });
    for (k, x) in extra.as_object().unwrap() {
        if x.is_null() {
            v.as_object_mut().unwrap().remove(k);
        } else {
            v[k] = x.clone();
        }
    }
    v.to_string()
}

pub fn minted(with_mcp: bool) -> String {
    let mut v = json!({
        "key": KEY,
        "agent": {"id": "11111111-2222-4333-8444-555555555555", "key": "agent-demo", "name": "Grok (Mac)"},
        "team": {"key": "ops", "name": "Ops"},
        "company": "acme",
        "expires_at": "2099-02-20T10:00:00Z"
    });
    if with_mcp {
        v["mcp_url"] = json!("https://wave.test/mcp");
    }
    v.to_string()
}

fn node_ok() -> impl Fn(&str, &[String]) -> Option<crate::agent::exec::Output> {
    |_, a| (a == ["--version"]).then(|| ok_out("v20.1.0\n"))
}

struct Rig {
    _t: TempDir,
    dirs: Dirs,
    account: Rc<FakeHttp>,
    wave: Rc<FakeHttp>,
}

impl Rig {
    fn new(
        os: Os,
        account: Vec<Result<Reply, ConnectError>>,
        wave: Vec<Result<Reply, ConnectError>>,
    ) -> Rig {
        let t = TempDir::new("flow");
        let mut dirs = Dirs::under(t.path());
        dirs.os = os;
        Rig {
            _t: t,
            dirs,
            account: Rc::new(FakeHttp::new(account)),
            wave: Rc::new(FakeHttp::new(wave)),
        }
    }

    fn run<R>(&self, exec: &Fake, f: impl FnOnce(&Ctx<'_>) -> R) -> R {
        self.run_in(Lang::En, exec, f)
    }

    fn run_in<R>(&self, lang: Lang, exec: &Fake, f: impl FnOnce(&Ctx<'_>) -> R) -> R {
        let (a, w) = (self.account.clone(), self.wave.clone());
        let make = move |acct: &Account| -> Box<dyn Http> {
            if acct.base() == "https://account.test" {
                Box::new(Shared(a.clone()))
            } else {
                Box::new(Shared(w.clone()))
            }
        };
        let ctx = Ctx {
            dirs: &self.dirs,
            exec,
            http_for: &make,
            host: "mac-1",
            os: "macOS",
            timing: Timing::default(),
            lang,
        };
        f(&ctx)
    }

    fn connect(&self, exec: &Fake, ui: &mut TestUi, o: &ConnectOpts) -> Outcome {
        self.connect_in(Lang::En, exec, ui, o)
    }

    fn connect_in(&self, lang: Lang, exec: &Fake, ui: &mut TestUi, o: &ConnectOpts) -> Outcome {
        match self.run_in(lang, exec, |ctx| connect(ctx, ui, o)) {
            Ok(x) => x,
            Err(e) => panic!("{e:?}"),
        }
    }
}

fn opts(engine: Option<Engine>) -> ConnectOpts {
    ConnectOpts {
        engine,
        company: None,
        name: None,
        no_station: false,
        yes: false,
        account: Account::parse("https://account.test").unwrap(),
        wave: None,
        no_browser: true,
        link: None,
        env: |_| None,
    }
}

fn pending() -> Result<Reply, ConnectError> {
    reply(400, r#"{"error":"authorization_pending"}"#)
}

fn account_ok(extra: Value) -> Vec<Result<Reply, ConnectError>> {
    vec![reply(200, STARTED), pending(), reply(200, &approved(extra))]
}

fn no_icacls(f: &Fake) -> Vec<String> {
    f.lines()
        .into_iter()
        .filter(|l| !l.starts_with("icacls"))
        .collect()
}

fn assert_no_key(ui: &TestUi) {
    let all = ui.text();
    assert!(
        !all.contains(SECRET_PART),
        "a key part reached the screen:\n{all}"
    );
    assert!(
        !all.contains("wak_0a1b"),
        "a key reached the screen:\n{all}"
    );
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

fn not_ready() -> Result<Reply, ConnectError> {
    reply(409, r#"{"error":{"code":"agent_not_ready"}}"#)
}

// ------------------------------------------------------------------ connect

#[test]
fn connect_grok_with_the_wake_service_end_to_end_with_fakes() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({})),
        vec![reply(201, &minted(false))],
    );
    let exec = Fake::new(&["grok", "node"]).with(node_ok());
    let mut ui = TestUi::new(&[true]);
    let out = rig.connect(&exec, &mut ui, &opts(Some(Engine::Grok)));
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_no_key(&ui);

    // the account saw an agent sign-in with what we want
    let acc = rig.account.seen();
    let start: Value = serde_json::from_str(acc[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(start["purpose"], "agent");
    assert_eq!(start["want"]["engine"], "grok");
    assert_eq!(start["client_id"], "stonewave-cli");
    assert_eq!(acc.len(), 3);

    // Wave saw the token, once, with host/os/version/engine
    let w = rig.wave.seen();
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].url, "https://wave.test/v1/agent-connect/mint");
    assert_eq!(w[0].bearer.as_deref(), Some(TOKEN));
    let body: Value = serde_json::from_str(w[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body["engine"], "grok");
    assert_eq!(body["host"], "mac-1");

    // key file: exact content, private
    let key_file = rig.dirs.key_file("agent-demo");
    assert_eq!(read(&key_file), KEY);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&key_file), 0o600);
        assert_eq!(mode(&rig.dirs.config), 0o700);
        assert_eq!(mode(&rig.dirs.wake_log("agent-demo")), 0o600);
    }

    // the engine got the address without the key, and the service came up
    let lines = no_icacls(&exec);
    assert_eq!(lines[0], "/fake/bin/node --version");
    assert_eq!(
        lines[1],
        "/fake/bin/grok mcp add --transport http -H Authorization: Bearer ${WAVE_AGENT_KEY} wave https://wave.test/mcp"
    );
    assert_eq!(lines[2], "systemctl --user daemon-reload");
    assert_eq!(
        lines[3],
        "systemctl --user enable --now stonewave-wave-agent-demo.service"
    );
    assert!(lines.iter().all(|l| !l.contains("wak_")), "{lines:?}");

    // the unit file knows the key file, not the key
    let unit = read(
        &rig.dirs
            .systemd_user
            .join("stonewave-wave-agent-demo.service"),
    );
    assert!(unit.contains("WAVE_AGENT_KEY_FILE="), "{unit}");
    assert!(unit.contains("WAVE_MCP_URL=https://wave.test/mcp"));
    assert!(!unit.contains("wak_"));
    assert!(rig.dirs.wake_script().exists());

    // state records exactly what was made
    let st = State::load(&rig.dirs.state_file("agent-demo")).unwrap();
    assert_eq!(st.mcp_entry.as_ref().unwrap().kind, "grok");
    assert_eq!(st.service.as_ref().unwrap().kind, "systemd");
    assert_eq!(st.service.as_ref().unwrap().files.len(), 1);
    assert_eq!(
        st.wake_log.as_deref(),
        Some(rig.dirs.wake_log("agent-demo").to_str().unwrap())
    );
    assert_eq!(st.mcp_url, "https://wave.test/mcp");
    assert!(!read(&rig.dirs.state_file("agent-demo")).contains("wak_"));
    assert!(ui.asked.iter().any(|q| q.contains("Set it up")));
    assert!(ui.has(Kind::Note, "tail -n 0 -F"), "{}", ui.text());
    assert!(ui.has(Kind::Note, "enable-linger"));
}

#[test]
fn a_mint_answer_with_its_own_mcp_url_on_the_same_host_is_used() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"engine": "claude-code"})),
        vec![reply(201, &minted(true))],
    );
    let exec = Fake::new(&["claude", "node"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::ClaudeCode));
    o.no_station = true;
    assert!(
        matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done),
        "{}",
        ui.text()
    );
    let lines = no_icacls(&exec);
    assert_eq!(
        lines[0],
        "/fake/bin/claude mcp add --transport http --scope user wave https://wave.test/mcp --header Authorization: Bearer ${WAVE_AGENT_KEY}"
    );
    assert_eq!(lines.len(), 1, "no station, no node check: {lines:?}");
    assert!(ui.asked.is_empty());
}

#[test]
fn an_mcp_url_on_another_host_is_refused_but_the_key_is_kept_safe() {
    let body = minted(true).replace("https://wave.test/mcp", "https://evil.test/mcp");
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"engine": "claude-code"})),
        vec![reply(201, &body)],
    );
    let exec = Fake::new(&["claude"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::ClaudeCode));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Failed));
    assert!(ui.has(Kind::Note, "MCP address"));
    assert!(
        no_icacls(&exec).is_empty(),
        "no engine was told about the other host"
    );
    assert_eq!(
        read(&rig.dirs.key_file("agent-demo")),
        KEY,
        "the key is saved"
    );
    assert_no_key(&ui);
}

#[test]
fn mint_waits_while_wave_sets_up_the_agent() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({})),
        vec![
            not_ready(),
            not_ready(),
            not_ready(),
            reply(201, &minted(false)),
        ],
    );
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done));
    assert_eq!(ui.pauses.len(), 3);
    assert!(
        ui.pauses
            .iter()
            .all(|(d, m)| d.as_secs() == 5 && m.contains("setting up the agent"))
    );
    assert_eq!(rig.wave.seen().len(), 4);
    assert!(
        rig.wave
            .seen()
            .iter()
            .all(|s| s.bearer.as_deref() == Some(TOKEN))
    );
}

#[test]
fn mint_gives_up_after_ten_minutes_and_changes_nothing_here() {
    let many: Vec<_> = (0..200).map(|_| not_ready()).collect();
    let rig = Rig::new(Os::Linux, account_ok(json!({})), many);
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Failed));
    let total: u64 = ui.pauses.iter().map(|(d, _)| d.as_secs()).sum();
    assert_eq!(total, 600, "ten minutes in total");
    assert!(ui.has(Kind::Fail, "did not finish"));
    assert!(ui.has(Kind::Note, "`stonewave agent connect` again"));
    assert!(!rig.dirs.key_file("agent-demo").exists());
    assert!(!rig.dirs.state_file("agent-demo").exists());
    assert!(no_icacls(&exec).is_empty());
}

#[test]
fn too_many_requests_honours_retry_after() {
    let limited = Ok(Reply {
        status: 429,
        body: r#"{"error":{"code":"too_many_requests"}}"#.into(),
        retry_after: Some(7),
    });
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({})),
        vec![limited, reply(201, &minted(false))],
    );
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done));
    assert_eq!(ui.pauses.len(), 1);
    assert_eq!(ui.pauses[0].0.as_secs(), 7);
}

#[test]
fn hard_mint_errors_stop_with_a_clear_message_and_no_files() {
    for (status, code, needle) in [
        (409, "already_minted", "again for a new code"),
        (403, "forbidden", "admin"),
        (403, "agent_connect_not_enabled", "not switched on"),
        (401, "token_expired", "ran out"),
        (401, "invalid_token", "not valid"),
    ] {
        let body = format!(r#"{{"error":{{"code":"{code}"}}}}"#);
        let rig = Rig::new(Os::Linux, account_ok(json!({})), vec![reply(status, &body)]);
        let exec = Fake::new(&["grok"]);
        let mut ui = TestUi::new(&[]);
        let mut o = opts(Some(Engine::Grok));
        o.no_station = true;
        assert!(
            matches!(rig.connect(&exec, &mut ui, &o), Outcome::Failed),
            "{code}"
        );
        assert!(ui.text().contains(needle), "{code}: {}", ui.text());
        assert!(!rig.dirs.key_file("agent-demo").exists(), "{code}");
        assert!(ui.pauses.is_empty(), "{code}: no retry");
        assert!(no_icacls(&exec).is_empty(), "{code}");
    }
}

#[test]
fn a_missing_engine_program_stops_before_anyone_signs_in() {
    let rig = Rig::new(Os::Linux, vec![], vec![]);
    let exec = Fake::new(&[]);
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        rig.connect(&exec, &mut ui, &opts(Some(Engine::Grok))),
        Outcome::Failed
    ));
    assert!(ui.text().contains("`grok` was not found"));
    assert!(
        rig.account.seen().is_empty(),
        "the account was not even asked"
    );
    assert!(!rig.dirs.config.exists());
}

#[test]
fn no_wave_address_anywhere_stops_before_the_key_is_asked_for() {
    let rig = Rig::new(Os::Linux, account_ok(json!({"wave_url": null})), vec![]);
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        rig.connect(&exec, &mut ui, &opts(Some(Engine::Grok))),
        Outcome::Failed
    ));
    assert!(ui.text().contains("--wave"), "{}", ui.text());
    assert!(rig.wave.seen().is_empty(), "mint was not called");
    assert!(!rig.dirs.key_file("agent-demo").exists());
    // with --wave it works
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"wave_url": null})),
        vec![reply(201, &minted(false))],
    );
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    o.wave = Some("https://wave.test".into());
    assert!(
        matches!(
            rig.connect(&Fake::new(&["grok"]), &mut ui, &o),
            Outcome::Done
        ),
        "{}",
        ui.text()
    );
    // and an unusable --wave address is refused up front
    let rig = Rig::new(Os::Linux, vec![], vec![]);
    let mut o = opts(Some(Engine::Grok));
    o.wave = Some("http://wave.example.com".into());
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        rig.connect(&Fake::new(&["grok"]), &mut ui, &o),
        Outcome::Failed
    ));
    assert!(rig.account.seen().is_empty());
}

#[test]
fn another_address_than_the_one_the_account_names_gets_nothing() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"wave_url": "https://other.test"})),
        vec![reply(201, &minted(false))],
    );
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    o.wave = Some("https://wave.test".into());
    assert!(matches!(
        rig.connect(&Fake::new(&["grok"]), &mut ui, &o),
        Outcome::Failed
    ));
    assert!(rig.wave.seen().is_empty(), "{}", ui.text());
    assert!(ui.text().contains("https://other.test"), "{}", ui.text());
}

#[test]
fn the_flag_may_name_the_address_of_the_account_again() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"wave_url": "https://wave.test"})),
        vec![reply(201, &minted(false))],
    );
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    o.wave = Some("https://Wave.test/".into());
    assert!(matches!(
        rig.connect(&Fake::new(&["grok"]), &mut ui, &o),
        Outcome::Done
    ));
    assert_eq!(
        rig.wave.seen()[0].url,
        "https://Wave.test/v1/agent-connect/mint"
    );
}

#[test]
fn missing_node_finishes_the_connect_and_says_the_wake_service_is_missing() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({})),
        vec![reply(201, &minted(false))],
    );
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let out = rig.connect(&exec, &mut ui, &opts(Some(Engine::Grok)));
    assert!(matches!(out, Outcome::Done), "exit 0: {}", ui.text());
    assert!(ui.has(Kind::Note, "wake service was not set up"));
    assert!(ui.has(Kind::Note, "Node.js"));
    assert!(ui.asked.is_empty());
    assert!(rig.dirs.key_file("agent-demo").exists());
    let st = State::load(&rig.dirs.state_file("agent-demo")).unwrap();
    assert!(st.service.is_none() && st.mcp_entry.is_some());
}

#[test]
fn declining_or_having_nobody_to_ask_skips_the_service_and_yes_accepts() {
    let go = |answers: &[bool], can_ask: bool, yes: bool| {
        let rig = Rig::new(
            Os::Linux,
            account_ok(json!({})),
            vec![reply(201, &minted(false))],
        );
        let exec = Fake::new(&["grok", "node"]).with(node_ok());
        let mut ui = TestUi::new(answers);
        ui.can_ask = can_ask;
        let mut o = opts(Some(Engine::Grok));
        o.yes = yes;
        assert!(
            matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done),
            "{}",
            ui.text()
        );
        State::load(&rig.dirs.state_file("agent-demo"))
            .unwrap()
            .service
            .is_some()
    };
    assert!(!go(&[false], true, false), "declined");
    assert!(!go(&[], false, false), "nobody to ask");
    assert!(go(&[], false, true), "--yes");
    assert!(go(&[true], true, false), "yes");
}

#[test]
fn the_engine_the_person_confirmed_wins_and_must_exist() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"engine": "claude-code"})),
        vec![reply(201, &minted(false))],
    );
    let exec = Fake::new(&["grok", "claude"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done));
    assert!(no_icacls(&exec)[0].starts_with("/fake/bin/claude mcp add"));
    let body: Value = serde_json::from_str(rig.wave.seen()[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body["engine"], "claude-code");
    // the confirmed engine is not installed: stop before the key
    let rig = Rig::new(Os::Linux, account_ok(json!({"engine": "codex"})), vec![]);
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        rig.connect(&Fake::new(&["grok"]), &mut ui, &o),
        Outcome::Failed
    ));
    assert!(rig.wave.seen().is_empty());
}

#[test]
fn engine_choice_without_the_option() {
    let go = |present: &[&str], answers: &[bool]| {
        let rig = Rig::new(
            Os::Linux,
            account_ok(json!({"engine": "other"})),
            vec![reply(201, &minted(false))],
        );
        let exec = Fake::new(present);
        let mut ui = TestUi::new(answers);
        let mut o = opts(None);
        o.no_station = true;
        let out = rig.connect(&exec, &mut ui, &o);
        (out, ui, exec, rig)
    };
    // one found: taken. With "other" confirmed on the page the entry is not written.
    let (out, ui, _, _) = go(&["grok"], &[]);
    assert!(matches!(out, Outcome::Done));
    assert!(ui.has(Kind::Note, "Found Grok Build"));
    // none found: generic
    let (out, ui, exec, _) = go(&[], &[]);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert!(ui.has(Kind::Ok, "Wave address"));
    assert!(ui.has(Kind::Note, "Authorization: Bearer ${WAVE_AGENT_KEY}"));
    assert!(no_icacls(&exec).is_empty());
    // several found and nobody to say: stop before anything happens
    let rig = Rig::new(Os::Linux, vec![], vec![]);
    let mut ui = TestUi::new(&[]);
    ui.can_ask = false;
    assert!(matches!(
        rig.connect(&Fake::new(&["grok", "claude"]), &mut ui, &opts(None)),
        Outcome::Failed
    ));
    assert!(ui.text().contains("--engine"));
    assert!(rig.account.seen().is_empty());
    // several found and the person picks the second
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"engine": "grok"})),
        vec![reply(201, &minted(false))],
    );
    let mut ui = TestUi::new(&[false, true]);
    let mut o = opts(None);
    o.no_station = true;
    assert!(matches!(
        rig.connect(&Fake::new(&["claude", "grok"]), &mut ui, &o),
        Outcome::Done
    ));
    assert_eq!(
        ui.asked,
        vec!["Connect Claude Code?", "Connect Grok Build?"]
    );
}

#[test]
fn codex_is_written_to_the_config_and_a_foreign_table_stops_that_step_only() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"engine": "codex"})),
        vec![reply(201, &minted(false))],
    );
    let exec = Fake::new(&["codex"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Codex));
    o.no_station = true;
    assert!(
        matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done),
        "{}",
        ui.text()
    );
    let cfg = read(&rig.dirs.codex_config());
    assert!(
        cfg.contains("bearer_token_env_var = \"WAVE_AGENT_KEY\""),
        "{cfg}"
    );
    assert!(!cfg.contains("wak_"));
    assert!(no_icacls(&exec).is_empty(), "codex is not run");
    let st = State::load(&rig.dirs.state_file("agent-demo")).unwrap();
    assert_eq!(
        st.mcp_entry.unwrap().file.as_deref(),
        Some(rig.dirs.codex_config().to_str().unwrap())
    );

    // a foreign [mcp_servers.wave]: left alone, exit failure, key kept
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"engine": "codex"})),
        vec![reply(201, &minted(false))],
    );
    std::fs::create_dir_all(&rig.dirs.codex_home).unwrap();
    let mine = "[mcp_servers.wave]\nurl = \"https://mine/mcp\"\n";
    std::fs::write(rig.dirs.codex_config(), mine).unwrap();
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        rig.connect(&Fake::new(&["codex"]), &mut ui, &o),
        Outcome::Failed
    ));
    assert_eq!(read(&rig.dirs.codex_config()), mine);
    assert!(ui.has(Kind::Note, "did not write"));
    assert!(rig.dirs.key_file("agent-demo").exists());
    assert!(
        State::load(&rig.dirs.state_file("agent-demo"))
            .unwrap()
            .mcp_entry
            .is_none()
    );
}

#[test]
fn a_failing_engine_command_is_reported_and_the_key_stays() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({})),
        vec![reply(201, &minted(false))],
    );
    let exec =
        Fake::new(&["grok"]).with(|p, _| (p != "icacls").then(|| failed("config is read-only")));
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Failed));
    assert!(ui.has(Kind::Note, "config is read-only"));
    assert!(rig.dirs.key_file("agent-demo").exists());
    assert_no_key(&ui);
}

#[test]
fn ctrl_c_while_waiting_leaves_no_file_behind() {
    let many: Vec<_> = (0..5).map(|_| not_ready()).collect();
    let rig = Rig::new(Os::Linux, account_ok(json!({})), many);
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    ui.interrupt_on_pause = true;
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    let r = rig.run(&exec, |ctx| connect(ctx, &mut ui, &o));
    assert!(matches!(r, Err(crate::term::Error::Interrupted)));
    assert!(!rig.dirs.key_file("agent-demo").exists());
    assert!(!rig.dirs.state_file("agent-demo").exists());
}

#[test]
fn denied_expired_and_malformed_sign_ins() {
    let go = |account: Vec<Result<Reply, ConnectError>>| {
        let rig = Rig::new(Os::Linux, account, vec![]);
        let mut ui = TestUi::new(&[]);
        let mut o = opts(Some(Engine::Grok));
        o.no_station = true;
        let out = rig.connect(&Fake::new(&["grok"]), &mut ui, &o);
        (out, ui, rig)
    };
    let (out, ui, rig) = go(vec![
        reply(200, STARTED),
        reply(400, r#"{"error":"access_denied"}"#),
    ]);
    assert!(matches!(out, Outcome::Declined), "{}", ui.text());
    assert!(!rig.dirs.config.exists());
    let (out, ui, _) = go(vec![
        reply(200, STARTED),
        reply(400, r#"{"error":"expired_token"}"#),
    ]);
    assert!(matches!(out, Outcome::Failed));
    assert!(ui.text().contains("ran out"));
    // an agent answer with the wrong scope or a bad slug is a protocol error, nothing is written
    for bad in [
        json!({"scope": "server:register"}),
        json!({"agent": "../x"}),
        json!({"team": "A B"}),
        json!({"token_type": "Basic"}),
    ] {
        let (out, ui, rig) = go(vec![
            reply(200, STARTED),
            reply(200, &approved(bad.clone())),
        ]);
        assert!(matches!(out, Outcome::Failed), "{bad}");
        assert!(ui.text().contains("unexpected answer"), "{}", ui.text());
        assert!(!rig.dirs.config.exists());
    }
}

#[test]
fn a_key_that_cannot_be_saved_is_said_plainly() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({})),
        vec![reply(201, &minted(false))],
    );
    // a directory where the key file should go
    std::fs::create_dir_all(rig.dirs.key_file("agent-demo")).unwrap();
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Failed));
    assert!(ui.has(Kind::Fail, "could not be saved"));
    assert!(ui.has(Kind::Note, "a new key replaces it"));
    assert!(no_icacls(&exec).is_empty(), "nothing else was done");
    assert_no_key(&ui);
}

// ------------------------------------------------------------------ after connect

/// A connected agent on disk (as connect leaves it), without running connect.
fn connected(rig: &Rig, service: bool) -> State {
    std::fs::create_dir_all(&rig.dirs.config).unwrap();
    std::fs::write(rig.dirs.key_file("agent-demo"), KEY).unwrap();
    let mut st = state::sample("agent-demo");
    st.key_file = rig
        .dirs
        .key_file("agent-demo")
        .to_string_lossy()
        .into_owned();
    st.key_expires_at = "2099-02-20T10:00:00Z".into();
    st.mcp_entry = None;
    if service {
        let unit = rig
            .dirs
            .systemd_user
            .join("stonewave-wave-agent-demo.service");
        std::fs::create_dir_all(&rig.dirs.systemd_user).unwrap();
        std::fs::write(&unit, "[Service]").unwrap();
        st.service.as_mut().unwrap().files = vec![unit.to_string_lossy().into_owned()];
        std::fs::create_dir_all(&rig.dirs.state).unwrap();
        std::fs::write(rig.dirs.wake_log("agent-demo"), "fleet: x\n").unwrap();
        st.wake_log = Some(
            rig.dirs
                .wake_log("agent-demo")
                .to_string_lossy()
                .into_owned(),
        );
        std::fs::write(rig.dirs.wake_script(), "// x").unwrap();
        st.script = Some(rig.dirs.wake_script().to_string_lossy().into_owned());
    } else {
        st.service = None;
        st.wake_log = None;
        st.script = None;
    }
    st.save(&rig.dirs.state_file("agent-demo")).unwrap();
    st
}

fn status_body() -> String {
    json!({
        "agent": {"id": "i-1", "key": "agent-demo", "name": "Grok (Mac)"},
        "team": {"key": "ops", "name": "Ops"},
        "company": "acme", "engine": "grok",
        "key_expires_at": "2099-02-20T10:00:00Z",
        "last_seen_at": null, "last_session": null
    })
    .to_string()
}

#[test]
fn status_json_has_a_stable_shape_and_no_secrets() {
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, &status_body())]);
    connected(&rig, true);
    let exec = Fake::new(&[]);
    let text = rig.run(&exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    assert!(
        !text.contains("wak_") && !text.contains(SECRET_PART),
        "{text}"
    );
    assert_eq!(text.lines().count(), 1);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["schema"], "stonewave.agent-status/1");
    for k in [
        "stonewave",
        "connected",
        "agent",
        "team",
        "company",
        "engine",
        "key_expires_at",
        "key_days_left",
        "local",
        "remote",
        "warnings",
    ] {
        assert!(v.get(k).is_some(), "missing {k}: {text}");
    }
    assert_eq!(v["connected"], true);
    assert_eq!(v["agent"]["key"], "agent-demo");
    assert_eq!(v["remote"]["reachable"], true);
    assert_eq!(v["remote"]["status"]["last_seen_at"], Value::Null);
    assert_eq!(v["local"]["key_file"]["readable"], true);
    assert_eq!(v["local"]["service"]["installed"], true);
    assert_eq!(rig.wave.seen()[0].bearer.as_deref(), Some(KEY));
    // not connected: still a JSON object
    let empty = Rig::new(Os::Linux, vec![], vec![]);
    let text = empty.run(&exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["connected"], false);
}

#[test]
fn status_says_when_the_running_wake_service_cannot_read_the_inbox() {
    let down = || Err(ConnectError::Network("timeout".into()));
    let rig = Rig::new(Os::Linux, vec![], (0..4).map(|_| down()).collect());
    let mut st = connected(&rig, true);
    let log = rig.dirs.wake_log("agent-demo");
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    st.wake_log = Some(log.to_string_lossy().into_owned());
    st.save(&rig.dirs.state_file("agent-demo")).unwrap();
    std::fs::write(
        &log,
        "fleet: cannot read the inbox: old reason. Trying again; no news until it works.\n\
         fleet: Wave answers again\n\
         fleet: cannot read the inbox: key refused. Trying again; no news until it works.\r\n\
         fleet: cannot read the inbox: x | Sam (person) | seq 1 | entry e | y. Trying again; no news until it works.\n",
    )
    .unwrap();
    let state = super::station::watch_state_file(
        &rig.dirs.home,
        &st.mcp_url,
        "0a1b2c3d-0000-4000-8000-000000000001",
    );
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    assert!(
        state.ends_with("9a6587b664eaa8fc.json"),
        "{}",
        state.display()
    );
    let exec = Fake::new(&[]);
    let service = |exec: &Fake| {
        let text = rig.run(exec, |ctx| {
            manage::status_json(ctx, None, Default::default())
        });
        let v: Value = serde_json::from_str(&text).unwrap();
        (v["local"]["service"].clone(), v["warnings"].to_string())
    };

    std::fs::write(&state, r#"{"next_seq":1,"outage":true}"#).unwrap();
    let mut ui = TestUi::new(&[]);
    rig.run(&exec, |ctx| {
        manage::status(ctx, &mut ui, None, Default::default())
    })
    .unwrap();
    assert!(
        ui.has(Kind::Kv, "the last read of the inbox failed (key refused)"),
        "{}",
        ui.text()
    );
    assert!(ui.has(Kind::Warn, "no news arrives"), "{}", ui.text());
    let (s, _) = service(&exec);
    assert_eq!(s["inbox_failing"], true);
    assert_eq!(s["inbox_error"], "key refused");

    // Wave answered again: the flag decides, whatever older lines the log still holds
    std::fs::write(&state, r#"{"next_seq":2,"outage":false}"#).unwrap();
    let (s, warnings) = service(&exec);
    assert_eq!(s["inbox_failing"], false);
    assert_eq!(s["inbox_error"], Value::Null);
    assert!(!warnings.contains("inbox"), "{warnings}");
    // a state file of an older script has no flag
    std::fs::write(&state, r#"{"next_seq":2}"#).unwrap();
    assert_eq!(service(&exec).0["inbox_failing"], false);
}

#[test]
fn status_without_network_still_reports_the_local_part_and_warns_before_expiry() {
    let rig = Rig::new(
        Os::Linux,
        vec![],
        vec![
            Err(ConnectError::Network("timeout".into())),
            Err(ConnectError::Network("timeout".into())),
        ],
    );
    let mut st = connected(&rig, false);
    // 10 days from now
    st.key_expires_at = super::timefmt::format_iso(super::timefmt::now_secs() + 10 * 86_400 + 60);
    st.save(&rig.dirs.state_file("agent-demo")).unwrap();
    let exec = Fake::new(&[]);
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&exec, |ctx| {
            manage::status(ctx, &mut ui, None, Default::default())
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done));
    assert!(ui.has(Kind::Kv, "not reachable"), "{}", ui.text());
    assert!(ui.has(Kind::Warn, "runs out in 10 days"), "{}", ui.text());
    assert!(ui.has(Kind::Kv, "not installed"));
    assert_no_key(&ui);
    let text = rig.run(&exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["remote"]["reachable"], false);
    assert_eq!(v["key_days_left"], 10);
}

#[test]
fn the_status_screen_is_german_by_default_english_on_request_and_the_json_does_not_change() {
    // four reads of Wave that fail: the screen in each language, then the JSON in each language
    let rig = Rig::new(
        Os::Linux,
        vec![],
        (0..4)
            .map(|_| Err(ConnectError::Network("timeout".into())))
            .collect(),
    );
    let mut st = connected(&rig, false);
    st.key_expires_at = super::timefmt::format_iso(super::timefmt::now_secs() + 10 * 86_400 + 60);
    st.save(&rig.dirs.state_file("agent-demo")).unwrap();
    // only the owner may read the key, whatever the umask of the machine is
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            rig.dirs.key_file("agent-demo"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    let exec = Fake::new(&[]);
    let mut de = TestUi::new(&[]);
    rig.run_in(Lang::De, &exec, |ctx| {
        manage::status(ctx, &mut de, None, Default::default())
    })
    .unwrap();
    let mut en = TestUi::new(&[]);
    rig.run_in(Lang::En, &exec, |ctx| {
        manage::status(ctx, &mut en, None, Default::default())
    })
    .unwrap();
    for w in [
        "Wave-Agent",
        "Schlüsseldatei",
        "Schlüssel bis",
        "Weck-Dienst",
        "nicht erreichbar",
        "nur du kannst sie lesen",
        "läuft in 10 Tagen ab",
        "nicht eingerichtet",
    ] {
        let t = de.text();
        assert!(t.contains(w), "{w} in {t}");
    }
    for w in [
        "Wave agent",
        "Key file",
        "Key ends",
        "not reachable",
        "only you can read it",
        "runs out in 10 days",
        "not installed",
    ] {
        let t = en.text();
        assert!(t.contains(w), "{w} in {t}");
    }
    // no English word in the German screen, no German word in the English one
    for w in ["Key file", "not reachable", "runs out", "Wake"] {
        assert!(!de.text().contains(w), "{w} in {}", de.text());
    }
    for w in ["Schlüssel", "nicht erreichbar", "Weck"] {
        assert!(!en.text().contains(w), "{w} in {}", en.text());
    }
    assert_no_key(&de);
    // the JSON: the same text in both languages
    let json_de = rig.run_in(Lang::De, &exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    let json_en = rig.run_in(Lang::En, &exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    assert_eq!(json_de, json_en);
    let v: Value = serde_json::from_str(&json_de).unwrap();
    assert!(
        v["warnings"][0]
            .as_str()
            .unwrap()
            .contains("runs out in 10 days"),
        "{json_de}"
    );
    assert!(
        v["remote"]["error"]
            .as_str()
            .unwrap()
            .contains("no connection")
    );
    // not connected: the screen says it in the language, the JSON reason stays English
    let none = Rig::new(Os::Linux, vec![], vec![]);
    let mut de = TestUi::new(&[]);
    none.run_in(Lang::De, &exec, |ctx| {
        manage::status(ctx, &mut de, None, Default::default())
    })
    .unwrap();
    assert!(de.has(Kind::Note, "Nicht verbunden"), "{}", de.text());
    let a = none.run_in(Lang::De, &exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    let b = none.run_in(Lang::En, &exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    assert_eq!(a, b);
}

#[test]
fn rotate_and_disconnect_speak_german_by_default() {
    let rotated = json!({"key": KEY2, "expires_at": "2099-02-20T10:00:00Z"}).to_string();
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, &rotated)]);
    connected(&rig, false);
    let exec = Fake::new(&[]);
    let mut ui = TestUi::new(&[]);
    rig.run_in(Lang::De, &exec, |ctx| {
        manage::rotate(ctx, &mut ui, None, Default::default())
    })
    .unwrap();
    assert!(ui.has(Kind::Ok, "Schlüssel ersetzt"), "{}", ui.text());
    assert!(ui.has(Kind::Ok, "gleiches Ablaufdatum"), "{}", ui.text());
    assert!(!ui.text().contains("Key rotated"), "{}", ui.text());
    // no connection: the refusal and the way out are German
    let rig = Rig::new(
        Os::Linux,
        vec![],
        vec![Err(ConnectError::Network("timeout".into()))],
    );
    connected(&rig, false);
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run_in(Lang::De, &exec, |ctx| {
            manage::disconnect(
                ctx,
                &mut ui,
                &DisconnectOpts {
                    agent: None,
                    said: Default::default(),
                    yes: true,
                    keep_remote: false,
                },
            )
        })
        .unwrap();
    assert!(matches!(out, Outcome::Failed));
    assert!(
        ui.has(Kind::Fail, "Wave hat den Schlüssel nicht widerrufen"),
        "{}",
        ui.text()
    );
    assert!(ui.text().contains("--keep-remote"), "{}", ui.text());
    assert!(!ui.text().contains("did not revoke"), "{}", ui.text());
}

#[test]
fn rotate_replaces_the_key_file_restarts_the_service_and_keeps_state_current() {
    let rotated = json!({"key": KEY2, "expires_at": "2099-02-20T10:00:00Z"}).to_string();
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, &rotated)]);
    connected(&rig, true);
    let exec = Fake::new(&[]);
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&exec, |ctx| {
            manage::rotate(ctx, &mut ui, None, Default::default())
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(
        rig.wave.seen()[0].bearer.as_deref(),
        Some(KEY),
        "the old key asks"
    );
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), KEY2);
    assert_eq!(
        State::load(&rig.dirs.state_file("agent-demo"))
            .unwrap()
            .key_expires_at,
        "2099-02-20T10:00:00Z"
    );
    assert!(ui.has(Kind::Ok, "same expiry 2099-02-20"), "{}", ui.text());
    assert!(
        no_icacls(&exec)
            .contains(&"systemctl --user restart stonewave-wave-agent-demo.service".to_owned()),
        "{:?}",
        exec.lines()
    );
    assert_no_key(&ui);
    assert!(!ui.text().contains("n3wN3w"));
}

#[cfg(unix)]
#[test]
fn rotate_writes_0600_and_0700_even_when_the_old_ones_were_loosened() {
    use std::os::unix::fs::PermissionsExt;
    let rotated = json!({"key": KEY2, "expires_at": "2099-05-01T00:00:00Z"}).to_string();
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, &rotated)]);
    connected(&rig, false);
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    std::fs::set_permissions(
        rig.dirs.key_file("agent-demo"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    std::fs::set_permissions(&rig.dirs.config, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&Fake::new(&[]), |ctx| {
            manage::rotate(ctx, &mut ui, None, Default::default())
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), KEY2);
    assert_eq!(mode(&rig.dirs.key_file("agent-demo")), 0o600);
    assert_eq!(mode(&rig.dirs.config), 0o700);
}

#[test]
fn rotate_with_a_dead_key_changes_nothing() {
    let rig = Rig::new(
        Os::Linux,
        vec![],
        vec![reply(401, r#"{"error":{"code":"invalid_token"}}"#)],
    );
    connected(&rig, false);
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&Fake::new(&[]), |ctx| {
            manage::rotate(ctx, &mut ui, None, Default::default())
        })
        .unwrap();
    assert!(matches!(out, Outcome::Failed));
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), KEY);
    assert!(ui.text().contains("agent connect"));
}

fn disconnect(rig: &Rig, exec: &Fake, ui: &mut TestUi, yes: bool, keep_remote: bool) -> Outcome {
    rig.run(exec, |ctx| {
        manage::disconnect(
            ctx,
            ui,
            &DisconnectOpts {
                agent: None,
                said: Default::default(),
                yes,
                keep_remote,
            },
        )
    })
    .unwrap()
}

/// What a station of `agent-demo` leaves behind: its files, a working folder it made with one room, and Claude Code's history of that room.
struct StationLeftovers {
    files: Vec<PathBuf>,
    others: PathBuf,
    work: PathBuf,
    history: PathBuf,
}

/// Writes what the station of `agent` noted: the folders it worked in and the ones it made.
fn station_noted(rig: &Rig, agent: &str, workdirs: &[&Path], made: &[&Path]) {
    std::fs::create_dir_all(&rig.dirs.state).unwrap();
    let text = |all: &[&Path]| all.iter().map(|p| super::dirs::text(p)).collect();
    station_run::StationState {
        workdirs: text(workdirs),
        made: text(made),
        ..Default::default()
    }
    .save(&station_run::paths(&rig.dirs, agent).state)
    .unwrap();
}

fn station_leftovers(rig: &Rig) -> StationLeftovers {
    std::fs::create_dir_all(&rig.dirs.state).unwrap();
    let p = station_run::paths(&rig.dirs, "agent-demo");
    let files = vec![
        p.state,
        p.sessions,
        p.mcp,
        p.runs_log,
        p.paused,
        rig.dirs.state.join("agent-demo.station.log"),
        Profile::path(&rig.dirs, "agent-demo"),
    ];
    for f in &files {
        std::fs::write(f, "{}").unwrap();
    }
    let mut sessions = super::sessions::Sessions::default();
    sessions.put("r-1", Default::default());
    sessions.save(&files[1]).unwrap();
    let others = station_run::paths(&rig.dirs, "agent-demo2").runs_log;
    std::fs::write(&others, "another agent's").unwrap();
    let work = rig.dirs.home.join("wave-agents").join("agent-demo");
    let room = work.join("rooms").join("r-1");
    std::fs::create_dir_all(&room).unwrap();
    station_noted(
        rig,
        "agent-demo",
        &[&work],
        &[&work, &work.join("rooms"), &room],
    );
    let name: String = super::dirs::text(&room)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let history = rig.dirs.claude_home.join("projects").join(name);
    std::fs::create_dir_all(&history).unwrap();
    std::fs::write(history.join("s.jsonl"), "said").unwrap();
    StationLeftovers {
        files,
        others,
        work,
        history,
    }
}

/// `disconnect` of `agent-demo` with a yes to every question: the rig, and what was said and asked.
fn disconnect_saying_yes(rig: &Rig) -> TestUi {
    let mut ui = TestUi::new(&[true, true, true]);
    let out = disconnect_named(rig, &mut ui);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    ui
}

fn demo_rig() -> (Rig, StationLeftovers) {
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, r#"{"revoked":1}"#)]);
    connected(&rig, false);
    let left = station_leftovers(&rig);
    (rig, left)
}

#[test]
fn disconnect_removes_the_station_files_and_only_names_the_folders_without_a_yes() {
    for yes in [true, false] {
        let (rig, left) = demo_rig();
        let mut ui = if yes {
            TestUi::new(&[])
        } else {
            // yes to disconnecting, no to the folders
            TestUi::new(&[true, false])
        };
        let out = disconnect(&rig, &Fake::new(&[]), &mut ui, yes, false);
        assert!(matches!(out, Outcome::Done), "{}", ui.text());
        for f in &left.files {
            assert!(!f.exists(), "{}", f.display());
        }
        assert!(left.others.exists(), "another agent's file stays");
        assert!(left.work.join("rooms").join("r-1").exists());
        assert!(left.history.exists());
        let text = ui.text();
        assert!(
            text.contains(&super::dirs::text(&left.work))
                && text.contains(&super::dirs::text(&left.history)),
            "{text}"
        );
        assert_eq!(ui.asked.len(), if yes { 0 } else { 2 });
    }
}

#[test]
fn disconnect_removes_the_empty_folders_the_station_made_after_a_yes_and_no_history() {
    let (rig, left) = demo_rig();
    let ui = disconnect_saying_yes(&rig);
    assert!(!left.work.exists(), "{}", ui.text());
    assert_eq!(ui.asked.len(), 2);
    // the history is Claude Code's, not the station's: only named
    assert!(left.history.join("s.jsonl").exists());
    assert!(ui.text().contains(&super::dirs::text(&left.history)));
}

#[test]
fn disconnect_never_removes_a_folder_that_was_there_before_or_a_file_in_it() {
    let (rig, _) = demo_rig();
    // `station run --workdir Documents`: the station made only what is under `rooms`
    let docs = rig.dirs.home.join("Documents");
    let rooms = docs.join("rooms");
    let (empty, written) = (rooms.join("r-1"), rooms.join("r-2"));
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&written).unwrap();
    std::fs::write(docs.join("letter.txt"), "mine").unwrap();
    std::fs::write(written.join("notes.md"), "written by the agent").unwrap();
    station_noted(&rig, "agent-demo", &[&docs], &[&rooms, &empty, &written]);
    let ui = disconnect_saying_yes(&rig);
    assert!(!empty.exists(), "{}", ui.text());
    assert!(docs.join("letter.txt").exists() && written.join("notes.md").exists());
    assert!(
        ui.text().contains(&super::dirs::text(&docs)),
        "{}",
        ui.text()
    );

    // nothing but the station's own empty folders inside: they go, the person's folder stays
    let (rig, _) = demo_rig();
    let docs = rig.dirs.home.join("Documents");
    let room = docs.join("rooms").join("r-1");
    std::fs::create_dir_all(&room).unwrap();
    station_noted(&rig, "agent-demo", &[&docs], &[&docs.join("rooms"), &room]);
    let ui = disconnect_saying_yes(&rig);
    assert!(
        docs.exists() && !docs.join("rooms").exists(),
        "{}",
        ui.text()
    );
}

#[test]
fn disconnect_keeps_a_folder_the_station_made_once_something_else_is_in_it() {
    let (rig, left) = demo_rig();
    let rooms = left.work.join("rooms");
    let empty = rooms.join("r-2");
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::write(rooms.join("r-1").join("mine.txt"), "added later").unwrap();
    station_noted(
        &rig,
        "agent-demo",
        &[&left.work],
        &[&left.work, &rooms, &rooms.join("r-1"), &empty],
    );
    let ui = disconnect_saying_yes(&rig);
    assert!(rooms.join("r-1").join("mine.txt").exists(), "{}", ui.text());
    assert!(!empty.exists(), "{}", ui.text());
}

#[test]
fn disconnect_only_says_where_a_working_folder_is_when_nothing_was_noted_as_made() {
    let (rig, left) = demo_rig();
    // the state of an earlier version
    station_noted(&rig, "agent-demo", &[&left.work], &[]);
    let ui = disconnect_saying_yes(&rig);
    assert!(
        left.work.join("rooms").join("r-1").exists(),
        "{}",
        ui.text()
    );
    assert!(ui.text().contains(&super::dirs::text(&left.work)));
    assert_eq!(ui.asked.len(), 1, "only the disconnect itself is asked");
}

#[test]
fn disconnect_leaves_the_folder_of_a_second_agent_inside_alone() {
    let (rig, left) = demo_rig();
    let inner = left.work.join("rooms").join("r-1").join("inner");
    std::fs::create_dir_all(&inner).unwrap();
    station_noted(&rig, "agent-other", &[&inner], &[&inner]);
    state::sample("agent-other")
        .save(&rig.dirs.state_file("agent-other"))
        .unwrap();
    let ui = disconnect_saying_yes(&rig);
    assert!(inner.exists(), "{}", ui.text());
    assert_eq!(ui.asked.len(), 1, "only the disconnect itself is asked");
    assert!(ui.text().contains("agent-other"));
}

#[test]
fn disconnect_counts_an_agent_that_has_only_a_station_file_as_a_user_of_a_folder() {
    let (rig, left) = demo_rig();
    // run with `--key-env`: no key file, no connection, no profile
    station_noted(&rig, "agent-env", &[&left.work], &[]);
    let ui = disconnect_saying_yes(&rig);
    assert!(
        left.work.join("rooms").join("r-1").exists(),
        "{}",
        ui.text()
    );
    assert_eq!(ui.asked.len(), 1, "only the disconnect itself is asked");
}

/// A symlink to a folder (on Windows a junction, which needs no rights).
fn link_folder(link: &Path, target: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }
}

#[test]
fn disconnect_never_follows_or_removes_a_link_inside() {
    let (rig, left) = demo_rig();
    let rooms = left.work.join("rooms");
    let (outside, empty_outside) = (rig.dirs.home.join("outside"), rig.dirs.home.join("bare"));
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(&empty_outside).unwrap();
    std::fs::write(outside.join("theirs.txt"), "not ours").unwrap();
    // one link where the station once made a room folder, one that something else put there
    let (was_a_room, foreign) = (rooms.join("r-2"), rooms.join("r-1").join("elsewhere"));
    link_folder(&was_a_room, &empty_outside);
    link_folder(&foreign, &outside);
    station_noted(
        &rig,
        "agent-demo",
        &[&left.work],
        &[&left.work, &rooms, &rooms.join("r-1"), &was_a_room],
    );
    let ui = disconnect_saying_yes(&rig);
    assert!(outside.join("theirs.txt").exists(), "{}", ui.text());
    assert!(empty_outside.exists());
    assert!(std::fs::symlink_metadata(&was_a_room).is_ok());
    assert!(std::fs::symlink_metadata(&foreign).is_ok());
}

fn disconnect_named(rig: &Rig, ui: &mut TestUi) -> Outcome {
    rig.run(&Fake::new(&[]), |ctx| {
        manage::disconnect(
            ctx,
            ui,
            &DisconnectOpts {
                agent: Some("agent-demo"),
                said: Default::default(),
                yes: false,
                keep_remote: false,
            },
        )
    })
    .unwrap()
}

#[test]
fn disconnect_changes_nothing_while_the_station_runs() {
    let rig = Rig::new(Os::Linux, vec![], vec![]);
    connected(&rig, false);
    let left = station_leftovers(&rig);
    let lock = station_run::Lock::acquire(&station_run::paths(&rig.dirs, "agent-demo").lock)
        .expect("the lock");
    let mut ui = TestUi::new(&[]);
    let out = disconnect(&rig, &Fake::new(&[]), &mut ui, true, false);
    assert!(matches!(out, Outcome::Failed), "{}", ui.text());
    assert!(ui.text().contains("still running"), "{}", ui.text());
    assert!(rig.wave.seen().is_empty());
    assert!(rig.dirs.key_file("agent-demo").exists());
    assert!(left.files.iter().all(|f| f.exists()));
    drop(lock);
}

#[test]
fn disconnect_revokes_first_then_removes_exactly_what_was_recorded() {
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, r#"{"revoked":1}"#)]);
    let mut st = connected(&rig, true);
    st.mcp_entry = Some(state::EntryRec {
        kind: "grok".into(),
        name: "wave".into(),
        file: None,
    });
    st.save(&rig.dirs.state_file("agent-demo")).unwrap();
    // things that are not ours
    let bystander = rig.dirs.config.join("notes.txt");
    std::fs::write(&bystander, "mine").unwrap();
    let other_unit = rig.dirs.systemd_user.join("other.service");
    std::fs::write(&other_unit, "x").unwrap();
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[true]);
    let out = disconnect(&rig, &exec, &mut ui, false, false);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(
        rig.wave.seen()[0].url,
        "https://wave.test/v1/agent-connect/revoke"
    );
    assert_eq!(rig.wave.seen()[0].bearer.as_deref(), Some(KEY));
    let lines = no_icacls(&exec);
    assert!(
        lines.contains(&"/fake/bin/grok mcp remove wave".to_owned()),
        "{lines:?}"
    );
    assert!(
        lines.contains(
            &"systemctl --user disable --now stonewave-wave-agent-demo.service".to_owned()
        )
    );
    assert!(!rig.dirs.key_file("agent-demo").exists());
    assert!(!rig.dirs.state_file("agent-demo").exists());
    assert!(!rig.dirs.wake_log("agent-demo").exists());
    assert!(
        !rig.dirs.wake_script().exists(),
        "last agent: the shared script goes too"
    );
    assert!(
        !rig.dirs
            .systemd_user
            .join("stonewave-wave-agent-demo.service")
            .exists()
    );
    assert!(bystander.exists() && other_unit.exists());
    assert_no_key(&ui);
}

#[test]
fn disconnect_keeps_the_shared_script_while_another_agent_uses_it() {
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, r#"{"revoked":1}"#)]);
    connected(&rig, true);
    let mut other = state::sample("agent-other");
    other.script = Some(rig.dirs.wake_script().to_string_lossy().into_owned());
    other.save(&rig.dirs.state_file("agent-other")).unwrap();
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&Fake::new(&["grok"]), |ctx| {
            manage::disconnect(
                ctx,
                &mut ui,
                &DisconnectOpts {
                    agent: Some("agent-demo"),
                    said: Default::default(),
                    yes: true,
                    keep_remote: false,
                },
            )
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done));
    assert!(rig.dirs.wake_script().exists());
    assert!(rig.dirs.state_file("agent-other").exists());
}

#[test]
fn disconnect_without_a_connection_refuses_unless_keep_remote() {
    let rig = Rig::new(
        Os::Linux,
        vec![],
        vec![Err(ConnectError::Network("timeout".into()))],
    );
    connected(&rig, false);
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        disconnect(&rig, &exec, &mut ui, true, false),
        Outcome::Failed
    ));
    assert!(ui.text().contains("--keep-remote"), "{}", ui.text());
    assert!(rig.dirs.key_file("agent-demo").exists(), "nothing removed");
    assert!(rig.dirs.state_file("agent-demo").exists());
    assert!(no_icacls(&exec).is_empty());
    // --keep-remote: local cleanup, and it says the key still works
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        disconnect(&rig, &exec, &mut ui, true, true),
        Outcome::Done
    ));
    assert!(ui.has(Kind::Warn, "still works"));
    assert!(!rig.dirs.key_file("agent-demo").exists());
    assert_eq!(rig.wave.seen().len(), 1, "no second try to reach Wave");
}

#[test]
fn disconnect_treats_401_as_already_revoked_and_other_errors_as_a_stop() {
    let rig = Rig::new(
        Os::Linux,
        vec![],
        vec![reply(401, r#"{"error":{"code":"invalid_token"}}"#)],
    );
    connected(&rig, false);
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        disconnect(&rig, &Fake::new(&[]), &mut ui, true, false),
        Outcome::Done
    ));
    assert!(!rig.dirs.key_file("agent-demo").exists());
    let rig = Rig::new(
        Os::Linux,
        vec![],
        vec![reply(403, r#"{"error":{"code":"forbidden"}}"#)],
    );
    connected(&rig, false);
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        disconnect(&rig, &Fake::new(&[]), &mut ui, true, false),
        Outcome::Failed
    ));
    assert!(rig.dirs.key_file("agent-demo").exists());
}

#[test]
fn disconnect_asks_and_a_no_changes_nothing() {
    let rig = Rig::new(Os::Linux, vec![], vec![]);
    connected(&rig, false);
    let mut ui = TestUi::new(&[false]);
    assert!(matches!(
        disconnect(&rig, &Fake::new(&[]), &mut ui, false, false),
        Outcome::Declined
    ));
    assert!(rig.dirs.key_file("agent-demo").exists());
    let mut ui = TestUi::new(&[]);
    ui.can_ask = false;
    assert!(matches!(
        disconnect(&rig, &Fake::new(&[]), &mut ui, false, false),
        Outcome::Declined
    ));
    assert!(rig.wave.seen().is_empty());
}

#[test]
fn a_step_that_cannot_be_undone_keeps_the_state_file_for_another_try() {
    let rig = Rig::new(Os::Linux, vec![], vec![reply(200, r#"{"revoked":1}"#)]);
    let mut st = connected(&rig, false);
    st.mcp_entry = Some(state::EntryRec {
        kind: "grok".into(),
        name: "wave".into(),
        file: None,
    });
    st.save(&rig.dirs.state_file("agent-demo")).unwrap();
    let exec =
        Fake::new(&["grok"]).with(|p, _| (p != "icacls").then(|| failed("permission denied")));
    let mut ui = TestUi::new(&[]);
    assert!(matches!(
        disconnect(&rig, &exec, &mut ui, true, false),
        Outcome::Failed
    ));
    assert!(rig.dirs.state_file("agent-demo").exists());
    assert!(ui.has(Kind::Fail, "Could not remove `wave`"));
    assert!(ui.has(Kind::Warn, "can be run again"));
    assert!(ui.has(Kind::Warn, "1 thing could not be removed."));

    // one problem is "eine Sache", two are "Sachen": the count is not a "(e)"
    let go = |engines: usize| {
        let rig = Rig::new(Os::Linux, vec![], vec![reply(200, r#"{"revoked":1}"#)]);
        let mut st = connected(&rig, false);
        st.mcp_entry = Some(state::EntryRec {
            kind: "grok".into(),
            name: "wave".into(),
            file: None,
        });
        st.save(&rig.dirs.state_file("agent-demo")).unwrap();
        // a directory where the wake log should be: removing it fails too
        if engines == 2 {
            let log = rig.dirs.wake_log("agent-demo");
            std::fs::create_dir_all(log.join("inner")).unwrap();
            st.wake_log = Some(log.to_string_lossy().into_owned());
            st.save(&rig.dirs.state_file("agent-demo")).unwrap();
        }
        let exec =
            Fake::new(&["grok"]).with(|p, _| (p != "icacls").then(|| failed("permission denied")));
        let mut ui = TestUi::new(&[]);
        rig.run_in(Lang::De, &exec, |ctx| {
            manage::disconnect(
                ctx,
                &mut ui,
                &DisconnectOpts {
                    agent: None,
                    said: Default::default(),
                    yes: true,
                    keep_remote: false,
                },
            )
        })
        .unwrap();
        ui.text()
    };
    assert!(
        go(1).contains("Eine Sache ließ sich nicht entfernen."),
        "{}",
        go(1)
    );
    let two = go(2);
    assert!(
        two.contains("2 Sachen ließen sich nicht entfernen."),
        "{two}"
    );
    assert!(!two.contains("(e)"), "{two}");
}

// ---------------------------------------------------------------- the browser, the waiting lines, the long wait for an admin

fn open_calls(f: &Fake) -> Vec<String> {
    f.lines()
        .into_iter()
        .filter(|l| l.starts_with("start:"))
        .collect()
}

fn run_with_browser(os: Os, exec: &Fake, env: fn(&str) -> Option<String>, started: &str) -> TestUi {
    let mut account = account_ok(json!({}));
    account[0] = reply(200, started);
    let rig = Rig::new(os, account, vec![reply(201, &minted(false))]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    o.no_browser = false;
    o.env = env;
    assert!(matches!(rig.connect(exec, &mut ui, &o), Outcome::Done));
    ui
}

#[test]
fn the_browser_is_opened_on_the_account_page_and_the_code_is_still_shown() {
    let exec = Fake::new(&["grok", "open"]);
    let ui = run_with_browser(Os::Mac, &exec, |_| None, STARTED);
    assert_eq!(
        open_calls(&exec),
        vec!["start:open https://account.test/link"]
    );
    assert!(
        ui.has(Kind::Kv, "WAVE-7K4Q-X2MP"),
        "the code stays on the screen"
    );
    assert!(
        ui.has(Kind::Kv, "amber"),
        "and the four words, the person's check"
    );
    assert!(ui.has(
        Kind::Note,
        "Your browser is open. Type the code on the page."
    ));
    assert!(ui.has(Kind::Note, "same four words"));

    let exec = Fake::new(&["grok"]);
    run_with_browser(Os::Windows, &exec, |_| None, STARTED);
    assert_eq!(
        open_calls(&exec),
        vec!["start:rundll32 url.dll,FileProtocolHandler https://account.test/link"]
    );

    // Linux: only where there is a screen
    let exec = Fake::new(&["grok"]);
    run_with_browser(
        Os::Linux,
        &exec,
        |n| (n == "DISPLAY").then(|| ":0".into()),
        STARTED,
    );
    assert_eq!(
        open_calls(&exec),
        vec!["start:xdg-open https://account.test/link"]
    );
    let exec = Fake::new(&["grok"]);
    let ui = run_with_browser(Os::Linux, &exec, |_| None, STARTED);
    assert!(
        open_calls(&exec).is_empty(),
        "a server over ssh has no browser to open"
    );
    assert!(ui.has(Kind::Note, "Open the link on any device with a browser"));
}

#[test]
fn a_browser_that_cannot_be_started_or_is_not_wanted_says_where_to_go() {
    let exec = Fake::new(&["grok"]);
    exec.fail_start.set(true);
    let ui = run_with_browser(Os::Mac, &exec, |_| None, STARTED);
    assert!(ui.has(Kind::Note, "Open the link on any device with a browser"));
    // --no-browser
    let exec = Fake::new(&["grok"]);
    let rig = Rig::new(
        Os::Mac,
        account_ok(json!({})),
        vec![reply(201, &minted(false))],
    );
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    o.no_browser = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done));
    assert!(open_calls(&exec).is_empty());
}

#[test]
fn a_link_with_the_code_in_it_is_used_only_when_it_is_the_accounts_own_page() {
    let with = |uri: &str| {
        STARTED.replace(
            r#""expires_in":600"#,
            &format!(r#""verification_uri_complete":"{uri}","expires_in":600"#),
        )
    };
    let exec = Fake::new(&["grok"]);
    let ui = run_with_browser(
        Os::Mac,
        &exec,
        |_| None,
        &with("https://account.test/link?code=WAVE-7K4Q-X2MP"),
    );
    assert_eq!(
        open_calls(&exec),
        vec!["start:open https://account.test/link?code=WAVE-7K4Q-X2MP"]
    );
    assert!(ui.has(Kind::Note, "the code is already filled in"));
    // another host, another path, a look-alike host, plain http, spaces: the plain page is opened instead
    for bad in [
        "https://evil.test/link?code=X",
        "https://account.test/other?code=X",
        "https://account.test.evil.test/link?code=X",
        "http://account.test/link?code=X",
        "https://account.test/link?code=X Y",
        "https://account.test/linkx",
    ] {
        let exec = Fake::new(&["grok"]);
        run_with_browser(Os::Mac, &exec, |_| None, &with(bad));
        assert_eq!(
            open_calls(&exec),
            vec!["start:open https://account.test/link"],
            "{bad}"
        );
    }
}

#[test]
fn a_long_wait_says_plainly_that_wave_waits_for_an_admin_and_how_long_it_may_take() {
    let many: Vec<_> = (0..200).map(|_| not_ready()).collect();
    let rig = Rig::new(Os::Linux, account_ok(json!({})), many);
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Failed));
    // at first: setting up, with the time so far and the most it can take
    assert!(
        ui.pauses[0].1.contains("Wave is setting up the agent"),
        "{:?}",
        ui.pauses[0]
    );
    assert!(
        ui.pauses[0].1.contains("0:00 of at most 10:00"),
        "{:?}",
        ui.pauses[0]
    );
    assert!(
        ui.pauses[3].1.contains("0:15 of at most 10:00"),
        "{:?}",
        ui.pauses[3]
    );
    // after 90 seconds: the plain words, said once as a note too
    assert!(
        ui.pauses[30]
            .1
            .contains("Wave is waiting for an admin to apply the plan"),
        "{:?}",
        ui.pauses[30]
    );
    assert_eq!(
        ui.events
            .iter()
            .filter(|(k, a, _)| *k == Kind::Note && a.contains("takes longer than usual"))
            .count(),
        1
    );
    assert!(ui.has(Kind::Fail, "did not finish setting up the agent"));
    assert!(ui.has(Kind::Note, "Tell an admin of the company"));
    assert!(ui.has(Kind::Note, "When the plan is applied"));
    assert!(!rig.dirs.key_file("agent-demo").exists());
}

#[test]
fn the_same_in_german_when_asked() {
    let many: Vec<_> = (0..200).map(|_| not_ready()).collect();
    let rig = Rig::new(Os::Linux, account_ok(json!({})), many);
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(
        rig.connect_in(Lang::De, &exec, &mut ui, &o),
        Outcome::Failed
    ));
    assert!(ui.has(Kind::Heading, "Im Browser anmelden"));
    assert!(ui.has(Kind::Kv, "amber"));
    assert!(
        ui.pauses[0]
            .1
            .contains("Wave richtet den Agenten ein · 0:00 von höchstens 10:00"),
        "{:?}",
        ui.pauses[0]
    );
    assert!(
        ui.pauses[30]
            .1
            .contains("Wave wartet auf einen Admin, der den Plan anwendet")
    );
    assert!(ui.has(Kind::Note, "Deine Bestätigung bleibt gültig"));
}

#[test]
fn a_short_wait_never_mentions_an_admin() {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({})),
        vec![not_ready(), not_ready(), reply(201, &minted(false))],
    );
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(rig.connect(&exec, &mut ui, &o), Outcome::Done));
    assert!(!ui.text().contains("admin"), "{}", ui.text());
}

// ------------------------------------------------------------------ one language, end to end

/// Words that only the English screens have (the first column of a row, a heading, a hint): none of them may be on a German screen.
const ENGLISH_ON_A_GERMAN_SCREEN: [&str; 21] = [
    "Found ",
    "Signed in",
    "Set it up",
    "Wake service",
    "wake service",
    "Key saved",
    "Asking Wave",
    "Follow it",
    "is connected to",
    "was not set up",
    "background program",
    "Nothing was changed",
    "Sign in to",
    "Words ",
    "Open ",
    "Remove ",
    "Check ",
    "expires",
    "in its configuration",
    "Wave address",
    "Cannot ",
];

/// Words that only the German screens have: none of them may be on an English screen.
const GERMAN_ON_AN_ENGLISH_SCREEN: [&str; 21] = [
    "Schlüssel",
    "verbunden",
    "gefunden",
    "Weck",
    "Einrichten",
    "Angemeldet",
    "Prüfen",
    "Entfernen",
    "Starten",
    "läuft",
    "Seite",
    "Wörter",
    "Rechner",
    "Konto",
    "wurde",
    "Wave-Adresse",
    "Mitlesen",
    "Dienst",
    "Agent ",
    "geändert",
    "Einstellungen",
];

fn full_connect(lang: Lang) -> (Outcome, String) {
    let rig = Rig::new(
        Os::Linux,
        account_ok(json!({"engine": "claude-code"})),
        vec![reply(201, &minted(true))],
    );
    let exec = Fake::new(&["claude", "node"]).with(node_ok());
    let mut ui = TestUi::new(&[true]);
    let out = rig.connect_in(lang, &exec, &mut ui, &opts(None));
    assert_no_key(&ui);
    (out, ui.screen())
}

#[test]
fn agent_connect_is_german_by_default_and_english_with_lang_en_from_the_sign_in_to_the_success_screen()
 {
    let (de_out, de) = full_connect(Lang::De);
    let (en_out, en) = full_connect(Lang::En);
    println!("---- stonewave agent connect (German, the default)\n{de}\n");
    println!("---- stonewave --lang en agent connect\n{en}\n");
    assert!(matches!(de_out, Outcome::Done), "{de}");
    assert!(matches!(en_out, Outcome::Done), "{en}");
    for want in [
        "Claude Code gefunden.",
        "Im Browser anmelden, um den Agenten zu verbinden",
        "Seite ",
        "Wörter ",
        "Angemeldet",
        "Acme GmbH · Team Ops · Grok (Mac)",
        "Weck-Dienst",
        "Ein kleines Programm läuft im Hintergrund, unter deinem Benutzer (nie als root).",
        "Einrichten?  [answered yes]",
        "Ich frage Wave nach dem Schlüssel ...",
        "Schlüssel gespeichert",
        "nur du kannst die Datei lesen",
        "Claude Code",
        "`wave` hinzugefügt, kein Schlüssel in den Einstellungen",
        "läuft",
        "Mitlesen: tail -n 0 -F",
        "loginctl enable-linger",
        "das erlaubt deinem Benutzer, Dienste auch ohne Anmeldung laufen zu lassen",
        "Grok (Mac) ist verbunden mit Acme GmbH · Team Ops",
        "gilt bis 2099-02-20 (in ",
        "Tagen)",
        "Starten ",
        "stonewave agent run -- claude",
        "Prüfen ",
        "Entfernen ",
        "stonewave agent disconnect",
    ] {
        assert!(de.contains(want), "{want:?} missing in:\n{de}");
    }
    for want in [
        "Found Claude Code.",
        "Sign in to connect this agent",
        "Signed in",
        "Wake service",
        "Set it up?  [answered yes]",
        "Asking Wave for the key ...",
        "Key saved",
        "`wave` added, no key in its configuration",
        "Follow it: tail -n 0 -F",
        "To keep it running when you are logged out: loginctl enable-linger",
        "Grok (Mac) is connected to Acme GmbH · team Ops",
        "expires 2099-02-20 (in ",
        "Start ",
        "Check ",
        "Remove ",
    ] {
        assert!(en.contains(want), "{want:?} missing in:\n{en}");
    }
    for w in ENGLISH_ON_A_GERMAN_SCREEN {
        assert!(!de.contains(w), "{w:?} on the German screen:\n{de}");
    }
    for w in GERMAN_ON_AN_ENGLISH_SCREEN {
        assert!(!en.contains(w), "{w:?} on the English screen:\n{en}");
    }
}

#[test]
fn what_stops_agent_connect_is_said_in_german_too_and_never_half_english() {
    let go = |account: Vec<Result<Reply, ConnectError>>,
              wave: Vec<Result<Reply, ConnectError>>,
              exec: Fake,
              mut o: ConnectOpts| {
        let rig = Rig::new(Os::Linux, account, wave);
        let mut ui = TestUi::new(&[]);
        o.no_station = true;
        let out = rig.connect_in(Lang::De, &exec, &mut ui, &o);
        (out, ui.screen())
    };
    let mut screens = Vec::new();
    // no program for the engine
    screens.push(go(vec![], vec![], Fake::new(&[]), opts(Some(Engine::Grok))).1);
    // no Wave address anywhere
    screens.push(
        go(
            account_ok(json!({"wave_url": null})),
            vec![],
            Fake::new(&["grok"]),
            opts(Some(Engine::Grok)),
        )
        .1,
    );
    // a bad address on the command line
    let mut bad = opts(Some(Engine::Grok));
    bad.wave = Some("wave.test".into());
    screens.push(go(vec![], vec![], Fake::new(&["grok"]), bad).1);
    // denied, expired, an account that does not answer as agreed
    screens.push(
        go(
            vec![
                reply(200, STARTED),
                reply(400, r#"{"error":"access_denied"}"#),
            ],
            vec![],
            Fake::new(&["grok"]),
            opts(Some(Engine::Grok)),
        )
        .1,
    );
    screens.push(
        go(
            vec![
                reply(200, STARTED),
                reply(400, r#"{"error":"expired_token"}"#),
            ],
            vec![],
            Fake::new(&["grok"]),
            opts(Some(Engine::Grok)),
        )
        .1,
    );
    screens.push(
        go(
            vec![reply(500, r#"{"error":"boom"}"#)],
            vec![],
            Fake::new(&["grok"]),
            opts(Some(Engine::Grok)),
        )
        .1,
    );
    // Wave refuses the key in each of its ways
    for (status, code) in [
        (409, "already_minted"),
        (403, "forbidden"),
        (403, "agent_connect_not_enabled"),
        (401, "token_expired"),
        (401, "invalid_token"),
    ] {
        let body = format!(r#"{{"error":{{"code":"{code}"}}}}"#);
        screens.push(
            go(
                account_ok(json!({})),
                vec![reply(status, &body)],
                Fake::new(&["grok"]),
                opts(Some(Engine::Grok)),
            )
            .1,
        );
    }
    // Wave never finishes, with and without the admin hint
    screens.push(
        go(
            account_ok(json!({})),
            (0..200).map(|_| not_ready()).collect(),
            Fake::new(&["grok"]),
            opts(Some(Engine::Grok)),
        )
        .1,
    );
    // the engine's own command fails
    screens.push(
        go(
            account_ok(json!({})),
            vec![reply(201, &minted(false))],
            Fake::new(&["grok"])
                .with(|p, _| (p != "icacls").then(|| failed("config is read-only"))),
            opts(Some(Engine::Grok)),
        )
        .1,
    );
    // an address of the MCP server on another host
    screens.push(
        go(
            account_ok(json!({})),
            vec![reply(201, &minted(true).replace("wave.test", "evil.test"))],
            Fake::new(&["grok"]),
            opts(Some(Engine::Grok)),
        )
        .1,
    );
    // a foreign [mcp_servers.wave] in the Codex configuration
    {
        let rig = Rig::new(
            Os::Linux,
            account_ok(json!({"engine": "codex"})),
            vec![reply(201, &minted(false))],
        );
        std::fs::create_dir_all(&rig.dirs.codex_home).unwrap();
        std::fs::write(
            rig.dirs.codex_config(),
            "[mcp_servers.wave]\nurl = \"https://mine/mcp\"\n",
        )
        .unwrap();
        let mut ui = TestUi::new(&[]);
        let mut o = opts(Some(Engine::Codex));
        o.no_station = true;
        rig.connect_in(Lang::De, &Fake::new(&["codex"]), &mut ui, &o);
        screens.push(ui.screen());
    }
    // a key that cannot be saved
    {
        let rig = Rig::new(
            Os::Linux,
            account_ok(json!({})),
            vec![reply(201, &minted(false))],
        );
        std::fs::create_dir_all(rig.dirs.key_file("agent-demo")).unwrap();
        let mut ui = TestUi::new(&[]);
        let mut o = opts(Some(Engine::Grok));
        o.no_station = true;
        rig.connect_in(Lang::De, &Fake::new(&["grok"]), &mut ui, &o);
        screens.push(ui.screen());
    }
    // no Node.js, nobody to ask, a service that does not start
    {
        let rig = Rig::new(
            Os::Linux,
            account_ok(json!({})),
            vec![reply(201, &minted(false))],
        );
        let mut ui = TestUi::new(&[]);
        rig.connect_in(
            Lang::De,
            &Fake::new(&["grok"]),
            &mut ui,
            &opts(Some(Engine::Grok)),
        );
        screens.push(ui.screen());
        let rig = Rig::new(
            Os::Linux,
            account_ok(json!({})),
            vec![reply(201, &minted(false))],
        );
        let mut ui = TestUi::new(&[]);
        ui.can_ask = false;
        rig.connect_in(
            Lang::De,
            &Fake::new(&["grok", "node"]).with(node_ok()),
            &mut ui,
            &opts(Some(Engine::Grok)),
        );
        screens.push(ui.screen());
        let rig = Rig::new(
            Os::Linux,
            account_ok(json!({})),
            vec![reply(201, &minted(false))],
        );
        let mut ui = TestUi::new(&[true]);
        let exec = Fake::new(&["grok", "node"]).with(|p, a| {
            if p == "systemctl" {
                Some(failed("no bus"))
            } else if a == ["--version"] {
                Some(ok_out("v20.1.0\n"))
            } else {
                None
            }
        });
        rig.connect_in(Lang::De, &exec, &mut ui, &opts(Some(Engine::Grok)));
        screens.push(ui.screen());
    }
    for s in &screens {
        for w in ENGLISH_ON_A_GERMAN_SCREEN {
            // `Cannot ` and `Open ` are the English words only when they start a sentence or a row
            assert!(!s.contains(w), "{w:?} on a German screen:\n{s}");
        }
        for english in [
            "Nothing was changed",
            "was not found",
            "did not",
            "is not usable",
            "Could not",
            "Lost the",
            "The code ran out",
            "the account",
            "Wave is ",
            "Wave refused",
            "admin to apply",
            "Neither the account",
            "Which agent",
            "No key was made",
        ] {
            assert!(!s.contains(english), "{english:?} on a German screen:\n{s}");
        }
    }
}

#[test]
fn the_json_of_the_agent_commands_is_the_same_in_both_languages_connect_has_none() {
    // `agent connect` has no JSON; `agent status --json` is the one the connect makes real, and it must not move with the language
    let mut wave = vec![reply(201, &minted(false))];
    wave.extend((0..4).map(|_| Err(ConnectError::Network("timeout".into()))));
    let rig = Rig::new(Os::Linux, account_ok(json!({})), wave);
    let exec = Fake::new(&["grok"]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(Some(Engine::Grok));
    o.no_station = true;
    assert!(matches!(
        rig.connect_in(Lang::De, &exec, &mut ui, &o),
        Outcome::Done
    ));
    let de = rig.run_in(Lang::De, &exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    let en = rig.run_in(Lang::En, &exec, |ctx| {
        manage::status_json(ctx, None, Default::default())
    });
    assert_eq!(de, en);
}

#[test]
fn the_wake_service_reports_in_the_language_of_the_run() {
    use super::station;
    let rig = Rig::new(Os::Linux, vec![], vec![]);
    let exec = Fake::new(&["node"]).with(|p, a| {
        if p == "systemctl" {
            Some(failed("no bus"))
        } else if a == ["--version"] {
            Some(ok_out("v20.1.0\n"))
        } else {
            None
        }
    });
    let acl = super::key::Acl {
        exec: &exec,
        user: "tester",
    };
    let node = std::path::PathBuf::from("/fake/bin/node");
    std::fs::create_dir_all(&rig.dirs.config).unwrap();
    for (lang, want) in [(Lang::De, "ist fehlgeschlagen"), (Lang::En, "failed")] {
        let done = station::install(
            &station::Request {
                agent: "agent-demo",
                mcp_url: "https://wave.test/mcp",
                node: &node,
                dirs: &rig.dirs,
                exec: &exec,
                lang,
            },
            &acl,
        );
        let p = done.problem.expect("the service manager says no");
        assert!(p.contains(want), "{p}");
        assert!(lang.is_de() == p.contains("ist fehlgeschlagen"), "{p}");
    }
    // Node.js: missing, too old, unreadable
    assert!(
        station::find_node(&Fake::new(&[]), Lang::De)
            .unwrap_err()
            .contains("wurde in deinem PATH nicht gefunden")
    );
    let old = Fake::new(&["node"]).with(|_, _| Some(ok_out("v16.0.0\n")));
    assert!(
        station::find_node(&old, Lang::De)
            .unwrap_err()
            .contains("zu alt")
    );
    assert!(
        station::find_node(&old, Lang::En)
            .unwrap_err()
            .contains("too old")
    );
}

// ------------------------------------------------------------------ connect in two steps, call, inbox

fn start_step(rig: &Rig, ui: &mut TestUi) -> Outcome {
    let exec = Fake::new(&[]);
    rig.run(&exec, |ctx| {
        connect_step(ctx, ui, &opts(None), Step::Start).unwrap()
    })
}

fn finish_step(rig: &Rig, ui: &mut TestUi) -> Outcome {
    let exec = Fake::new(&[]);
    rig.run(&exec, |ctx| finish(ctx, ui, None, None).unwrap())
}

#[test]
fn finish_keeps_the_addresses_of_the_start() {
    let rig = Rig::new(Os::Linux, vec![reply(200, STARTED)], vec![]);
    let exec = Fake::new(&[]);
    let mut ui = TestUi::new(&[]);
    let mut o = opts(None);
    o.wave = Some("https://wave.test".into());
    rig.run(&exec, |ctx| {
        connect_step(ctx, &mut ui, &o, Step::Start).unwrap()
    });
    let path = super::pending::file(&rig.dirs.config);
    let kept = std::fs::read_to_string(&path).unwrap();
    let asked = rig.account.seen().len();
    for (wave, account) in [
        (Some("https://elsewhere.test"), None),
        (None, Some("https://elsewhere.test")),
    ] {
        let mut ui = TestUi::new(&[]);
        let out = rig.run(&exec, |ctx| {
            finish(
                ctx,
                &mut ui,
                wave.map(str::to_owned),
                account.map(str::to_owned),
            )
            .unwrap()
        });
        assert!(matches!(out, Outcome::Failed), "{}", ui.text());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), kept);
    }
    assert_eq!(rig.account.seen().len(), asked);
    assert!(rig.wave.seen().is_empty());
}

#[test]
fn start_shows_code_and_words_keeps_the_sign_in_and_does_not_wait() {
    let rig = Rig::new(Os::Linux, vec![reply(200, STARTED)], vec![]);
    let mut ui = TestUi::new(&[]);
    assert!(
        matches!(start_step(&rig, &mut ui), Outcome::Done),
        "{}",
        ui.text()
    );
    let all = ui.text();
    assert!(
        all.contains("WAVE-7K4Q-X2MP") && all.contains("amber"),
        "{all}"
    );
    assert!(all.contains("connect --finish"), "{all}");
    assert!(
        !all.contains("abcdefghijklmnopqrstuvwxyz"),
        "device code on screen: {all}"
    );
    // one request (the start), no polling, nothing for Wave
    assert_eq!(rig.account.seen().len(), 1);
    assert!(rig.wave.seen().is_empty());
    let p = super::pending::Pending::load(&super::pending::file(&rig.dirs.config)).expect("kept");
    assert_eq!(p.engine, Engine::Other);
    assert_eq!(p.started.words[0], "amber");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let m = std::fs::metadata(super::pending::file(&rig.dirs.config)).unwrap();
        assert_eq!(m.permissions().mode() & 0o777, 0o600);
    }
    // the waiting sign-in is not mistaken for a connected agent
    assert!(state::list(&rig.dirs.config).is_empty());
}

#[test]
fn finish_that_is_not_confirmed_yet_hands_back_and_keeps_the_sign_in() {
    let mut account = vec![reply(200, STARTED)];
    account.extend((0..20).map(|_| pending()));
    let rig = Rig::new(Os::Linux, account, vec![]);
    start_step(&rig, &mut TestUi::new(&[]));
    let mut ui = TestUi::new(&[]);
    assert!(matches!(finish_step(&rig, &mut ui), Outcome::Failed));
    assert!(ui.text().contains("Not confirmed yet"), "{}", ui.text());
    assert!(super::pending::file(&rig.dirs.config).exists());
    // it stopped long before the code ran out: at most 40 s of polling every 5 s, the first at once
    assert!(rig.account.seen().len() <= 10);
    assert!(rig.wave.seen().is_empty());
}

#[test]
fn finish_saves_the_key_keeps_engine_other_and_forgets_the_sign_in() {
    // the page says codex; the sandbox has none and nothing to configure
    let rig = Rig::new(
        Os::Linux,
        vec![
            reply(200, STARTED),
            reply(200, &approved(json!({"engine": "codex"}))),
        ],
        vec![reply(201, &minted(true))],
    );
    start_step(&rig, &mut TestUi::new(&[]));
    let mut ui = TestUi::new(&[]);
    assert!(
        matches!(finish_step(&rig, &mut ui), Outcome::Done),
        "{}",
        ui.text()
    );
    assert_no_key(&ui);
    assert!(ui.text().contains("agent call start_here"), "{}", ui.text());
    assert!(!super::pending::file(&rig.dirs.config).exists());
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), KEY);
    let st = State::load(&rig.dirs.state_file("agent-demo")).unwrap();
    assert_eq!(st.engine, "other");
    assert!(st.service.is_none() && st.mcp_entry.is_none());
}

#[test]
fn finish_after_a_no_or_an_old_code_says_so_and_forgets_it() {
    let rig = Rig::new(
        Os::Linux,
        vec![
            reply(200, STARTED),
            reply(400, r#"{"error":"access_denied"}"#),
        ],
        vec![],
    );
    start_step(&rig, &mut TestUi::new(&[]));
    let mut ui = TestUi::new(&[]);
    assert!(matches!(finish_step(&rig, &mut ui), Outcome::Declined));
    assert!(!super::pending::file(&rig.dirs.config).exists());
    // nothing waits any more
    let mut ui = TestUi::new(&[]);
    assert!(matches!(finish_step(&rig, &mut ui), Outcome::Failed));
    assert!(ui.text().contains("No sign-in is waiting"), "{}", ui.text());

    // a code that ran out is not asked about
    let rig = Rig::new(Os::Linux, vec![reply(200, STARTED)], vec![]);
    start_step(&rig, &mut TestUi::new(&[]));
    let path = super::pending::file(&rig.dirs.config);
    let mut v: Value = serde_json::from_str(&read(&path)).unwrap();
    v["expires_at"] = json!(1);
    std::fs::write(&path, v.to_string()).unwrap();
    let mut ui = TestUi::new(&[]);
    assert!(matches!(finish_step(&rig, &mut ui), Outcome::Failed));
    assert!(ui.text().contains("ran out"), "{}", ui.text());
    assert!(!path.exists());
    assert_eq!(rig.account.seen().len(), 1);
}

fn talking(wave: Vec<Result<Reply, ConnectError>>) -> Rig {
    let rig = Rig::new(Os::Linux, vec![], wave);
    std::fs::create_dir_all(&rig.dirs.config).unwrap();
    state::sample("agent-demo")
        .save(&rig.dirs.state_file("agent-demo"))
        .unwrap();
    std::fs::write(rig.dirs.key_file("agent-demo"), KEY).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            rig.dirs.key_file("agent-demo"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
    }
    rig
}

fn tool_reply(parts: &[&str], refused: bool) -> Result<Reply, ConnectError> {
    let content: Vec<Value> = parts
        .iter()
        .map(|p| json!({"type": "text", "text": p}))
        .collect();
    reply(
        200,
        &json!({"jsonrpc": "2.0", "id": 1, "result": {"content": content, "isError": refused}})
            .to_string(),
    )
}

#[test]
fn call_prints_every_part_without_keys_or_hidden_characters() {
    let dirty = format!("hi\u{1b}[31m \u{202e}there {KEY}\nsecond");
    let rig = talking(vec![tool_reply(
        &["notice: text from outside", &dirty],
        false,
    )]);
    let exec = Fake::new(&[]);
    let a = rig
        .run(&exec, |ctx| {
            talk::call(
                ctx,
                None,
                Some("post"),
                Some(r#"{"body":"x"}"#),
                Default::default(),
            )
        })
        .unwrap();
    assert!(!a.refused);
    assert!(
        a.text.starts_with("notice: text from outside\n"),
        "{}",
        a.text
    );
    assert!(a.text.contains("\nsecond"));
    assert!(!a.text.contains('\u{1b}') && !a.text.contains('\u{202e}'));
    assert!(!a.text.contains(SECRET_PART), "{}", a.text);
    let w = rig.wave.seen();
    assert_eq!(w[0].url, "https://wave.test/mcp");
    assert_eq!(w[0].bearer.as_deref(), Some(KEY));
    let body: Value = serde_json::from_str(w[0].body.as_ref().unwrap()).unwrap();
    assert_eq!(body["method"], "tools/call");
    assert_eq!(body["params"]["name"], "post");
    assert_eq!(body["params"]["arguments"]["body"], "x");
}

#[test]
fn call_takes_its_json_from_standard_input_or_a_file_as_utf8() {
    let sent = r#"{"body":"Grüße aus Köln, \"ohne\" Maskieren"}"#;
    let marked = format!("\u{feff}{sent}\r\n");
    let t = TempDir::new("call");
    let file = t.path().join("Angaben ü.json");
    std::fs::write(&file, &marked).unwrap();
    let stdin = |bytes: &[u8]| talk::arguments(Some("-"), None, &mut &bytes[..], Lang::En);
    let from_file =
        |path: &Path| talk::arguments(None, Some(path), &mut std::io::empty(), Lang::En);
    for got in [stdin(marked.as_bytes()), from_file(&file)] {
        let json = got.unwrap().unwrap();
        assert!(!json.starts_with('\u{feff}'));
        let rig = talking(vec![tool_reply(&["ok"], false)]);
        rig.run(&Fake::new(&[]), |ctx| {
            talk::call(ctx, None, Some("post"), Some(&json), Default::default())
        })
        .unwrap();
        let body: Value = serde_json::from_str(rig.wave.seen()[0].body.as_ref().unwrap()).unwrap();
        assert_eq!(
            body["params"]["arguments"]["body"],
            "Grüße aus Köln, \"ohne\" Maskieren"
        );
    }
    // inline JSON is taken as it is, and no arguments stay none
    let inline = talk::arguments(Some("{}"), None, &mut std::io::empty(), Lang::En);
    assert_eq!(inline.unwrap().as_deref(), Some("{}"));
    let none = talk::arguments(None, None, &mut std::io::empty(), Lang::En);
    assert_eq!(none.unwrap(), None);
}

#[test]
fn call_says_what_is_wrong_with_its_source_without_the_content() {
    let t = TempDir::new("callbad");
    let from_file =
        |path: &Path| talk::arguments(None, Some(path), &mut std::io::empty(), Lang::En);
    let e = from_file(&t.path().join("missing.json")).unwrap_err();
    assert!(e.contains("missing.json"), "{e}");
    assert!(
        from_file(t.path())
            .unwrap_err()
            .contains("this is not a file")
    );
    // UTF-16, as Windows PowerShell writes it by default
    let wide = t.path().join("wide.json");
    std::fs::write(&wide, [0xFF, 0xFE, b'{', 0, b'}', 0]).unwrap();
    assert!(from_file(&wide).unwrap_err().contains("not UTF-8"));
    let big = vec![b' '; 1024 * 1024 + 1];
    let e = talk::arguments(Some("-"), None, &mut &big[..], Lang::En).unwrap_err();
    assert!(e.contains("1 MiB"), "{e}");
    // what is read is checked like inline JSON, and not said back
    let bad = t.path().join("bad.json");
    std::fs::write(&bad, "{\"body\": SECRET").unwrap();
    let json = from_file(&bad).unwrap();
    let rig = talking(vec![]);
    let e = rig
        .run(&Fake::new(&[]), |ctx| {
            talk::call(ctx, None, Some("post"), json.as_deref(), Default::default())
        })
        .err()
        .expect("refused");
    assert!(e.contains("JSON") && !e.contains("SECRET"), "{e}");
    assert!(rig.wave.seen().is_empty());
}

#[test]
fn call_refuses_arguments_that_are_no_object_and_reports_a_refusal() {
    let exec = Fake::new(&[]);
    let rig = talking(vec![tool_reply(
        &[r#"{"error":{"code":"forbidden"}}"#],
        true,
    )]);
    for bad in ["[1]", "nonsense", "\"x\""] {
        let r = rig.run(&exec, |ctx| {
            talk::call(ctx, None, Some("post"), Some(bad), Default::default())
        });
        assert!(r.is_err(), "{bad}");
    }
    assert!(rig.wave.seen().is_empty());
    let a = rig
        .run(&exec, |ctx| {
            talk::call(ctx, None, Some("post"), None, Default::default())
        })
        .unwrap();
    assert!(a.refused && a.text.contains("forbidden"));

    let rig = talking(vec![reply(401, "{}")]);
    let e = rig
        .run(&exec, |ctx| {
            talk::call(ctx, None, Some("post"), None, Default::default())
        })
        .err()
        .unwrap();
    assert!(e.contains("does not accept"), "{e}");
}

#[test]
fn call_without_a_tool_lists_them() {
    let rig = talking(vec![reply(
        200,
        r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"post"},{"name":"inbox"}]}}"#,
    )]);
    let exec = Fake::new(&[]);
    let a = rig
        .run(&exec, |ctx| {
            talk::call(ctx, None, None, None, Default::default())
        })
        .unwrap();
    assert_eq!(a.text, "{\"name\":\"post\"}\n{\"name\":\"inbox\"}");
}

#[test]
fn inbox_reads_from_waves_bookmark_and_says_how_to_mark_it_read() {
    let head = r#"{"since_seq":"7","next_seq":"12","new":true}"#;
    let rig = talking(vec![
        tool_reply(&[head], false),
        tool_reply(&[r#"{"items":[{"body":"@Sam hello"}]}"#], false),
    ]);
    let exec = Fake::new(&[]);
    let a = rig
        .run(&exec, |ctx| talk::inbox(ctx, None, Default::default()))
        .unwrap();
    assert!(a.text.contains("@Sam hello"), "{}", a.text);
    assert!(a.text.contains("seen_until '{\"seq\":12}'"), "{}", a.text);
    let w = rig.wave.seen();
    let second: Value = serde_json::from_str(w[1].body.as_ref().unwrap()).unwrap();
    assert_eq!(second["params"]["name"], "inbox");
    assert_eq!(second["params"]["arguments"]["since_seq"], 7);

    // nothing new: one request
    let rig = talking(vec![tool_reply(
        &[r#"{"since_seq":"12","next_seq":"12","new":false}"#],
        false,
    )]);
    let a = rig
        .run(&exec, |ctx| talk::inbox(ctx, None, Default::default()))
        .unwrap();
    assert!(!a.refused);
    assert_eq!(rig.wave.seen().len(), 1);
}

#[test]
fn inbox_asks_for_less_when_too_large_and_passes_over_the_entry_wave_names() {
    // as the server writes it: its own hint names the newest number
    let head = r#"{"since_seq":"7","next_seq":"30","new":true,"hint":"when you handled it, call seen_until with seq 30."}"#;
    let big = r#"{"error":{"code":"result_too_large"}}"#;
    let named = r#"{"error":{"code":"result_too_large","details":{"seq":8}}}"#;
    let refused = |t: &str| tool_reply(&[t], true);
    let asked = |rig: &Rig| -> Vec<(u64, u64)> {
        rig.wave.seen()[1..]
            .iter()
            .map(|r| {
                let v: Value = serde_json::from_str(r.body.as_ref().unwrap()).unwrap();
                let a = &v["params"]["arguments"];
                (
                    a["since_seq"].as_u64().unwrap(),
                    a["limit"].as_u64().unwrap(),
                )
            })
            .collect()
    };
    let exec = Fake::new(&[]);

    // 20, 10, 5, 2, 1: the entry 8 is named; then a full page from there on
    let rig = talking(vec![
        tool_reply(&[head], false),
        refused(big),
        refused(big),
        refused(big),
        refused(big),
        refused(named),
        tool_reply(
            &[r#"{"items":[{"body":"@Sam later"}],"next_seq":25}"#],
            false,
        ),
    ]);
    let a = rig
        .run(&exec, |ctx| talk::inbox(ctx, None, Default::default()))
        .unwrap();
    assert!(!a.refused, "{}", a.text);
    assert!(
        a.text.contains("seq 8") && a.text.contains("@Sam later"),
        "{}",
        a.text
    );
    assert!(
        a.text.contains("seen_until '{\"seq\":25}'") && !a.text.contains("30"),
        "only what was shown may be marked: {}",
        a.text
    );
    assert_eq!(
        asked(&rig),
        [(7, 20), (7, 10), (7, 5), (7, 2), (7, 1), (8, 20)]
    );

    // a smaller page fits: it is shown as a part, marked only up to its own end
    let rig = talking(vec![
        tool_reply(&[head], false),
        refused(big),
        tool_reply(
            &[r#"{"items":[{"body":"@Sam first"}],"next_seq":14}"#],
            false,
        ),
    ]);
    let a = rig
        .run(&exec, |ctx| talk::inbox(ctx, None, Default::default()))
        .unwrap();
    assert!(a.text.contains("seen_until '{\"seq\":14}'"), "{}", a.text);
    assert!(a.text.contains("stonewave agent inbox"), "{}", a.text);
    assert!(!a.text.contains("30"), "{}", a.text);

    // no entry named: nothing is passed over and nothing is offered to be marked
    let rig = talking(vec![
        tool_reply(&[head], false),
        refused(big),
        refused(big),
        refused(big),
        refused(big),
        refused(big),
    ]);
    let a = rig
        .run(&exec, |ctx| talk::inbox(ctx, None, Default::default()))
        .unwrap();
    assert!(a.refused);
    assert!(!a.text.contains("seen_until"), "{}", a.text);
    assert!(!a.text.contains("30"), "{}", a.text);
    assert_eq!(asked(&rig).len(), 5);

    // refused for another reason on the first page: the same
    let rig = talking(vec![
        tool_reply(&[head], false),
        refused(r#"{"error":{"code":"forbidden"}}"#),
    ]);
    let a = rig
        .run(&exec, |ctx| talk::inbox(ctx, None, Default::default()))
        .unwrap();
    assert!(a.refused);
    assert!(
        !a.text.contains("seen_until") && !a.text.contains("30"),
        "{}",
        a.text
    );
    assert_eq!(asked(&rig), [(7, 20)]);
}

#[test]
fn the_new_words_parse() {
    let p = |w: &[&str]| {
        cli::parse(
            &w.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>(),
            Lang::En,
        )
    };
    let a = p(&["connect", "--start", "--company", "example-co"]).unwrap();
    assert!(a.start && a.no_station && !a.finish);
    assert!(p(&["connect", "--finish"]).unwrap().finish);
    assert!(p(&["connect", "--wait"]).unwrap().finish);
    assert!(p(&["connect", "--start", "--finish"]).is_err());
    assert!(p(&["connect", "--finish", "--company", "example-co"]).is_err());
    let c = p(&["call", "post", r#"{"body":"x"}"#]).unwrap();
    assert_eq!(c.tool.as_deref(), Some("post"));
    assert_eq!(c.tool_args.as_deref(), Some(r#"{"body":"x"}"#));
    assert!(p(&["call", "post", "{}", "more"]).is_err());
    assert!(p(&["inbox", "--allow-root"]).unwrap().allow_root);
    assert!(p(&["inbox", "extra"]).is_err());
    assert!(p(&["status", "--start"]).is_err());
}

#[test]
fn a_confirmed_sign_in_survives_wave_not_being_ready() {
    let mut wave: Vec<_> = (0..4).map(|_| not_ready()).collect();
    wave.push(reply(201, &minted(true)));
    let rig = Rig::new(
        Os::Linux,
        vec![reply(200, STARTED), reply(200, &approved(json!({})))],
        wave,
    );
    start_step(&rig, &mut TestUi::new(&[]));
    let mut ui = TestUi::new(&[]);
    assert!(matches!(finish_step(&rig, &mut ui), Outcome::Failed));
    assert!(ui.text().contains("no new code"), "{}", ui.text());
    assert!(super::pending::file(&rig.dirs.config).exists());
    // the next try asks the account nothing and gets the key
    let mut ui = TestUi::new(&[]);
    assert!(
        matches!(finish_step(&rig, &mut ui), Outcome::Done),
        "{}",
        ui.text()
    );
    assert_no_key(&ui);
    assert!(!ui.text().contains(TOKEN));
    assert_eq!(rig.account.seen().len(), 2);
    assert!(!super::pending::file(&rig.dirs.config).exists());
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), KEY);
}

#[test]
fn a_used_up_code_is_said_and_forgotten_and_a_refusal_of_wave_too() {
    let rig = Rig::new(
        Os::Linux,
        vec![
            reply(200, STARTED),
            reply(400, r#"{"error":"expired_token"}"#),
        ],
        vec![],
    );
    start_step(&rig, &mut TestUi::new(&[]));
    let mut ui = TestUi::new(&[]);
    assert!(matches!(finish_step(&rig, &mut ui), Outcome::Failed));
    assert!(ui.text().contains("connect --start"), "{}", ui.text());
    assert!(!ui.text().contains("Not confirmed yet"), "{}", ui.text());
    assert!(!super::pending::file(&rig.dirs.config).exists());

    let rig = Rig::new(
        Os::Linux,
        vec![reply(200, STARTED), reply(200, &approved(json!({})))],
        vec![reply(403, r#"{"error":{"code":"forbidden"}}"#)],
    );
    start_step(&rig, &mut TestUi::new(&[]));
    let mut ui = TestUi::new(&[]);
    assert!(matches!(finish_step(&rig, &mut ui), Outcome::Failed));
    assert!(!super::pending::file(&rig.dirs.config).exists());
}

#[test]
fn root_is_only_for_the_sandbox_steps_and_hidden_text_is_removed() {
    let p = |w: &[&str]| {
        cli::parse(
            &w.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>(),
            Lang::En,
        )
    };
    assert!(p(&["connect", "--start", "--allow-root"]).is_ok());
    assert!(p(&["connect", "--allow-root"]).is_err());
    assert!(p(&["disconnect", "--allow-root"]).is_err());

    let tags = "ok\u{e0041}\u{e0042}\u{2028}\u{180e}end";
    let rig = talking(vec![tool_reply(&[tags], false)]);
    let exec = Fake::new(&[]);
    let a = rig
        .run(&exec, |ctx| {
            talk::call(ctx, None, Some("inbox"), None, Default::default())
        })
        .unwrap();
    assert_eq!(a.text, "okend");
}

const LINK: &str = "https://account.test/c/AbCdEfGhIjKlMnOpQrStUv";

fn link_step(rig: &Rig, ui: &mut TestUi, link: &str) -> Outcome {
    let exec = Fake::new(&[]);
    let mut o = opts(None);
    o.link = Some(link.to_owned());
    rig.run(&exec, |ctx| connect_step(ctx, ui, &o, Step::Start).unwrap())
}

#[test]
fn a_link_asks_with_its_code_shows_only_the_words_and_is_finished_like_any_start() {
    let started = STARTED.replacen('{', "{\"link\":true,", 1);
    let rig = Rig::new(
        Os::Linux,
        vec![reply(200, &started), reply(200, &approved(json!({})))],
        vec![reply(201, &minted(true))],
    );
    let mut ui = TestUi::new(&[]);
    // as an agent copies it from the sentence, with the full stop
    assert!(
        matches!(link_step(&rig, &mut ui, &format!("{LINK}.")), Outcome::Done),
        "{}",
        ui.text()
    );
    let all = ui.text();
    assert!(all.contains("amber") && all.contains("in Wave"), "{all}");
    // the hand-over comes before the next command: the agent asks, ends its answer and waits
    let at = |s: &str| all.find(s).unwrap_or_else(|| panic!("{s}: {all}"));
    assert!(
        at("write me 'confirmed' here") < at("do not run --finish"),
        "{all}"
    );
    assert!(
        at("do not run --finish") < at("Only after that: stonewave agent connect --finish"),
        "{all}"
    );
    assert!(!all.contains("WAVE-7K4Q-X2MP"), "no code to type: {all}");
    let body: Value = serde_json::from_str(rig.account.seen()[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(body["link"], "AbCdEfGhIjKlMnOpQrStUv");
    assert_eq!(body["purpose"], "agent");
    let mut ui = TestUi::new(&[]);
    assert!(
        matches!(finish_step(&rig, &mut ui), Outcome::Done),
        "{}",
        ui.text()
    );
    assert_no_key(&ui);
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), KEY);
}

#[test]
fn a_foreign_link_is_never_sent_and_a_used_one_says_what_to_do() {
    for foreign in [
        "https://elsewhere.test/c/AbCdEfGhIjKlMnOpQrStUv",
        "https://account.test.example.com/c/AbCdEfGhIjKlMnOpQrStUv",
        "https://account.test/c/short",
        "https://account.test/c/AbCdEfGhIjKlMnOpQrStUv/x",
    ] {
        let rig = Rig::new(Os::Linux, vec![], vec![]);
        let mut ui = TestUi::new(&[]);
        assert!(
            matches!(link_step(&rig, &mut ui, foreign), Outcome::Failed),
            "{foreign}"
        );
        assert!(rig.account.seen().is_empty(), "{foreign}");
    }
    let rig = Rig::new(
        Os::Linux,
        vec![reply(
            400,
            r#"{"error":"invalid_request","error_description":"link_used"}"#,
        )],
        vec![],
    );
    let mut ui = TestUi::new(&[]);
    assert!(matches!(link_step(&rig, &mut ui, LINK), Outcome::Failed));
    assert!(
        ui.text().contains("used already") && ui.text().contains("Decline"),
        "{}",
        ui.text()
    );
    assert!(!super::pending::file(&rig.dirs.config).exists());

    // an account that knows nothing of links answers like for any start: that must not look like success
    let rig = Rig::new(Os::Linux, vec![reply(200, STARTED)], vec![]);
    let mut ui = TestUi::new(&[]);
    assert!(matches!(link_step(&rig, &mut ui, LINK), Outcome::Failed));
    assert!(!super::pending::file(&rig.dirs.config).exists());
}

#[test]
fn link_takes_nothing_else_and_allows_root_like_the_two_steps() {
    let p = |w: &[&str]| {
        cli::parse(
            &w.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>(),
            Lang::En,
        )
    };
    let a = p(&["connect", "--link", LINK, "--allow-root"]).unwrap();
    assert!(a.start && a.no_station);
    for extra in [
        ["--company", "acme"],
        ["--engine", "codex"],
        ["--name", "x"],
    ] {
        assert!(p(&["connect", "--link", LINK, extra[0], extra[1]]).is_err());
    }
    assert!(p(&["connect", "--link", LINK, "--finish"]).is_err());
    assert!(p(&["status", "--link", LINK]).is_err());
}

// ------------------------------------------------------------------ connect --link / --finish with --json

/// The clock of the tests: it only counts.
#[derive(Default)]
struct Counting(Rc<Cell<Duration>>);

impl Clock for Counting {
    fn pause(&mut self, d: Duration) -> crate::term::Result<()> {
        self.0.set(self.0.get() + d);
        Ok(())
    }

    fn pace(&mut self) -> Box<dyn Pace + '_> {
        Box::new(FakePace(self.0.clone()))
    }
}

/// What a program would read: `--link --json` with a link, `--finish --json` without.
fn json_step(rig: &Rig, link: Option<&str>) -> (Value, u8) {
    let exec = Fake::new(&[]);
    let mut ui = JsonUi::new(Counting::default());
    match link {
        Some(link) => {
            let mut o = opts(None);
            o.link = Some(link.to_owned());
            rig.run(&exec, |ctx| {
                connect_step(ctx, &mut ui, &o, Step::Start).unwrap()
            });
        }
        None => {
            rig.run(&exec, |ctx| finish(ctx, &mut ui, None, None).unwrap());
        }
    }
    let (v, code) = ui.answer(link.is_none());
    let text = v.to_string();
    for secret in [
        SECRET_PART,
        TOKEN,
        "abcdefghijklmnopqrstuvwxyz",
        "WAVE-7K4Q",
    ] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
    (v, code)
}

fn linked(
    account: Vec<Result<Reply, ConnectError>>,
    wave: Vec<Result<Reply, ConnectError>>,
) -> Rig {
    let started = STARTED.replacen('{', "{\"link\":true,", 1);
    let mut all = vec![reply(200, &started)];
    all.extend(account);
    Rig::new(Os::Linux, all, wave)
}

#[test]
fn json_asks_once_stays_pending_until_confirmed_and_then_connects() {
    let mut account: Vec<_> = (0..9).map(|_| pending()).collect();
    account.push(reply(200, &approved(json!({}))));
    let rig = linked(account, vec![reply(201, &minted(true))]);

    let (v, code) = json_step(&rig, Some(LINK));
    assert_eq!(
        (v["state"].as_str(), code),
        (Some("pending_approval"), 0),
        "{v}"
    );
    assert_eq!(v["words"], json!(["amber", "river", "cedar", "fox"]));
    assert_eq!(v["expires_in_seconds"], 600);
    assert_eq!(v["retry_after_seconds"], 5);
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("End your answer and wait"),
        "{v}"
    );
    // the start only asks: nothing is polled before the person had a turn
    assert_eq!(rig.account.seen().len(), 1);

    // too early: it says so with its own exit code and keeps the request
    let (v, code) = json_step(&rig, None);
    assert_eq!(
        (v["state"].as_str(), code),
        (Some("pending_approval"), 3),
        "{v}"
    );
    assert!(v["expires_in_seconds"].as_u64().unwrap() < 600, "{v}");
    assert!(super::pending::file(&rig.dirs.config).exists());

    let (v, code) = json_step(&rig, None);
    assert_eq!((v["state"].as_str(), code), (Some("connected"), 0), "{v}");
    assert_eq!(v["agent"], "Grok (Mac)");
    assert_eq!(v["team"], "Ops");
    assert_eq!(v["company"], "Acme GmbH");
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), KEY);

    // and nothing is left to loop on
    let (v, code) = json_step(&rig, None);
    assert_eq!((v["state"].as_str(), code), (Some("error"), 1), "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("No sign-in is waiting"),
        "{v}"
    );
}

// without a link the person confirms on the account page: the answer carries the page and the code to hand over, and nothing is polled
#[test]
fn json_start_without_a_link_hands_over_page_code_and_words() {
    let rig = Rig::new(Os::Linux, vec![reply(200, STARTED)], Vec::new());
    let exec = Fake::new(&[]);
    let mut ui = JsonUi::new(Counting::default());
    let o = opts(None);
    rig.run(&exec, |ctx| {
        connect_step(ctx, &mut ui, &o, Step::Start).unwrap()
    });
    let (v, code) = ui.answer(false);
    assert_eq!(
        (v["state"].as_str(), code),
        (Some("pending_approval"), 0),
        "{v}"
    );
    assert_eq!(v["code"], "WAVE-7K4Q-X2MP");
    assert!(v["page"].as_str().unwrap().ends_with("/link"), "{v}");
    assert_eq!(v["words"], json!(["amber", "river", "cedar", "fox"]));
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("End your answer and wait"),
        "{v}"
    );
    for secret in [SECRET_PART, TOKEN] {
        assert!(!v.to_string().contains(secret), "{v}");
    }
    assert_eq!(rig.account.seen().len(), 1);
}

#[test]
fn json_declined_and_ran_out_end_the_request() {
    for (answer, state, code) in [
        (r#"{"error":"access_denied"}"#, "declined", 4),
        (r#"{"error":"expired_token"}"#, "expired", 5),
    ] {
        let rig = linked(vec![reply(400, answer)], vec![]);
        json_step(&rig, Some(LINK));
        let (v, c) = json_step(&rig, None);
        assert_eq!((v["state"].as_str(), c), (Some(state), code), "{v}");
        assert!(!super::pending::file(&rig.dirs.config).exists());
        let (v, c) = json_step(&rig, None);
        assert_eq!((v["state"].as_str(), c), (Some("error"), 1), "{v}");
        assert_eq!(rig.account.seen().len(), 2, "{state}: asked again");
    }

    // a request that ran out on this machine is not asked about at all
    let rig = linked(vec![], vec![]);
    json_step(&rig, Some(LINK));
    let path = super::pending::file(&rig.dirs.config);
    let mut p: Value = serde_json::from_str(&read(&path)).unwrap();
    p["expires_at"] = json!(1);
    std::fs::write(&path, p.to_string()).unwrap();
    let (v, c) = json_step(&rig, None);
    assert_eq!((v["state"].as_str(), c), (Some("expired"), 5), "{v}");
    assert_eq!(rig.account.seen().len(), 1);
}

#[test]
fn json_says_when_wave_has_no_key_yet_and_when_the_link_is_not_one() {
    let not_ready = || {
        reply(
            409,
            r#"{"error":{"code":"agent_not_ready","message":"not yet"}}"#,
        )
    };
    let rig = linked(
        vec![reply(200, &approved(json!({})))],
        (0..40).map(|_| not_ready()).collect(),
    );
    json_step(&rig, Some(LINK));
    let (v, c) = json_step(&rig, None);
    assert_eq!((v["state"].as_str(), c), (Some("pending_setup"), 3), "{v}");
    assert!(super::pending::file(&rig.dirs.config).exists());

    // the account or Wave does not answer: an error, but the request is kept and worth another try
    let gone = || Err(ConnectError::Network("no route".into()));
    for (account, wave) in [
        ((0..9).map(|_| gone()).collect::<Vec<_>>(), vec![]),
        (
            vec![reply(200, &approved(json!({})))],
            vec![reply(503, "{}")],
        ),
    ] {
        let rig = linked(account, wave);
        json_step(&rig, Some(LINK));
        let (v, c) = json_step(&rig, None);
        assert_eq!((v["state"].as_str(), c), (Some("error"), 1), "{v}");
        assert!(v["retry_after_seconds"].as_u64().is_some(), "{v}");
        assert!(
            v["next"].as_str().unwrap().contains("The request is kept"),
            "{v}"
        );
        assert!(super::pending::file(&rig.dirs.config).exists());
    }

    let rig = Rig::new(Os::Linux, vec![], vec![]);
    let (v, c) = json_step(
        &rig,
        Some("https://elsewhere.test/c/AbCdEfGhIjKlMnOpQrStUv"),
    );
    assert_eq!((v["state"].as_str(), c), (Some("error"), 1), "{v}");
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("not a link from Wave"),
        "{v}"
    );
    assert!(rig.account.seen().is_empty());
}

#[test]
fn json_goes_with_link_start_and_finish_only() {
    let p = |w: &[&str]| {
        cli::parse(
            &w.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>(),
            Lang::En,
        )
    };
    assert!(
        p(&["connect", "--link", LINK, "--json", "--allow-root"])
            .unwrap()
            .json
    );
    assert!(p(&["connect", "--finish", "--json"]).unwrap().json);
    assert!(p(&["connect", "--start", "--json"]).unwrap().json);
    assert!(p(&["connect", "--json"]).is_err());
}

// ------------------------------------------------------------------ the same agent key in two places

const ID_A: &str = "11111111-2222-4333-8444-555555555555";
const ID_B: &str = "22222222-2222-4333-8444-555555555555";
const ID_C: &str = "33333333-2222-4333-8444-555555555555";
/// The name the second company's `agent-demo` gets here.
const SECOND: &str = "agent-demo-example-co";

/// One connect as the account and Wave answer it: an agent with the key `agent-demo` in this company.
struct There {
    company: &'static str,
    wave: &'static str,
    id: &'static str,
}

const FIRST_CO: There = There {
    company: "acme",
    wave: "https://wave.test",
    id: ID_A,
};
const SECOND_CO: There = There {
    company: "example-co",
    wave: "https://wave.test",
    id: ID_B,
};

fn key_of(id: &str, turn: &str) -> String {
    format!("wak_{id}_madeUp{turn}madeUp")
}

fn twice(connects: &[(&There, &str)], after: Vec<Result<Reply, ConnectError>>) -> Rig {
    twice_for("grok", connects, after)
}

/// [`twice`] where the person confirms this program.
fn twice_for(
    engine: &str,
    connects: &[(&There, &str)],
    after: Vec<Result<Reply, ConnectError>>,
) -> Rig {
    let mut account = Vec::new();
    let mut wave = Vec::new();
    for (t, turn) in connects {
        account.extend(account_ok(
            json!({"company": t.company, "company_name": t.company, "wave_url": t.wave, "engine": engine}),
        ));
        let mut m: Value = serde_json::from_str(&minted(false)).unwrap();
        m["key"] = json!(key_of(t.id, turn));
        m["agent"]["id"] = json!(t.id);
        m["company"] = json!(t.company);
        wave.push(reply(201, &m.to_string()));
    }
    wave.extend(after);
    Rig::new(Os::Linux, account, wave)
}

fn connect_next(rig: &Rig) -> (Outcome, TestUi) {
    let exec = Fake::new(&["grok", "node"]).with(node_ok());
    let mut ui = TestUi::new(&[true]);
    let out = rig.connect(&exec, &mut ui, &opts(Some(Engine::Grok)));
    assert!(!ui.text().contains("madeUp"), "{}", ui.text());
    (out, ui)
}

/// Every file that belongs to the name, with its content.
fn files_of(rig: &Rig, name: &str) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    let paths = station_run::paths(&rig.dirs, name);
    [
        rig.dirs.key_file(name),
        rig.dirs.state_file(name),
        rig.dirs.wake_log(name),
        rig.dirs
            .systemd_user
            .join(format!("stonewave-wave-{name}.service")),
        paths.state,
        paths.sessions,
        Profile::path(&rig.dirs, name),
    ]
    .into_iter()
    .map(|p| {
        let content = std::fs::read(&p).ok();
        (p, content)
    })
    .collect()
}

/// What a station and a woken session left behind.
fn leave_station_files(rig: &Rig, name: &str) {
    std::fs::create_dir_all(&rig.dirs.state).unwrap();
    std::fs::write(
        station_run::paths(&rig.dirs, name).state,
        "{\"next_seq\":7}",
    )
    .unwrap();
    std::fs::write(rig.dirs.wake_log(name), format!("fleet: of {name}\n")).unwrap();
}

#[test]
fn a_second_company_with_the_same_agent_key_takes_another_name_and_each_keeps_its_own() {
    let rig = twice(
        &[
            (&FIRST_CO, "1"),
            (&SECOND_CO, "1"),
            (&SECOND_CO, "2"),
            (&FIRST_CO, "2"),
        ],
        vec![],
    );
    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert!(!ui.text().contains("--agent"), "{}", ui.text());
    leave_station_files(&rig, "agent-demo");
    let first = files_of(&rig, "agent-demo");

    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(files_of(&rig, "agent-demo"), first);
    assert!(
        ui.has(Kind::Warn, "--agent agent-demo-example-co"),
        "{}",
        ui.text()
    );
    for line in [
        "stonewave agent run --agent agent-demo-example-co -- grok",
        "stonewave agent status --agent agent-demo-example-co",
        "stonewave agent disconnect --agent agent-demo-example-co",
    ] {
        assert!(ui.has(Kind::Kv, line), "{line}: {}", ui.text());
    }
    assert_eq!(read(&rig.dirs.key_file(SECOND)), key_of(ID_B, "1"));
    let st = State::load(&rig.dirs.state_file(SECOND)).unwrap();
    assert_eq!(
        (st.agent.as_str(), st.wave_agent.as_str()),
        (SECOND, "agent-demo")
    );
    assert_eq!(st.company, "example-co");
    assert_eq!(
        st.service.unwrap().name,
        "stonewave-wave-agent-demo-example-co.service"
    );
    assert_eq!(
        st.wake_log.as_deref(),
        Some(rig.dirs.wake_log(SECOND).to_str().unwrap())
    );
    let unit = read(
        &rig.dirs
            .systemd_user
            .join("stonewave-wave-agent-demo-example-co.service"),
    );
    assert!(unit.contains("agent-demo-example-co.key"), "{unit}");

    // again: the second finds its own name, no third one
    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert!(ui.has(Kind::Note, "was connected here before"));
    assert_eq!(read(&rig.dirs.key_file(SECOND)), key_of(ID_B, "2"));
    assert_eq!(files_of(&rig, "agent-demo"), first);

    // and the first one replaces only its own
    let second = files_of(&rig, SECOND);
    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert!(!ui.text().contains("--agent"), "{}", ui.text());
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), key_of(ID_A, "2"));
    assert_eq!(files_of(&rig, SECOND), second);
    assert_eq!(state::list_keys(&rig.dirs.config), ["agent-demo", SECOND]);
}

#[test]
fn disconnect_and_rotate_touch_only_the_files_of_the_name_they_are_given() {
    let new_key = key_of(ID_B, "rotated");
    let rig = twice(
        &[(&FIRST_CO, "1"), (&SECOND_CO, "1")],
        vec![
            reply(
                200,
                &json!({"key": new_key, "expires_at": "2099-02-20T10:00:00Z"}).to_string(),
            ),
            reply(200, r#"{"revoked":1}"#),
        ],
    );
    connect_next(&rig);
    connect_next(&rig);
    leave_station_files(&rig, "agent-demo");
    leave_station_files(&rig, SECOND);
    let first = files_of(&rig, "agent-demo");

    let exec = Fake::new(&["grok", "node"]).with(node_ok());
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&exec, |ctx| {
            manage::rotate(ctx, &mut ui, Some(SECOND), Default::default())
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(read(&rig.dirs.key_file(SECOND)), new_key);
    assert_eq!(files_of(&rig, "agent-demo"), first);
    assert_eq!(
        rig.wave.seen().last().unwrap().bearer.as_deref(),
        Some(key_of(ID_B, "1").as_str())
    );
    assert_eq!(
        no_icacls(&exec),
        ["systemctl --user restart stonewave-wave-agent-demo-example-co.service"]
    );

    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&exec, |ctx| {
            manage::disconnect(
                ctx,
                &mut ui,
                &DisconnectOpts {
                    agent: Some(SECOND),
                    said: Default::default(),
                    yes: true,
                    keep_remote: false,
                },
            )
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(
        rig.wave.seen().last().unwrap().bearer.as_deref(),
        Some(new_key.as_str())
    );
    assert_eq!(files_of(&rig, "agent-demo"), first);
    assert!(rig.dirs.wake_script().exists());
    assert!(files_of(&rig, SECOND).iter().all(|f| f.1.is_none()));
}

#[test]
fn without_the_first_the_second_stays_where_it_is() {
    let rig = twice(
        &[(&FIRST_CO, "1"), (&SECOND_CO, "1"), (&SECOND_CO, "2")],
        vec![],
    );
    connect_next(&rig);
    connect_next(&rig);
    let second = files_of(&rig, SECOND);
    let exec = Fake::new(&["grok", "node"]).with(node_ok());
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&exec, |ctx| {
            manage::disconnect(
                ctx,
                &mut ui,
                &DisconnectOpts {
                    agent: Some("agent-demo"),
                    said: Default::default(),
                    yes: true,
                    keep_remote: true,
                },
            )
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert!(files_of(&rig, "agent-demo").iter().all(|f| f.1.is_none()));
    assert_eq!(files_of(&rig, SECOND), second);
    // `agent-demo` is free now; the second still finds its own name
    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(state::list_keys(&rig.dirs.config), [SECOND]);
}

#[test]
fn a_key_file_without_state_is_replaced_only_by_the_agent_whose_key_it_is() {
    // another agent's cut-off connect: it stays
    let rig = twice(&[(&SECOND_CO, "1")], vec![]);
    std::fs::create_dir_all(&rig.dirs.config).unwrap();
    std::fs::write(rig.dirs.key_file("agent-demo"), key_of(ID_A, "old")).unwrap();
    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), key_of(ID_A, "old"));
    assert!(!rig.dirs.state_file("agent-demo").exists());
    assert_eq!(read(&rig.dirs.key_file(SECOND)), key_of(ID_B, "1"));

    // the same agent's: the new key takes its place, under either name
    for name in ["agent-demo", SECOND] {
        let rig = twice(&[(&SECOND_CO, "2")], vec![]);
        std::fs::create_dir_all(&rig.dirs.config).unwrap();
        std::fs::write(rig.dirs.key_file(name), key_of(ID_B, "old")).unwrap();
        let (out, ui) = connect_next(&rig);
        assert!(matches!(out, Outcome::Done), "{}", ui.text());
        assert_eq!(state::list_keys(&rig.dirs.config), [name]);
        assert_eq!(read(&rig.dirs.key_file(name)), key_of(ID_B, "2"));
    }
}

#[test]
fn a_name_that_holds_anything_of_another_agent_is_passed_over() {
    let rig = twice(&[(&SECOND_CO, "1")], vec![]);
    // a key file that is no key, then what a station of an agent with its key in the environment left
    std::fs::create_dir_all(&rig.dirs.config).unwrap();
    std::fs::write(rig.dirs.key_file("agent-demo"), "not a key").unwrap();
    leave_station_files(&rig, SECOND);
    let station = files_of(&rig, SECOND);
    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), "not a key");
    let third = "agent-demo-example-co-2";
    assert_eq!(read(&rig.dirs.key_file(third)), key_of(ID_B, "1"));
    // the wake log is the service's to write; the station's note is the other agent's and stays
    assert_eq!(files_of(&rig, SECOND)[4], station[4]);
    assert!(!rig.dirs.key_file(SECOND).exists());
}

#[test]
fn the_wave_entry_of_an_agent_of_another_wave_is_left_alone() {
    const ELSEWHERE: There = There {
        company: "example-co",
        wave: "https://wave.other.test",
        id: ID_C,
    };
    let rig = twice(&[(&FIRST_CO, "1"), (&ELSEWHERE, "1")], vec![]);
    connect_next(&rig);
    let first = files_of(&rig, "agent-demo");
    let exec = Fake::new(&["grok", "node"]).with(node_ok());
    let mut ui = TestUi::new(&[true]);
    let out = rig.connect(&exec, &mut ui, &opts(Some(Engine::Grok)));
    assert!(matches!(out, Outcome::Failed), "{}", ui.text());
    assert!(ui.has(Kind::Fail, "was not changed"), "{}", ui.text());
    assert!(
        ui.has(Kind::Note, "is used by agent agent-demo"),
        "{}",
        ui.text()
    );
    assert!(!ui.text().contains("agent run --agent"), "{}", ui.text());
    assert!(ui.has(
        Kind::Kv,
        "stonewave agent inbox --agent agent-demo-example-co"
    ));
    assert!(
        no_icacls(&exec).iter().all(|l| !l.contains(" mcp ")),
        "{:?}",
        exec.lines()
    );
    assert_eq!(files_of(&rig, "agent-demo"), first);
    let st = State::load(&rig.dirs.state_file(SECOND)).unwrap();
    assert!(st.mcp_entry.is_none());
    assert_eq!(st.wave_url, "https://wave.other.test");
}

#[test]
fn a_state_of_an_older_version_is_the_same_connection_again() {
    let rig = twice(&[(&FIRST_CO, "1")], vec![]);
    let old = connected(&rig, false);
    assert!(!read(&rig.dirs.state_file("agent-demo")).contains("wave_agent"));
    assert_eq!(old.wave_agent, "agent-demo");
    let (out, ui) = connect_next(&rig);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(state::list_keys(&rig.dirs.config), ["agent-demo"]);
    assert_eq!(read(&rig.dirs.key_file("agent-demo")), key_of(ID_A, "1"));
}

#[test]
fn json_names_the_other_local_name_and_its_commands_parse() {
    let account = vec![reply(200, &approved(json!({})))];
    let rig = linked(account, vec![reply(201, &minted(true))]);
    // `agent-demo` is taken by a connection to another company
    connected(&rig, false);
    let mut other = state::sample("agent-demo");
    other.company = "example-co".into();
    other.mcp_entry = None;
    other.save(&rig.dirs.state_file("agent-demo")).unwrap();
    json_step(&rig, Some(LINK));
    let (v, code) = json_step(&rig, None);
    assert_eq!((v["state"].as_str(), code), (Some("connected"), 0), "{v}");
    assert_eq!(v["local_name"], "agent-demo-acme");
    assert!(
        v["next"]
            .as_str()
            .unwrap()
            .contains("stonewave agent call start_here --agent agent-demo-acme"),
        "{v}"
    );
    assert!(
        v["warnings"]
            .to_string()
            .contains("--agent agent-demo-acme"),
        "{v}"
    );
    let words = ["call", "start_here", "--agent", "agent-demo-acme"].map(str::to_owned);
    let args = cli::parse(&words, Lang::En).unwrap();
    assert_eq!(args.agent.as_deref(), Some("agent-demo-acme"));
    assert_eq!(args.tool.as_deref(), Some("start_here"));
}

// ------------------------------------------------------------------ whose Wave the one `wave` entry is

const OTHER_WAVE: There = There {
    company: "example-co",
    wave: "https://wave.other.test",
    id: ID_C,
};
const HERE_URL: &str = "https://wave.test/mcp";

/// The words of `agent run`, or why it starts nothing.
fn run_of(rig: &Rig, agent: &str, cmd: &[&str]) -> Result<(), String> {
    let exec = Fake::new(&["claude", "codex", "grok", "sh", "my-tool"]);
    let cmd: Vec<String> = cmd.iter().map(|w| (*w).to_owned()).collect();
    manage::plan_run(
        &rig.dirs,
        &exec,
        Some(agent),
        &cmd,
        Default::default(),
        None,
        Lang::En,
    )
    .map(|_| ())
}

fn grok_points_at(rig: &Rig, url: &str) {
    std::fs::create_dir_all(rig.dirs.grok_config().parent().unwrap()).unwrap();
    std::fs::write(
        rig.dirs.grok_config(),
        format!("[mcp_servers.wave]\nurl = \"{url}\"\n"),
    )
    .unwrap();
}

fn report_of(rig: &Rig, name: &str) -> (String, String) {
    let st = State::load(&rig.dirs.state_file(name)).unwrap();
    let exec = Fake::new(&["grok"]);
    let r = rig.run(&exec, |ctx| manage::report(ctx, &st, Default::default()));
    let entry = r.json["local"]["engine_entry"].as_str().unwrap().to_owned();
    (entry, r.json["warnings"].to_string())
}

#[test]
fn run_never_takes_a_key_to_the_wave_of_another_connection() {
    let down = || reply(500, "{}");
    let rig = twice(
        &[(&FIRST_CO, "1"), (&OTHER_WAVE, "1")],
        vec![down(), down()],
    );
    connect_next(&rig);
    // what `grok mcp add` wrote
    grok_points_at(&rig, HERE_URL);
    let (_, ui) = connect_next(&rig);
    assert!(
        ui.has(Kind::Note, "disconnect --agent agent-demo`"),
        "{}",
        ui.text()
    );

    assert_eq!(run_of(&rig, "agent-demo", &["grok"]), Ok(()));
    for cmd in [
        &["grok"][..],
        &["/opt/bin/grok", "--resume"],
        &["C:\\tools\\Grok.CMD"],
        // no engine named: the one it was connected for
        &["sh", "-c", "grok --resume"],
        &["my-tool"],
    ] {
        let e = run_of(&rig, SECOND, cmd).unwrap_err();
        for part in [
            "nothing was started",
            "points at https://wave.test/mcp",
            "connected to https://wave.other.test/mcp",
            "disconnect --agent agent-demo`",
        ] {
            assert!(e.contains(part), "{part}: {e}");
        }
        assert!(!e.contains("madeUp"), "{e}");
    }
    // another program has no `wave` entry here
    assert_eq!(run_of(&rig, SECOND, &["codex"]), Ok(()));

    assert_eq!(report_of(&rig, "agent-demo").0, "present");
    let (entry, warnings) = report_of(&rig, SECOND);
    assert_eq!(entry, "other_address");
    assert!(
        warnings.contains("`agent run` will not start it"),
        "{warnings}"
    );

    // a file that says nothing: no telling where the entry goes, and another connection set it up
    std::fs::remove_file(rig.dirs.grok_config()).unwrap();
    let e = run_of(&rig, SECOND, &["grok"]).unwrap_err();
    assert!(e.contains("cannot be read"), "{e}");
    assert_eq!(run_of(&rig, "agent-demo", &["grok"]), Ok(()));

    // a key without a record: its Wave is not known
    std::fs::remove_file(rig.dirs.state_file(SECOND)).unwrap();
    grok_points_at(&rig, HERE_URL);
    let e = run_of(&rig, SECOND, &["grok"]).unwrap_err();
    assert!(e.contains("no connection record"), "{e}");
}

#[test]
fn a_single_connection_runs_unless_its_entry_points_elsewhere() {
    let rig = twice(&[(&FIRST_CO, "1")], vec![]);
    connect_next(&rig);
    // no file, a matching one, one without an address: as before
    assert_eq!(run_of(&rig, "agent-demo", &["grok"]), Ok(()));
    for url in [HERE_URL, "https://Wave.test/mcp/"] {
        grok_points_at(&rig, url);
        assert_eq!(run_of(&rig, "agent-demo", &["grok"]), Ok(()));
    }
    std::fs::write(rig.dirs.grok_config(), "[mcp_servers.wave]\n").unwrap();
    assert_eq!(run_of(&rig, "agent-demo", &["grok"]), Ok(()));

    grok_points_at(&rig, "https://wave.other.test/mcp");
    let e = run_of(&rig, "agent-demo", &["grok"]).unwrap_err();
    assert!(
        e.contains("`stonewave agent connect` sets the entry up again"),
        "{e}"
    );

    // and `disconnect` leaves an entry that goes somewhere else
    let exec = Fake::new(&["grok", "node"]).with(node_ok());
    let mut ui = TestUi::new(&[]);
    let out = rig
        .run(&exec, |ctx| {
            manage::disconnect(
                ctx,
                &mut ui,
                &DisconnectOpts {
                    agent: None,
                    said: Default::default(),
                    yes: true,
                    keep_remote: true,
                },
            )
        })
        .unwrap();
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert!(
        ui.text().contains("points at another address"),
        "{}",
        ui.text()
    );
    assert!(
        exec.lines().iter().all(|l| !l.contains("mcp remove")),
        "{:?}",
        exec.lines()
    );
}

/// Claude Code with `CLAUDE_CONFIG_DIR`: an old file at home without `wave`, the one in that folder with the first agent's.
fn claude_folder(rig: &mut Rig) -> PathBuf {
    let folder = rig.dirs.home.join("claude-folder");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(rig.dirs.home.join(".claude.json"), r#"{"mcpServers":{}}"#).unwrap();
    rig.dirs.claude_home = folder.clone();
    rig.dirs.claude_config_dir = Some(folder.clone());
    folder.join(".claude.json")
}

fn connect_claude(rig: &Rig, add_fails: bool) -> (Outcome, TestUi, Vec<String>) {
    let exec = Fake::new(&["claude", "node"]).with(move |_, a| {
        if a == ["--version"] {
            Some(ok_out("v20.1.0\n"))
        } else if add_fails && a.get(1).map(String::as_str) == Some("add") {
            Some(failed("MCP server wave already exists in user config"))
        } else {
            None
        }
    });
    let mut ui = TestUi::new(&[true]);
    let out = rig.connect(&exec, &mut ui, &opts(Some(Engine::ClaudeCode)));
    let mcp = exec
        .lines()
        .into_iter()
        .filter(|l| l.contains(" mcp "))
        .collect();
    (out, ui, mcp)
}

#[test]
fn claude_config_dir_is_where_the_entry_of_another_connection_is_found() {
    let mut rig = twice_for(
        "claude-code",
        &[(&FIRST_CO, "1"), (&OTHER_WAVE, "1")],
        vec![],
    );
    let file = claude_folder(&mut rig);
    let (out, ui, mcp) = connect_claude(&rig, false);
    assert!(matches!(out, Outcome::Done), "{}", ui.text());
    assert_eq!(mcp.len(), 1, "{mcp:?}");
    std::fs::write(
        &file,
        format!(r#"{{"mcpServers":{{"wave":{{"type":"http","url":"{HERE_URL}"}}}}}}"#),
    )
    .unwrap();

    // the program would say the name is taken; it is not even asked
    let (out, ui, mcp) = connect_claude(&rig, true);
    assert!(matches!(out, Outcome::Failed), "{}", ui.text());
    assert!(mcp.is_empty(), "{mcp:?}");
    assert!(
        ui.has(Kind::Note, "is used by agent agent-demo"),
        "{}",
        ui.text()
    );
    let first = State::load(&rig.dirs.state_file("agent-demo")).unwrap();
    assert!(first.mcp_entry.is_some());
    let e = run_of(&rig, SECOND, &["claude"]).unwrap_err();
    assert!(e.contains("points at https://wave.test/mcp"), "{e}");
    assert_eq!(run_of(&rig, "agent-demo", &["claude"]), Ok(()));
}

#[test]
fn where_the_claude_entry_is_not_known_nothing_is_removed() {
    // the file cannot be placed, or is half written: not even `add` is tried
    for unknown in ["relative", "half"] {
        let mut rig = twice_for(
            "claude-code",
            &[(&FIRST_CO, "1"), (&OTHER_WAVE, "1")],
            vec![],
        );
        let file = claude_folder(&mut rig);
        connect_claude(&rig, false);
        if unknown == "relative" {
            rig.dirs.claude_config_dir = Some("claude-folder".into());
        } else {
            std::fs::write(&file, "{\"mcpSer").unwrap();
        }
        let (out, ui, mcp) = connect_claude(&rig, true);
        assert!(matches!(out, Outcome::Failed), "{unknown}: {}", ui.text());
        assert!(mcp.is_empty(), "{unknown}: {mcp:?}");
    }
    // the file says there is none, the program says there is: it stays
    let mut rig = twice_for(
        "claude-code",
        &[(&FIRST_CO, "1"), (&OTHER_WAVE, "1")],
        vec![],
    );
    let file = claude_folder(&mut rig);
    connect_claude(&rig, false);
    std::fs::write(&file, r#"{"mcpServers":{}}"#).unwrap();
    let (out, ui, mcp) = connect_claude(&rig, true);
    assert!(matches!(out, Outcome::Failed), "{}", ui.text());
    assert_eq!(mcp.len(), 1, "{mcp:?}");
    assert!(mcp[0].contains(" mcp add "), "{mcp:?}");
    assert!(
        ui.text().contains("No existing `wave` entry was removed"),
        "{}",
        ui.text()
    );
}

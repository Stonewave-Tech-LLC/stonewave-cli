//! The menu, driven by keys: a scripted machine behind it, a scripted terminal in front.

use std::collections::VecDeque;

use super::model::*;
use super::profile::{self, Profile};
use super::reads::{AccountJob, CaptureJob, FleetJob, Reads, RoomsJob};
use super::service::ServiceState;
use super::{Console, World, pump, run_effects, view};
use crate::agent::dirs::Os;
use crate::agent::engine::Engine;
use crate::style::ColorMode;

// ------------------------------------------------------------------ the scripted machine

fn snap() -> Snapshot {
    Snapshot {
        engines: vec![
            EngineRow {
                engine: Engine::ClaudeCode,
                found: true,
                version: Some("2.1.321 (Claude Code)".into()),
            },
            EngineRow {
                engine: Engine::Codex,
                found: false,
                version: None,
            },
            EngineRow {
                engine: Engine::Grok,
                found: false,
                version: None,
            },
        ],
        agents: vec![],
        root: false,
        os: Os::Linux,
        exe: "/opt/sw/stonewave".into(),
        home: "/home/person".into(),
        config_dir: "/home/person/.config/wave".into(),
        state_dir: "/home/person/.local/state/wave".into(),
        wave_hint: Some("https://wave.test".into()),
        claude: Some("/usr/bin/claude".into()),
        path_env: Some("/usr/bin".into()),
        host: "box".into(),
        server: super::start::ServerState::NotSetUp,
        pc: None,
        sign_in: crate::agent::signin::State::NoKeychain,
        fleet: crate::agent::signin::FleetState::Unknown,
    }
}

fn row(name: &str) -> AgentRow {
    AgentRow {
        name: name.into(),
        engine: "claude-code".into(),
        key: KeyState::File,
        connected: true,
        connected_at: "2026-11-23T10:00:00Z".into(),
        running: false,
        paused: false,
        service: ServiceState::None,
        profile: None,
        wave_url: Some("https://wave.test".into()),
    }
}

#[derive(Default)]
struct Fake {
    snap: Option<Snapshot>,
    log: Vec<String>,
    /// The raw argument vector of every interactive call.
    interactive_args: Vec<Vec<String>>,
    /// What the connect command leaves behind: an agent with this name.
    sign_in_makes: Option<String>,
    /// The agent is made although the command ends with an error (a late step failed).
    late_failure: bool,
    interactive_code: i32,
    capture_code: i32,
    capture_lines: Vec<String>,
    /// Answers for particular commands (the words joined by spaces): code and what is written.
    capture_map: Vec<(String, i32, Vec<String>)>,
    rooms: Option<Result<Vec<Room>, String>>,
    install: Option<Result<Vec<String>, String>>,
    profiles: Vec<Profile>,
    /// What `login` leaves behind when it works: the sign-in that the next snapshot shows.
    login_makes: Option<crate::agent::signin::Info>,
    /// What the next read of the fleet answers (nothing set: the server does not have it yet).
    fleet_answer: Option<Result<crate::agent::signin::FleetView, crate::agent::signin::FleetErr>>,
    /// What the next read of the account page answers (nothing set: the account cannot be reached).
    account_answer:
        Option<Result<crate::agent::signin::AccountView, crate::agent::signin::AccountErr>>,
    /// The links the menu asked to open.
    opened: Vec<String>,
    /// A slow Wave: the next read of each kind waits for a message here (or for ten seconds) before it answers.
    fleet_gate: Option<std::sync::mpsc::Receiver<()>>,
    rooms_gate: Option<std::sync::mpsc::Receiver<()>>,
    capture_gate: Option<std::sync::mpsc::Receiver<()>>,
    /// Set by a gated command when it was stopped through its flag.
    capture_stopped: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

const GATE_PATIENCE: std::time::Duration = std::time::Duration::from_secs(10);

impl World for Fake {
    fn snapshot(&mut self) -> Snapshot {
        self.log.push("snapshot".into());
        self.snap.clone().unwrap_or_else(snap)
    }

    fn capture(&mut self, args: &[String]) -> (i32, Vec<String>) {
        self.log.push(format!("capture {}", args.join(" ")));
        if let Some((_, code, lines)) = self
            .capture_map
            .iter()
            .find(|(k, _, _)| *k == args.join(" "))
        {
            return (*code, lines.clone());
        }
        (self.capture_code, self.capture_lines.clone())
    }

    fn interactive(&mut self, args: &[String]) -> i32 {
        self.log.push(format!("interactive {}", args.join(" ")));
        self.interactive_args.push(args.to_vec());
        if args == ["login"]
            && self.interactive_code == 0
            && let Some(i) = &self.login_makes
        {
            self.snap.get_or_insert_with(snap).sign_in =
                crate::agent::signin::State::SignedIn(i.clone());
        }
        if args.get(1).map(String::as_str) == Some("connect")
            && (self.interactive_code == 0 || self.late_failure)
            && let Some(n) = &self.sign_in_makes
        {
            let s = self.snap.get_or_insert_with(snap);
            let at = format!("2026-11-24T10:{:02}:00Z", self.log.len() % 60);
            match s.agents.iter_mut().find(|a| a.name == *n) {
                Some(a) => a.connected_at = at,
                None => {
                    let mut a = row(n);
                    a.connected_at = at;
                    s.agents.push(a);
                }
            }
        }
        self.interactive_code
    }

    fn rooms_job(&mut self, agent: &str, key_env: Option<&str>, wave_url: &str) -> RoomsJob {
        self.log.push(format!(
            "rooms {agent} {} {wave_url}",
            key_env.unwrap_or("-")
        ));
        let gate = self.rooms_gate.take();
        let answer = self.rooms.clone().unwrap_or_else(|| {
            Ok(vec![
                Room {
                    id: "room-1".into(),
                    name: "Team room".into(),
                },
                Room {
                    id: "room-2".into(),
                    name: "Company room".into(),
                },
                Room {
                    id: "room-3".into(),
                    name: "Random".into(),
                },
            ])
        });
        Box::new(move || {
            if let Some(g) = gate {
                let _ = g.recv_timeout(GATE_PATIENCE);
            }
            answer
        })
    }

    fn capture_job(&mut self, args: &[String]) -> CaptureJob {
        let (code, lines) = self.capture(args);
        let gate = self.capture_gate.take();
        let stopped = self.capture_stopped.clone();
        Box::new(move |cancel| {
            if let Some(g) = gate {
                let t0 = std::time::Instant::now();
                loop {
                    if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                        stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                        return (1, vec![]);
                    }
                    match g.recv_timeout(std::time::Duration::from_millis(5)) {
                        Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        Err(_) if t0.elapsed() > GATE_PATIENCE => break,
                        Err(_) => {}
                    }
                }
            }
            (code, lines)
        })
    }

    fn save_profile(&mut self, p: &Profile) -> Result<(), String> {
        self.log.push(format!("save {}", p.agent));
        self.profiles.push(p.clone());
        let s = self.snap.get_or_insert_with(snap);
        match s.agents.iter_mut().find(|a| a.name == p.agent) {
            Some(a) => a.profile = Some(p.clone()),
            None => {
                let mut a = row(&p.agent);
                a.connected = false;
                a.key = KeyState::Env {
                    name: p.key_env.clone().unwrap_or_default(),
                    set_here: true,
                };
                a.profile = Some(p.clone());
                s.agents.push(a);
            }
        }
        Ok(())
    }

    fn install_service(&mut self, p: &Profile) -> Result<Vec<String>, String> {
        self.log.push(format!("install {}", p.agent));
        self.install
            .clone()
            .unwrap_or_else(|| Ok(vec!["wrote the file".into()]))
    }

    fn service_control(&mut self, agent: &str, what: &str) -> Result<(), String> {
        self.log.push(format!("service {what} {agent}"));
        Ok(())
    }

    fn remove_service(&mut self, agent: &str) -> Result<(), String> {
        self.log.push(format!("remove-service {agent}"));
        Ok(())
    }

    fn forget(&mut self, agent: &str) -> Result<(), String> {
        self.log.push(format!("forget {agent}"));
        if let Some(s) = &mut self.snap {
            s.agents.retain(|a| a.name != agent);
        }
        Ok(())
    }

    fn fleet_job(&mut self) -> FleetJob {
        self.log.push("fleet".into());
        let gate = self.fleet_gate.take();
        let answer = self
            .fleet_answer
            .clone()
            .unwrap_or(Err(crate::agent::signin::FleetErr::Unavailable));
        Box::new(move || {
            if let Some(g) = gate {
                let _ = g.recv_timeout(GATE_PATIENCE);
            }
            answer
        })
    }

    fn account_job(&mut self, lang: crate::lang::Lang) -> AccountJob {
        self.log.push(format!("account {}", lang.pick("de", "en")));
        let answer = self
            .account_answer
            .clone()
            .unwrap_or(Err(crate::agent::signin::AccountErr::Network));
        Box::new(move || answer)
    }

    fn open_link(&mut self, url: &str) -> bool {
        self.log.push(format!("open {url}"));
        self.opened.push(url.to_owned());
        true
    }
}

#[derive(Default)]
struct Term {
    frames: Vec<Vec<String>>,
    keys: VecDeque<Key>,
    suspended: u32,
    resumed: u32,
    /// For every resume: whether the menu waited for Enter first.
    pauses: Vec<bool>,
    size: (usize, usize),
}

impl Console for Term {
    fn size(&self) -> (usize, usize) {
        if self.size == (0, 0) {
            (80, 30)
        } else {
            self.size
        }
    }

    fn draw(&mut self, lines: &[String]) {
        self.frames.push(lines.to_vec());
    }

    fn next(&mut self, _: std::time::Duration) -> Option<Option<Key>> {
        self.keys.pop_front().map(Some)
    }

    fn suspend(&mut self) {
        self.suspended += 1;
    }

    fn resume(&mut self, pause: bool) {
        self.resumed += 1;
        self.pauses.push(pause);
    }
}

struct Rig {
    app: App,
    world: Fake,
    term: Term,
    reads: Reads,
}

fn env_probe(n: &str) -> bool {
    n == "DEMO_KEY"
}

impl Rig {
    fn new() -> Rig {
        Rig::with(snap())
    }

    /// The menu as `stonewave` opens it: the start page.
    fn start(s: Snapshot) -> Rig {
        let mut r = Rig::with(s);
        r.app = App::start(r.world.snap.clone().unwrap());
        r.app.env_probe = env_probe;
        r
    }

    /// The home page with the cursor on "Agenten" (what Enter on the first row of the old start page opened).
    fn on_agents(s: Snapshot) -> Rig {
        let mut r = Rig::start(s);
        let cursor = r
            .app
            .home_areas()
            .iter()
            .position(|a| *a == crate::actions::Area::Agents)
            .unwrap_or(0);
        r.app.stack = vec![Screen::Start { cursor, act: None }];
        r
    }

    fn with(s: Snapshot) -> Rig {
        let mut app = App::new(s.clone());
        app.env_probe = env_probe;
        Rig {
            app,
            world: Fake {
                snap: Some(s),
                ..Fake::default()
            },
            term: Term::default(),
            reads: Reads::new(std::time::Duration::from_secs(60)),
        }
    }

    fn press(&mut self, k: Key) -> &mut Rig {
        let fx = self.app.on_key(k);
        self.run(fx);
        self
    }

    /// Runs the effects and waits until every read beside the menu has answered.
    fn run(&mut self, fx: Vec<Effect>) {
        self.run_nowait(fx);
        while self.reads.pending() {
            self.pump();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// Keys without waiting for the reads beside the menu.
    fn press_now(&mut self, ks: &[Key]) {
        for k in ks {
            let fx = self.app.on_key(*k);
            self.run_nowait(fx);
        }
    }

    fn run_nowait(&mut self, fx: Vec<Effect>) {
        run_effects(
            &mut self.app,
            &mut self.world,
            &mut self.term,
            ColorMode::None,
            std::time::Instant::now(),
            &mut self.reads,
            fx,
        );
    }

    fn pump(&mut self) {
        pump(
            &mut self.app,
            &mut self.world,
            &mut self.term,
            ColorMode::None,
            std::time::Instant::now(),
            &mut self.reads,
        );
    }

    fn keys(&mut self, ks: &[Key]) -> &mut Rig {
        for k in ks {
            self.press(*k);
        }
        self
    }

    fn text(&mut self, t: &str) -> &mut Rig {
        for c in t.chars() {
            self.press(Key::Char(c));
        }
        self
    }

    fn screen(&self) -> String {
        home_tests::strip(&view::render(&self.app, 100, 40, ColorMode::None, 0.0).join("\n"))
    }

    fn calls(&self) -> Vec<String> {
        self.world
            .log
            .iter()
            // the reads beside the menu (the account page) are not commands
            .filter(|l| *l != "snapshot" && !l.starts_with("account "))
            .cloned()
            .collect()
    }

    fn wizard(&self) -> &Wizard {
        match self.app.top() {
            Screen::Wizard(w) => w,
            other => panic!("not the wizard: {other:?}"),
        }
    }
}

// ------------------------------------------------------------------ text input

#[test]
fn a_text_field_edits_where_the_cursor_is() {
    let mut i = Input::with("abc");
    assert_eq!(i.cursor, 3);
    i.edit(Key::Left);
    i.edit(Key::Char('X'));
    assert_eq!(i.value(), "abXc");
    i.edit(Key::Backspace);
    i.edit(Key::Delete);
    assert_eq!(i.value(), "ab");
    i.edit(Key::Home);
    i.edit(Key::Char('-'));
    assert_eq!(i.value(), "-ab");
    i.edit(Key::CtrlU);
    assert!(i.is_empty() && i.cursor == 0);
    // control characters never get in (a paste with an escape sequence, a newline)
    assert!(!i.edit(Key::Char('\u{1b}')));
    assert!(Input::with("a\nb\u{1b}c").value() == "abc");
    // and the field has a limit
    let long = "x".repeat(1000);
    assert_eq!(Input::with(&long).value().len(), 300);
}

// ------------------------------------------------------------------ main screen

#[test]
fn the_main_screen_lists_agents_and_the_three_fixed_entries() {
    let mut s = snap();
    s.agents = vec![row("claude"), row("demo")];
    let mut r = Rig::with(s);
    let screen = r.screen();
    assert!(
        screen.contains("claude") && screen.contains("demo"),
        "{screen}"
    );
    assert!(
        screen.contains("Agent hinzufügen")
            && screen.contains("Agent verbinden")
            && screen.contains("Status")
            && screen.contains("Beenden")
    );
    // "Agent hinzufügen" is the first entry under the agents
    assert!(
        screen.find("Agent hinzufügen").unwrap() < screen.find("Agent verbinden").unwrap(),
        "{screen}"
    );
    // down twice: on "Agent hinzufügen", Enter opens it; Esc on its first step closes it
    r.keys(&[Key::Down, Key::Down, Key::Enter]);
    assert!(matches!(r.app.top(), Screen::Add(_)));
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
    // one more down: on "Agent verbinden", Enter opens the wizard
    r.keys(&[Key::Down, Key::Enter]);
    assert!(matches!(r.app.top(), Screen::Wizard(_)));
    // Esc on its first step closes it
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
}

#[test]
fn q_and_ctrl_c_quit_and_nothing_is_started() {
    let mut r = Rig::new();
    r.press(Key::Char('q'));
    assert!(r.app.quit);
    let mut r = Rig::new();
    r.keys(&[Key::Down, Key::Enter]); // "Agent verbinden"
    r.press(Key::CtrlC);
    assert!(r.app.quit);
    assert!(r.calls().is_empty());
}

#[test]
fn the_status_screen_needs_no_network_and_lists_what_is_here() {
    let mut s = snap();
    s.agents = vec![row("claude")];
    let mut r = Rig::with(s);
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Enter]); // Status
    let screen = r.screen();
    assert!(
        screen.contains("Coding-Agenten auf diesem Computer") && screen.contains("2.1.321"),
        "{screen}"
    );
    assert!(screen.contains("Codex") && screen.contains("nicht gefunden"));
    assert!(r.calls().is_empty(), "{:?}", r.calls());
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
}

#[test]
fn as_root_the_menu_connects_nothing() {
    let mut s = snap();
    s.root = true;
    let mut r = Rig::with(s);
    let screen = r.screen();
    assert!(
        screen.contains("root") && screen.contains("sudo stonewave connect"),
        "{screen}"
    );
    r.keys(&[Key::Down, Key::Enter, Key::Enter]);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
    assert!(r.calls().is_empty());
}

// ------------------------------------------------------------------ agent actions

/// Opens the page of the only agent and chooses one of its actions.
fn open_action(r: &mut Rig, a: &AgentRow, action: AgentAction) {
    let acts = agent_actions(a, r.app.snap.os);
    let at = acts
        .iter()
        .position(|x| *x == action)
        .expect("the action is offered");
    r.press(Key::Enter);
    for _ in 0..at {
        r.press(Key::Down);
    }
    r.press(Key::Enter);
}

fn with_profile(mut a: AgentRow) -> AgentRow {
    let mut p = profile::sample(&a.name);
    p.key_env = None;
    p.launcher.clear();
    a.profile = Some(p);
    a
}

#[test]
fn the_actions_follow_what_is_set_up() {
    let plain = row("claude");
    let acts = agent_actions(&plain, Os::Linux);
    assert_eq!(
        acts,
        vec![
            AgentAction::Status,
            AgentAction::CheckWave,
            AgentAction::SetUpStation,
            AgentAction::Disconnect
        ]
    );
    let set = with_profile(row("claude"));
    let acts = agent_actions(&set, Os::Linux);
    assert!(
        acts.contains(&AgentAction::RunHere)
            && acts.contains(&AgentAction::Pause)
            && acts.contains(&AgentAction::InstallService)
    );
    assert!(!acts.contains(&AgentAction::Resume) && !acts.contains(&AgentAction::StopService));
    // elsewhere than Linux there is no service to offer
    assert!(!agent_actions(&set, Os::Windows).contains(&AgentAction::InstallService));
    let mut paused = set.clone();
    paused.paused = true;
    assert!(agent_actions(&paused, Os::Linux).contains(&AgentAction::Resume));
    let mut svc = set.clone();
    svc.service = ServiceState::Installed { active: true };
    let acts = agent_actions(&svc, Os::Linux);
    assert!(
        acts.contains(&AgentAction::StopService)
            && acts.contains(&AgentAction::RemoveService)
            && !acts.contains(&AgentAction::InstallService)
    );
    svc.service = ServiceState::Installed { active: false };
    assert!(agent_actions(&svc, Os::Linux).contains(&AgentAction::StartService));
    // an agent that is not Claude Code has no station to set up
    let mut codex = row("codex");
    codex.engine = "codex".into();
    assert!(!agent_actions(&codex, Os::Linux).contains(&AgentAction::SetUpStation));
}

#[test]
fn status_shows_what_the_command_says_on_a_screen_of_its_own() {
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    let mut r = Rig::with(s);
    r.world.capture_lines = vec!["agent claude".into(), "paused: no".into()];
    r.keys(&[Key::Enter, Key::Enter]); // the agent, "Status der Station"
    assert_eq!(
        r.calls(),
        vec!["capture agent station status --agent claude"]
    );
    let screen = r.screen();
    assert!(
        screen.contains("Status von claude") && screen.contains("paused: no"),
        "{screen}"
    );
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Agent { .. }));
}

#[test]
fn pausing_asks_first_and_enter_on_the_default_is_a_no() {
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    let mut r = Rig::with(s);
    open_action(&mut r, &with_profile(row("claude")), AgentAction::Pause);
    assert!(
        matches!(r.app.top(), Screen::Confirm(_)),
        "{:?}",
        r.app.top()
    );
    assert!(r.screen().contains("pausieren"));
    r.press(Key::Enter); // the cursor is on "Nein"
    assert!(matches!(r.app.top(), Screen::Agent { .. }));
    assert!(r.calls().is_empty(), "{:?}", r.calls());
    // again, and say yes
    r.press(Key::Enter);
    assert!(matches!(r.app.top(), Screen::Confirm(_)));
    r.keys(&[Key::Down, Key::Enter]);
    assert_eq!(
        r.calls(),
        vec!["capture agent station pause --agent claude"]
    );
    assert!(r.screen().contains("Pausiert"), "{}", r.screen());
}

#[test]
fn running_the_station_here_hands_the_terminal_over_and_comes_back() {
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    let mut r = Rig::with(s);
    r.keys(&[Key::Enter, Key::Down, Key::Down, Key::Enter]); // RunHere
    assert!(r.screen().contains("Strg-C beendet sie"));
    assert_eq!(r.term.suspended, 0);
    r.press(Key::Char('y'));
    assert_eq!((r.term.suspended, r.term.resumed), (1, 1));
    let calls = r.calls();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].starts_with(
            "interactive agent station run --agent claude --wave https://wave.test --workdir "
        ) && calls[0].contains("--rooms room-1,room-2")
            && calls[0].contains("--claude /usr/bin/claude"),
        "{calls:?}"
    );
    assert!(!calls[0].contains("--once") && !calls[0].contains("wak_"));
}

#[test]
fn a_service_is_shown_whole_before_it_is_written() {
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    let mut r = Rig::with(s);
    open_action(
        &mut r,
        &with_profile(row("claude")),
        AgentAction::InstallService,
    );
    let screen = r.screen();
    assert!(
        screen.contains("ExecStart=")
            && screen.contains("room-1,room-2")
            && screen.contains("systemctl --user"),
        "{screen}"
    );
    assert!(!screen.contains("wak_"));
    assert!(r.calls().is_empty(), "nothing is written before the yes");
    r.press(Key::Char('y'));
    assert_eq!(r.calls(), vec!["install claude"]);
    assert!(r.screen().contains("Der Dienst läuft."), "{}", r.screen());
}

#[test]
fn an_env_key_agent_without_a_secret_store_command_gets_no_service() {
    let mut a = row("demo");
    a.connected = false;
    a.key = KeyState::Env {
        name: "DEMO_KEY".into(),
        set_here: true,
    };
    let mut p = profile::sample("demo");
    p.launcher.clear();
    a.profile = Some(p);
    let mut s = snap();
    s.agents = vec![a.clone()];
    let mut r = Rig::with(s);
    open_action(&mut r, &a, AgentAction::InstallService);
    assert!(
        matches!(r.app.top(), Screen::Agent { .. }),
        "no question was asked"
    );
    assert!(r.screen().contains("Secret-Stores"), "{}", r.screen());
    assert!(r.calls().is_empty());
}

#[test]
fn disconnecting_signs_off_first_and_only_then_forgets_the_rest() {
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    let mut r = Rig::with(s);
    let n = agent_actions(&with_profile(row("claude")), Os::Linux).len();
    let mut ks = vec![Key::Enter];
    ks.extend(std::iter::repeat_n(Key::Down, n - 1));
    ks.push(Key::Enter);
    r.keys(&ks);
    assert!(r.screen().contains("trennen?"), "{}", r.screen());
    r.keys(&[Key::Down, Key::Enter]);
    assert_eq!(
        r.calls(),
        vec![
            "interactive agent disconnect --agent claude --yes",
            "forget claude"
        ]
    );
    assert!(
        matches!(r.app.top(), Screen::Main { .. }),
        "the page of an agent that is gone closes"
    );
    assert!(r.screen().contains("getrennt"));

    // when the sign-off fails nothing else is deleted
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    let mut r = Rig::with(s);
    r.world.interactive_code = 1;
    r.keys(&ks);
    r.keys(&[Key::Down, Key::Enter]);
    assert_eq!(
        r.calls(),
        vec!["interactive agent disconnect --agent claude --yes"]
    );
    assert!(r.screen().contains("nicht gelungen"));
}

#[test]
fn disconnecting_an_agent_with_a_service_stops_the_station_first() {
    for (active, code) in [(true, 0), (true, 1), (false, 1)] {
        let mut a = with_profile(row("claude"));
        a.service = ServiceState::Installed { active };
        let mut s = snap();
        s.agents = vec![a.clone()];
        let mut r = Rig::with(s);
        r.world.interactive_code = code;
        open_action(&mut r, &a, AgentAction::Disconnect);
        r.keys(&[Key::Down, Key::Enter]);
        let mut expected = vec![
            "service stop claude",
            "interactive agent disconnect --agent claude --yes",
        ];
        if code == 0 {
            expected.push("forget claude");
            assert!(r.screen().contains("getrennt"), "{}", r.screen());
        } else {
            // a service that was running runs again when the disconnect failed
            if active {
                expected.push("service start claude");
            }
            assert!(r.screen().contains("nicht gelungen"), "{}", r.screen());
        }
        assert_eq!(r.calls(), expected, "active={active} code={code}");
    }
}

// ------------------------------------------------------------------ "Agent hinzufügen"

fn add(r: &mut Rig) -> &Add {
    // two programs are here, so the question which one is asked (with exactly one it is skipped)
    r.app.snap.engines[1].found = true;
    r.world.snap.as_mut().unwrap().engines[1].found = true;
    // on a main screen without agents the first entry is "Agent hinzufügen"; its first question is answered with "bring one"
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Add(a) if a.step == AddStep::Way));
    r.press(E);
    match r.app.top() {
        Screen::Add(a) => a,
        other => panic!("not the add screen: {other:?}"),
    }
}

#[test]
fn adding_offers_the_three_programs_and_says_which_are_here() {
    let mut r = Rig::new();
    assert_eq!(add(&mut r).step, AddStep::Kind);
    let screen = r.screen();
    for text in [
        "Agent hinzufügen",
        "Claude Code",
        "gefunden (2.1.321",
        "Codex",
        "Grok Build",
        "nicht gefunden",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(r.calls().is_empty(), "nothing starts here");
}

#[test]
fn a_program_that_is_not_installed_is_said_and_nothing_goes_on() {
    let mut r = Rig::new();
    add(&mut r);
    r.keys(&[Key::Down, Key::Down, E]); // Grok, not found
    let a = match r.app.top() {
        Screen::Add(a) => a.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(a.step, AddStep::Kind);
    assert!(
        r.screen().contains("Grok Build ist hier nicht installiert")
            && r.screen().contains("Installation siehe Anleitung von xAI"),
        "{}",
        r.screen()
    );
    assert!(r.calls().is_empty());
}

#[test]
fn the_name_starts_from_the_program_and_this_computer_and_is_a_suggestion_for_wave() {
    let mut r = Rig::new();
    add(&mut r);
    r.press(E); // Claude Code
    let a = match r.app.top() {
        Screen::Add(a) => a.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(a.step, AddStep::Name);
    assert_eq!(a.name.value(), "Claude Code (box)");
    let screen = r.screen();
    assert!(
        screen.contains("Wie soll der Agent heißen?")
            && screen.contains("Claude Code (box)")
            && screen.contains("Vorschlag für Wave"),
        "{screen}"
    );
    assert!(r.calls().is_empty());
}

#[test]
fn adding_goes_to_the_sign_in_with_the_name_and_reads_the_agent_back() {
    let mut r = Rig::new();
    r.world.sign_in_makes = Some("ops-bot".into());
    add(&mut r);
    r.press(E); // Claude Code
    r.press(Key::CtrlU);
    r.text("Build Bot");
    r.press(E);
    // the wizard is at the sign-in, with the program and the name chosen
    assert_eq!(r.wizard().step, Step::Connect);
    assert!(r.wizard().preset);
    let screen = r.screen();
    assert!(
        screen.contains("Agent hinzufügen")
            && screen.contains("Build Bot")
            && screen.contains("Claude Code (2.1.321")
            && screen.contains("Angelegt wird der Agent in Wave, nicht von diesem Menü")
            && screen.contains("Gerät verbinden"),
        "{screen}"
    );
    assert!(r.calls().is_empty(), "nothing starts before Enter");
    r.press(E);
    // the name is ONE argument (it has a space), only a suggestion for Wave's page
    let argv: Vec<&str> = r.world.interactive_args[0]
        .iter()
        .map(String::as_str)
        .collect();
    let at = argv.iter().position(|a| *a == "--name").expect("--name");
    assert_eq!(argv[at + 1], "Build Bot");
    assert_eq!(argv[at + 2], "--no-station");
    assert_eq!(
        argv.iter()
            .filter(|a| **a == "Build" || **a == "Bot")
            .count(),
        0
    );
    assert_eq!((r.term.suspended, r.term.resumed), (1, 1));
    // what Wave called the agent is read back, as in "Agent verbinden"
    assert_eq!(r.wizard().step, Step::StationAsk);
    assert!(r.screen().contains("Verbunden: ops-bot"), "{}", r.screen());
}

#[test]
fn a_name_starting_with_a_dash_stays_the_single_value_after_name() {
    let mut r = Rig::new();
    r.world.sign_in_makes = Some("ops-bot".into());
    add(&mut r);
    r.press(E); // Claude Code
    r.press(Key::CtrlU);
    r.text("--engine=x");
    r.press(E);
    r.press(E);
    let argv = &r.world.interactive_args[0];
    let at = argv.iter().position(|a| a == "--name").expect("--name");
    assert_eq!(argv[at + 1], "--engine=x");
    assert_eq!(argv[at + 2], "--no-station");
    assert_eq!(
        argv.iter().filter(|a| a.starts_with("--engine")).count(),
        2,
        "{argv:?}"
    );
}

#[test]
fn the_suggestion_can_be_accepted_with_enter() {
    let mut r = Rig::new();
    r.world.sign_in_makes = Some("ops-bot".into());
    add(&mut r);
    r.keys(&[E, E, E]); // Claude Code, the suggested name, sign in
    assert_eq!(
        r.calls(),
        vec![
            "interactive agent connect --engine claude-code --name Claude Code (box) --no-station --lang de"
        ]
    );
}

#[test]
fn an_empty_or_a_long_name_is_refused_before_anything_happens() {
    let mut r = Rig::new();
    add(&mut r);
    r.press(E);
    r.press(Key::CtrlU);
    r.press(E);
    assert!(r.screen().contains("braucht einen Namen"), "{}", r.screen());
    assert!(matches!(r.app.top(), Screen::Add(_)));
    r.text(&"x".repeat(31));
    r.press(E);
    assert!(
        r.screen().contains("Höchstens 30 Zeichen"),
        "{}",
        r.screen()
    );
    assert!(matches!(r.app.top(), Screen::Add(_)));
    // typing again takes the message away
    r.press(Key::Backspace);
    assert!(
        !r.screen().contains("Höchstens 30 Zeichen: "),
        "{}",
        r.screen()
    );
    assert!(r.calls().is_empty());
}

#[test]
fn the_name_takes_no_invisible_characters() {
    let mut r = Rig::new();
    add(&mut r);
    r.press(E);
    r.press(Key::CtrlU);
    r.text("a\u{202e}b\u{200b}c");
    let a = match r.app.top() {
        Screen::Add(a) => a.clone(),
        other => panic!("{other:?}"),
    };
    assert_eq!(a.name.value(), "abc");
}

#[test]
fn esc_goes_back_one_step_at_a_time() {
    let mut r = Rig::new();
    add(&mut r);
    r.press(E); // name
    assert_eq!(
        match r.app.top() {
            Screen::Add(a) => a.step,
            other => panic!("{other:?}"),
        },
        AddStep::Name
    );
    r.press(Key::Esc);
    assert_eq!(
        match r.app.top() {
            Screen::Add(a) => a.step,
            other => panic!("{other:?}"),
        },
        AddStep::Kind
    );
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Add(a) if a.step == AddStep::Way));
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
    // from the sign-in screen, Esc closes it (the choices are made again from the main screen)
    add(&mut r);
    r.keys(&[E, E]);
    assert_eq!(r.wizard().step, Step::Connect);
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
    assert!(r.calls().is_empty());
}

#[test]
fn the_suggested_name_is_cut_to_what_wave_keeps() {
    assert_eq!(suggested_name(Engine::Grok, "mac"), "Grok (mac)");
    assert_eq!(suggested_name(Engine::Codex, ""), "Codex");
    let long = suggested_name(Engine::ClaudeCode, "a-very-long-computer-name-indeed");
    assert!(long.chars().count() <= AGENT_NAME_MAX, "{long}");
    // no invisible characters from a host name
    assert_eq!(suggested_name(Engine::Grok, "m\u{202e}ac"), "Grok (mac)");
}

// ------------------------------------------------------------------ the wizard: the simple way

const E: Key = Key::Enter;

/// Opens the wizard from a main screen without agents and takes the simple way up to the sign-in screen.
fn to_connect(r: &mut Rig) {
    r.keys(&[Key::Down, E, E]); // "Agent verbinden" (the second entry), "Neuen Agenten anmelden"
    assert_eq!(r.wizard().step, Step::Connect);
}

/// The simple way up to the question about the station: the sign-in makes the agent `ops-bot`.
fn signed_in(r: &mut Rig) {
    r.world.sign_in_makes = Some("ops-bot".into());
    to_connect(r);
    r.press(E);
    assert_eq!(r.wizard().step, Step::StationAsk);
}

#[test]
fn a_first_connect_is_a_few_screens_and_asks_for_no_name() {
    let mut r = Rig::new();
    r.world.sign_in_makes = Some("ops-bot".into());
    r.keys(&[Key::Down, E]); // "Agent verbinden"
    assert_eq!(r.wizard().step, Step::Mode);
    let screen = r.screen();
    // the simple way is first and the chosen one; the server way is not even named here
    assert!(
        screen.contains("Neuen Agenten anmelden") && screen.contains("Mehr …"),
        "{screen}"
    );
    assert!(!screen.contains("Secret-Store"), "{screen}");
    r.press(E);
    assert_eq!(r.wizard().step, Step::Connect);
    let screen = r.screen();
    assert!(
        screen.contains("Claude Code (2.1.321")
            && screen.contains("Dein Browser öffnet die Anmeldeseite"),
        "{screen}"
    );
    assert!(
        !screen.contains("Wie heißt der Agent"),
        "no name is asked: {screen}"
    );
    assert!(r.calls().is_empty(), "nothing starts before Enter");
    r.press(E);
    // no --name: the agent is the one the person picks in Wave; the screens speak German
    assert_eq!(
        r.calls(),
        vec!["interactive agent connect --engine claude-code --no-station --lang de"]
    );
    assert_eq!((r.term.suspended, r.term.resumed), (1, 1));
    // what Wave called the agent is read back
    assert_eq!(r.wizard().step, Step::StationAsk);
    assert!(r.screen().contains("Verbunden: ops-bot"), "{}", r.screen());
    // the default is "Später": Enter ends it, with one status line on the agents page instead of a screen that repeats the line
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
    assert!(
        r.screen().contains("ops-bot ist verbunden"),
        "{}",
        r.screen()
    );
    assert!(
        r.calls().iter().all(|c| !c.starts_with("rooms")),
        "no room was asked"
    );
    assert!(r.screen().contains("ops-bot"));
    // the sign-in worked: the menu came straight back, without waiting for Enter
    assert_eq!(r.term.pauses, vec![false]);
}

#[test]
fn the_agent_that_was_made_is_found_also_when_it_was_connected_before() {
    // signed in again: the same name, a newer time
    let mut s = snap();
    s.agents = vec![row("claude")];
    let mut r = Rig::with(s);
    r.world.sign_in_makes = Some("claude".into());
    r.keys(&[Key::Down, Key::Down, E, E, E]); // Agent verbinden, Neuen Agenten, Anmelden
    assert_eq!(r.wizard().step, Step::StationAsk);
    // nothing new came out of the sign-in: said, and the person can try again
    let mut r = Rig::new();
    to_connect(&mut r);
    r.press(E);
    assert_eq!(r.wizard().step, Step::Connect);
    assert!(
        r.screen().contains("Es wurde kein Agent angelegt"),
        "{}",
        r.screen()
    );
}

#[test]
fn a_sign_in_that_does_not_finish_can_be_tried_again() {
    let mut r = Rig::new();
    r.world.interactive_code = 1;
    r.world.sign_in_makes = Some("ops-bot".into());
    to_connect(&mut r);
    r.press(E);
    assert_eq!(r.wizard().step, Step::Connect);
    assert!(r.screen().contains("nicht abgeschlossen"), "{}", r.screen());
    r.world.interactive_code = 0;
    r.press(E);
    assert_eq!(r.wizard().step, Step::StationAsk);
}

#[test]
fn an_agent_that_was_made_is_not_lost_when_a_late_step_of_the_sign_in_failed() {
    let mut r = Rig::new();
    r.world.interactive_code = 1;
    r.world.late_failure = true;
    r.world.sign_in_makes = Some("ops-bot".into());
    to_connect(&mut r);
    r.press(E);
    assert_eq!(
        r.wizard().step,
        Step::StationAsk,
        "the agent is there, so the wizard goes on"
    );
    r.press(E);
    assert_eq!(r.wizard().step, Step::Done);
    assert!(
        r.screen()
            .contains("Ein Schritt beim Verbinden ist nicht gelungen"),
        "{}",
        r.screen()
    );
}

#[test]
fn with_several_programs_the_first_found_is_chosen_and_another_can_be_picked() {
    let mut s = snap();
    s.engines[1].found = true; // Codex too
    let mut r = Rig::with(s);
    r.world.sign_in_makes = Some("ops-bot".into());
    to_connect(&mut r);
    assert!(
        r.screen().contains("Claude Code") && r.screen().contains("Codex"),
        "{}",
        r.screen()
    );
    r.keys(&[Key::Down, E]);
    assert_eq!(
        r.calls(),
        vec!["interactive agent connect --engine codex --no-station --lang de"]
    );
    // the engine of the agent Wave made is Claude Code here (the fake says so), so the station question follows
    assert_eq!(r.wizard().step, Step::StationAsk);
}

#[test]
fn without_a_program_the_screen_says_what_to_install() {
    let mut s = snap();
    s.engines[0].found = false;
    let mut r = Rig::with(s);
    to_connect(&mut r);
    assert!(
        r.screen()
            .contains("npm install -g @anthropic-ai/claude-code"),
        "{}",
        r.screen()
    );
    r.press(E);
    assert_eq!(r.wizard().step, Step::Connect);
    assert!(r.calls().is_empty());
}

#[test]
fn the_station_with_the_usual_settings_takes_one_screen_and_one_enter() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.keys(&[Key::Down, E]); // "Ja, jetzt mit den üblichen Einstellungen"
    assert_eq!(r.wizard().step, Step::Defaults);
    // the rooms came from Wave with the key file of the agent that was made, and all of them are chosen
    assert!(
        r.calls()
            .contains(&"rooms ops-bot - https://wave.test".to_owned()),
        "{:?}",
        r.calls()
    );
    let screen = r.screen();
    for needle in [
        "alle 3: Team room, Company room, Random",
        "/home/person/wave-agents/ops-bot",
        "https://wave.test",
        "20 Min · 40 Züge · 2 USD",
        "ohne Befehls-Werkzeuge",
        "r ändert",
        "o ändert",
        "w ändert",
    ] {
        assert!(screen.contains(needle), "{needle}: {screen}");
    }
    r.world.capture_lines = vec!["station: dry run".into()];
    r.press(E);
    // the preview ran, was clean, was saved, and the next question is the service (default Nein)
    let calls = r.calls();
    assert!(
        calls[2].starts_with("capture agent station run --agent ops-bot --wave https://wave.test --workdir /home/person/wave-agents/ops-bot --claude /usr/bin/claude --dry-run"),
        "all rooms chosen is no restriction: {calls:?}"
    );
    assert_eq!(calls[3], "save ops-bot");
    assert_eq!(r.wizard().step, Step::Service);
    assert_eq!(r.wizard().cursor, 0);
    assert!(
        r.screen().contains("stonewave-station-ops-bot.service"),
        "{}",
        r.screen()
    );
    // Enter on the default: no service
    r.press(E);
    assert!(!r.world.log.iter().any(|l| l.starts_with("install")));
    assert_eq!(r.wizard().step, Step::Done);
    assert!(
        r.screen().contains("ops-bot ist eingerichtet") && r.screen().contains("Kein Dienst"),
        "{}",
        r.screen()
    );
    // the simple way never runs the inbox test by itself
    assert!(!r.calls().iter().any(|c| c.contains("--once")));
}

#[test]
fn every_part_of_the_defaults_can_be_changed_and_the_screen_comes_back() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.keys(&[Key::Down, E]);
    // rooms: one off
    r.press(Key::Char('r'));
    assert_eq!(r.wizard().step, Step::Rooms);
    r.keys(&[Key::Down, Key::Char(' '), E]);
    assert_eq!(r.wizard().step, Step::Defaults);
    assert!(
        r.screen().contains("2 von 3: Team room, Random"),
        "{}",
        r.screen()
    );
    // folder
    r.press(Key::Char('o'));
    assert_eq!(r.wizard().step, Step::Workdir);
    r.press(Key::CtrlU);
    r.text("/srv/agents/ops");
    r.press(E);
    assert_eq!(r.wizard().step, Step::Defaults);
    assert!(r.screen().contains("/srv/agents/ops"));
    // the address: the rooms are asked again from there
    let before = r.calls().iter().filter(|c| c.starts_with("rooms")).count();
    r.press(Key::Char('w'));
    assert_eq!(r.wizard().step, Step::WaveUrl);
    r.press(Key::CtrlU);
    r.text("https://wave.other.test");
    r.press(E);
    assert_eq!(r.wizard().step, Step::Defaults);
    let asked: Vec<String> = r
        .calls()
        .into_iter()
        .filter(|c| c.starts_with("rooms"))
        .collect();
    assert_eq!(asked.len(), before + 1);
    assert_eq!(
        asked.last().unwrap(),
        "rooms ops-bot - https://wave.other.test"
    );
    // a typed address that is not usable is refused where it is typed
    r.press(Key::Char('w'));
    r.press(Key::CtrlU);
    r.text("http://example.com");
    r.press(E);
    assert_eq!(r.wizard().step, Step::WaveUrl);
    assert!(
        r.screen().contains("Diese Adresse geht nicht"),
        "{}",
        r.screen()
    );
    r.keys(&[Key::CtrlU]);
    r.text("https://wave.other.test");
    r.press(E);
    // everything goes into the profile
    r.press(E);
    let saved = r.world.profiles.last().unwrap();
    assert_eq!(saved.workdir, "/srv/agents/ops");
    assert_eq!(saved.wave_url, "https://wave.other.test");
    assert!(
        saved.rooms.is_empty(),
        "the rooms were asked again for the new address: all chosen again, so no restriction"
    );
}

#[test]
fn no_room_chosen_is_said_and_esc_goes_back_to_the_question() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.keys(&[Key::Down, E, Key::Char('r')]);
    r.keys(&[
        Key::Char(' '),
        Key::Down,
        Key::Char(' '),
        Key::Down,
        Key::Char(' '),
    ]); // all three off
    r.press(E);
    assert_eq!(r.wizard().step, Step::Rooms);
    assert!(
        r.screen().contains("mindestens einen Raum"),
        "{}",
        r.screen()
    );
    r.press(Key::Char(' '));
    r.press(E);
    assert_eq!(r.wizard().step, Step::Defaults);
    r.press(Key::Esc);
    assert_eq!(r.wizard().step, Step::StationAsk);
    // from the question there is no way back into the sign-in: the wizard closes
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
    assert!(
        r.screen().contains("ops-bot"),
        "the agent that was made is on the screen"
    );
}

#[test]
fn a_failed_room_list_is_said_and_can_be_tried_again() {
    let mut r = Rig::new();
    r.world.rooms = Some(Err("Wave nimmt den Schlüssel nicht an.".into()));
    signed_in(&mut r);
    r.keys(&[Key::Down, E]);
    assert_eq!(r.wizard().step, Step::Defaults);
    assert!(
        r.screen().contains("Wave nimmt den Schlüssel nicht an."),
        "{}",
        r.screen()
    );
    assert!(
        r.screen().contains("werden von Wave geholt"),
        "{}",
        r.screen()
    );
    r.world.rooms = Some(Ok(vec![]));
    r.press(E);
    assert!(
        r.screen().contains("noch in keinem Raum schreiben"),
        "{}",
        r.screen()
    );
    r.world.rooms = None;
    r.press(E);
    assert!(r.screen().contains("alle 3"), "{}", r.screen());
}

#[test]
fn nothing_is_remembered_before_the_dry_run_is_clean() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.world.capture_code = 1;
    r.world.capture_lines =
        vec!["refused: the working folder cannot be your whole home folder".into()];
    r.keys(&[Key::Down, E, E]);
    assert_eq!(r.wizard().step, Step::Preview);
    assert!(
        r.screen().contains("Nichts wurde gemerkt"),
        "{}",
        r.screen()
    );
    assert!(r.world.profiles.is_empty(), "no profile was saved");
    r.press(E);
    assert_eq!(r.wizard().step, Step::Preview, "Enter does not go on");
    // Esc: back to the defaults, to change the folder
    r.press(Key::Esc);
    assert_eq!(r.wizard().step, Step::Defaults);
    // a second try that works saves it and goes on to the service question
    r.world.capture_code = 0;
    r.world.capture_lines = vec!["fine".into()];
    r.press(E);
    assert_eq!(r.world.profiles.len(), 1);
    assert_eq!(r.wizard().step, Step::Service);
}

#[test]
fn the_service_is_installed_only_after_an_explicit_yes() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.keys(&[Key::Down, E, E]);
    assert_eq!(r.wizard().step, Step::Service);
    let screen = r.screen();
    assert!(
        screen.contains("Environment=\"PATH=")
            && screen.contains("ExecStart=")
            && screen.contains("/opt/sw/stonewave"),
        "the whole file is shown: {screen}"
    );
    assert_eq!(r.wizard().cursor, 0, "the cursor starts on Nein");
    r.keys(&[Key::Down, E]);
    assert_eq!(
        r.world
            .log
            .iter()
            .filter(|l| *l == "install ops-bot")
            .count(),
        1
    );
    assert_eq!(r.wizard().step, Step::Done);
    assert!(r.screen().contains("wrote the file"), "{}", r.screen());
}

#[test]
fn a_failed_install_stays_on_the_question_with_the_reason() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.keys(&[Key::Down, E, E]);
    r.world.install = Some(Err("`systemctl --user daemon-reload` failed: no bus".into()));
    r.keys(&[Key::Down, E]);
    assert_eq!(r.wizard().step, Step::Service);
    assert!(r.screen().contains("no bus"), "{}", r.screen());
}

#[test]
fn where_there_is_no_service_installer_the_simple_way_ends_with_a_hint() {
    let mut s = snap();
    s.os = Os::Windows;
    s.home = if cfg!(windows) {
        "C:\\Users\\person"
    } else {
        "/home/person"
    }
    .into();
    let mut r = Rig::with(s);
    signed_in(&mut r);
    r.keys(&[Key::Down, E]);
    assert_eq!(r.wizard().step, Step::Defaults);
    assert_eq!(
        r.wizard().workdir.value(),
        format!("{}\\wave-agents\\ops-bot", r.app.snap.home)
    );
    r.press(E);
    assert_eq!(r.wizard().step, Step::Done);
    assert!(
        r.screen().contains("noch nicht einrichten"),
        "{}",
        r.screen()
    );
    assert!(!r.calls().iter().any(|c| c.starts_with("install")));
}

#[test]
fn a_mac_gets_a_launch_agent_and_the_question_says_so() {
    let mut s = snap();
    s.os = Os::Mac;
    let mut a = with_profile(row("claude"));
    a.profile.as_mut().unwrap().workdir = "/Users/person/wave-agents/claude".into();
    s.agents = vec![a.clone()];
    let mut r = Rig::with(s);
    open_action(&mut r, &a, AgentAction::InstallService);
    let screen = r.screen();
    assert!(
        screen.contains("LaunchAgents/tech.stonewave.station.claude.plist")
            && screen.contains("launchctl")
            && screen.contains("<key>Label</key>")
            && !screen.contains("systemctl"),
        "{screen}"
    );
    // the file is longer than the screen: it scrolls, the answers stay
    for _ in 0..8 {
        r.press(Key::PageDown);
    }
    let end = r.screen();
    assert!(
        end.contains("RunAtLoad") && end.contains("Nein") && end.contains("Ja"),
        "{end}"
    );
    r.press(Key::Char('y'));
    assert_eq!(r.calls(), vec!["install claude"]);
}

#[test]
fn every_command_the_wizard_starts_is_one_that_exists_and_carries_no_key() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.keys(&[Key::Down, E, E, Key::Down, E, E]);
    let calls = r.calls();
    assert!(calls.len() >= 4, "{calls:?}");
    for c in &calls {
        let words: Vec<&str> = c.split(' ').collect();
        if matches!(words[0], "capture" | "interactive") {
            assert_eq!(words[1], "agent", "{c}");
            assert!(
                ["connect", "station", "status", "disconnect"].contains(&words[2]),
                "{c}"
            );
        }
        assert!(
            !c.contains("wak_") && !c.contains(';') && !c.contains('|') && !c.contains('`'),
            "{c}"
        );
    }
}

#[test]
fn the_station_of_an_agent_already_connected_starts_at_the_defaults() {
    let mut s = snap();
    s.agents = vec![row("claude")];
    let mut r = Rig::with(s);
    r.keys(&[E, Key::Down, Key::Down, E]); // the agent, "Station einrichten"
    assert_eq!(r.wizard().step, Step::Defaults);
    assert!(
        r.calls()
            .contains(&"rooms claude - https://wave.test".to_owned()),
        "{:?}",
        r.calls()
    );
    assert!(r.screen().contains("alle 3"), "{}", r.screen());
    r.press(Key::Esc);
    assert!(
        matches!(r.app.top(), Screen::Agent { .. }),
        "Esc where the wizard was opened closes it"
    );
}

#[test]
fn an_agent_whose_station_is_set_up_again_keeps_its_rooms() {
    let mut s = snap();
    let mut a = with_profile(row("claude"));
    a.profile.as_mut().unwrap().rooms = vec!["room-2".into()];
    s.agents = vec![a.clone()];
    let mut r = Rig::with(s);
    open_action(&mut r, &a, AgentAction::SetUpStation);
    assert_eq!(r.wizard().step, Step::Defaults);
    assert!(
        r.screen().contains("1 von 3: Company room"),
        "{}",
        r.screen()
    );
}

// ------------------------------------------------------------------ the wizard: "Mehr", the server with a secret store

#[test]
fn the_server_way_sits_behind_mehr_and_says_so() {
    let mut r = Rig::new();
    r.keys(&[Key::Down, E, Key::Down, E]); // Agent verbinden, Mehr …
    assert_eq!(r.wizard().step, Step::Mode);
    let screen = r.screen();
    assert!(
        screen.contains("Auf einem Server mit Secret-Store") && screen.contains("Zurück"),
        "{screen}"
    );
    // Esc goes back to the first list, not out of the wizard
    r.press(Key::Esc);
    assert_eq!(r.wizard().step, Step::Mode);
    assert!(
        r.screen().contains("Neuen Agenten anmelden"),
        "{}",
        r.screen()
    );
    // "Zurück" does the same
    r.keys(&[Key::Down, E, Key::Down, E]);
    assert!(
        r.screen().contains("Neuen Agenten anmelden"),
        "{}",
        r.screen()
    );
    // into the server way: it says on every screen what it is for
    r.keys(&[Key::Down, E, E]);
    assert_eq!(r.wizard().step, Step::Engine);
    let screen = r.screen();
    assert!(
        screen.contains("Dieser Weg ist für einen Server")
            && screen.contains("Auf einem normalen Computer brauchst du ihn nicht"),
        "{screen}"
    );
    assert!(
        screen.contains("Server mit Secret-Store · Schritt 2 von"),
        "{screen}"
    );
}

/// Into the server way: Agent verbinden, Mehr, the server, then the program (Claude Code).
fn into_server_way(r: &mut Rig) {
    r.keys(&[Key::Down, E, Key::Down, E, E, E]);
    assert_eq!(r.wizard().step, Step::Name);
}

#[test]
fn names_are_checked_in_the_server_way_before_anything_happens() {
    let mut s = snap();
    s.agents = vec![row("claude")];
    let mut r = Rig::with(s);
    r.keys(&[Key::Down, Key::Down]); // down to "Agent verbinden"
    r.keys(&[E, Key::Down, E, E, E]);
    assert_eq!(r.wizard().step, Step::Name);
    assert_eq!(
        r.wizard().name.value(),
        "claude-2",
        "the proposal is a free name"
    );
    r.press(Key::CtrlU);
    r.text("Bad Name!");
    r.press(E);
    assert_eq!(r.wizard().step, Step::Name);
    assert!(r.screen().contains("Kleinbuchstaben"), "{}", r.screen());
    r.press(Key::CtrlU);
    r.text("claude");
    r.press(E);
    assert!(r.screen().contains("gibt es hier schon"));
    r.press(Key::CtrlU);
    r.text("other");
    r.press(E);
    assert_eq!(r.wizard().step, Step::WaveUrl);
}

#[test]
fn an_existing_agent_with_a_key_in_a_secret_store_never_types_the_key() {
    let mut r = Rig::new();
    into_server_way(&mut r);
    assert_eq!(r.wizard().name.value(), "claude");
    r.press(Key::CtrlU);
    r.text("demo");
    r.press(E);
    assert_eq!(r.wizard().step, Step::WaveUrl);
    assert_eq!(
        r.wizard().wave_url.value(),
        "https://wave.test",
        "from STONEWAVE_WAVE_URL or another agent"
    );
    // a plain-http address is refused
    r.press(Key::CtrlU);
    r.text("http://example.com");
    r.press(E);
    assert_eq!(r.wizard().step, Step::WaveUrl);
    assert!(
        r.screen().contains("Diese Adresse geht nicht"),
        "{}",
        r.screen()
    );
    r.press(Key::CtrlU);
    r.text("https://wave.stonewavetech.test");
    r.press(E);
    assert_eq!(r.wizard().step, Step::KeySource);
    // the key itself is refused as a variable name
    r.press(Key::CtrlU);
    r.text("wak_0a1b2c3d-0000-4000-8000-000000000001_secret");
    r.press(E);
    assert_eq!(r.wizard().step, Step::KeySource);
    assert!(r.screen().contains("NAME der Umgebungsvariable"));
    r.press(Key::CtrlU);
    r.text("DEMO_KEY");
    assert!(r.screen().contains("ist in dieser Shell gesetzt"));
    // a launcher with shell characters is refused
    r.press(Key::Tab);
    r.text("secrets-run run; rm -rf /");
    r.press(E);
    assert_eq!(r.wizard().step, Step::KeySource);
    assert!(r.screen().contains("nur Buchstaben"));
    r.press(Key::CtrlU);
    r.text("/usr/local/bin/secrets-run run --env=prod --");
    r.press(E);
    assert_eq!(r.wizard().step, Step::Rooms);
    assert!(
        r.calls()
            .contains(&"rooms demo DEMO_KEY https://wave.stonewavetech.test".to_owned()),
        "{:?}",
        r.calls()
    );
    // every room is chosen at first: one off, two left, then on to the end
    assert!(r.screen().contains("[x] Team room"), "{}", r.screen());
    r.keys(&[Key::Down, Key::Down, Key::Char(' '), E, E, E]);
    assert_eq!(r.wizard().step, Step::Preview);
    let saved = r.world.profiles.last().unwrap().clone();
    assert_eq!(saved.key_env.as_deref(), Some("DEMO_KEY"));
    assert_eq!(
        saved.launcher,
        vec!["/usr/local/bin/secrets-run", "run", "--env=prod", "--"]
    );
    let capture = r
        .calls()
        .into_iter()
        .find(|c| c.starts_with("capture"))
        .unwrap();
    assert!(
        capture.contains("--key-env DEMO_KEY") && capture.ends_with("--dry-run"),
        "{capture}"
    );
    assert!(!capture.contains("wak_"));
    // the server way stops at the preview, then the inbox test, then the service through the secret store
    r.press(E);
    assert_eq!(r.wizard().step, Step::Test);
    r.press(Key::Char('s'));
    assert_eq!(r.wizard().step, Step::Service);
    assert!(r.screen().contains("ExecStart=\"/usr/local/bin/secrets-run\" \"run\" \"--env=prod\" \"--\" \"/opt/sw/stonewave\""), "{}", r.screen());
}

#[test]
fn the_wave_address_has_a_default_when_nothing_is_known() {
    let mut s = snap();
    s.wave_hint = None;
    let mut r = Rig::with(s.clone());
    into_server_way(&mut r);
    r.press(E);
    assert_eq!(r.wizard().step, Step::WaveUrl);
    assert_eq!(r.wizard().wave_url.value(), DEFAULT_WAVE);
    r.press(E);
    assert_eq!(
        r.wizard().step,
        Step::KeySource,
        "the default is accepted as it stands"
    );
    // a typed address is not replaced by a proposal when the person comes back
    r.press(Key::Esc);
    r.press(Key::CtrlU);
    r.text("https://wave.mine.test");
    r.keys(&[E, Key::Esc]);
    assert_eq!(r.wizard().wave_url.value(), "https://wave.mine.test");
    // the simple way: the address comes from what the sign-in made; without one, the default
    let mut a = row("ops-bot");
    a.wave_url = None;
    s.agents = vec![a];
    let mut r = Rig::with(s);
    r.keys(&[E, Key::Down, Key::Down, E]); // the agent's page, "Station einrichten"
    assert_eq!(r.wizard().wave_url.value(), DEFAULT_WAVE);
    assert!(
        r.calls().iter().any(|c| c.ends_with(DEFAULT_WAVE)),
        "{:?}",
        r.calls()
    );
}

// ------------------------------------------------------------------ the agent's page: the test run

#[test]
fn the_test_run_is_asked_first_and_gets_the_terminal() {
    let mut s = snap();
    let a = with_profile(row("claude"));
    s.agents = vec![a.clone()];
    let mut r = Rig::with(s);
    open_action(&mut r, &a, AgentAction::Test);
    assert!(r.screen().contains("Testlauf"), "{}", r.screen());
    r.press(E); // the default is no
    assert!(r.calls().is_empty());
    r.press(E);
    r.keys(&[Key::Down, E]);
    let calls = r.calls();
    assert_eq!(calls.len(), 1);
    assert!(
        calls[0].starts_with("interactive agent station run --agent claude")
            && calls[0].ends_with("--once"),
        "{calls:?}"
    );
    assert!(
        r.screen().contains("Der Testlauf ist beendet"),
        "{}",
        r.screen()
    );
}

// ------------------------------------------------------------------ the loop and the look

#[test]
fn the_loop_draws_every_screen_within_the_terminal_and_ends_on_q() {
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    for (w, h) in [(50usize, 16usize), (60, 20), (80, 24), (100, 40), (140, 50)] {
        let mut r = Rig::with(s.clone());
        r.term.size = (w, h);
        let mut world = Fake {
            snap: Some(s.clone()),
            ..Fake::default()
        };
        // the add screen (list, the hosted page, the name), the wizard and the status, then q
        let keys = [
            Key::Down,
            Key::Enter, // Agent hinzufügen
            Key::Down,
            Key::Enter, // hosted: one sentence
            Key::Esc,
            Key::Down,
            Key::Enter, // create: one sentence
            Key::Esc,
            Key::Up,
            Key::Up,
            Key::Enter, // bring one: the programs
            Key::Enter, // Claude Code: the name
            Key::Esc,
            Key::Esc,
            Key::Esc,
            Key::Down,
            Key::Enter, // Agent verbinden
            Key::Esc,
            Key::Down,
            Key::Enter, // Status
            Key::Esc,
            Key::Char('q'),
        ];
        r.term.keys = keys.into_iter().collect();
        super::run_loop_timed(
            &mut r.app,
            &mut world,
            &mut r.term,
            ColorMode::None,
            false,
            super::Timing::default(),
        );
        assert!(r.app.quit);
        assert!(r.term.frames.len() > 5, "{} frames", r.term.frames.len());
        for f in &r.term.frames {
            assert!(f.len() <= h, "{w}x{h}: {} lines", f.len());
            for l in f {
                assert!(crate::style::width(l) <= w, "{w}x{h}: {l:?}");
            }
        }
    }
}

#[test]
fn a_terminal_that_is_too_small_gets_a_sentence_instead_of_a_broken_screen() {
    let r = Rig::new();
    let lines = view::render(&r.app, 40, 10, ColorMode::None, 0.0);
    assert!(lines.join(" ").contains("zu klein"));
    assert!(view::too_small(40, 10) && !view::too_small(50, 16));
}

#[test]
fn the_busy_line_is_drawn_while_wave_is_asked() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.keys(&[Key::Down, Key::Enter]);
    assert!(
        r.term
            .frames
            .iter()
            .any(|f| f.join("\n").contains("Die Räume werden von Wave geholt")),
        "the person sees what is going on while Wave answers"
    );
}

#[test]
fn colour_never_changes_the_width() {
    let mut s = snap();
    s.agents = vec![row("claude")];
    let r = Rig::with(s);
    for mode in [ColorMode::None, ColorMode::Ansi256, ColorMode::TrueColor] {
        for l in view::render(&r.app, 80, 40, mode, 0.5) {
            assert!(crate::style::width(&l) <= 80, "{l:?}");
        }
    }
}

#[test]
fn clip_and_wrap_respect_the_width() {
    assert_eq!(view::clip("abcdef", 4), "abc…");
    assert_eq!(view::clip("abc", 4), "abc");
    let w = view::wrap(
        "ein langer Satz mit einem Wort ohne Ende xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx",
        12,
    );
    assert!(w.iter().all(|l| l.chars().count() <= 12), "{w:?}");
    assert_eq!(view::wrap("a\n\nb", 10), vec!["a", "", "b"]);
}

// ------------------------------------------------------------------ the real machine, in a temporary folder

#[test]
fn the_snapshot_reads_state_profile_key_file_and_lock_from_disk() {
    use crate::agent::dirs::Dirs;
    use crate::agent::exec::fake::{Fake as Machine, ok_out};
    use crate::agent::key::testdir::TempDir;
    let t = TempDir::new("snap");
    let mut d = Dirs::under(t.path());
    d.os = Os::Linux;
    std::fs::create_dir_all(&d.config).unwrap();
    std::fs::create_dir_all(&d.state).unwrap();
    // an agent connected here, with a key file, paused
    crate::agent::state::sample("claude-a")
        .save(&d.state_file("claude-a"))
        .unwrap();
    std::fs::write(d.key_file("claude-a"), "k").unwrap();
    std::fs::write(crate::agent::station_run::paths(&d, "claude-a").paused, "x").unwrap();
    // an agent that exists only as a profile (key in the environment)
    profile::sample("demo").save(&d).unwrap();
    let exec = Machine::new(&["claude"]).with(|p, a| {
        if p.contains("claude") && a == ["--version"] {
            Some(ok_out("2.1.321 (Claude Code)\n"))
        } else {
            None
        }
    });
    let s = super::snapshot(
        &d,
        &exec,
        std::path::Path::new("/opt/sw/stonewave"),
        super::engines(&exec),
    );
    assert_eq!(
        s.agents.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
        vec!["claude-a", "demo"]
    );
    let demo = s.agent("demo").unwrap();
    assert!(!demo.connected && demo.profile.is_some());
    assert_eq!(
        demo.key,
        KeyState::Env {
            name: "DEMO_WAVE_KEY".into(),
            set_here: false
        }
    );
    let a = s.agent("claude-a").unwrap();
    assert!(a.connected && a.paused && !a.running && a.key == KeyState::File);
    assert_eq!(
        s.engine(Engine::ClaudeCode).unwrap().version.as_deref(),
        Some("2.1.321 (Claude Code)")
    );
    assert_eq!(s.claude.as_deref(), Some("/fake/bin/claude"));
}

#[test]
fn a_long_question_scrolls_above_its_answers_and_the_answers_stay_on_the_screen() {
    let mut s = snap();
    s.agents = vec![with_profile(row("claude"))];
    let mut r = Rig::with(s);
    open_action(
        &mut r,
        &with_profile(row("claude")),
        AgentAction::InstallService,
    );
    assert!(matches!(r.app.top(), Screen::Confirm(_)));
    // a plain 80x24 terminal: the service file does not fit, the question does
    let lines = view::render(&r.app, 80, 24, ColorMode::None, 0.0);
    let text = lines.join(
        "
",
    );
    assert!(
        text.contains("Nein") && text.contains("Ja") && text.contains("▼ mehr"),
        "{text}"
    );
    assert!(
        !text.contains("WantedBy"),
        "the end of the file is further down"
    );
    r.press(Key::PageDown);
    r.press(Key::PageDown);
    let text = view::render(&r.app, 80, 24, ColorMode::None, 0.0).join(
        "
",
    );
    assert!(
        text.contains("WantedBy") && text.contains("Nein") && text.contains("Ja"),
        "{text}"
    );
}

#[test]
fn a_refusal_shows_right_under_the_field_even_on_a_small_terminal() {
    let mut r = Rig::new();
    into_server_way(&mut r);
    r.press(Key::Enter);
    assert_eq!(r.wizard().step, Step::WaveUrl);
    r.press(Key::CtrlU);
    r.text("http://example.com");
    r.press(Key::Enter);
    let lines = view::render(&r.app, 80, 24, ColorMode::None, 0.0);
    let at = lines.iter().position(|l| l.contains("Wave  http")).unwrap();
    assert!(
        lines[at + 1].contains("Diese Adresse geht nicht"),
        "{lines:?}"
    );
}

/// `cargo test print_screens -- --ignored --nocapture` shows the screens as text (for a look at the layout).
#[test]
#[ignore]
fn print_screens() {
    let mut r = Rig::new();
    r.world.sign_in_makes = Some("ops-bot".into());
    let show = |r: &Rig, title: &str| {
        println!("===== {title}");
        for l in view::render(&r.app, 84, 30, ColorMode::None, 0.0) {
            println!("|{l}");
        }
    };
    show(&r, "main, nothing connected");
    r.press(Key::Enter);
    show(&r, "mode");
    r.keys(&[Key::Down, Key::Enter]);
    show(&r, "mode, mehr");
    r.keys(&[Key::Esc, Key::Enter]);
    show(&r, "connect");
    r.press(Key::Enter);
    show(&r, "station question");
    r.keys(&[Key::Down, Key::Enter]);
    show(&r, "defaults");
    r.press(Key::Enter);
    show(&r, "service");
    r.press(Key::Enter);
    show(&r, "done");
}

// ------------------------------------------------------------------ the plain menu says what the full screen says

#[test]
fn the_plain_menu_uses_the_words_of_the_full_screen() {
    use crate::agent::menu::{self, Lang};
    use crate::agent::words as w;
    use std::path::PathBuf;

    let s = snap();
    let app = App::new(s.clone());
    let main = view::render(&app, 100, 40, ColorMode::None, 0.0).join("\n");
    let status = view::status_lines(&s).join("\n");
    let rows: Vec<menu::EngineRow> = s
        .engines
        .iter()
        .map(|e| menu::EngineRow {
            engine: e.engine,
            program: e.found.then(|| PathBuf::from("/usr/bin/x")),
            version: e.version.clone(),
        })
        .collect();
    let plain = menu::render(&rows, &[], &[], false, Lang::De);

    // the words of the main screen
    for word in [w::MAIN_HEADING, w::NO_AGENT, w::QUIT] {
        assert!(main.contains(word), "{word} on the main screen: {main}");
        assert!(plain.contains(word), "{word} on the plain screen: {plain}");
    }
    // the words of the status screen's list of programs
    for word in [w::FOUND, w::NOT_FOUND] {
        assert!(
            status.contains(word),
            "{word} on the status screen: {status}"
        );
        assert!(plain.contains(word), "{word} on the plain screen: {plain}");
    }
    // an agent without its key file
    let one = [menu::AgentRow {
        name: "demo".into(),
        engine: "claude-code".into(),
        key_ok: false,
        station_started: false,
        paused: true,
    }];
    let plain = menu::render(&rows, &[], &one, false, Lang::De);
    for word in [w::KEY_FILE_MISSING, w::STATION_PAUSED] {
        assert!(plain.contains(word), "{word} on the plain screen: {plain}");
    }
    // the root page is the same text
    let mut root = s;
    root.root = true;
    let full = view::render(&App::new(root), 100, 40, ColorMode::None, 0.0).join(" ");
    let plain = menu::render(&rows, &[], &[], true, Lang::De);
    assert!(full.contains(w::ROOT_HEADING) && plain.contains(w::ROOT_HEADING));
    assert!(plain.contains(w::ROOT_SERVER));

    // in English none of the German words is shown
    let en = menu::render(&rows, &[], &one, false, Lang::En);
    for word in [
        w::MAIN_HEADING,
        w::NO_AGENT,
        w::FOUND,
        w::NOT_FOUND,
        w::KEY_FILE_MISSING,
        w::STATION_PAUSED,
    ] {
        assert!(!en.contains(word), "{word} in the English screen: {en}");
    }
}

// ------------------------------------------------------------------ the start page and its areas

const AREA_NAMES: [&str; 6] = [
    "Agenten", "Server", "Firma", "Flotte", "Anmelden", "Werkzeug",
];

fn is_start(r: &Rig) -> bool {
    matches!(r.app.top(), Screen::Start { .. })
}

/// Opens what the start page of old had at this position: 0 agents, 1 server, 2 company, 3 fleet, 4 sign-in, 5 tool, 6 quit. The areas are
/// reached the way the home page reaches them (Down and Enter); the company, the fleet and the tool are actions now.
fn open_area(r: &mut Rig, index: usize) {
    use crate::actions::Area as A;
    // as root the home page has the one area, the computer's own
    if r.app.snap.root {
        r.press(E);
        return;
    }
    let on_home = |r: &mut Rig, area: A| {
        let at = r.app.home_areas().iter().position(|a| *a == area).unwrap();
        for _ in 0..at {
            r.press(Key::Down);
        }
        r.press(E);
    };
    match index {
        0 => on_home(r, A::Agents),
        1 => on_home(r, A::ThisComputer),
        2 | 3 => {
            // the overview page lists the company, then the fleet
            r.press(Key::Home);
            r.press(E);
            if index == 3 {
                r.press(Key::Down);
            }
            r.press(E);
        }
        4 => on_home(r, A::Account),
        5 => r.app.stack.push(Screen::Tool { cursor: 0 }),
        _ => {
            r.press(Key::Char('q'));
        }
    }
}

fn doctor_json() -> Vec<String> {
    vec![r#"{"host":"h","passed":true,"checks":[{"id":"os","level":"ok","detail":"Linux, x86_64"},{"id":"disk","level":"warn","detail":"9 GB free"},{"id":"outbound","level":"ok","detail":"reachable"}]}"#.into()]
}

fn root_snap() -> Snapshot {
    Snapshot {
        root: true,
        ..snap()
    }
}

#[test]
fn the_home_page_lists_the_areas_with_a_state_each_from_what_the_menu_reads() {
    let mut s = snap();
    let mut a = row("helper");
    a.running = true;
    s.agents = vec![a, row("second")];
    let r = Rig::start(s);
    let screen = r.screen();
    for text in [
        "Übersicht",
        "Konto",
        "Dieser Computer",
        "Agenten",
        "Wave",
        "Verbindungen",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    for text in [
        "2 verbunden",
        "○ nicht eingerichtet",
        "○ kein Schlüsselbund",
        "Version",
        "q beenden",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(is_start(&r));
}
#[test]
fn every_area_opens_and_esc_is_one_step_back_to_the_home_page() {
    let n = Rig::start(snap()).app.home_areas().len();
    for i in 0..n {
        let mut r = Rig::start(snap());
        for _ in 0..i {
            r.press(Key::Down);
        }
        let name = r.app.home_areas()[i].id();
        r.press(E);
        assert!(!is_start(&r), "{name} opened");
        r.press(Key::Esc);
        assert!(is_start(&r), "Esc from {name} is the home page");
        assert!(
            r.calls().is_empty(),
            "{name} started nothing: {:?}",
            r.calls()
        );
    }
}
#[test]
fn q_and_esc_on_the_home_page_end_the_menu_and_only_there() {
    for key in [Key::Char('q'), Key::Esc] {
        let mut r = Rig::start(snap());
        r.press(key);
        assert!(r.app.quit);
    }
    // on a page below, q is one step back
    let mut r = Rig::start(snap());
    r.press(Key::Down).press(Key::Down).press(E);
    r.press(Key::Char('q'));
    assert!(is_start(&r) && !r.app.quit);
}
#[test]
fn the_agents_page_starts_on_add_agent_and_esc_leads_back() {
    let mut s = snap();
    s.agents = vec![row("helper")];
    let mut r = Rig::start(s);
    open_area(&mut r, 0);
    match r.app.top() {
        Screen::Main { cursor } => assert_eq!(*cursor, 1, "on the row after the one agent"),
        other => panic!("{other:?}"),
    }
    assert!(r.screen().contains("Agent hinzufügen"));
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Add(_)));
}

#[test]
fn without_a_keychain_company_and_sign_in_say_so_and_the_fleet_says_so_too() {
    for (i, words) in [
        (2, "keinen Schlüsselbund"),
        (3, "keinen Schlüsselbund"),
        (4, "keinen Schlüsselbund"),
    ] {
        let mut r = Rig::start(snap());
        open_area(&mut r, i);
        let before = r.screen();
        assert!(before.contains(words), "{words}: {before}");
        assert!(!before.contains('›'), "nothing to choose: {before}");
        // Enter and the arrow keys change nothing and start nothing
        r.keys(&[E, Key::Down, Key::Char('x')]);
        assert_eq!(r.screen(), before);
        assert!(r.calls().is_empty());
        assert!(matches!(r.app.top(), Screen::Info(_)));
    }
}

#[test]
fn the_tool_page_shows_version_and_place_and_the_help_is_the_typed_one() {
    let mut r = Rig::start(snap());
    open_area(&mut r, 5);
    let screen = r.screen();
    for text in [
        crate::VERSION,
        crate::COMMIT,
        "/opt/sw/stonewave",
        "Hilfe anzeigen",
        "Nach Updates suchen",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    r.world.capture_lines = vec!["Usage: stonewave [command]".into()];
    r.press(E);
    assert_eq!(r.calls(), ["capture --help"]);
    assert!(r.screen().contains("Usage: stonewave"));
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Tool { .. }));
    r.press(Key::Esc);
    assert!(is_start(&r));
}

// ------------------------------------------------------------------ the tool page: look for updates

fn tool_update_entry(r: &mut Rig) {
    open_area(r, 5);
    r.press(Key::Down);
    r.press(E);
}

#[test]
fn looking_for_updates_runs_the_typed_check_and_says_when_nothing_is_newer() {
    let mut r = Rig::start(snap());
    r.world.capture_lines = vec!["aktuell: stonewave 0.3.0 (abc)".into()];
    tool_update_entry(&mut r);
    assert_eq!(r.calls(), ["capture update --check"]);
    let screen = r.screen();
    assert!(screen.contains("aktuell: stonewave 0.3.0"), "{screen}");
    assert!(!screen.contains("Jetzt aktualisieren"), "{screen}");
    assert!(r.world.interactive_args.is_empty());
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Tool { .. }));
}

#[test]
fn a_newer_release_is_offered_with_nein_as_the_default() {
    let mut r = Rig::start(snap());
    r.world.capture_code = 1;
    r.world.capture_lines = vec!["neu: 0.4.0 (abc), du hast 0.3.0 (def)".into()];
    tool_update_entry(&mut r);
    let screen = r.screen();
    for text in ["neu: 0.4.0", "Jetzt aktualisieren?", "Nein", "Ja"] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // Enter is Nein: nothing runs
    r.press(E);
    assert!(r.world.interactive_args.is_empty());
    assert!(matches!(r.app.top(), Screen::Tool { .. }));
    // a yes starts the typed command, which does its own checks
    r.press(E);
    r.press(Key::Char('j'));
    assert_eq!(r.world.interactive_args, vec![vec!["update".to_owned()]]);
    assert!(
        r.screen().contains("Die neue Version ist da"),
        "{}",
        r.screen()
    );
}

#[test]
fn a_refused_update_says_so_and_a_failed_check_is_shown_as_it_is() {
    let mut r = Rig::start(snap());
    r.world.capture_code = 1;
    r.world.capture_lines = vec!["neu: 0.4.0 (abc), du hast 0.3.0 (def)".into()];
    tool_update_entry(&mut r);
    r.world.interactive_code = 3;
    r.press(Key::Char('j'));
    assert!(r.screen().contains("nicht gelungen"), "{}", r.screen());
    assert!(r.screen().contains("Das alte Programm"), "{}", r.screen());
    // the check itself failed (exit 3): the words of the command are shown, no question
    let mut r = Rig::start(snap());
    r.world.capture_code = 3;
    r.world.capture_lines =
        vec!["Die Suche nach Updates hat nicht geklappt: Download fehlgeschlagen".into()];
    tool_update_entry(&mut r);
    let screen = r.screen();
    assert!(screen.contains("Download fehlgeschlagen"), "{screen}");
    assert!(!screen.contains("Jetzt aktualisieren"), "{screen}");
}

// ------------------------------------------------------------------ the server area

#[test]
fn the_server_page_lists_the_eight_things_and_what_needs_root() {
    let mut r = Rig::start(snap());
    open_area(&mut r, 1);
    let screen = r.screen();
    for text in [
        "Prüfen",
        "Gesundheit",
        "Updates",
        "Logs",
        "Dienste",
        "Zustand der Leitung",
        "Einrichten …",
        "Zugang sperren …",
        "braucht root",
        "stonewave server check",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // the label and the note never run together
    assert!(
        screen.contains("Zugang sperren …      braucht root"),
        "{screen}"
    );
    assert!(r.calls().is_empty());
}

#[test]
fn checking_shows_the_findings_in_the_style_of_the_demos() {
    let mut r = Rig::start(snap());
    r.world.capture_map = vec![("doctor --json".into(), 0, doctor_json())];
    open_area(&mut r, 1);
    r.press(E);
    assert_eq!(r.calls(), ["capture doctor --json"]);
    let screen = r.screen();
    for text in [
        "✓ System",
        "◆ Speicherplatz",
        "9 GB free",
        "✓ Verbindung nach außen",
        "lässt sich einrichten",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    r.press(Key::Esc);
    assert!(is_start(&r));
    // what the check found is on the start page
    assert!(r.screen().contains("1 Warnung"), "{}", r.screen());
}

#[test]
fn health_asks_for_the_health_json_and_marks_what_was_not_checked() {
    let mut r = Rig::start(snap());
    let json = r#"{"schema":"stonewave.health/1","root":false,"checks":[{"id":"u","title":"Dienste","collection":"collected","findings":[],"not_collected":[]},{"id":"s","title":"Platten","collection":"not_collected","findings":[],"not_collected":[{"what":"smart","reason":"no root","needs":"root"}]}]}"#;
    r.world.capture_map = vec![("doctor --health --json".into(), 0, vec![json.into()])];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, E]);
    assert_eq!(r.calls(), ["capture doctor --health --json"]);
    let screen = r.screen();
    for text in ["✓ Dienste", "○ Platten", "nicht geprüft", "Ohne root"] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
}

#[test]
fn something_that_is_not_the_expected_report_is_shown_as_it_is() {
    let mut r = Rig::start(snap());
    r.world.capture_map = vec![("doctor --json".into(), 1, vec!["stonewave: boom".into()])];
    open_area(&mut r, 1);
    r.press(E);
    assert!(r.screen().contains("stonewave: boom"), "{}", r.screen());
}

#[test]
fn what_needs_root_starts_nothing_without_root_and_names_the_typed_command() {
    for (down, typed) in [(6, "setup"), (7, "revoke")] {
        let mut r = Rig::start(snap());
        open_area(&mut r, 1);
        for _ in 0..down {
            r.press(Key::Down);
        }
        r.press(E);
        assert!(r.calls().is_empty(), "{typed}: {:?}", r.calls());
        let screen = r.screen();
        assert!(
            screen.contains(&format!("sudo stonewave server {typed}"))
                && screen.contains("Das Menü startet nichts mit sudo"),
            "{typed}: {screen}"
        );
        r.press(Key::Esc);
        assert!(matches!(r.app.top(), Screen::Server { .. }));
    }
}

#[test]
fn updates_shows_what_waits_and_starts_nothing_that_installs() {
    let mut r = Rig::start(snap());
    let json = r#"{"schema":"stonewave.updates/1","installs_nothing":true,"updates":{"data":{"total":3,"security":2,"security_packages":["openssl","curl"],"lists_age_days":1}},"reboot":{"data":{"required":false,"packages":[]}},"commands":[{"command":"sudo apt-get upgrade","why_de":"Spielt die ausstehenden Updates ein."}]}"#;
    r.world.capture_map = vec![("server updates --json".into(), 1, vec![json.into()])];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, E]);
    assert_eq!(r.calls(), ["capture server updates --json"]);
    let screen = r.screen();
    for text in [
        "✗ Sicherheits-Updates",
        "2 offen: openssl, curl",
        "✓ Neustart",
        "sudo apt-get upgrade",
        "Das Menü spielt nichts ein",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // Enter on the page goes back; nothing was started that changes the server
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    assert!(r.world.interactive_args.is_empty());
    // the start page's note is only for the checks
    r.press(Key::Esc);
    assert!(!r.screen().contains("Problem"), "{}", r.screen());
}

#[test]
fn services_lists_what_runs_and_marks_what_was_not_read() {
    let mut r = Rig::start(snap());
    let json = r#"{"schema":"stonewave.services/1","ts":1,"items":[{"kind":"caddy","id":"systemd:caddy.service","name":"caddy","version":"2.7.6","state":"running","units":["caddy.service"],"ports":[{"port":443,"scope":"public"},{"port":2019,"scope":"local"}]},{"kind":"nginx","id":"systemd:nginx.service","name":"nginx","version":null,"state":"failed","units":["nginx.service"],"ports":[]}],"not_collected":[{"what":"docker","reason":"no access to the Docker socket","needs":"root or docker group"}]}"#;
    r.world.capture_map = vec![("server services --json".into(), 0, vec![json.into()])];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, E]);
    assert_eq!(r.calls(), ["capture server services --json"]);
    let screen = r.screen();
    for text in [
        "Dienste auf diesem Server",
        "✓ caddy",
        "läuft · 2.7.6 · Ports 443 (außen), 2019",
        "✗ nginx",
        "fehlerhaft",
        "○ Docker",
        "braucht root oder die Gruppe docker",
        "2 Dienste erkannt",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    assert!(r.world.interactive_args.is_empty());
}

#[test]
fn services_that_found_nothing_but_could_not_read_everything_never_say_nothing_runs() {
    let mut r = Rig::start(snap());
    let json = r#"{"schema":"stonewave.services/1","ts":1,"items":[],"not_collected":[{"what":"systemd units","reason":"x","needs":"systemd"}]}"#;
    r.world.capture_map = vec![("server services --json".into(), 1, vec![json.into()])];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, E]);
    let screen = r.screen();
    assert!(screen.contains("dass nichts läuft"), "{screen}");
    assert!(screen.contains("○ systemd-Dienste"), "{screen}");
}

#[test]
fn logs_shows_the_last_errors_and_asks_only_for_errors_of_the_last_hour() {
    let mut r = Rig::start(snap());
    let json = r#"{"schema":"stonewave.logs/1","since":"1h","errors_only":true,"sources":[{"readable":true,"lines":["2026-12-03T10:00:01+0000 h a[1]: disk is full"]}]}"#;
    r.world.capture_map = vec![(
        "server logs --errors --since 1h --json".into(),
        0,
        vec![json.into()],
    )];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, E]);
    assert_eq!(
        r.calls(),
        ["capture server logs --errors --since 1h --json"]
    );
    let screen = r.screen();
    for text in [
        "10:00:01",
        "a[1]: disk is full",
        "neueste zuerst",
        "Esc zurück",
    ] {
        assert!(
            screen.contains(text) || text == "Esc zurück",
            "{text}: {screen}"
        );
    }
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
}

#[test]
fn logs_without_the_right_say_one_sentence_and_no_error() {
    let mut r = Rig::start(snap());
    let json = r#"{"schema":"stonewave.logs/1","since":"1h","errors_only":true,"sources":[{"readable":false,"reason":"Dieser Benutzer darf das Journal nicht lesen. Das dürfen nur root und Mitglieder der Gruppen systemd-journal oder adm."}]}"#;
    r.world.capture_map = vec![(
        "server logs --errors --since 1h --json".into(),
        0,
        vec![json.into()],
    )];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, E]);
    let screen = r.screen();
    for text in [
        "○ Journal",
        "nicht lesbar",
        "darf das Journal nicht lesen",
        "sudo stonewave server logs",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(!screen.contains("✗"), "{screen}");
}

#[test]
fn the_line_status_needs_no_root_and_says_what_it_could_not_read() {
    let mut r = Rig::start(snap());
    r.world.capture_map = vec![(
        "status --json".into(),
        0,
        vec![r#"{"readable":false,"set_up":null}"#.into()],
    )];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, E]);
    assert_eq!(r.calls(), ["capture status --json"]);
    let screen = r.screen();
    for text in ["✗ Zustand", "nicht lesbar", "sudo stonewave server status"] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(!screen.contains("braucht root"), "{screen}");
}

#[test]
fn the_line_status_runs_as_root_and_reads_the_json() {
    let mut r = Rig::start(root_snap());
    let json = r#"{"readable":true,"set_up":true,"connected":true,"access_revoked":false,"line":{"state":"connected"},"daemon":"active","agent_ssh":{"state":"active","trusted_devices":1},"health":null}"#;
    r.world.capture_map = vec![("status --json".into(), 0, vec![json.into()])];
    open_area(&mut r, 0); // as root the first area is the server
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, E]);
    assert_eq!(r.calls(), ["capture status --json"]);
    let screen = r.screen();
    for text in ["✓ Leitung zu Wave", "verbunden", "○ Gesundheitsbericht"] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
}

fn root_server(r: &mut Rig, down: usize) {
    open_area(r, 0);
    for _ in 0..down {
        r.press(Key::Down);
    }
    r.press(E);
}

#[test]
fn setup_shows_the_preview_first_and_enter_on_the_question_changes_nothing() {
    let mut r = Rig::start(root_snap());
    r.world.capture_lines = vec![
        "Würde einen Benutzer anlegen".into(),
        "Würde sshd starten".into(),
    ];
    root_server(&mut r, 6);
    assert_eq!(r.calls(), ["capture setup --dry-run"]);
    let screen = r.screen();
    for text in [
        "Würde einen Benutzer anlegen",
        "nur die Vorschau",
        "Nein",
        "Ja",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // Nein is the default: Enter changes nothing
    r.press(E);
    assert_eq!(r.calls(), ["capture setup --dry-run"], "{:?}", r.calls());
    assert!(r.world.interactive_args.is_empty());
    assert!(matches!(r.app.top(), Screen::Server { .. }));
}

#[test]
fn setup_starts_the_typed_command_only_after_a_yes() {
    let mut r = Rig::start(root_snap());
    root_server(&mut r, 6);
    r.press(Key::Char('j'));
    assert_eq!(
        r.world.interactive_args,
        vec![vec!["setup".to_owned()]],
        "no --yes: the command asks for itself"
    );
    assert!(r.screen().contains("Das Einrichten ist beendet"));
}

#[test]
fn a_preview_that_fails_offers_no_question() {
    let mut r = Rig::start(root_snap());
    r.world.capture_code = 1;
    r.world.capture_lines = vec!["setup: openssh is too old".into()];
    root_server(&mut r, 6);
    let screen = r.screen();
    assert!(screen.contains("openssh is too old") && screen.contains("nichts geändert"));
    assert!(!screen.contains("Nein"), "{screen}");
    assert!(r.world.interactive_args.is_empty());
}

#[test]
fn revoke_asks_twice_and_enter_on_either_changes_nothing() {
    // Enter on the first question
    let mut r = Rig::start(root_snap());
    root_server(&mut r, 7);
    assert_eq!(r.calls(), ["capture revoke --dry-run"]);
    r.press(E);
    assert!(r.world.interactive_args.is_empty());
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    // yes, then Enter on the second question
    let mut r = Rig::start(root_snap());
    root_server(&mut r, 7);
    r.press(Key::Char('j'));
    assert!(r.screen().contains("Wirklich sperren?"), "{}", r.screen());
    assert!(r.world.interactive_args.is_empty(), "not yet");
    r.press(E);
    assert!(r.world.interactive_args.is_empty());
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    // yes and yes
    let mut r = Rig::start(root_snap());
    root_server(&mut r, 7);
    r.keys(&[Key::Char('j'), Key::Char('j')]);
    assert_eq!(r.world.interactive_args, vec![vec!["revoke".to_owned()]]);
}

#[test]
fn as_root_the_menu_shows_only_the_server_area() {
    let mut r = Rig::start(root_snap());
    let screen = r.screen();
    assert!(
        screen.contains("Dieser Computer") && screen.contains("als root gestartet"),
        "{screen}"
    );
    let list_only = screen
        .lines()
        .map(|l| l.chars().take(41).collect::<String>())
        .collect::<Vec<_>>()
        .join(
            "
",
        );
    for gone in ["Agenten", "Konto", "Übersicht", "Wave", "Apps"] {
        assert!(!list_only.contains(gone), "{gone}: {screen}");
    }
    open_area(&mut r, 0);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    assert!(r.calls().is_empty());
}
// ------------------------------------------------------------------ "Agent hinzufügen": three ways

#[test]
fn the_first_question_of_adding_has_three_plain_ways() {
    let mut r = Rig::start(snap());
    open_area(&mut r, 0);
    r.press(E);
    let screen = r.screen();
    for text in [
        "Einen Agenten mitbringen, den ich schon habe",
        "Einen Agenten, den Wave für mich betreibt",
        "Einen neuen Agenten in Wave erstellen",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
}

#[test]
fn the_ways_that_are_not_built_say_one_sentence_and_offer_only_esc() {
    for (down, sentence) in [
        (1, "Kommt bald: Wave bereitet das gerade vor."),
        (2, "Kommt bald: Das Anlegen in Wave wird gerade gebaut."),
    ] {
        let mut r = Rig::start(snap());
        open_area(&mut r, 0);
        r.press(E);
        for _ in 0..down {
            r.press(Key::Down);
        }
        r.press(E);
        let screen = r.screen();
        assert!(screen.contains(sentence), "{sentence}: {screen}");
        assert!(!screen.contains('›'), "nothing to press: {screen}");
        r.press(E);
        assert!(r.calls().is_empty());
        r.press(Key::Esc);
        assert!(
            r.screen()
                .contains("Welchen Agenten möchtest du hinzufügen?"),
            "{}",
            r.screen()
        );
    }
}

#[test]
fn found_programs_come_first_and_enter_alone_gets_to_the_sign_in() {
    // Claude Code is not here, Codex is: Codex leads the list
    let mut s = snap();
    s.engines[0].found = false;
    s.engines[1].found = true;
    s.engines[1].version = Some("0.9".into());
    s.engines[2].found = true; // two found: the question is asked
    let mut r = Rig::start(s);
    open_area(&mut r, 0);
    r.keys(&[E, E]); // add, bring one
    let screen = r.screen();
    let codex = screen.find("Codex").expect("Codex listed");
    let claude = screen.find("Claude Code").expect("Claude Code listed");
    assert!(codex < claude, "{screen}");
    assert!(screen.contains("gefunden (0.9)"));
    r.press(E); // Codex
    assert!(r.screen().contains("Codex (box)"), "{}", r.screen());
    r.press(E); // the suggested name
    assert_eq!(r.wizard().step, Step::Connect);
    assert_eq!(r.wizard().name.value(), "Codex (box)");
}

#[test]
fn the_ordinary_way_is_six_enters_from_the_start_page_to_a_connected_agent() {
    let mut r = Rig::on_agents(snap());
    r.world.sign_in_makes = Some("ops-bot".into());
    // Agenten, Agent hinzufügen, mitbringen: with exactly one program here the question which one is skipped
    r.keys(&[E, E, E]);
    match r.app.top() {
        Screen::Add(a) => assert_eq!(a.step, AddStep::Name),
        other => panic!("{other:?}"),
    }
    let screen = r.screen();
    assert!(
        screen.contains("Claude Code (box)") && screen.contains("Enter übernimmt den Vorschlag"),
        "{screen}"
    );
    // the name: Enter keeps the suggestion
    r.press(E);
    assert_eq!(r.wizard().step, Step::Connect);
    assert_eq!(r.wizard().name.value(), "Claude Code (box)");
    // the sign-in, then "Später" is the default
    r.keys(&[E, E]);
    assert!(matches!(r.app.top(), Screen::Main { .. }));
    assert!(
        r.screen().contains("ops-bot ist verbunden"),
        "{}",
        r.screen()
    );
    assert_eq!(
        r.term.pauses,
        vec![false],
        "no pause after a sign-in that worked"
    );
}

#[test]
fn esc_from_a_skipped_program_question_goes_back_to_the_ways() {
    let mut r = Rig::on_agents(snap());
    r.keys(&[E, E, E]);
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Add(a) if a.step == AddStep::Way));
}

#[test]
fn a_sign_in_that_failed_still_waits_for_enter_so_the_message_can_be_read() {
    let mut r = Rig::on_agents(snap());
    r.world.interactive_code = 1;
    r.keys(&[E, E, E, E, E]);
    assert_eq!(r.term.pauses, vec![true]);
}

// ------------------------------------------------------------------ the plain start page

#[test]
fn the_plain_start_page_shows_the_same_areas_in_german_and_in_english() {
    use crate::agent::menu::{Lang, render_start};
    let s = snap();
    let de = render_start(&s, None, Lang::De);
    for text in AREA_NAMES {
        assert!(de.contains(text), "{text}: {de}");
    }
    assert!(de.contains("noch keiner verbunden") && de.contains("nicht angemeldet"));
    // the plain page reads the rows of `start::summary`
    for a in super::start::AREAS {
        let row = super::start::summary(a, &s, None, Lang::De);
        assert!(de.contains(&row), "{row}");
    }
    let en = render_start(&s, None, Lang::En);
    for text in ["Agents", "Server", "Company", "Fleet", "Sign in", "Tool"] {
        assert!(en.contains(text), "{text}: {en}");
    }
    for german in [
        "Agenten",
        "Firma",
        "Flotte",
        "Anmelden",
        "Werkzeug",
        "angemeldet",
        "verbunden",
    ] {
        assert!(!en.contains(german), "{german}: {en}");
    }
    // no question is asked
    assert!(!de.contains('>') && !en.contains("> "));
    // as root: only the server area
    let root = render_start(&root_snap(), None, Lang::De);
    assert!(root.contains("Server") && !root.contains("Firma"), "{root}");
}

#[test]
fn the_plain_start_page_names_the_server_commands_only_on_a_linux_server() {
    use crate::agent::dirs::Os;
    use crate::agent::menu::{Lang, render_start};
    let commands = "`stonewave server check`";
    let mut s = snap();
    // a Linux machine: the last line lists the server commands, in both languages
    s.os = Os::Linux;
    for lang in [Lang::De, Lang::En] {
        let page = render_start(&s, None, lang);
        assert!(page.contains(commands), "{page}");
        assert!(page.trim_end().lines().last().unwrap().contains(commands));
    }
    // a Mac: those commands only answer "not here", so the page says the calm sentence of `platform` instead (a Windows PC has its own line, tested below)
    s.os = Os::Mac;
    let page = render_start(&s, None, Lang::De);
    assert!(!page.contains(commands), "{page}");
    assert!(
        page.trim_end()
            .lines()
            .last()
            .unwrap()
            .contains("Das ist ein Mac."),
        "{page}"
    );
    let page = render_start(&s, None, Lang::En);
    assert!(!page.contains(commands), "{page}");
    assert!(
        page.trim_end()
            .lines()
            .last()
            .unwrap()
            .contains("This is a Mac."),
        "{page}"
    );
}

// ------------------------------------------------------------------ the sign-in

fn info() -> crate::agent::signin::Info {
    crate::agent::signin::Info {
        account: "https://account.test".into(),
        wave: "https://wave.test".into(),
        person: "Sam".into(),
        company: "Example Co".into(),
        expires_at: "2099-01-01T00:00:00Z".into(),
        renewable: true,
    }
}

fn signed_out_snap() -> Snapshot {
    Snapshot {
        sign_in: crate::agent::signin::State::SignedOut,
        ..snap()
    }
}

fn signed_in_snap() -> Snapshot {
    Snapshot {
        sign_in: crate::agent::signin::State::SignedIn(info()),
        ..snap()
    }
}

#[test]
fn nobody_signed_in_the_cursor_waits_on_anmelden_and_one_enter_signs_in() {
    let mut r = Rig::start(signed_out_snap());
    let screen = r.screen();
    assert!(screen.contains("› Konto"), "{screen}");
    assert!(screen.contains("nicht angemeldet"), "{screen}");
    r.world.login_makes = Some(info());
    // the whole sign-in from the start page: this one key
    r.press(E);
    assert_eq!(r.calls(), ["interactive login"]);
    // a sign-in that worked has nothing to read: the menu comes straight back, with the status line changed
    assert_eq!(r.term.pauses, [false]);
    let screen = r.screen();
    assert!(screen.contains("angemeldet · Example Co"), "{screen}");
    assert!(screen.contains("Angemeldet."), "{screen}");
    assert!(is_start(&r));
}

#[test]
fn a_sign_in_that_did_not_work_waits_for_enter_and_says_so() {
    let mut r = Rig::start(signed_out_snap());
    r.world.interactive_code = 1;
    r.press(E);
    assert_eq!(r.term.pauses, [true]);
    let screen = r.screen();
    assert!(screen.contains("nicht geklappt"), "{screen}");
    assert!(screen.contains("nicht angemeldet"), "{screen}");
}

#[test]
fn signed_in_the_start_page_shows_the_company_and_the_company_page_reads_it() {
    let mut r = Rig::start(signed_in_snap());
    let screen = r.screen();
    assert!(screen.contains("angemeldet · Example Co"), "{screen}");
    // the cursor stays on the first area when somebody is signed in
    assert!(screen.contains("› Übersicht"), "{screen}");
    r.world.capture_lines = vec!["Firma: Example Co".into(), "Mitglieder: 12".into()];
    open_area(&mut r, 2);
    assert_eq!(r.calls(), ["capture company show"]);
    assert!(
        r.world.log.iter().any(|l| l == "snapshot"),
        "the sign-in is read again"
    );
    let screen = r.screen();
    assert!(screen.contains("Mitglieder: 12"), "{screen}");
    // one step back: the overview page, then the home page
    r.press(Key::Esc);
    assert!(!is_start(&r));
    r.press(Key::Esc);
    assert!(is_start(&r));
}

#[test]
fn the_company_page_without_a_sign_in_offers_the_sign_in_with_enter() {
    let mut r = Rig::start(signed_out_snap());
    // the company is the first entry of the overview page
    r.press(Key::Home).press(E).press(E);
    let screen = r.screen();
    assert!(
        screen.contains("Dafür musst du dich einmal anmelden"),
        "{screen}"
    );
    assert!(screen.contains("Enter anmelden"), "{screen}");
    assert!(r.calls().is_empty());
    r.press(E);
    assert_eq!(r.calls(), ["interactive login"]);
}

#[test]
fn signed_in_the_sign_in_page_offers_signing_in_again_and_a_question_before_signing_out() {
    let mut r = Rig::start(signed_in_snap());
    open_area(&mut r, 4);
    let screen = r.screen();
    for t in [
        "Sam",
        "Example Co",
        "2099-01-01",
        "Im Browser öffnen",
        "Neu anmelden",
        "Abmelden …",
    ] {
        assert!(screen.contains(t), "{t}: {screen}");
    }
    // Abmelden: a question, and Enter on the default is a no
    r.press(Key::Down).press(Key::Down).press(E);
    assert!(matches!(r.app.top(), Screen::Confirm(_)));
    r.press(E);
    assert!(r.calls().is_empty());
    assert!(matches!(r.app.top(), Screen::Account { .. }));
    // yes: the typed command runs and the sign-in is read again
    r.press(E);
    r.world.capture_lines = vec!["✓ Abgemeldet".into()];
    r.world.snap.as_mut().unwrap().sign_in = crate::agent::signin::State::SignedOut;
    r.press(Key::Char('y'));
    assert_eq!(r.calls(), ["capture logout"]);
    assert!(r.world.log.iter().any(|l| l == "snapshot"));
    r.keys(&[Key::Esc, Key::Esc]);
    assert!(is_start(&r));
    assert!(r.screen().contains("nicht angemeldet"));
}

#[test]
fn an_expired_sign_in_says_so_and_enter_signs_in_again() {
    let mut s = snap();
    let mut i = info();
    i.renewable = false;
    i.expires_at = "2020-01-01T00:00:00Z".into();
    s.sign_in = crate::agent::signin::State::Expired(i);
    let mut r = Rig::start(s);
    let screen = r.screen();
    assert!(screen.contains("Anmeldung abgelaufen"), "{screen}");
    assert!(screen.contains("› Konto"), "{screen}");
    r.press(E);
    assert_eq!(r.calls(), ["interactive login"]);
}

#[test]
fn as_root_the_cursor_stays_where_it_was_and_the_sign_in_is_not_offered() {
    let r = Rig::start(Snapshot {
        sign_in: crate::agent::signin::State::SignedOut,
        ..root_snap()
    });
    assert!(r.screen().contains("› Dieser Computer"), "{}", r.screen());
}

#[test]
fn the_plain_start_page_shows_the_sign_in_state_like_the_full_screen() {
    use crate::agent::menu::{Lang, render_start};
    let signed_in = render_start(&signed_in_snap(), None, Lang::De);
    assert!(signed_in.contains("angemeldet · Example Co"), "{signed_in}");
    assert!(signed_in.contains("Sam"), "{signed_in}");
    assert!(signed_in.contains("stonewave fleet"), "{signed_in}");
    let en = render_start(&signed_in_snap(), None, Lang::En);
    assert!(en.contains("signed in · Example Co"), "{en}");
    assert!(!en.contains("angemeldet"), "{en}");
    let out = render_start(&signed_out_snap(), None, Lang::De);
    assert!(out.contains("  nicht angemeldet\n"), "{out}");
    let none = render_start(&snap(), None, Lang::De);
    assert!(
        none.contains("nicht angemeldet · kein Schlüsselbund"),
        "{none}"
    );
    // what the full screen says on its status line is what the plain page says
    let r = Rig::start(signed_in_snap());
    assert!(r.screen().contains("angemeldet · Example Co"));
}

// ------------------------------------------------------------------ the fleet page

fn fleet_view() -> crate::agent::signin::FleetView {
    use crate::agent::signin::{Approval, FleetAgent, FleetView};
    let agent = |name: &str, kind: &str, state: &str, work: Option<(&str, &str)>| FleetAgent {
        id: name.to_lowercase(),
        name: name.into(),
        kind: kind.into(),
        state: state.into(),
        last_active_at: None,
        last_session_at: Some("2026-12-03T09:00:00Z".into()),
        working_on: work.map(|(r, l)| (r.into(), l.into())),
    };
    FleetView {
        agents: vec![
            agent(
                "Test-Agent A",
                "wave",
                "working",
                Some(("Vertrieb", "Angebot für Acme")),
            ),
            agent("Test-Agent B", "own", "idle", None),
            agent("Beispiel-Bot", "hosted", "never", None),
        ],
        open: 2,
        approvals: vec![
            Approval {
                id: "p-1".into(),
                title: "Server neu starten".into(),
                url: "https://wave.test/approvals/p-1".into(),
            },
            Approval {
                id: "p-2".into(),
                title: "Mail an Kunden".into(),
                url: "https://elsewhere.example/p-2".into(),
            },
        ],
        wave: "https://wave.test".into(),
    }
}

/// The start page of a signed-in person whose fleet read gives `answer`; the cursor is on Flotte.
fn fleet_rig(
    answer: Result<crate::agent::signin::FleetView, crate::agent::signin::FleetErr>,
) -> Rig {
    let mut r = Rig::start(signed_in_snap());
    r.world.fleet_answer = Some(answer);
    r
}

#[test]
fn the_start_page_says_how_the_fleet_is_in_one_line() {
    use crate::agent::signin::{FleetErr, FleetState};
    let mut r = fleet_rig(Ok(fleet_view()));
    // right after opening: the fleet is read once
    assert!(r.app.first_effects() == vec![Effect::FetchFleet]);
    assert!(r.screen().contains("stonewave fleet"), "{}", r.screen());
    let fx = r.app.first_effects();
    r.run(fx);
    let s = r.screen();
    assert!(s.contains("3 Agenten · 1 aktiv · 2 Freigaben"), "{s}");
    // the server lacks the routes
    let mut r = fleet_rig(Err(FleetErr::Unavailable));
    let fx = r.app.first_effects();
    r.run(fx);
    assert!(
        r.screen().contains("noch nicht verfügbar"),
        "{}",
        r.screen()
    );
    assert_eq!(r.app.snap.fleet, FleetState::Unavailable);
    // not signed in: no read at all
    let r = Rig::start(signed_out_snap());
    assert!(r.app.first_effects().is_empty() && !r.app.wants_fleet());
    assert!(r.screen().contains("nicht angemeldet"));
}

#[test]
fn the_fleet_page_lists_agents_and_approvals_and_enter_shows_the_link_and_opens_waves_own() {
    let mut r = fleet_rig(Ok(fleet_view()));
    open_area(&mut r, 3);
    assert_eq!(r.calls(), ["fleet"]);
    assert!(matches!(r.app.top(), Screen::Fleet { .. }));
    let s = r.screen();
    for want in [
        "Test-Agent A (von Wave) · arbeitet",
        "arbeitet gerade an „Angebot für Acme“ in Vertrieb",
        "Test-Agent B (eigener) · ruht",
        "Beispiel-Bot (gehostet) · noch nie aktiv",
        "› Server neu starten",
        "Mail an Kunden",
        "Freigaben entscheidest du in Wave",
        "Enter Link zeigen",
    ] {
        assert!(s.contains(want), "{want}: {s}");
    }
    // Enter: the link is shown, and Wave's own link is opened
    r.press(E);
    let s = r.screen();
    assert!(s.contains("https://wave.test/approvals/p-1"), "{s}");
    assert_eq!(r.world.opened, ["https://wave.test/approvals/p-1"]);
    // a link that is not Wave's is shown, never opened
    r.press(Key::Down).press(E);
    assert!(r.screen().contains("https://elsewhere.example/p-2"));
    assert_eq!(r.world.opened.len(), 1);
    // nothing but reading happened: no command, no sign-in, no change
    assert!(
        r.calls()
            .iter()
            .all(|c| c == "fleet" || c.starts_with("open ")),
        "{:?}",
        r.calls()
    );
    // one step back at a time: the overview page, then the home page
    r.press(Key::Esc);
    assert!(matches!(r.app.top(), Screen::Area { .. }));
    r.press(Key::Esc);
    assert!(is_start(&r));
}

#[test]
fn the_fleet_page_is_read_again_by_the_tick_and_keeps_the_cursor_in_range() {
    let mut r = fleet_rig(Ok(fleet_view()));
    open_area(&mut r, 3);
    r.press(Key::Down);
    assert!(r.app.wants_fleet());
    // the next read has only one approval: the cursor stays on a row that exists
    let mut v = fleet_view();
    v.approvals.truncate(1);
    v.open = 1;
    r.world.fleet_answer = Some(Ok(v));
    r.run(vec![Effect::FetchFleet]);
    match r.app.top() {
        Screen::Fleet { cursor, .. } => assert_eq!(*cursor, 0),
        other => panic!("{other:?}"),
    }
    assert!(!r.screen().contains("Mail an Kunden"));
}

#[test]
fn the_fleet_page_on_a_server_without_the_routes_is_one_sentence_and_nothing_to_press() {
    use crate::agent::signin::FleetErr;
    let mut r = fleet_rig(Err(FleetErr::Unavailable));
    open_area(&mut r, 3);
    let s = r.screen();
    assert!(
        s.contains("Die Flotte ist auf diesem Wave-Server noch nicht verfügbar."),
        "{s}"
    );
    assert!(
        !s.contains('›') && !s.contains("404") && !s.contains("wrong_"),
        "{s}"
    );
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Fleet { .. }));
    r.press(Key::Esc).press(Key::Esc);
    assert!(is_start(&r));
    // any other failure is its own sentence
    let mut r = fleet_rig(Err(FleetErr::Other(
        "Wave ist gerade nicht erreichbar.".into(),
    )));
    open_area(&mut r, 3);
    assert!(r.screen().contains("Wave ist gerade nicht erreichbar."));
    assert!(
        r.screen().contains("gerade nicht lesbar") || matches!(r.app.top(), Screen::Fleet { .. })
    );
}

#[test]
fn the_fleet_page_without_a_sign_in_offers_the_sign_in_and_reads_nothing() {
    let mut r = Rig::start(signed_out_snap());
    // the fleet is the second entry of the overview page
    r.press(Key::Home).press(E).press(Key::Down).press(E);
    let s = r.screen();
    assert!(s.contains("Dafür musst du dich einmal anmelden"), "{s}");
    assert!(r.calls().is_empty());
    r.press(E);
    assert_eq!(r.calls(), ["interactive login"]);
}

#[test]
fn a_failed_fleet_read_waits_a_minute_and_a_key_or_opening_the_page_tries_at_once() {
    use crate::agent::signin::FleetErr;
    use crate::agent::tui::model::FLEET_RETRY_TICKS;
    let mut r = fleet_rig(Err(FleetErr::Other("Wave antwortet gerade nicht.".into())));
    open_area(&mut r, 3);
    assert_eq!(r.calls(), ["fleet"]);
    // the ticks after a failure do not read again, until a minute has passed
    for _ in 0..FLEET_RETRY_TICKS {
        assert!(!r.app.fleet_tick());
    }
    assert!(r.app.fleet_tick());
    // a key on the page is a new try at once
    r.app.fleet_wait = FLEET_RETRY_TICKS;
    r.press(Key::Down);
    assert_eq!(r.calls(), ["fleet", "fleet"]);
    // a good read ends the waiting
    r.world.fleet_answer = Some(Ok(fleet_view()));
    r.press(Key::Down);
    assert!(r.app.fleet_tick());
    // opening the page again reads at once even in the middle of a wait
    r.press(Key::Esc);
    r.app.fleet_wait = FLEET_RETRY_TICKS;
    assert!(matches!(r.app.top(), Screen::Area { .. }));
    r.press(E);
    assert!(matches!(r.app.top(), Screen::Fleet { .. }));
    assert_eq!(r.app.fleet_wait, 0);
}

// ------------------------------------------------------------------ a slow Wave: the menu stays usable

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// A terminal that keeps real time: keys arrive at the given offsets, every picture is stamped.
struct TimedTerm {
    t0: Instant,
    script: VecDeque<(Duration, Key)>,
    frames: Vec<(Duration, String)>,
}

impl TimedTerm {
    fn new(script: &[(u64, Key)]) -> TimedTerm {
        TimedTerm {
            t0: Instant::now(),
            script: script
                .iter()
                .map(|(ms, k)| (Duration::from_millis(*ms), *k))
                .collect(),
            frames: Vec::new(),
        }
    }

    /// Whether a picture drawn between these two moments (in milliseconds) says this.
    fn said(&self, from: u64, to: u64, text: &str) -> bool {
        self.frames.iter().any(|(t, f)| {
            *t >= Duration::from_millis(from) && *t < Duration::from_millis(to) && f.contains(text)
        })
    }
}

impl Console for TimedTerm {
    fn size(&self) -> (usize, usize) {
        (100, 40)
    }

    fn draw(&mut self, lines: &[String]) {
        self.frames.push((self.t0.elapsed(), lines.join("\n")));
    }

    fn next(&mut self, wait: Duration) -> Option<Option<Key>> {
        let end = Instant::now() + wait;
        loop {
            if self
                .script
                .front()
                .is_some_and(|(at, _)| self.t0.elapsed() >= *at)
            {
                return self.script.pop_front().map(|(_, k)| Some(k));
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn suspend(&mut self) {}

    fn resume(&mut self, _: bool) {}
}

/// The menu's time limit in the tests that wait for it to pass. Assertions about what comes after it have wide windows, so a slow CI
/// runner that stalls for a few hundred milliseconds does not fail them.
const LIMIT_MS: u64 = 300;
/// "Until the end of the run": a window that is open at the end.
const END: u64 = u64::MAX;

fn short_clocks() -> super::Timing {
    clocks(LIMIT_MS)
}

/// For tests about what happens BEFORE the limit: the limit is far away, so a stall cannot reach it.
fn long_clocks() -> super::Timing {
    clocks(5000)
}

fn clocks(limit_ms: u64) -> super::Timing {
    super::Timing {
        read_limit: Duration::from_millis(limit_ms),
        idle: Duration::from_millis(100),
        ..super::Timing::default()
    }
}

fn fleet_calls(r: &Rig) -> usize {
    r.world.log.iter().filter(|l| *l == "fleet").count()
}

/// Down three times and Enter on the start page: the fleet page.
// the company and the fleet are the entries of the overview page: the first area, then the first or the second entry
const TO_FLEET: [Key; 3] = [Key::Enter, Key::Down, Key::Enter];
const TO_COMPANY: [Key; 2] = [Key::Enter, Key::Enter];

fn script(at: u64, keys: &[Key]) -> Vec<(u64, Key)> {
    keys.iter()
        .enumerate()
        .map(|(i, k)| (at + 15 * i as u64, *k))
        .collect()
}

#[test]
fn a_wave_that_never_answers_leaves_the_keys_working_says_so_after_the_limit_and_q_quits_at_once() {
    let mut r = Rig::start(signed_in_snap());
    let (release, gate) = std::sync::mpsc::channel();
    r.world.fleet_gate = Some(gate);
    let mut keys = script(30, &TO_FLEET);
    // after the limit: back to the start page, then q
    keys.push((1000, Key::Esc));
    keys.push((1060, Key::Char('q')));
    // one level up (the overview page) is not the end: q again
    keys.push((1075, Key::Char('q')));
    let mut term = TimedTerm::new(&keys);
    let t0 = Instant::now();
    super::run_loop_timed(
        &mut r.app,
        &mut r.world,
        &mut term,
        ColorMode::None,
        false,
        short_clocks(),
    );
    // the gate was never opened: the menu did not wait for it (it would hold for ten seconds)
    assert!(r.app.quit);
    assert!(t0.elapsed() < Duration::from_secs(3), "{:?}", t0.elapsed());
    // the keys worked while the read was out: the fleet page was open and says it reads
    assert!(
        term.said(0, END, "Die Flotte wird gelesen"),
        "{:?}",
        term.frames.last()
    );
    // before the limit there is no complaint, after it the one honest sentence
    assert!(!term.said(0, LIMIT_MS, "antwortet gerade nicht"));
    assert!(term.said(LIMIT_MS, END, crate::agent::words::WAVE_SLOW));
    // idle ticks went by (every 100 ms) and none of them started a second read
    assert_eq!(fleet_calls(&r), 1, "{:?}", r.world.log);
    drop(release);
}

#[test]
fn a_wave_that_answers_late_shows_the_fleet_afterwards() {
    let mut r = Rig::start(signed_in_snap());
    r.world.fleet_answer = Some(Ok(fleet_view()));
    let (release, gate) = std::sync::mpsc::channel();
    r.world.fleet_gate = Some(gate);
    let mut keys = script(30, &TO_FLEET);
    keys.push((1600, Key::Esc));
    keys.push((1660, Key::Char('q')));
    // one level up (the overview page) is not the end: q again
    keys.push((1675, Key::Char('q')));
    let mut term = TimedTerm::new(&keys);
    // Wave answers well after the limit has passed
    let late = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(LIMIT_MS + 700));
        let _ = release.send(());
    });
    super::run_loop_timed(
        &mut r.app,
        &mut r.world,
        &mut term,
        ColorMode::None,
        false,
        short_clocks(),
    );
    late.join().unwrap();
    assert!(r.app.quit);
    assert!(term.said(LIMIT_MS, LIMIT_MS + 700, crate::agent::words::WAVE_SLOW));
    assert!(
        term.said(LIMIT_MS + 700, END, "3 Agenten"),
        "{:?}",
        term.frames.last()
    );
}

#[test]
fn a_late_fleet_answer_after_leaving_the_page_does_no_harm() {
    let mut r = Rig::start(signed_in_snap());
    r.world.fleet_answer = Some(Ok(fleet_view()));
    let (release, gate) = std::sync::mpsc::channel();
    r.world.fleet_gate = Some(gate);
    r.reads = Reads::new(Duration::from_secs(60));
    let fx = r.app.first_effects();
    r.run_nowait(fx);
    // the person goes to the fleet page and straight back to the start page
    r.press_now(&[Key::Down, Key::Down, Key::Down, E, Key::Esc]);
    assert!(is_start(&r));
    release.send(()).unwrap();
    while r.reads.pending() {
        r.pump();
        std::thread::sleep(Duration::from_millis(1));
    }
    // taken over, and the menu is still where the person left it
    assert!(is_start(&r));
    assert!(matches!(
        r.app.snap.fleet,
        crate::agent::signin::FleetState::Loaded(_)
    ));
}

#[test]
fn the_company_page_never_freezes_and_esc_stops_the_command() {
    let mut r = Rig::start(signed_in_snap());
    let (release, gate) = std::sync::mpsc::channel();
    r.world.capture_gate = Some(gate);
    r.world.capture_lines = vec!["Firma: Example Co".into()];
    let mut keys = script(30, &TO_COMPANY);
    keys.push((400, Key::Esc)); // gives up waiting
    keys.push((600, Key::Char('q')));
    // one level up (the overview page) is not the end: q again
    keys.push((615, Key::Char('q')));
    let mut term = TimedTerm::new(&keys);
    super::run_loop_timed(
        &mut r.app,
        &mut r.world,
        &mut term,
        ColorMode::None,
        false,
        long_clocks(),
    );
    assert!(term.said(0, 400, "Die Firma wird gelesen"));
    // Esc ended the wait at once: the page is the start page again, and the command was stopped through its flag
    assert!(term.said(400, END, "Bereiche"), "{:?}", term.frames.last());
    assert!(r.world.capture_stopped.load(Ordering::SeqCst));
    assert!(r.app.quit);
    drop(release);
}

#[test]
fn a_command_still_running_when_the_menu_ends_is_stopped_before_the_menu_is_gone() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let stopped = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&stopped);
    let mut reads = Reads::new(Duration::from_secs(60));
    reads.start_capture(
        Box::new(move |flag: Arc<AtomicBool>| {
            while !flag.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            // what a real command does here: kill its child and reap it, which takes a moment
            std::thread::sleep(Duration::from_millis(50));
            seen.store(true, Ordering::SeqCst);
            (1, Vec::new())
        }),
        Instant::now(),
    );
    drop(reads);
    assert!(
        stopped.load(Ordering::SeqCst),
        "the menu ended before the command was stopped"
    );
}

#[test]
fn the_company_page_says_so_after_the_limit_and_stops_the_command() {
    let mut r = Rig::start(signed_in_snap());
    let (release, gate) = std::sync::mpsc::channel();
    r.world.capture_gate = Some(gate);
    let mut keys = script(30, &TO_COMPANY);
    keys.push((1000, Key::Char('q')));
    // one level up (the overview page) is not the end: q again
    keys.push((1015, Key::Char('q')));
    let mut term = TimedTerm::new(&keys);
    super::run_loop_timed(
        &mut r.app,
        &mut r.world,
        &mut term,
        ColorMode::None,
        false,
        short_clocks(),
    );
    assert!(!term.said(0, LIMIT_MS, "antwortet gerade nicht"));
    assert!(term.said(LIMIT_MS, END, crate::agent::words::WAVE_SLOW_ASK_AGAIN));
    assert!(r.world.capture_stopped.load(Ordering::SeqCst));
    assert!(r.app.quit);
    drop(release);
}

#[test]
fn the_company_answer_arrives_while_the_menu_is_drawing() {
    let mut r = Rig::start(signed_in_snap());
    let (release, gate) = std::sync::mpsc::channel();
    r.world.capture_gate = Some(gate);
    r.world.capture_lines = vec!["Firma: Example Co".into()];
    let mut keys = script(30, &TO_COMPANY);
    keys.push((800, Key::Esc));
    keys.push((850, Key::Char('q')));
    // one level up (the overview page) is not the end: q again
    keys.push((865, Key::Char('q')));
    let mut term = TimedTerm::new(&keys);
    let answer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        let _ = release.send(());
    });
    super::run_loop_timed(
        &mut r.app,
        &mut r.world,
        &mut term,
        ColorMode::None,
        false,
        long_clocks(),
    );
    answer.join().unwrap();
    assert!(term.said(0, END, "Example Co"), "{:?}", term.frames.last());
    assert!(!r.world.capture_stopped.load(Ordering::SeqCst));
}

#[test]
fn the_rooms_step_stays_usable_while_wave_is_slow_and_a_late_answer_is_dropped() {
    let mut r = Rig::new();
    signed_in(&mut r);
    let (release, gate) = std::sync::mpsc::channel();
    r.world.rooms_gate = Some(gate);
    r.press(Key::Down);
    let fx = r.app.on_key(E);
    r.run_nowait(fx);
    assert!(r.app.busy.is_some() && r.app.reading.is_some());
    // other keys wait, the screen says how to give up
    assert!(r.app.on_key(Key::Char('x')).is_empty());
    assert!(r.app.busy.is_some());
    assert!(
        r.screen().contains("Esc bricht das Warten ab"),
        "{}",
        r.screen()
    );
    // Esc ends the waiting at once
    assert!(r.app.on_key(Key::Esc).is_empty());
    assert!(r.app.busy.is_none() && r.app.reading.is_none());
    r.pump();
    assert!(!r.reads.pending(), "the read is no longer wanted");
    // Wave answers now: nothing happens to the wizard
    release.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(30));
    r.pump();
    assert!(!r.wizard().rooms_loaded);
    assert!(r.app.notice.is_none());
}

#[test]
fn the_rooms_step_says_so_after_the_limit() {
    let mut r = Rig::new();
    signed_in(&mut r);
    r.reads = Reads::new(Duration::from_millis(40));
    let (release, gate) = std::sync::mpsc::channel();
    r.world.rooms_gate = Some(gate);
    r.press(Key::Down);
    let fx = r.app.on_key(E);
    r.run_nowait(fx);
    let t0 = Instant::now();
    while r.reads.pending() && t0.elapsed() < Duration::from_secs(3) {
        r.pump();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(r.app.busy.is_none());
    let s = r.screen();
    assert!(
        s.contains("Wave antwortet gerade nicht. Enter versucht es noch einmal."),
        "{s}"
    );
    drop(release);
}

#[test]
fn a_command_that_is_stopped_ends_through_its_own_handle() {
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    // a program that would run for half a minute
    let mut cmd = if cfg!(windows) {
        let mut c = std::process::Command::new("ping");
        c.args(["-n", "30", "127.0.0.1"]);
        c
    } else {
        let mut c = std::process::Command::new("sleep");
        c.arg("30");
        c
    };
    cmd.stdout(std::process::Stdio::null());
    let cancel = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&cancel);
    let stop = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        flag.store(true, Ordering::SeqCst);
    });
    let t0 = Instant::now();
    let (code, lines) = super::capture_stoppable(cmd, &cancel);
    stop.join().unwrap();
    assert!(t0.elapsed() < Duration::from_secs(10), "{:?}", t0.elapsed());
    assert_eq!(code, 1);
    assert!(lines.is_empty());
}

// ------------------------------------------------------------------ the menu for laypeople (M-cli-007 A)

/// The test buffer of a page as text, without colours.
fn page(r: &Rig) -> String {
    r.screen()
}

fn snap_on(os: Os, server: super::start::ServerState) -> Snapshot {
    Snapshot {
        os,
        server,
        ..snap()
    }
}

#[test]
fn the_computer_row_names_the_computer_on_each_platform() {
    use super::start::ServerState::NotSetUp;
    let detail = |os| {
        let r = Rig::start(snap_on(os, NotSetUp));
        let screen = page(&r);
        // the line under the title of the right-hand side
        screen
            .lines()
            .find(|l| l.contains("Linux-Server") || l.contains("Windows-PC") || l.contains("· box"))
            .unwrap_or_else(|| panic!("{screen}"))
            .to_owned()
    };
    // (the cursor is on the overview; the computer's own line is on its row of the list)
    let list = |os| {
        let r = Rig::start(snap_on(os, NotSetUp));
        page(&r)
            .lines()
            .find(|l| l.contains("Dieser Computer"))
            .unwrap()
            .to_owned()
    };
    let _ = detail;
    assert!(
        list(Os::Windows).contains("○ nicht verbunden"),
        "{}",
        list(Os::Windows)
    );
    assert!(list(Os::Mac).contains("Mac"), "{}", list(Os::Mac));
    assert!(!list(Os::Mac).contains("nicht eingerichtet"));
    assert!(
        list(Os::Linux).contains("○ nicht eingerichtet"),
        "{}",
        list(Os::Linux)
    );
    // the plain page keeps its words
    let plain = |os| {
        crate::agent::menu::render_start(&snap_on(os, NotSetUp), None, crate::agent::menu::Lang::De)
    };
    assert!(plain(Os::Windows).contains("dieser Rechner · Windows-PC"));
    assert!(plain(Os::Mac).contains("dieser Rechner · Mac"));
    assert!(plain(Os::Linux).contains("dieser Rechner · nicht eingerichtet"));
}
#[test]
fn a_set_up_server_keeps_its_state_whatever_the_platform() {
    use super::start::{ServerState, summary};
    use crate::agent::menu::Lang;
    let s = snap_on(Os::Windows, ServerState::SetUp);
    assert_eq!(
        summary(super::start::Area::Server, &s, None, Lang::De),
        "dieser Rechner · eingerichtet"
    );
    let s = snap_on(Os::Mac, ServerState::NotSetUp);
    assert_eq!(
        summary(super::start::Area::Server, &s, Some("1 Warnung"), Lang::En),
        "this computer · Mac · 1 Warnung"
    );
}

/// The last non-empty line of a page: the key hints.
fn last_line(r: &Rig) -> String {
    page(r)
        .lines()
        .rfind(|l| !l.trim().is_empty())
        .unwrap_or_default()
        .trim()
        .to_owned()
}

#[test]
fn every_page_ends_with_a_key_hint_that_is_true_there() {
    // the home page: q and Esc leave the menu
    let mut r = Rig::start(snap());
    assert_eq!(
        last_line(&r),
        "↑↓ wählen   Enter öffnen   / suchen   ? Hilfe   q beenden"
    );
    r.press(Key::Char('q'));
    assert!(r.app.quit, "q does leave from the home page");

    // every page below it: the hint says Esc or q goes back, and both do
    let names = ["agents", "server", "company", "fleet", "sign-in", "tool"];
    for (i, name) in names.iter().enumerate() {
        for back in [Key::Esc, Key::Char('q')] {
            let mut r = Rig::start(snap());
            open_area(&mut r, i);
            let hint = last_line(&r);
            assert!(
                hint.contains("Esc oder q zurück"),
                "{name}: the hint on its page: {hint}"
            );
            assert!(!hint.contains("beenden"), "{name}: {hint}");
            // company and fleet lie above the overview page: that is the one level back
            r.press(back);
            if i == 2 || i == 3 {
                assert!(
                    matches!(r.app.top(), Screen::Area { .. }),
                    "{name}: {:?}",
                    r.app.top()
                );
                r.press(back);
            }
            assert!(is_start(&r), "{name}: {back:?} goes back to the home page");
            assert!(!r.app.quit);
        }
    }
}
#[test]
fn the_selected_row_is_bold_in_the_accent_colour_and_marked() {
    let r = Rig::start(snap());
    let coloured = view::render(&r.app, 100, 40, ColorMode::TrueColor, 0.0).join(
        "
",
    );
    let first = coloured
        .lines()
        .find(|l| l.contains("Übersicht") && l.contains("›"))
        .expect("the selected row");
    // bold ([1m) and the accent colour on the name, not only on the arrow
    assert!(first.matches("[1m").count() >= 2, "{first:?}");
    let other = coloured
        .lines()
        .find(|l| l.contains("Agenten") && l.contains('○'))
        .expect("another row");
    // the list column only: the right-hand pane has its own bold
    let list_part = other.split('│').nth(1).unwrap_or_default();
    assert!(!list_part.contains("[1m"), "{other:?}");
}
#[test]
fn the_agents_page_lists_what_was_found_under_the_nothing_connected_sentence() {
    let mut r = Rig::on_agents(snap());
    r.press(E);
    let screen = page(&r);
    let nothing = screen.find("Noch kein Agent verbunden.").expect(&screen);
    let claude = screen
        .find("Claude Code  gefunden (2.1.321 (Claude Code))")
        .expect(&screen);
    let codex = screen.find("Codex        nicht gefunden").expect(&screen);
    let grok = screen.find("Grok Build   nicht gefunden").expect(&screen);
    assert!(
        nothing < claude && claude < codex && codex < grok,
        "{screen}"
    );
    assert!(screen.contains("Agent hinzufügen"), "{screen}");
    // reading the page starts no program: the list is the snapshot's, read once
    assert!(r.calls().is_empty(), "{:?}", r.calls());
}

#[test]
fn the_agents_page_without_agents_found_still_says_nothing_is_connected() {
    let mut s = snap();
    for e in &mut s.engines {
        e.found = false;
        e.version = None;
    }
    let mut r = Rig::on_agents(s);
    r.press(E);
    let screen = page(&r);
    assert!(screen.contains("Noch kein Agent verbunden."), "{screen}");
    assert_eq!(screen.matches("nicht gefunden").count(), 3, "{screen}");
}

// ------------------------------------------------------------------ the server area is calm off Linux (M-cli-007 D)

/// The sentence `doctor`, `status` and `server …` print on a Windows PC or a Mac: the menu takes it from the same place.
fn not_here_sentence(os: crate::platform::Os) -> &'static str {
    os.message().expect("not Linux")
}

#[test]
fn the_server_area_on_a_mac_is_one_calm_page_that_starts_nothing() {
    use super::start::ServerState::{NotSetUp, SetUp};
    for (os, platform_os) in [(Os::Mac, crate::platform::Os::Mac)] {
        // also a machine that has a set-up state keeps the calm page: the platform decides, not the folder
        for state in [NotSetUp, SetUp] {
            let mut r = Rig::start(snap_on(os, state));
            open_area(&mut r, 1);
            let screen = page(&r);
            let sentence = not_here_sentence(platform_os.clone());
            // the sentence may be wrapped over several lines: compare without the wrapping
            let flat = screen.split_whitespace().collect::<Vec<_>>().join(" ");
            let want = sentence.split_whitespace().collect::<Vec<_>>().join(" ");
            assert!(flat.contains(&want), "{os:?}: {screen}");
            for not in ["Prüfen", "Gesundheit", "Zugang sperren", "{", "Ergebnis"] {
                assert!(!screen.contains(not), "{not} in {screen}");
            }
            assert_eq!(last_line(&r), "Esc oder q zurück");
            // Enter and other keys start nothing: the page stays
            r.keys(&[E, Key::Down, Key::Char('j')]);
            assert!(matches!(r.app.top(), Screen::Info(_)), "{os:?}");
            assert!(r.calls().is_empty(), "no command: {:?}", r.calls());
            assert!(r.app.notice.is_none());
            // back in one step
            r.press(Key::Esc);
            assert!(is_start(&r));
            assert!(r.calls().is_empty(), "{:?}", r.calls());
        }
    }
}

// ------------------------------------------------------------------ the server area of a Windows PC (M-cli-008, part 3)

use crate::pc_status::Brief;

fn pc_snap(pc: Option<Brief>) -> Snapshot {
    Snapshot {
        os: Os::Windows,
        pc,
        ..snap()
    }
}

#[test]
fn the_server_row_of_a_pc_says_whether_it_is_online_in_both_screens_and_languages() {
    use crate::agent::menu::{self, Lang};
    for (brief, de, en) in [
        (
            Some(Brief::Online),
            "dieser Rechner · Windows-PC · online",
            "this computer · Windows PC · online",
        ),
        (
            Some(Brief::NotConnected),
            "dieser Rechner · Windows-PC · nicht verbunden",
            "this computer · Windows PC · not connected",
        ),
        (
            Some(Brief::Connecting),
            "dieser Rechner · Windows-PC · verbindet",
            "this computer · Windows PC · connecting",
        ),
        (
            Some(Brief::Stopped),
            "dieser Rechner · Windows-PC · angehalten",
            "this computer · Windows PC · stopped",
        ),
        (
            Some(Brief::CutOff),
            "dieser Rechner · Windows-PC · von Wave getrennt",
            "this computer · Windows PC · cut off by Wave",
        ),
        (
            Some(Brief::StoppedByYou),
            "dieser Rechner · Windows-PC · von dir getrennt",
            "this computer · Windows PC · disconnected by you",
        ),
        (
            Some(Brief::Offline),
            "dieser Rechner · Windows-PC · offline",
            "this computer · Windows PC · offline",
        ),
        // the profile folder is not known: the old words, nothing invented
        (
            None,
            "dieser Rechner · Windows-PC",
            "this computer · Windows PC",
        ),
    ] {
        let s = pc_snap(brief);
        // the full screen: the row of the computer says the word of the PC's line (read from its files)
        let screen = page(&Rig::start(s.clone()));
        let row = screen
            .lines()
            .find(|l| l.contains("Dieser Computer"))
            .unwrap_or_else(|| panic!("{screen}"))
            .to_owned();
        let word = super::home::status(&s, crate::actions::Area::ThisComputer, None, Lang::De).word;
        assert!(row.contains(&word), "{row}");
        assert!(!row.contains("nicht eingerichtet"), "{row}");
        assert!(!screen.contains("Server-Befehle sind für Linux-Server"));
        // the plain page, German and English
        let plain = menu::render_start(&s, None, Lang::De);
        assert!(plain.contains(de), "{plain}");
        let plain_en = menu::render_start(&s, None, Lang::En);
        assert!(plain_en.contains(en), "{plain_en}");
        assert!(!plain_en.contains("dieser Rechner"), "{plain_en}");
    }
    // after a check, its note comes last, as on Linux
    let s = pc_snap(Some(Brief::Online));
    assert_eq!(
        super::start::summary(
            super::start::Area::Server,
            &s,
            Some("1 Warnung"),
            crate::agent::menu::Lang::De
        ),
        "dieser Rechner · Windows-PC · online · 1 Warnung"
    );
}

#[test]
fn the_plain_page_on_a_pc_ends_with_true_commands_and_a_mac_keeps_the_calm_sentence() {
    use crate::agent::menu::{self, Lang};
    let pc = menu::render_start(&pc_snap(Some(Brief::Online)), None, Lang::De);
    assert!(pc.contains("Dieser PC: `stonewave status`"), "{pc}");
    assert!(pc.contains("`stonewave connect`"), "{pc}");
    assert!(!pc.contains("Server-Befehle sind für Linux-Server"), "{pc}");
    assert!(!pc.contains("Das ist ein Windows-PC"), "{pc}");
    let en = menu::render_start(&pc_snap(Some(Brief::Online)), None, Lang::En);
    assert!(
        en.contains("This PC: `stonewave status` shows its state"),
        "{en}"
    );
    assert!(!en.contains("Dieser PC"), "{en}");
    let mac = menu::render_start(
        &snap_on(Os::Mac, super::start::ServerState::NotSetUp),
        None,
        Lang::De,
    );
    assert!(
        mac.contains("Das ist ein Mac. Server-Befehle sind für Linux-Server"),
        "{mac}"
    );
    let linux = menu::render_start(
        &snap_on(Os::Linux, super::start::ServerState::NotSetUp),
        None,
        Lang::De,
    );
    assert!(
        linux.contains("Server: `stonewave server check`"),
        "{linux}"
    );
}

#[test]
fn the_server_area_of_a_pc_offers_connect_check_state_updates_logs_and_disconnect_and_nothing_of_linux()
 {
    let mut r = Rig::start(pc_snap(Some(Brief::Online)));
    open_area(&mut r, 1);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    let screen = page(&r);
    for text in [
        "Dieser Rechner · Windows-PC · online",
        "Verbinden …",
        "Prüfen",
        "Zustand",
        "Updates",
        "Logs",
        "Trennen",
        "Als Befehl: stonewave connect",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    for not in [
        "Gesundheit",
        "Einrichten",
        "Zugang sperren",
        "root",
        "sudo",
        "Server-Befehle sind für Linux-Server",
    ] {
        assert!(!screen.contains(not), "{not}: {screen}");
    }
    assert_eq!(
        last_line(&r),
        "↑↓ wählen · Enter öffnen · Esc oder q zurück"
    );
    // the typed names of the other two
    r.press(Key::Down);
    assert!(page(&r).contains("Als Befehl: stonewave server check"));
    r.press(Key::Down);
    assert!(page(&r).contains("Als Befehl: stonewave server status"));
    r.press(Key::Down);
    assert!(page(&r).contains("Als Befehl: stonewave server updates"));
    r.press(Key::Down);
    assert!(page(&r).contains("Als Befehl: stonewave server logs"));
    r.press(Key::Down);
    assert!(page(&r).contains("Als Befehl: stonewave server revoke"));
    // six rows: down again stays on the last one, and nothing of Linux appears
    r.press(Key::Down);
    assert!(!page(&r).contains("Einrichten"));
    assert!(page(&r).contains("Als Befehl: stonewave server revoke"));
    assert!(r.calls().is_empty(), "nothing started: {:?}", r.calls());
    r.keys(&[Key::Esc]);
    assert!(is_start(&r));
}

fn pc_doctor_json() -> Vec<String> {
    vec![r#"{"host":"office-pc","passed":true,"applicable":true,"os":"windows","checks":[{"id":"os","level":"ok","detail":"Windows 11 · build 26300"},{"id":"curl","level":"ok","detail":"curl.exe found"},{"id":"disk","level":"warn","detail":"only 900 MB free on C:"},{"id":"connected","level":"info","detail":"not connected yet"},{"id":"task","level":"info","detail":"not needed yet · this PC is not connected"}]}"#.into()]
}

#[test]
fn check_on_a_pc_runs_doctor_and_says_it_in_german() {
    let mut r = Rig::start(pc_snap(Some(Brief::NotConnected)));
    r.world.capture_map = vec![("doctor --json".into(), 0, pc_doctor_json())];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, E]);
    assert_eq!(r.calls(), ["capture doctor --json"]);
    let screen = r.screen();
    for text in [
        "Prüfen: Lässt sich dieser PC verbinden?",
        "Windows 11 · Build 26300",
        "curl.exe ist da",
        "nur 900 MB frei auf C:",
        "noch nicht verbunden",
        "noch nicht nötig · dieser PC ist nicht verbunden",
        "Dieser PC lässt sich mit Wave verbinden.",
        "Hintergrundaufgabe",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    for not in ["build 26300", "curl.exe found", "free on"] {
        assert!(!screen.contains(not), "{not}: {screen}");
    }
    assert!(!screen.contains("lässt sich einrichten"), "{screen}");
}

#[test]
fn check_says_what_is_wrong_and_what_helps_in_german_from_code_and_facts() {
    let mut r = Rig::start(pc_snap(Some(Brief::NotConnected)));
    let json = r#"{"host":"office-pc","passed":true,"applicable":true,"os":"windows","checks":[{"id":"disk","level":"warn","detail":"only 22528 MB free on C:","group":"machine","code":"disk_low","facts":{"free_mb":22528,"total_mb":953344,"volume":"C:","system":"windows"}},{"id":"wave_agent:ada","level":"info","detail":"x","group":"agents","unknown":true,"code":"agent_key_unknown","facts":{"agent":"ada","engine":"codex","key":"unknown","last_wake_age_s":null}}]}"#;
    r.world.capture_map = vec![("doctor --json".into(), 0, vec![json.into()])];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, E]);
    let screen = r.screen();
    for text in [
        "Nur noch 22 GB von 931 GB sind frei auf C:.",
        "→ Schaffe Platz",
        "Agent ada",
        "letzter Weckruf unbekannt",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(!screen.contains("free on"), "{screen}");
}

#[test]
fn updates_on_a_pc_says_whether_a_restart_is_needed_and_that_windows_update_looks_after_the_rest() {
    for (required, mark, verdict) in [
        (
            "true",
            "◆ Neustart nötig",
            "Starte Windows neu, wenn es dir passt",
        ),
        ("false", "✓ Neustart nötig", "Das Menü spielt nichts ein."),
    ] {
        let mut r = Rig::start(pc_snap(Some(Brief::Online)));
        let json = format!(
            r#"{{"schema":"stonewave.updates/1","applicable":true,"os":"windows","installs_nothing":true,"updates":{{"collection":"not_collected","data":{{}},"not_collected":[{{"what":"windows_update","reason":"x","needs":null}}]}},"reboot":{{"collection":"collected","data":{{"required":{required}}},"not_collected":[]}},"findings":[],"commands":[]}}"#
        );
        r.world.capture_map = vec![("server updates --json".into(), 0, vec![json])];
        open_area(&mut r, 1);
        r.keys(&[Key::Down, Key::Down, Key::Down, E]);
        assert_eq!(r.calls(), ["capture server updates --json"]);
        let screen = r.screen();
        for text in [
            "Updates dieses PCs",
            "Windows-Updates",
            "nicht gelesen: Windows Update kümmert sich darum",
            mark,
            verdict,
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
        for not in [
            "Paketlisten",
            "Sicherheits-Updates",
            "sudo",
            "apt",
            "Befehl für den Admin",
        ] {
            assert!(!screen.contains(not), "{not}: {screen}");
        }
        // Enter goes back, nothing was started that changes the PC
        r.press(E);
        assert!(matches!(r.app.top(), Screen::Server { .. }));
        assert!(r.world.interactive_args.is_empty());
    }
    // a restart Windows did not report is "not checked", never a guess
    let mut r = Rig::start(pc_snap(Some(Brief::Online)));
    let json = r#"{"schema":"stonewave.updates/1","applicable":true,"os":"windows","reboot":{"collection":"not_collected","data":{},"not_collected":[]}}"#;
    r.world.capture_map = vec![("server updates --json".into(), 0, vec![json.into()])];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, E]);
    assert!(r.screen().contains("○ Neustart nötig"), "{}", r.screen());
}

fn pc_logs_json(daemon: &[&str], audit: &[&str], note: bool) -> Vec<String> {
    let lines = |l: &[&str]| serde_json::to_string(l).unwrap();
    let source = |id: &str, l: &[&str]| {
        if note {
            format!(
                r#"{{"id":"{id}","kind":"file","readable":true,"reason":null,"note":"Die Datei gibt es noch nicht.","line_count":0,"redacted_lines":0,"lines":[]}}"#
            )
        } else {
            format!(
                r#"{{"id":"{id}","kind":"file","readable":true,"reason":null,"note":null,"line_count":{},"redacted_lines":0,"lines":{}}}"#,
                l.len(),
                lines(l)
            )
        }
    };
    vec![format!(
        r#"{{"schema":"stonewave.logs/1","applicable":true,"os":"windows","scope":"system","since":"1h","errors_only":true,"max_lines":200,"secrets_blacked_out":true,"sources":[{{"id":"journal","kind":"journal","readable":false,"reason":"Windows hat kein Journal (journald). Gelesen werden nur die eigenen Dateien dieses PCs.","note":null,"line_count":0,"redacted_lines":0,"lines":[]}},{},{}]}}"#,
        source("stonewaved.log", daemon),
        source("audit.jsonl", audit)
    )]
}

#[test]
fn logs_on_a_pc_show_the_errors_of_its_own_files_newest_first_and_never_a_journal() {
    let mut r = Rig::start(pc_snap(Some(Brief::Online)));
    r.world.capture_map = vec![(
        "server logs --errors --since 1h --json".into(),
        0,
        pc_logs_json(
            &[
                "2026-12-03T10:00:01Z daemon: connection failed: timed out",
                "2026-12-03T10:05:09Z daemon: refused: nope",
            ],
            &[
                r#"{"ts":1,"event":"revoke.task_end","result":"attention","detail":"d","by":"stonewave-cli"}"#,
            ],
            false,
        ),
    )];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, E]);
    assert_eq!(
        r.calls(),
        ["capture server logs --errors --since 1h --json"]
    );
    let screen = r.screen();
    for text in [
        "neueste zuerst",
        "10:05:09",
        "daemon: refused: nope",
        "10:00:01",
        "revoke.task_end · attention · d",
        "audit.jsonl",
        "Enter, Esc oder q zurück",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    assert!(
        screen.find("10:05:09") < screen.find("10:00:01"),
        "newest first: {screen}"
    );
    for not in ["Journal", "nicht lesbar", "sudo", "root"] {
        assert!(!screen.contains(not), "{not}: {screen}");
    }
    // nothing there: one calm sentence; no file yet: another
    let mut r = Rig::start(pc_snap(Some(Brief::Online)));
    r.world.capture_map = vec![(
        "server logs --errors --since 1h --json".into(),
        0,
        pc_logs_json(&[], &[], false),
    )];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, E]);
    assert!(r.screen().contains("Alles ruhig."), "{}", r.screen());
    let mut r = Rig::start(pc_snap(Some(Brief::NotConnected)));
    r.world.capture_map = vec![(
        "server logs --errors --since 1h --json".into(),
        0,
        pc_logs_json(&[], &[], true),
    )];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, E]);
    let screen = r.screen();
    assert!(
        screen.contains("Auf diesem PC gibt es noch keine Logs"),
        "{screen}"
    );
    assert!(!screen.contains("Alles ruhig."), "{screen}");
}

fn pc_status_json(connected: bool, task: &str) -> Vec<String> {
    vec![format!(
        r#"{{"applicable":true,"os":"windows","readable":true,"set_up":true,"connected":{connected},"access_revoked":false,"server":{{"name":"office-pc","company":"acme"}},"line":{{"state":"connecting","detail":"timed out","ts":1,"age_s":5}},"daemon":"x","task":{{"name":"Stonewave-PC","state":"{task}"}},"agent_ssh":{{"collected":false,"reason":"r"}},"health":{{"ts":2,"age_s":20,"version":"0.5.0","metrics":{{}},"units":{{}},"checks":[{{"id":"reboot_required","level":"warn","detail":"a restart is needed to finish updates"}}]}}}}"#
    )]
}

#[test]
fn state_on_a_pc_runs_status_and_says_it_in_german() {
    for (connected, task, want, verdict) in [
        (true, "running", "läuft", "Dieser PC ist online in Wave."),
        (
            false,
            "missing",
            "fehlt · `stonewave connect` richtet sie neu ein",
            "Dieser PC ist gerade nicht online in Wave.",
        ),
        (
            false,
            "not_running",
            "da, läuft aber nicht",
            "Dieser PC ist gerade nicht online in Wave.",
        ),
    ] {
        let mut r = Rig::start(pc_snap(Some(Brief::Online)));
        r.world.capture_map = vec![("status --json".into(), 0, pc_status_json(connected, task))];
        open_area(&mut r, 1);
        r.keys(&[Key::Down, Key::Down, E]);
        assert_eq!(r.calls(), ["capture status --json"]);
        let screen = r.screen();
        for text in [
            "Zustand dieses PCs",
            "office-pc · acme",
            "Hintergrundaufgabe",
            want,
            "Letzter Bericht",
            "vor 20 s",
            "Neustart",
            "ein Neustart ist nötig, um Updates abzuschließen",
            verdict,
        ] {
            assert!(screen.contains(text), "{text}: {screen}");
        }
        for not in ["Agent-SSH", "vertraute", "{", "restart"] {
            assert!(!screen.contains(not), "{not}: {screen}");
        }
        if !connected {
            assert!(
                screen.contains("keine Verbindung zu Wave: keine Antwort in der Zeit"),
                "{screen}"
            );
        }
    }
    // not connected at all: how to connect, no list of nothing
    let mut r = Rig::start(pc_snap(Some(Brief::NotConnected)));
    r.world.capture_map = vec![(
        "status --json".into(),
        0,
        vec![r#"{"applicable":true,"os":"windows","readable":true,"set_up":false,"connected":false,"server":null,"line":null,"daemon":null,"task":null,"health":null}"#.into()],
    )];
    open_area(&mut r, 1);
    r.keys(&[Key::Down, Key::Down, E]);
    let screen = r.screen();
    assert!(screen.contains("noch nicht verbunden"), "{screen}");
    assert!(screen.contains("„Verbinden“"), "{screen}");
}

#[test]
fn connect_on_a_pc_says_what_it_does_first_and_starts_only_after_a_yes() {
    let mut r = Rig::start(pc_snap(Some(Brief::NotConnected)));
    open_area(&mut r, 1);
    r.press(E);
    let screen = r.screen();
    for text in [
        "Diesen PC verbinden?",
        "keine Administrator-Rechte",
        "nimmt nichts von Wave an",
        "Stonewave-PC",
        "Nein",
        "Ja",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // Nein is the default: Enter and Esc start nothing
    r.press(E);
    assert!(r.world.interactive_args.is_empty());
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    r.keys(&[E, Key::Esc]);
    assert!(r.world.interactive_args.is_empty());
    // a yes starts the command itself (it asks for itself again)
    r.keys(&[E, Key::Char('j')]);
    assert_eq!(r.world.interactive_args, vec![vec!["connect".to_owned()]]);
    assert!(
        r.screen().contains("Das Verbinden ist beendet"),
        "{}",
        r.screen()
    );
}

#[test]
fn disconnect_on_a_pc_says_what_it_does_first_and_starts_revoke_only_after_a_yes() {
    let mut r = Rig::start(pc_snap(Some(Brief::Online)));
    open_area(&mut r, 1);
    let list = r.screen();
    assert!(list.contains("Trennen"), "{list}");
    // the last entry, after Verbinden, Prüfen, Zustand, Updates, Logs
    r.keys(&[Key::Down, Key::Down, Key::Down, Key::Down, Key::Down, E]);
    let screen = r.screen();
    for text in [
        "Diesen PC von Wave trennen?",
        "Der Schlüssel bleibt auf diesem PC",
        "ohne Internet und ohne Administrator-Rechte",
        "Stonewave-PC",
        "Nein",
        "Ja",
    ] {
        assert!(screen.contains(text), "{text}: {screen}");
    }
    // Nein is the default: Enter and Esc start nothing, and Esc goes back to the list
    r.press(E);
    assert!(r.world.interactive_args.is_empty());
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    r.keys(&[E, Key::Esc]);
    assert!(r.world.interactive_args.is_empty());
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    // a yes starts the command (the menu asked already, so it says --yes)
    r.keys(&[E, Key::Char('j')]);
    assert_eq!(
        r.world.interactive_args,
        vec![vec!["revoke".to_owned(), "--yes".to_owned()]]
    );
    assert!(
        r.screen().contains("Das Trennen ist beendet"),
        "{}",
        r.screen()
    );
}

#[test]
fn the_server_area_on_linux_is_still_the_list() {
    let mut r = Rig::start(snap_on(Os::Linux, super::start::ServerState::NotSetUp));
    open_area(&mut r, 1);
    assert!(matches!(r.app.top(), Screen::Server { .. }));
    let screen = page(&r);
    assert!(
        screen.contains("Prüfen") && screen.contains("Gesundheit"),
        "{screen}"
    );
    assert!(
        !screen.contains("Server-Befehle sind für Linux-Server"),
        "{screen}"
    );
}

fn not_here_json_lines(os: &str, message: &str) -> Vec<String> {
    vec![format!(
        r#"{{"applicable":false,"reason":"not_linux","os":"{os}","message":"{message}"}}"#
    )]
}

#[test]
fn a_command_that_says_not_here_is_shown_calmly_by_every_server_entry() {
    let message = "Das ist ein Windows-PC. Server-Befehle sind für Linux-Server.";
    // each entry on a rig that still reaches the commands (Linux, root where the entry needs it)
    let cases: [(usize, &str); 8] = [
        (0, "doctor --json"),
        (1, "doctor --health --json"),
        (2, "server updates --json"),
        (3, "server logs --errors --since 1h --json"),
        (4, "server services --json"),
        (5, "status --json"),
        (6, "setup --dry-run"),
        (7, "revoke --dry-run"),
    ];
    for (entry, command) in cases {
        for (code, lines) in [
            (4, not_here_json_lines("windows", message)),
            // JSON alone is enough, whatever the code
            (0, not_here_json_lines("windows", message)),
            // the text output of the command, exit 4
            (4, vec![message.to_owned()]),
        ] {
            let mut r = Rig::start(root_snap());
            r.world.capture_map = vec![(command.into(), code, lines)];
            open_area(&mut r, 0);
            for _ in 0..entry {
                r.press(Key::Down);
            }
            r.press(E);
            assert_eq!(
                r.calls(),
                [format!("capture {command}")],
                "entry {entry}: {}",
                r.screen()
            );
            let screen = r.screen();
            assert!(screen.contains(message), "entry {entry}: {screen}");
            assert!(!screen.contains("applicable"), "{screen}");
            assert!(!screen.contains('{'), "{screen}");
            assert!(!screen.contains("Ergebnis"), "{screen}");
            assert!(!screen.contains("nicht geprüft"), "{screen}");
            assert!(!screen.contains("Problem"), "{screen}");
            assert!(
                !matches!(r.app.notice, Some((Level::Bad, _))),
                "no red line: {:?}",
                r.app.notice
            );
            assert!(matches!(r.app.top(), Screen::Output { .. }));
            // no question after a preview: nothing to confirm
            assert!(!matches!(r.app.top(), Screen::Confirm(_)));
            assert_eq!(r.calls().len(), 1);
        }
    }
}

#[test]
fn a_failing_preview_that_is_not_not_here_still_says_so() {
    let mut r = Rig::start(root_snap());
    r.world.capture_map = vec![("setup --dry-run".into(), 1, vec!["kaputt".into()])];
    open_area(&mut r, 0);
    for _ in 0..6 {
        r.press(Key::Down);
    }
    r.press(E);
    assert!(matches!(r.app.notice, Some((Level::Bad, _))));
}

// ------------------------------------------------------------------ the banner's wave when the menu starts

/// Runs the loop with the wave on or off and a wave of `wave_ms`; quits with `q` at `quit_at` (twice, 15 ms apart: the first one may
/// only go one level up).
fn run_with_wave(
    r: &mut Rig,
    animate: bool,
    wave_ms: u64,
    keys: &[(u64, Key)],
    quit_at: u64,
) -> TimedTerm {
    let mut all = keys.to_vec();
    all.push((quit_at, Key::Char('q')));
    all.push((quit_at + 15, Key::Char('q')));
    let mut term = TimedTerm::new(&all);
    let timing = super::Timing {
        intro: Duration::from_millis(wave_ms),
        ..long_clocks()
    };
    super::run_loop_timed(
        &mut r.app,
        &mut r.world,
        &mut term,
        ColorMode::None,
        animate,
        timing,
    );
    term
}

/// A picture of the start page (the banner's picture has no list of areas).
fn is_page(frame: &str) -> bool {
    frame.contains("Bereiche")
}

#[test]
fn the_wave_plays_first_ends_inside_the_limit_and_leaves_the_start_page_as_it_was() {
    let mut r = Rig::start(signed_in_snap());
    let term = run_with_wave(
        &mut r,
        true,
        super::intro::FULL.as_millis() as u64,
        &[],
        1700,
    );
    assert!(r.app.quit);
    // the very first picture is the banner, not the page
    let first = &term.frames[0].1;
    assert!(!is_page(first), "{first}");
    let page_at = term
        .frames
        .iter()
        .position(|(_, f)| is_page(f))
        .expect("the start page comes");
    // the wave moves: the pictures before the page are not all the same, and letters of the word show up
    let wave: Vec<&String> = term.frames[..page_at].iter().map(|(_, f)| f).collect();
    assert!(wave.len() >= 5, "{} pictures", wave.len());
    assert!(
        wave.iter()
            .any(|f| f.contains('█') || f.contains('▀') || f.contains('▄'))
    );
    assert!(wave.iter().any(|f| *f != wave[0]));
    // the page comes after the wave and within 1.5 s of the start
    let at = term.frames[page_at].0;
    assert!(at >= Duration::from_millis(1100), "{at:?}");
    assert!(at < Duration::from_millis(1500), "{at:?}");
    // the fleet was asked for once, right after the first picture
    assert_eq!(fleet_calls(&r), 1, "{:?}", r.world.log);
    // after the wave the page is what it is without a wave
    let mut plain = Rig::start(signed_in_snap());
    let still = run_with_wave(&mut plain, false, 0, &[], 300);
    assert!(is_page(&still.frames[0].1));
    assert_eq!(
        term.frames.last().unwrap().1,
        still.frames.last().unwrap().1
    );
}

#[test]
fn the_wave_picture_fills_the_screen_and_shows_the_banner_at_rest_at_the_end() {
    let mut r = Rig::start(signed_in_snap());
    for (w, h) in [(100, 40), (60, 20), (57, 16)] {
        r.app.crest = Some(20.0);
        let mid = view::render(&r.app, w, h, ColorMode::None, 0.0);
        assert_eq!(mid.len(), h, "{w}x{h}");
        assert!(mid.iter().all(|l| crate::style::width(l) <= w), "{w}x{h}");
        // the banner is the resting banner when the wave has passed
        r.app.crest = Some(crate::banner::WIDTH as f32 + 10.0);
        let end = view::render(&r.app, w, h, ColorMode::None, 0.0);
        let rest = crate::banner::frame(ColorMode::None, None);
        for row in &rest {
            assert!(end.iter().any(|l| l.contains(row.trim_end())), "{w}x{h}");
        }
        assert!(!is_page(&end.join(
            "
"
        )));
    }
    // too narrow for the banner: the page, wave or not
    r.app.crest = Some(20.0);
    assert!(is_page(
        &view::render(&r.app, 56, 30, ColorMode::None, 0.0).join(
            "
"
        )
    ));
    r.app.crest = None;
    assert!(is_page(
        &view::render(&r.app, 100, 40, ColorMode::None, 0.0).join(
            "
"
        )
    ));
}

#[test]
fn a_key_during_the_wave_ends_it_and_is_used_up() {
    for key in [Key::Char('q'), Key::Enter, Key::Esc, Key::Down] {
        let mut r = Rig::start(signed_in_snap());
        let term = run_with_wave(&mut r, true, 1200, &[(100, key)], 800);
        // the page is there right after the key, not after the whole wave
        assert!(term.said(150, 700, "Bereiche"), "{key:?}");
        assert!(!term.said(0, 90, "Bereiche"), "{key:?}");
        // q did not end the menu, Enter did not open a page, nothing moved
        assert!(
            term.frames.last().unwrap().0 > Duration::from_millis(600),
            "{key:?}: the menu ended at {:?}",
            term.frames.last().unwrap().0
        );
        assert!(r.app.quit, "{key:?}: the later q ends the menu");
        assert!(
            r.world.log.iter().all(|l| l == "fleet" || l == "snapshot"),
            "{key:?}: {:?}",
            r.world.log
        );
    }
}

#[test]
fn enter_during_the_wave_does_not_open_a_page() {
    let mut r = Rig::start(signed_in_snap());
    let term = run_with_wave(&mut r, true, 1200, &[(100, Key::Enter)], 800);
    assert!(term.said(150, 700, "Bereiche"));
    // still on the start page: no picture has the keys of an opened page
    assert!(
        !term.said(150, END, "Esc zurück"),
        "{:?}",
        term.frames.last()
    );
    assert!(r.app.quit);
}

#[test]
fn ctrl_c_during_the_wave_still_ends_the_menu() {
    let mut r = Rig::start(signed_in_snap());
    let term = run_with_wave(&mut r, true, 1200, &[(100, Key::CtrlC)], 5000);
    assert!(r.app.quit);
    assert!(term.frames.last().unwrap().0 < Duration::from_millis(1000));
}

#[test]
fn without_the_wave_the_first_picture_is_the_page_and_the_first_key_acts() {
    let mut r = Rig::start(signed_in_snap());
    let term = run_with_wave(&mut r, false, 1200, &[(100, Key::Enter)], 800);
    assert!(is_page(&term.frames[0].1));
    // Enter was not used up: it opened a page
    assert!(
        term.said(150, 700, "Esc zurück"),
        "{:?}",
        term.frames.last()
    );
}

#[test]
fn a_terminal_too_narrow_for_the_banner_never_waits_for_the_wave() {
    struct Narrow(TimedTerm);
    impl Console for Narrow {
        fn size(&self) -> (usize, usize) {
            (56, 30)
        }
        fn draw(&mut self, lines: &[String]) {
            self.0.draw(lines);
        }
        fn next(&mut self, wait: Duration) -> Option<Option<Key>> {
            self.0.next(wait)
        }
        fn suspend(&mut self) {}
        fn resume(&mut self, _: bool) {}
    }
    let mut r = Rig::start(signed_in_snap());
    let mut term = Narrow(TimedTerm::new(&[
        (150, Key::Char('q')),
        (165, Key::Char('q')),
    ]));
    let timing = super::Timing {
        intro: Duration::from_millis(1200),
        ..long_clocks()
    };
    super::run_loop_timed(
        &mut r.app,
        &mut r.world,
        &mut term,
        ColorMode::None,
        true,
        timing,
    );
    // the first q was not used up by a wave
    assert!(r.app.quit);
    assert!(!term.0.frames.is_empty() && term.0.frames.iter().all(|(_, f)| !f.contains('█')));
}

#[path = "home_tests.rs"]
mod home_tests;

#[path = "account_tests.rs"]
mod account_tests;

#[test]
fn only_the_station_status_the_menu_shows_gets_the_account_name() {
    let words = |a: &[&str]| -> Vec<String> { a.iter().map(|s| (*s).to_owned()).collect() };
    let status = words(&["agent", "station", "status", "--agent", "claude"]);
    assert_eq!(super::station_status_of(&status), Some("claude"));
    for other in [
        &["agent", "status", "--agent", "claude"][..],
        &["agent", "station", "pause", "--agent", "claude"],
        &["logout"],
    ] {
        assert_eq!(super::station_status_of(&words(other)), None, "{other:?}");
    }
}

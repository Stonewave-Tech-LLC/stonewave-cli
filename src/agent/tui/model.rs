//! The menu as a state machine: keys and results go in, effects (things to do on the machine) come out. Nothing in here touches the
//! terminal, the disk or the network, so every screen and every step of the wizard is tested by pressing keys.
//!
//! The menu only drives commands that exist (`stonewave agent connect`, `agent station run ...`, `agent disconnect`, ...). It never
//! does by itself what those commands check: every wake, every limit and every folder check stays where it is.

use crate::agent::dirs::Os;
use crate::agent::engine::Engine;
use crate::agent::key::is_invisible;
use crate::agent::words;
use crate::connect::{Account, is_agent_slug};

use super::home;
use super::profile::{Profile, plain_word};
use super::report::{self, Report};
use super::service::{self, ServiceState};
use super::start::{Area, ServerState};
use crate::actions::{Action, Area as HomeArea, State as ActionState};
use crate::agent::signin::{AccountErr, AccountView, FleetErr, FleetState, FleetView, State};
use crate::lang::Lang;

/// Where Wave is when nothing else is known (the wizard offers it, editable).
pub const DEFAULT_WAVE: &str = "https://wave-dev.preview.stonewavetech.com";

// ------------------------------------------------------------------ input

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Esc,
    Tab,
    BackTab,
    Backspace,
    Delete,
    Char(char),
    CtrlC,
    CtrlU,
    /// F1: help (the question mark needs Shift on a German keyboard).
    F1,
}

/// One line of text being typed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Input {
    chars: Vec<char>,
    pub cursor: usize,
}

const INPUT_MAX: usize = 300;

impl Input {
    pub fn with(text: &str) -> Input {
        let chars: Vec<char> = text
            .chars()
            .filter(|c| !is_invisible(*c))
            .take(INPUT_MAX)
            .collect();
        Input {
            cursor: chars.len(),
            chars,
        }
    }

    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    pub fn chars(&self) -> &[char] {
        &self.chars
    }

    /// Returns whether the key was an editing key.
    pub fn edit(&mut self, key: Key) -> bool {
        match key {
            Key::Char(c) if !is_invisible(c) => {
                if self.chars.len() < INPUT_MAX {
                    self.chars.insert(self.cursor, c);
                    self.cursor += 1;
                }
            }
            Key::Backspace => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
            }
            Key::Delete => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
            }
            Key::Left => self.cursor = self.cursor.saturating_sub(1),
            Key::Right => self.cursor = (self.cursor + 1).min(self.chars.len()),
            Key::Home => self.cursor = 0,
            Key::End => self.cursor = self.chars.len(),
            Key::CtrlU => {
                self.chars.clear();
                self.cursor = 0;
            }
            _ => return false,
        }
        true
    }
}

// ------------------------------------------------------------------ what the menu knows about this machine

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineRow {
    pub engine: Engine,
    pub found: bool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    /// The key file `agent connect` made.
    File,
    FileMissing,
    /// Taken from an environment variable of the station's own process.
    Env {
        name: String,
        set_here: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub name: String,
    pub engine: String,
    pub key: KeyState,
    /// A state file of `agent connect` exists (the agent was signed in from this computer).
    pub connected: bool,
    /// When `agent connect` made it (the state file's own time): tells a fresh sign-in from an old one.
    pub connected_at: String,
    pub running: bool,
    pub paused: bool,
    pub service: ServiceState,
    pub profile: Option<Profile>,
    pub wave_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    pub engines: Vec<EngineRow>,
    pub agents: Vec<AgentRow>,
    pub root: bool,
    pub os: Os,
    /// This program, as a full path.
    pub exe: String,
    pub home: String,
    pub config_dir: String,
    pub state_dir: String,
    /// Where Wave probably is: `STONEWAVE_WAVE_URL`, or the address of an agent connected here.
    pub wave_hint: Option<String>,
    /// Claude Code as a full path, when it was found.
    pub claude: Option<String>,
    pub path_env: Option<String>,
    pub host: String,
    /// Whether this computer is set up as a server (read without root where possible).
    pub server: ServerState,
    /// On a Windows PC: what its files say about its line to Wave (no program is started to find out); `None` elsewhere.
    pub pc: Option<crate::pc_status::Brief>,
    /// Whether somebody is signed in (the plain facts from the keychain; no secret, no network).
    pub sign_in: State,
    /// What the last read of the fleet found (the menu reads it again every few seconds while the start page or the Flotte page shows).
    pub fleet: FleetState,
}

impl Snapshot {
    pub fn agent(&self, name: &str) -> Option<&AgentRow> {
        self.agents.iter().find(|a| a.name == name)
    }

    pub fn engine(&self, e: Engine) -> Option<&EngineRow> {
        self.engines.iter().find(|r| r.engine == e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Room {
    pub id: String,
    pub name: String,
}

// ------------------------------------------------------------------ effects and their results

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    Refresh,
    /// Runs this program with these words (`stonewave <args>`), collects what it writes.
    Capture {
        title: String,
        args: Vec<String>,
    },
    /// Runs it with the terminal handed over: the menu steps aside, the person sees and answers it directly.
    Interactive {
        args: Vec<String>,
    },
    /// Hands the whole terminal to the program behind the preview switch ([`super::handoff`]).
    HandOver {
        args: Vec<String>,
    },
    FetchRooms {
        agent: String,
        key_env: Option<String>,
        wave_url: String,
    },
    SaveProfile(Profile),
    InstallService(Profile),
    ServiceControl {
        agent: String,
        what: &'static str,
    },
    RemoveService {
        agent: String,
    },
    /// Stops and removes the service (when there is one) and deletes the profile.
    Forget {
        agent: String,
    },
    /// Reads the fleet from Wave (two GETs).
    FetchFleet,
    /// Reads the person's account page from the account (two GETs).
    FetchAccount,
    /// Like `Capture`, for a command that asks Wave: it runs in the background and can be stopped (the menu keeps taking keys).
    CaptureRead {
        title: String,
        args: Vec<String>,
    },
    /// Opens a link of Wave's in the browser (nothing comes back).
    OpenLink {
        url: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Snapshot(Box<Snapshot>),
    Output {
        code: i32,
        lines: Vec<String>,
    },
    Returned {
        code: i32,
    },
    /// The program that had the whole terminal has ended.
    HandedBack(super::handoff::Ended),
    Rooms(Result<Vec<Room>, String>),
    Done(Result<Vec<String>, String>),
    Fleet(Result<FleetView, FleetErr>),
    /// The fleet read did not answer within the menu's time limit (it may still be running).
    FleetSlow,
    Account(Result<AccountView, AccountErr>),
    /// The account read did not answer within the menu's time limit (it may still be running).
    AccountSlow,
    /// A background command did not answer within the menu's time limit (it has been stopped).
    CaptureSlow,
}

/// A read of Wave that runs in the background while the menu keeps taking keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadKind {
    Rooms,
    Company,
}

/// What the menu is waiting for: how the next result is to be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Await {
    Nothing,
    Connect,
    Rooms,
    /// The dry-run preview of the wizard is running.
    Preview,
    /// The preview was clean; the profile is being saved.
    SaveAfterPreview,
    Test,
    Install,
    /// The sign-in is done: the agent it made is looked for in the fresh snapshot.
    ConnectDone,
    /// A test run from an agent's page.
    Probe,
    /// A command whose output goes on a screen of its own.
    Show(String),
    /// Like `Show`, and the lists are read again afterwards (the sign-in may have changed).
    ShowAndRefresh(String),
    /// `stonewave login` has the terminal; afterwards the sign-in is read again.
    SignIn,
    /// Something that just needs a line saying it worked.
    Told(String),
    Foreground,
    /// `agent disconnect` is running; what is left of the agent is removed after it.
    Disconnect(String),
    /// A command of the server area whose output becomes a page in the style of the demos.
    Report(ReportKind),
    /// The `setup --dry-run` preview is running; the question follows.
    SetupPreview,
    /// The `revoke --dry-run` preview is running; two questions follow.
    RevokePreview,
    /// A real change of the server ran with the terminal; this is said afterwards.
    ServerRan(&'static str),
    /// `update --check` is running; when there is something newer, the question follows.
    UpdateCheck,
    /// `update` ran with the terminal; this is said afterwards.
    UpdateRan,
}

// ------------------------------------------------------------------ screens

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Bad,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentAction {
    Status,
    CheckWave,
    SetUpStation,
    RunHere,
    Test,
    Pause,
    Resume,
    StopService,
    StartService,
    InstallService,
    RemoveService,
    Disconnect,
}

impl AgentAction {
    pub fn label(&self) -> &'static str {
        match self {
            AgentAction::Status => "Status der Station",
            AgentAction::CheckWave => "Verbindung zu Wave prüfen",
            AgentAction::SetUpStation => "Station einrichten …",
            AgentAction::RunHere => "Station jetzt hier starten (Vordergrund)",
            AgentAction::Test => "Testlauf: einmal in den Posteingang schauen",
            AgentAction::Pause => "Pausieren",
            AgentAction::Resume => "Fortsetzen",
            AgentAction::StopService => "Station stoppen (Dienst anhalten)",
            AgentAction::StartService => "Dienst starten",
            AgentAction::InstallService => "Dauerhaft starten (Dienst einrichten) …",
            AgentAction::RemoveService => "Dienst entfernen",
            AgentAction::Disconnect => "Trennen …",
        }
    }
}

/// What can be done with an agent right now, in this order.
pub fn agent_actions(a: &AgentRow, os: Os) -> Vec<AgentAction> {
    let mut v = vec![AgentAction::Status];
    if a.connected {
        v.push(AgentAction::CheckWave);
    }
    if a.profile.is_none() {
        if a.engine == "claude-code" {
            v.push(AgentAction::SetUpStation);
        }
    } else {
        v.push(AgentAction::RunHere);
        v.push(AgentAction::Test);
        v.push(if a.paused {
            AgentAction::Resume
        } else {
            AgentAction::Pause
        });
        match a.service {
            ServiceState::Installed { active: true } => {
                v.push(AgentAction::StopService);
                v.push(AgentAction::RemoveService);
            }
            ServiceState::Installed { active: false } => {
                v.push(AgentAction::StartService);
                v.push(AgentAction::RemoveService);
            }
            ServiceState::None => {
                if service::supported(os) {
                    v.push(AgentAction::InstallService);
                }
            }
        }
        v.push(AgentAction::SetUpStation);
    }
    v.push(AgentAction::Disconnect);
    v
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Screen {
    /// The home page: the areas on the left, what the selected one says and can do on the right. `act` is the action picked in the right
    /// part with Tab (Enter then runs it instead of opening the area).
    Start {
        cursor: usize,
        act: Option<usize>,
    },
    /// A narrow window: what the right part of the home page says, as a page of its own.
    Detail {
        area: HomeArea,
        act: Option<usize>,
    },
    /// An area that has no page of its own: the overview, and the areas that are only announced (one honest sentence and a way out).
    Area {
        area: HomeArea,
        cursor: usize,
    },
    /// The server area: check, health, updates, logs, services, line status, set up, revoke.
    Server {
        cursor: usize,
    },
    /// Company, fleet and sign-in: one plain sentence, nothing to press.
    Info(Area),
    /// The fleet: the agents, then the open approvals to choose from (Enter shows the link into Wave).
    Fleet {
        cursor: usize,
        link: Option<String>,
    },
    /// Signed in: who, which company, and the two things to do (sign out, sign in again).
    Account {
        cursor: usize,
    },
    /// The tool: version, where it lives, help.
    Tool {
        cursor: usize,
    },
    /// A result of the server area in the style of the demo screens.
    Report(Box<Report>),
    /// The agents page (what the main screen was before the start page existed).
    Main {
        cursor: usize,
    },
    Agent {
        name: String,
        cursor: usize,
    },
    Wizard(Box<Wizard>),
    /// "Agent hinzufügen": which kind, what name, then the sign-in of the wizard.
    Add(Box<Add>),
    Output {
        title: String,
        lines: Vec<String>,
        scroll: usize,
    },
    Confirm(Box<Confirm>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirm {
    pub title: String,
    pub lines: Vec<String>,
    /// 0 = no, 1 = yes.
    pub cursor: usize,
    /// First visible line of a text that is longer than the screen.
    pub scroll: usize,
    pub yes: Effect,
    pub await_: Await,
    /// A second question that follows a "Ja" (revoke asks twice); the effect only runs after the last one.
    pub again: Option<Box<Confirm>>,
}

/// The entries of the page of a signed-in person: open the account in the browser, sign in again, sign out.
pub const ACCOUNT_ENTRIES: usize = 3;

/// What the Konto page knows about the account of the person who is signed in.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum AccountState {
    /// Being read (also before the first answer).
    #[default]
    Loading,
    /// Being read, and it takes longer than usual.
    Slow,
    Loaded(AccountView),
    Failed(AccountErr),
}

/// How many entries the main screen has besides the agents: add, connect, status, quit.
pub const MAIN_EXTRAS: usize = 4;

// ------------------------------------------------------------------ "Agent hinzufügen"

/// What kind of agent is added. The coding agents run on this computer and are woken by a station; a hosted agent
/// runs in Wave itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Engine(Engine),
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Engine(e) => e.label(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddStep {
    /// The first question: bring one, one that Wave runs, or a new one made in Wave.
    Way,
    /// Which program (the ones found on this computer first).
    Kind,
    Name,
    /// "An agent that Wave runs for us": one honest sentence, nothing to press.
    Hosted,
    /// "A new agent made in Wave": one honest sentence, nothing to press.
    Create,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Add {
    pub step: AddStep,
    pub cursor: usize,
    pub kind: Option<Kind>,
    /// The program question was skipped because exactly one program is installed (Esc from the name goes back to the way).
    pub skipped_kind: bool,
    pub name: Input,
    pub message: Option<(Level, String)>,
}

impl Add {
    pub fn start() -> Add {
        Add {
            step: AddStep::Way,
            cursor: 0,
            kind: None,
            skipped_kind: false,
            name: Input::default(),
            message: None,
        }
    }
}

/// The three ways to add an agent, in this order.
pub const WAYS: [&str; 3] = [
    crate::agent::words::WAY_BRING,
    crate::agent::words::WAY_HOSTED,
    crate::agent::words::WAY_CREATE,
];

/// The programs of "bring one", the ones found on this computer first (the order inside each group stays).
pub fn kinds(snap: &Snapshot) -> Vec<Kind> {
    let all = [Engine::ClaudeCode, Engine::Codex, Engine::Grok];
    let found = |e: Engine| snap.engine(e).is_some_and(|r| r.found);
    let mut v: Vec<Kind> = all
        .iter()
        .filter(|e| found(**e))
        .map(|e| Kind::Engine(*e))
        .collect();
    v.extend(all.iter().filter(|e| !found(**e)).map(|e| Kind::Engine(*e)));
    v
}

/// Wave keeps at most this many characters of an agent name.
pub const AGENT_NAME_MAX: usize = 30;

/// A name to start from: the program and this computer, cut to what Wave keeps.
pub fn suggested_name(e: Engine, host: &str) -> String {
    let short = match e {
        Engine::ClaudeCode => "Claude Code",
        Engine::Codex => "Codex",
        Engine::Grok => "Grok",
        Engine::Other => "Agent",
    };
    let host: String = host
        .chars()
        .filter(|c| !is_invisible(*c))
        .take(16)
        .collect();
    let host = host.trim();
    let text = if host.is_empty() {
        short.to_owned()
    } else {
        format!("{short} ({host})")
    };
    text.chars().take(AGENT_NAME_MAX).collect()
}

// ------------------------------------------------------------------ the wizard

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Sign in with the browser (a new agent key from Wave).
    New,
    /// An agent that exists in Wave already, with its key in a secret store.
    Existing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    Mode,
    /// The simple way: which program, then the browser opens (a new agent).
    Connect,
    Engine,
    Name,
    WaveUrl,
    KeySource,
    StationAsk,
    /// The station with what is usually right: all rooms, the default folder, the limits; each can be changed.
    Defaults,
    Rooms,
    Workdir,
    Limits,
    Preview,
    Test,
    Service,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomChoice {
    pub id: String,
    pub name: String,
    pub on: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wizard {
    pub mode: Mode,
    pub step: Step,
    /// The step the wizard was opened at (Esc there closes it).
    pub entry: Step,
    pub engine: Option<Engine>,
    pub name: Input,
    pub wave_url: Input,
    pub key_env: Input,
    pub launcher: Input,
    pub workdir: Input,
    /// Which text field has the focus (key source step: 0 = variable, 1 = secret-store command).
    pub field: usize,
    pub cursor: usize,
    pub rooms: Vec<RoomChoice>,
    pub rooms_loaded: bool,
    pub output: Vec<String>,
    pub scroll: usize,
    pub message: Option<(Level, String)>,
    pub signed_in: bool,
    pub test_ok: bool,
    /// The Wave address was typed by the person: it is not replaced by a proposal any more.
    pub wave_edited: bool,
    /// The mode screen shows the less usual ways (a server with a secret store).
    pub more: bool,
    /// The agents that were connected here before the sign-in (name, time), to find the one it made.
    pub before: Vec<(String, String)>,
    /// Rooms that are chosen when the list arrives (an agent whose station is set up again); none: all (new) or nothing (server way).
    pub preselect: Vec<String>,
    /// The Wave address the rooms in the list were asked for (another address means another list).
    pub rooms_for: String,
    /// How the sign-in command ended (0: fine).
    pub connect_code: i32,
    /// The dry run of this setup was clean: only then the choices are remembered and a service may follow.
    pub preview_ok: bool,
    /// The wizard was opened by "Agent hinzufügen": the program and the name are chosen already, the sign-in step is the first.
    pub preset: bool,
    pub notes: Vec<String>,
}

impl Wizard {
    fn blank(mode: Mode, step: Step) -> Wizard {
        Wizard {
            mode,
            step,
            entry: step,
            engine: None,
            name: Input::default(),
            wave_url: Input::default(),
            key_env: Input::with("WAVE_AGENT_KEY"),
            launcher: Input::default(),
            workdir: Input::default(),
            field: 0,
            cursor: 0,
            rooms: Vec::new(),
            rooms_loaded: false,
            output: Vec::new(),
            scroll: 0,
            message: None,
            signed_in: false,
            test_ok: false,
            wave_edited: false,
            more: false,
            before: Vec::new(),
            preselect: Vec::new(),
            rooms_for: String::new(),
            connect_code: 0,
            preview_ok: false,
            notes: Vec::new(),
            preset: false,
        }
    }

    pub fn start() -> Wizard {
        Wizard::blank(Mode::New, Step::Mode)
    }

    /// The station setup of an agent that exists already: starts at the rooms.
    pub fn for_agent(a: &AgentRow, snap: &Snapshot) -> Wizard {
        let mut w = Wizard::blank(
            if a.connected {
                Mode::New
            } else {
                Mode::Existing
            },
            if a.connected {
                Step::Defaults
            } else {
                Step::Rooms
            },
        );
        if let Some(p) = &a.profile {
            w.preselect = p.rooms.clone();
        }
        w.engine = Some(Engine::ClaudeCode);
        w.name = Input::with(&a.name);
        w.signed_in = a.connected;
        let wave = a
            .profile
            .as_ref()
            .map(|p| p.wave_url.clone())
            .or_else(|| a.wave_url.clone())
            .or_else(|| snap.wave_hint.clone())
            .unwrap_or_else(|| DEFAULT_WAVE.to_owned());
        w.wave_url = Input::with(&wave);
        w.wave_edited = true;
        if let Some(p) = &a.profile {
            w.key_env = Input::with(p.key_env.as_deref().unwrap_or("WAVE_AGENT_KEY"));
            w.launcher = Input::with(&p.launcher.join(" "));
            w.workdir = Input::with(&p.workdir);
        } else {
            w.workdir = Input::with(&default_workdir(snap, &a.name));
        }
        w
    }

    pub fn agent(&self) -> String {
        self.name.value().trim().to_owned()
    }

    /// The key variable of this agent, or none when its key file is used.
    pub fn key_env_name(&self) -> Option<String> {
        (self.mode == Mode::Existing).then(|| self.key_env.value().trim().to_owned())
    }

    pub fn launcher_words(&self) -> Vec<String> {
        if self.mode == Mode::Existing {
            self.launcher
                .value()
                .split_whitespace()
                .map(str::to_owned)
                .collect()
        } else {
            Vec::new()
        }
    }

    pub fn chosen_rooms(&self) -> Vec<&RoomChoice> {
        self.rooms.iter().filter(|r| r.on).collect()
    }

    /// The profile this wizard describes, once the rooms are chosen.
    pub fn profile(&self) -> Profile {
        let chosen = self.chosen_rooms();
        Profile {
            agent: self.agent(),
            engine: self.engine.unwrap_or(Engine::ClaudeCode).name().to_owned(),
            wave_url: self.wave_url.value().trim().to_owned(),
            key_env: self.key_env_name(),
            launcher: self.launcher_words(),
            workdir: self.workdir.value().trim().to_owned(),
            rooms: chosen.iter().map(|r| r.id.clone()).collect(),
            room_names: chosen.iter().map(|r| r.name.clone()).collect(),
        }
    }

    fn next_step(&self) -> Step {
        match (self.step, self.mode) {
            (Step::Mode, Mode::New) => Step::Connect,
            (Step::Mode, Mode::Existing) => Step::Engine,
            (Step::Connect, _) => Step::StationAsk,
            (Step::Engine, _) => Step::Name,
            (Step::Name, _) => Step::WaveUrl,
            // the simple way only visits these three to change something, and goes back to the defaults
            (Step::WaveUrl | Step::Rooms | Step::Workdir, Mode::New) => Step::Defaults,
            (Step::WaveUrl, Mode::Existing) => Step::KeySource,
            (Step::KeySource, _) => Step::Rooms,
            (Step::StationAsk, _) => Step::Defaults,
            (Step::Defaults, _) => Step::Preview,
            (Step::Rooms, _) => Step::Workdir,
            (Step::Workdir, _) => Step::Limits,
            (Step::Limits, _) => Step::Preview,
            (Step::Preview, Mode::New) => Step::Service,
            (Step::Preview, Mode::Existing) => Step::Test,
            (Step::Test, _) => Step::Service,
            (Step::Service, _) | (Step::Done, _) => Step::Done,
        }
    }

    fn prev_step(&self) -> Option<Step> {
        if self.step == self.entry {
            return None;
        }
        Some(match (self.step, self.mode) {
            (Step::Mode, _) => return None,
            (Step::Connect, _) => Step::Mode,
            (Step::Engine, _) => Step::Mode,
            (Step::Name, _) => Step::Engine,
            (Step::WaveUrl, Mode::Existing) => Step::Name,
            (Step::KeySource, _) => Step::WaveUrl,
            // after signing in there is no way back to signing in
            (Step::StationAsk, _) => return None,
            (Step::Defaults, _) => Step::StationAsk,
            (Step::WaveUrl | Step::Rooms | Step::Workdir, Mode::New) => Step::Defaults,
            (Step::Rooms, Mode::Existing) => Step::KeySource,
            (Step::Workdir, _) => Step::Rooms,
            (Step::Limits, _) => Step::Workdir,
            (Step::Preview, Mode::New) => Step::Defaults,
            (Step::Preview, Mode::Existing) => Step::Limits,
            (Step::Test, _) => Step::Preview,
            (Step::Service, Mode::New) => Step::Defaults,
            (Step::Service, Mode::Existing) => Step::Test,
            (Step::Done, _) => return None,
        })
    }
}

/// The programs that can be connected the simple way and are installed here.
pub fn connect_engines(snap: &Snapshot) -> Vec<Engine> {
    engine_rows()
        .into_iter()
        .filter(|e| snap.engine(*e).is_some_and(|r| r.found) && engine_choosable(*e, Mode::New))
        .collect()
}

pub fn default_workdir(snap: &Snapshot, agent: &str) -> String {
    let sep = if snap.os == Os::Windows { '\\' } else { '/' };
    format!(
        "{}{sep}wave-agents{sep}{agent}",
        snap.home.trim_end_matches(['/', '\\'])
    )
}

/// The words of a command for one station: the options the menu shows and the service file holds.
pub fn station_command(p: &Profile, claude: Option<&str>, extra: &[&str]) -> Vec<String> {
    service::station_args(p, claude, extra)
}

fn short_name(e: Engine) -> &'static str {
    match e {
        Engine::ClaudeCode => "claude",
        Engine::Codex => "codex",
        Engine::Grok => "grok",
        Engine::Other => "agent",
    }
}

fn free_name(snap: &Snapshot, base: &str) -> String {
    let mut n = base.to_owned();
    let mut i = 2;
    while snap.agent(&n).is_some() {
        n = format!("{base}-{i}");
        i += 1;
    }
    n
}

/// Whether the engine can be connected here and woken by a station.
pub fn engine_choosable(e: Engine, mode: Mode) -> bool {
    match mode {
        Mode::New => matches!(e, Engine::ClaudeCode | Engine::Codex | Engine::Grok),
        Mode::Existing => e == Engine::ClaudeCode,
    }
}

pub fn engine_note(e: Engine, mode: Mode) -> &'static str {
    match (e, mode) {
        (Engine::ClaudeCode, _) => "Claude Code: anbinden und per Station wecken",
        (Engine::Codex, Mode::New) | (Engine::Grok, Mode::New) => {
            "anbinden; die Station dafür kommt noch"
        }
        (Engine::Codex, Mode::Existing) | (Engine::Grok, Mode::Existing) => {
            "die Station dafür kommt noch"
        }
        _ => "",
    }
}

pub fn install_hint(e: Engine) -> &'static str {
    match e {
        Engine::ClaudeCode => "npm install -g @anthropic-ai/claude-code",
        Engine::Codex => "npm install -g @openai/codex",
        Engine::Grok => "Installation siehe Anleitung von xAI",
        Engine::Other => "",
    }
}

// ------------------------------------------------------------------ the app

/// Idle ticks (5 s each) between two reads of the fleet after one failed: 60 s.
pub const FLEET_RETRY_TICKS: u32 = 12;

#[derive(Debug, Clone)]
pub struct App {
    pub snap: Snapshot,
    pub stack: Vec<Screen>,
    pub notice: Option<(Level, String)>,
    pub busy: Option<String>,
    /// While a background read of Wave runs (its busy line is shown): Esc, Left and q stop the waiting; other keys wait.
    pub reading: Option<ReadKind>,
    pub quit: bool,
    /// Idle ticks to wait before the fleet is read again after a failed read (a frozen screen is the worst case, so no hammering).
    pub fleet_wait: u32,
    /// The account page of the person: read each time the page is opened, kept while it stays open.
    pub account: AccountState,
    /// While the banner plays: where the crest of the wave is.
    pub crest: Option<f32>,
    /// The preview switch of [`super::handoff`] is on and names a program.
    pub preview: bool,
    /// How full the arrow is (0 to 1) while Elara's preview is starting.
    pub loading: Option<f32>,
    /// Whether an environment variable is set in the menu's own shell (never its value).
    pub env_probe: fn(&str) -> bool,
    /// What the last check of this computer found ("1 Warnung"), for the start page.
    pub server_note: Option<String>,
    /// The language of the words of the home page, the search and the help (the pages below the home page are German).
    pub lang: Lang,
    /// The size of the terminal, as the loop last saw it: under 70 columns the home page is one list.
    pub cols: usize,
    pub rows: usize,
    /// The search or the help, over the page that is shown.
    pub overlay: Option<Overlay>,
    awaiting: Await,
}

/// What lies over the page: the search over every action, or the help of the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    Search { query: Input, cursor: usize },
    Help,
}

/// What an entry of an area page does.
#[derive(Debug, Clone, Copy)]
pub enum AreaItem {
    Action(&'static Action),
    /// Opens Wave in the browser.
    OpenWave,
}

pub fn real_env_probe(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|v| !v.is_empty())
}

fn plain_text(s: &str) -> String {
    s.chars().filter(|c| !is_invisible(*c)).collect()
}

impl App {
    pub fn new(snap: Snapshot) -> App {
        App {
            snap,
            stack: vec![Screen::Main { cursor: 0 }],
            notice: None,
            busy: None,
            reading: None,
            fleet_wait: 0,
            account: AccountState::Loading,
            quit: false,
            crest: None,
            preview: false,
            loading: None,
            env_probe: real_env_probe,
            server_note: None,
            lang: Lang::De,
            cols: 100,
            rows: 30,
            overlay: None,
            awaiting: Await::Nothing,
        }
    }

    /// The menu as `stonewave` opens it: the start page, with the agents page one step above.
    pub fn start(snap: Snapshot) -> App {
        let mut app = App::new(snap);
        // nobody signed in (and this computer can keep a sign-in): the cursor waits on "Anmelden", so Enter is all it takes
        let cursor = match app.snap.sign_in {
            State::SignedOut | State::Expired(_) if !app.snap.root => app
                .home_areas()
                .iter()
                .position(|a| *a == HomeArea::Account)
                .unwrap_or(0),
            _ => 0,
        };
        app.stack = vec![Screen::Start { cursor, act: None }];
        app
    }

    /// The menu as `stonewave agents` opens it: the agents page, with the start page behind it.
    pub fn start_at_agents(snap: Snapshot) -> App {
        let mut app = App::start(snap);
        let cursor = app.snap.agents.len();
        app.stack.push(Screen::Main { cursor });
        app
    }

    /// The areas of the home page: what this computer has (no Apps, Elara or Time on a Linux server); as root only its own area.
    pub fn home_areas(&self) -> Vec<HomeArea> {
        home::visible_areas(self.snap.os, self.snap.root)
    }

    /// The window is narrow: one list, and the detail of an area is a page of its own.
    pub fn narrow(&self) -> bool {
        self.cols < home::NARROW
    }

    pub fn with_lang(mut self, lang: Lang) -> App {
        self.lang = lang;
        self
    }

    /// The loop tells the model how big the terminal is (the layout of the home page depends on it).
    pub fn set_size(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
    }

    /// Whether the screen on top shows what the machine says (the main screen and an agent's page).
    pub fn shows_agents(&self) -> bool {
        matches!(
            self.top(),
            Screen::Start { .. } | Screen::Main { .. } | Screen::Agent { .. }
        )
    }

    pub fn top(&self) -> &Screen {
        self.stack.last().expect("the main screen is always there")
    }

    fn say(&mut self, level: Level, text: &str) {
        self.notice = Some((level, plain_text(text)));
    }

    // ---------------------------------------------------------------- keys

    pub fn on_key(&mut self, key: Key) -> Vec<Effect> {
        if key == Key::CtrlC {
            self.quit = true;
            return vec![];
        }
        // the arrow is filling: Esc calls it off, other keys wait
        if self.loading.is_some() {
            if key == Key::Esc {
                self.loading = None;
            }
            return vec![];
        }
        if self.overlay.is_some() {
            return self.overlay_key(key);
        }
        if self.busy.is_some() {
            // a read of Wave runs in the background: leaving it is allowed at once (the key only stops the waiting)
            if self.reading.is_some() && matches!(key, Key::Esc | Key::Left | Key::Char('q' | 'Q'))
            {
                self.reading = None;
                self.busy = None;
                self.awaiting = Await::Nothing;
            }
            return vec![];
        }
        // the search and the help work from every page; in a text field the keys type, so `/` and `?` are letters there (F1 still helps)
        match key {
            Key::F1 => return self.open_help(),
            Key::Char('?') if !self.takes_text() => return self.open_help(),
            Key::Char('/') if !self.takes_text() => return self.open_search(),
            _ => {}
        }
        self.notice = None;
        let Some(screen) = self.stack.pop() else {
            self.quit = true;
            return vec![];
        };
        let fx = match screen {
            Screen::Start { cursor, act } => self.key_start(cursor, act, key),
            Screen::Detail { area, act } => self.key_detail(area, act, key),
            Screen::Area { area, cursor } => self.key_area(area, cursor, key),
            Screen::Server { cursor } => self.key_server(cursor, key),
            Screen::Info(area) => self.key_info(area, key),
            Screen::Account { cursor } => self.key_account(cursor, key),
            Screen::Fleet { cursor, link } => self.key_fleet(cursor, link, key),
            Screen::Tool { cursor } => self.key_tool(cursor, key),
            Screen::Report(r) => self.key_report(*r, key),
            Screen::Main { cursor } => self.key_main(cursor, key),
            Screen::Agent { name, cursor } => self.key_agent(name, cursor, key),
            Screen::Wizard(w) => self.key_wizard(*w, key),
            Screen::Add(a) => self.key_add(*a, key),
            Screen::Output {
                title,
                lines,
                scroll,
            } => self.key_output(title, lines, scroll, key),
            Screen::Confirm(c) => self.key_confirm(*c, key),
        };
        if self.stack.is_empty() {
            self.quit = true;
        }
        fx
    }

    fn move_cursor(cursor: usize, len: usize, key: Key) -> usize {
        match key {
            Key::Up | Key::Char('k') => cursor.saturating_sub(1),
            Key::Down | Key::Char('j') => (cursor + 1).min(len.saturating_sub(1)),
            Key::Home => 0,
            Key::End => len.saturating_sub(1),
            _ => cursor,
        }
    }

    // ---------------------------------------------------------------- the home page and its areas

    /// What the right part of an area lists as things to do (the same rows the detail draws).
    fn entries_of(&self, area: HomeArea) -> Vec<home::Entry> {
        home::detail(&self.snap, area, self.server_note.as_deref(), self.lang).entries
    }

    /// The home page. Up and Down choose an area; Tab picks an action in the right part (then Up and Down choose among them, Enter runs
    /// it, Esc or Left goes back to the list); Enter or Right opens the area. Esc and q leave the menu: this is the top.
    fn key_start(&mut self, cursor: usize, act: Option<usize>, key: Key) -> Vec<Effect> {
        let areas = self.home_areas();
        let cursor = cursor.min(areas.len().saturating_sub(1));
        let Some(area) = areas.get(cursor).copied() else {
            return vec![];
        };
        let n_act = self.entries_of(area).len();
        match (key, act) {
            (Key::Esc | Key::Left, Some(_)) => {
                self.stack.push(Screen::Start { cursor, act: None });
                return vec![];
            }
            (Key::Esc | Key::Char('q' | 'Q'), None) => return vec![],
            (Key::Tab | Key::BackTab, _) => {
                let act = App::cycle(act, n_act, key == Key::BackTab);
                self.stack.push(Screen::Start { cursor, act });
                return vec![];
            }
            (Key::Up | Key::Down | Key::Char('j' | 'k') | Key::Home | Key::End, Some(i)) => {
                let i = App::move_cursor(i, n_act, key);
                self.stack.push(Screen::Start {
                    cursor,
                    act: Some(i),
                });
                return vec![];
            }
            (Key::Char('c' | 'C'), _) => {
                self.stack.push(Screen::Start { cursor, act });
                self.show_command(area, act);
                return vec![];
            }
            _ => {}
        }
        let moved = App::move_cursor(cursor, areas.len(), key);
        if moved != cursor || !matches!(key, Key::Enter | Key::Right) {
            self.stack.push(Screen::Start {
                cursor: moved,
                act: None,
            });
            return vec![];
        }
        self.stack.push(Screen::Start { cursor, act });
        if let Some(i) = act {
            return match self.entries_of(area).get(i) {
                Some(e) => self.run_action(e.action),
                None => vec![],
            };
        }
        if self.narrow() {
            self.stack.push(Screen::Detail { area, act: None });
            return vec![];
        }
        self.open_area(area)
    }

    /// A narrow window: the detail of an area as a page. Up, Down and Tab pick an action, Enter runs it (or opens the area when none is
    /// picked), Esc goes back.
    fn key_detail(&mut self, area: HomeArea, act: Option<usize>, key: Key) -> Vec<Effect> {
        let n_act = self.entries_of(area).len();
        match (key, act) {
            (Key::Esc | Key::Left, Some(_)) => {
                self.stack.push(Screen::Detail { area, act: None });
                return vec![];
            }
            (Key::Esc | Key::Left | Key::Char('q' | 'Q'), None) => return vec![],
            (Key::Tab | Key::Down | Key::Char('j'), _) => {
                let act = App::cycle(act, n_act, false);
                self.stack.push(Screen::Detail { area, act });
                return vec![];
            }
            (Key::BackTab | Key::Up | Key::Char('k'), _) => {
                let act = App::cycle(act, n_act, true);
                self.stack.push(Screen::Detail { area, act });
                return vec![];
            }
            (Key::Char('c' | 'C'), _) => {
                self.stack.push(Screen::Detail { area, act });
                self.show_command(area, act);
                return vec![];
            }
            (Key::Enter | Key::Right, _) => {}
            _ => {
                self.stack.push(Screen::Detail { area, act });
                return vec![];
            }
        }
        self.stack.push(Screen::Detail { area, act });
        match act {
            Some(i) => match self.entries_of(area).get(i) {
                Some(e) => self.run_action(e.action),
                None => vec![],
            },
            None => self.open_area(area),
        }
    }

    /// Tab: none, the first action, the next, ..., none again (Shift-Tab the other way round).
    fn cycle(act: Option<usize>, n: usize, back: bool) -> Option<usize> {
        if n == 0 {
            return None;
        }
        match (act, back) {
            (None, false) => Some(0),
            (None, true) => Some(n - 1),
            (Some(i), false) if i + 1 < n => Some(i + 1),
            (Some(i), true) if i > 0 => Some(i - 1),
            _ => None,
        }
    }

    /// `c`: the command that does the same, said in a line. This program has no way to the clipboard (and no dependency for one), so it says so
    /// instead of pretending.
    fn show_command(&mut self, area: HomeArea, act: Option<usize>) {
        let entries = self.entries_of(area);
        let Some(e) = entries.get(act.unwrap_or(0)) else {
            return;
        };
        if e.action.argv.is_empty() {
            return;
        }
        let text = format!(
            "{} {}",
            e.action.command_line(),
            self.lang.pick(
                "(Kopieren ist hier nicht eingebaut: markiere den Befehl mit der Maus.)",
                "(Copying is not built in here: select the command with the mouse.)"
            )
        );
        self.say(Level::Ok, &text);
    }

    /// Enter on an area of the home page: the page that area has (the agents, the server, the sign-in, ...), or an area page.
    fn open_area(&mut self, area: HomeArea) -> Vec<Effect> {
        match area {
            HomeArea::Agents => {
                // the first entry of the agents page is "Agent hinzufügen": that is where the cursor starts
                let cursor = self.snap.agents.len();
                self.stack.push(Screen::Main { cursor });
                vec![Effect::Refresh]
            }
            HomeArea::ThisComputer => {
                // not a Linux server: one calm page (the sentence of `platform`), nothing to choose and nothing that could start
                if super::start::not_a_server(self.snap.os).is_some() {
                    self.stack.push(Screen::Info(Area::Server));
                } else {
                    self.stack.push(Screen::Server { cursor: 0 });
                }
                vec![]
            }
            HomeArea::Account => match self.snap.sign_in {
                // signed in: who it is and what can be done; otherwise Enter signs in straight away, no page in between
                State::SignedIn(_) => self.open_account(),
                State::NoKeychain => {
                    self.stack.push(Screen::Info(Area::SignIn));
                    vec![]
                }
                State::SignedOut | State::Expired(_) => self.sign_in(),
            },
            HomeArea::Elara if self.preview => {
                self.enter_preview();
                vec![]
            }
            // the overview and the areas that are only announced
            _ => {
                self.stack.push(Screen::Area { area, cursor: 0 });
                vec![]
            }
        }
    }

    /// Enter on Elara while the preview switch is on: where her arrow is on screen it starts to fill, from anywhere
    /// else (the search) the menu goes there first.
    fn enter_preview(&mut self) {
        let row = self
            .home_areas()
            .iter()
            .position(|a| *a == HomeArea::Elara)
            .unwrap_or(0);
        let narrow = self.narrow();
        let shown = match self.stack.last() {
            Some(Screen::Start { cursor, .. }) => !narrow && *cursor == row,
            Some(Screen::Detail { area, .. }) => *area == HomeArea::Elara,
            _ => false,
        };
        if shown {
            self.loading = Some(0.0);
            return;
        }
        self.stack = vec![Screen::Start {
            cursor: row,
            act: None,
        }];
        if narrow {
            self.stack.push(Screen::Detail {
                area: HomeArea::Elara,
                act: None,
            });
        }
    }

    /// A calm line when the preview did not end well.
    fn handed_back(&mut self, ended: super::handoff::Ended) {
        use super::handoff::Ended;
        let text = match ended {
            Ended::Fine | Ended::Interrupted => return,
            Ended::Failed(code) => {
                let code = code.map(|c| format!(" (Code {c})")).unwrap_or_default();
                format!(
                    "{}{code}.",
                    self.lang.pick(
                        "Elara ist unerwartet beendet worden",
                        "Elara ended unexpectedly"
                    )
                )
            }
            Ended::NotStarted => self
                .lang
                .pick(
                    "Elara ließ sich nicht starten.",
                    "Elara could not be started.",
                )
                .to_owned(),
        };
        self.say(Level::Bad, &text);
    }

    /// What an area page lists.
    pub fn area_items(&self, area: HomeArea) -> Vec<AreaItem> {
        match area {
            HomeArea::Overview => self
                .entries_of(area)
                .iter()
                .map(|e| AreaItem::Action(e.action))
                .collect(),
            HomeArea::Wave => vec![AreaItem::OpenWave],
            _ => Vec::new(),
        }
    }

    /// An area page: Up and Down choose, Enter does it, Esc goes back.
    fn key_area(&mut self, area: HomeArea, cursor: usize, key: Key) -> Vec<Effect> {
        if matches!(key, Key::Esc | Key::Char('q' | 'Q') | Key::Left) {
            return vec![];
        }
        let items = self.area_items(area);
        let cursor = App::move_cursor(cursor, items.len().max(1), key);
        self.stack.push(Screen::Area { area, cursor });
        if key != Key::Enter {
            return vec![];
        }
        match items.get(cursor) {
            Some(AreaItem::Action(a)) => self.run_action(a),
            Some(AreaItem::OpenWave) => {
                let url = home::wave_url(&self.snap);
                let text = self.lang.pick(
                    "Wave wird im Browser geöffnet",
                    "Opening Wave in the browser",
                );
                self.say(Level::Ok, &format!("{text}: {url}"));
                vec![Effect::OpenLink { url }]
            }
            None => vec![],
        }
    }

    /// The Konto page of a signed-in person: the facts of the sign-in at once, the plan and the end date read from the account beside the menu.
    fn open_account(&mut self) -> Vec<Effect> {
        self.account = AccountState::Loading;
        self.stack.push(Screen::Account { cursor: 0 });
        vec![Effect::FetchAccount]
    }

    /// The portal of the account that issued the sign-in (the only link the Konto page has).
    pub fn portal_url(&self) -> Option<String> {
        match &self.snap.sign_in {
            State::SignedIn(i) | State::Expired(i) if !i.account.is_empty() => {
                Some(format!("{}/portal", i.account.trim_end_matches('/')))
            }
            _ => None,
        }
    }

    /// The company: read from Wave in the background when somebody is signed in; otherwise a page that says why and signs in on Enter.
    fn open_company(&mut self) -> Vec<Effect> {
        match self.snap.sign_in {
            State::SignedIn(_) => {
                self.awaiting = Await::ShowAndRefresh("Firma".into());
                self.busy = Some("Die Firma wird gelesen …".into());
                self.reading = Some(ReadKind::Company);
                vec![Effect::CaptureRead {
                    title: "Firma".into(),
                    args: vec!["company".into(), "show".into()],
                }]
            }
            _ => {
                self.stack.push(Screen::Info(Area::Company));
                vec![]
            }
        }
    }

    /// The fleet page (or the page that says why there is none).
    fn open_fleet(&mut self) -> Vec<Effect> {
        match self.snap.sign_in {
            State::SignedIn(_) => {
                self.stack.push(Screen::Fleet {
                    cursor: 0,
                    link: None,
                });
                // the page says "wird gelesen" while the first read runs (not a busy line, so every key works)
                self.fleet_wait = 0;
                vec![Effect::FetchFleet]
            }
            _ => {
                self.stack.push(Screen::Info(Area::Fleet));
                vec![]
            }
        }
    }

    /// Runs an action the way its menu entry does, or opens its page: from the right part of the home page, from an area page and from the
    /// search. What it opens lies on top of the page it came from, so Esc is one step back.
    pub fn run_action(&mut self, a: &'static Action) -> Vec<Effect> {
        let args = |v: &[&str]| -> Vec<String> { v.iter().map(|s| (*s).to_owned()).collect() };
        if a.state == ActionState::Coming {
            if a.area == HomeArea::Elara && self.preview {
                self.enter_preview();
                return vec![];
            }
            self.stack.push(Screen::Area {
                area: a.area,
                cursor: 0,
            });
            return vec![];
        }
        match a.id {
            "overview.start" => self.capture(
                "Startseite",
                args(&["--plain"]),
                Await::Show("Startseite".into()),
                "Einen Moment …",
            ),
            "overview.actions" => self.capture(
                "Aktionen",
                args(&["actions"]),
                Await::Show("Aktionen".into()),
                "Einen Moment …",
            ),
            "account.login" => match self.snap.sign_in {
                State::NoKeychain => {
                    self.stack.push(Screen::Info(Area::SignIn));
                    vec![]
                }
                _ => self.sign_in(),
            },
            "account.logout" => {
                if matches!(self.snap.sign_in, State::SignedIn(_)) {
                    self.logout_confirm();
                } else {
                    self.say(
                        Level::Warn,
                        self.lang
                            .pick("Du bist nicht angemeldet.", "You are not signed in."),
                    );
                }
                vec![]
            }
            "account.whoami" | "account.show" => {
                match self.snap.sign_in {
                    State::SignedIn(_) => return self.open_account(),
                    State::NoKeychain => self.stack.push(Screen::Info(Area::SignIn)),
                    _ => self.say(
                        Level::Warn,
                        self.lang
                            .pick("Du bist nicht angemeldet.", "You are not signed in."),
                    ),
                }
                vec![]
            }
            "account.company" => self.open_company(),
            "agents.fleet" => self.open_fleet(),
            "agents.list" => {
                self.stack.push(Screen::Main { cursor: 0 });
                vec![Effect::Refresh]
            }
            "agents.connect" => {
                let cursor = self.snap.agents.len() + 1;
                self.stack.push(Screen::Main { cursor });
                self.stack.push(Screen::Wizard(Box::new(Wizard::start())));
                vec![]
            }
            "agents.status" => {
                let cursor = self.snap.agents.len() + 2;
                self.stack.push(Screen::Main { cursor });
                let lines = super::view::status_lines(&self.snap);
                self.stack.push(Screen::Output {
                    title: "Status".into(),
                    lines,
                    scroll: 0,
                });
                vec![]
            }
            // the rest of the agent commands work on one agent: its page offers them
            id if id.starts_with("agents.") => {
                self.stack.push(Screen::Main { cursor: 0 });
                if self.snap.agents.is_empty() {
                    self.say(
                        Level::Warn,
                        self.lang.pick(
                            "Es ist noch kein Agent verbunden.",
                            "No agent is connected yet.",
                        ),
                    );
                } else {
                    self.say(
                        Level::Ok,
                        "Wähle einen Agenten: auf seiner Seite stehen Station, Trennen und mehr.",
                    );
                }
                vec![]
            }
            "this_computer.update_check" | "this_computer.update_install" => {
                // only looks first (`update --check`); the question to install comes after the answer
                self.stack.push(Screen::Tool { cursor: 1 });
                self.capture(
                    "Updates",
                    args(&["update", "--check"]),
                    Await::UpdateCheck,
                    "Es wird nach Updates gesucht …",
                )
            }
            id if id.starts_with("this_computer.") => {
                let what = match id {
                    "this_computer.status" => Some(ServerWhat::Status),
                    "this_computer.doctor" => Some(ServerWhat::Check),
                    "this_computer.health" => Some(ServerWhat::Health),
                    "this_computer.updates" => Some(ServerWhat::Updates),
                    "this_computer.logs" => Some(ServerWhat::Logs),
                    "this_computer.services" => Some(ServerWhat::Services),
                    "this_computer.connect_pc" => Some(ServerWhat::Connect),
                    "this_computer.setup_server" => Some(ServerWhat::Setup),
                    "this_computer.revoke_server" => Some(ServerWhat::Revoke),
                    "this_computer.disconnect_pc" => Some(ServerWhat::Disconnect),
                    _ => None,
                };
                let entries = server_entries(self.snap.os);
                let found = what.and_then(|w| entries.iter().position(|e| e.what == w));
                match found {
                    Some(i) => {
                        self.stack.push(Screen::Server { cursor: i });
                        self.run_server_entry(entries[i])
                    }
                    // `connect` on a server: the server page, where setting up is
                    None => self.open_area(HomeArea::ThisComputer),
                }
            }
            _ => self.open_area(a.area),
        }
    }

    // ---------------------------------------------------------------- the search and the help

    /// Whether the page on top has a text field: there the keys type, `/` and `?` included.
    fn takes_text(&self) -> bool {
        match self.stack.last() {
            Some(Screen::Wizard(w)) => wizard_has_text(w),
            Some(Screen::Add(a)) => a.step == AddStep::Name,
            _ => false,
        }
    }

    fn open_search(&mut self) -> Vec<Effect> {
        if self.busy.is_none() {
            self.overlay = Some(Overlay::Search {
                query: Input::default(),
                cursor: 0,
            });
        }
        vec![]
    }

    fn open_help(&mut self) -> Vec<Effect> {
        if self.busy.is_none() {
            self.overlay = Some(Overlay::Help);
        }
        vec![]
    }

    /// What the search finds for what is typed so far.
    pub fn hits(&self) -> Vec<home::Hit> {
        match &self.overlay {
            Some(Overlay::Search { query, .. }) => {
                home::search(&self.snap, &query.value(), self.lang)
            }
            _ => Vec::new(),
        }
    }

    fn overlay_key(&mut self, key: Key) -> Vec<Effect> {
        let hits = self.hits();
        let Some(overlay) = self.overlay.take() else {
            return vec![];
        };
        match overlay {
            // the help closes on any of the keys that opened it, and on Esc and Enter
            Overlay::Help => {
                if !matches!(
                    key,
                    Key::Esc | Key::Enter | Key::F1 | Key::Left | Key::Char('?' | 'q' | 'Q')
                ) {
                    self.overlay = Some(Overlay::Help);
                }
                vec![]
            }
            Overlay::Search { mut query, cursor } => {
                let mut cursor = cursor;
                match key {
                    Key::Esc => return vec![],
                    Key::F1 => {
                        self.overlay = Some(Overlay::Help);
                        return vec![];
                    }
                    Key::Up => cursor = cursor.saturating_sub(1),
                    Key::Down => cursor = (cursor + 1).min(hits.len().saturating_sub(1)),
                    Key::PageUp => cursor = cursor.saturating_sub(5),
                    Key::PageDown => cursor = (cursor + 5).min(hits.len().saturating_sub(1)),
                    Key::Enter => {
                        let Some(hit) = hits.get(cursor.min(hits.len().saturating_sub(1))) else {
                            self.overlay = Some(Overlay::Search { query, cursor });
                            return vec![];
                        };
                        self.notice = None;
                        return self.run_action(hit.action);
                    }
                    Key::Tab | Key::BackTab => {}
                    other => {
                        if query.edit(other) {
                            cursor = 0;
                        }
                    }
                }
                self.overlay = Some(Overlay::Search { query, cursor });
                vec![]
            }
        }
    }

    /// Company, fleet and sign-in without a sign-in to use: Esc goes back; Enter signs in where that makes sense (the company page,
    /// when this computer can keep a sign-in); every other key does nothing.
    fn key_info(&mut self, area: Area, key: Key) -> Vec<Effect> {
        if matches!(key, Key::Esc | Key::Char('q' | 'Q') | Key::Left) {
            return vec![];
        }
        if key == Key::Enter
            && matches!(area, Area::Company | Area::Fleet)
            && matches!(self.snap.sign_in, State::SignedOut | State::Expired(_))
        {
            return self.sign_in();
        }
        self.stack.push(Screen::Info(area));
        vec![]
    }

    /// The sign-in: `stonewave login` with the terminal. The device code stays on the screen while the browser is open.
    fn sign_in(&mut self) -> Vec<Effect> {
        self.awaiting = Await::SignIn;
        vec![Effect::Interactive {
            args: vec!["login".into()],
        }]
    }

    /// The fleet page: Up and Down choose an open approval, Enter shows its link (and opens it when it is Wave's own), Esc goes back.
    /// Nothing here changes anything in Wave: approvals are decided there.
    fn key_fleet(&mut self, cursor: usize, link: Option<String>, key: Key) -> Vec<Effect> {
        if matches!(key, Key::Esc | Key::Char('q' | 'Q') | Key::Left) {
            return vec![];
        }
        let mut fx = vec![];
        // a key on a page that could not be read is a new try
        if matches!(
            self.snap.fleet,
            FleetState::Failed(_) | FleetState::Unavailable
        ) {
            self.fleet_wait = 0;
            fx.push(Effect::FetchFleet);
        }
        let items = match &self.snap.fleet {
            FleetState::Loaded(f) => f.approvals.clone(),
            _ => Vec::new(),
        };
        let cursor =
            App::move_cursor(cursor, items.len().max(1), key).min(items.len().saturating_sub(1));
        let mut link = link;
        if key == Key::Enter
            && let Some(a) = items.get(cursor)
        {
            link = Some(a.url.clone());
            if let FleetState::Loaded(f) = &self.snap.fleet
                && f.link_is_waves(&a.url)
            {
                fx.push(Effect::OpenLink { url: a.url.clone() });
            }
        }
        self.stack.push(Screen::Fleet { cursor, link });
        fx
    }

    /// The fleet is read again where it is shown: on the start page and the fleet page, when somebody is signed in.
    /// One idle tick: whether the fleet is read now. After a failed read it waits `FLEET_RETRY_TICKS` ticks (60 s).
    pub fn fleet_tick(&mut self) -> bool {
        if !self.wants_fleet() {
            return false;
        }
        if self.fleet_wait > 0 {
            self.fleet_wait -= 1;
            return false;
        }
        true
    }

    pub fn wants_fleet(&self) -> bool {
        matches!(self.snap.sign_in, State::SignedIn(_))
            && matches!(
                self.top(),
                Screen::Start { .. } | Screen::Detail { .. } | Screen::Fleet { .. }
            )
    }

    /// What the menu reads right after it opened: the fleet, so the start page can say how it is.
    pub fn first_effects(&self) -> Vec<Effect> {
        if self.wants_fleet() && self.snap.fleet == FleetState::Unknown {
            vec![Effect::FetchFleet]
        } else {
            vec![]
        }
    }

    /// Whether somebody is signed in, for the loop: a late fleet answer without a sign-in is dropped.
    pub fn signed_in(&self) -> bool {
        matches!(self.snap.sign_in, State::SignedIn(_))
    }

    /// The fleet did not answer in time: one honest sentence, and the next idle tick (5 s) asks again.
    fn fleet_slow(&mut self) {
        self.fleet_wait = 0;
        self.snap.fleet = FleetState::Failed(words::WAVE_SLOW.into());
    }

    fn fleet_read(&mut self, r: Result<FleetView, FleetErr>) {
        self.fleet_wait = if r.is_ok() { 0 } else { FLEET_RETRY_TICKS };
        self.snap.fleet = match r {
            Ok(f) => FleetState::Loaded(f),
            Err(FleetErr::Unavailable) => FleetState::Unavailable,
            Err(FleetErr::Other(s)) => FleetState::Failed(s),
        };
        self.fix_cursors();
    }

    /// Signed in: "Im Browser öffnen", "Neu anmelden" and "Abmelden …" (a question with Nein as the default). `r` reads the account again.
    fn key_account(&mut self, cursor: usize, key: Key) -> Vec<Effect> {
        if matches!(key, Key::Esc | Key::Char('q' | 'Q') | Key::Left) {
            return vec![];
        }
        let cursor = App::move_cursor(cursor, ACCOUNT_ENTRIES, key);
        self.stack.push(Screen::Account { cursor });
        if key == Key::Char('r') && matches!(self.account, AccountState::Failed(_)) {
            self.account = AccountState::Loading;
            return vec![Effect::FetchAccount];
        }
        if key != Key::Enter {
            return vec![];
        }
        match cursor {
            0 => match self.portal_url() {
                Some(url) => {
                    let text = self.lang.pick(
                        "Das Konto wird im Browser geöffnet",
                        "Opening the account in the browser",
                    );
                    self.say(Level::Ok, &format!("{text}: {url}"));
                    vec![Effect::OpenLink { url }]
                }
                None => vec![],
            },
            1 => self.sign_in(),
            _ => {
                self.logout_confirm();
                vec![]
            }
        }
    }

    fn account_read(&mut self, r: Result<AccountView, AccountErr>) {
        self.account = match r {
            Ok(a) => AccountState::Loaded(a),
            Err(e) => AccountState::Failed(e),
        };
    }

    /// The question before signing out: one sentence on what follows, "Nein" is the default.
    fn logout_confirm(&mut self) {
        self.confirm(
            "Abmelden".into(),
            vec![
                "Das Werkzeug vergisst deine Anmeldung auf diesem Computer und beendet sie im Konto.".into(),
                "Agenten und Server bleiben, wie sie sind.".into(),
            ],
            Effect::Capture {
                title: "Abmelden".into(),
                args: vec!["logout".into()],
            },
            Await::ShowAndRefresh("Abmelden".into()),
        );
    }

    fn key_tool(&mut self, cursor: usize, key: Key) -> Vec<Effect> {
        if matches!(key, Key::Esc | Key::Char('q' | 'Q') | Key::Left) {
            return vec![];
        }
        let cursor = App::move_cursor(cursor, TOOL_ENTRIES, key);
        self.stack.push(Screen::Tool { cursor });
        if key != Key::Enter {
            return vec![];
        }
        if cursor == 1 {
            // only looks: `stonewave update --check` (exit 1 = there is something newer); the question comes after the answer
            return self.capture(
                "Updates",
                vec!["update".into(), "--check".into()],
                Await::UpdateCheck,
                "Es wird nach Updates gesucht …",
            );
        }
        // the help text of the typed command
        self.capture(
            "Hilfe",
            vec!["--help".into()],
            Await::Show("Hilfe".into()),
            "Einen Moment …",
        )
    }

    /// The answer of `update --check`: 0 = nothing newer (said as it is), 1 = something newer (then the question, with Nein as the default).
    fn after_update_check(&mut self, code: i32, mut lines: Vec<String>) {
        if code == 1 && !self.snap.root {
            lines.push(String::new());
            lines.push("Soll das Menü `stonewave update` jetzt starten? Der Befehl prüft die Datei, ersetzt das Programm erst danach und lässt dabei alles beim Alten, wenn eine Prüfung scheitert.".into());
            self.confirm(
                "Jetzt aktualisieren?".into(),
                lines,
                Effect::Interactive {
                    args: vec!["update".into()],
                },
                Await::UpdateRan,
            );
            return;
        }
        if lines.is_empty() {
            lines.push(format!("Das Programm hat nichts ausgegeben (Code {code})."));
        }
        self.stack.push(Screen::Output {
            title: "Updates".into(),
            lines,
            scroll: 0,
        });
    }

    fn key_report(&mut self, mut r: Report, key: Key) -> Vec<Effect> {
        match key {
            Key::Up | Key::Char('k') => r.scroll = r.scroll.saturating_sub(1),
            Key::Down | Key::Char('j') => r.scroll += 1,
            Key::PageUp => r.scroll = r.scroll.saturating_sub(10),
            Key::PageDown => r.scroll += 10,
            Key::Home => r.scroll = 0,
            Key::End => r.scroll = usize::MAX / 2,
            Key::Enter | Key::Esc | Key::Char('q' | 'Q') | Key::Left => return vec![],
            _ => {}
        }
        self.stack.push(Screen::Report(Box::new(r)));
        vec![]
    }

    fn key_server(&mut self, cursor: usize, key: Key) -> Vec<Effect> {
        if matches!(key, Key::Esc | Key::Char('q' | 'Q') | Key::Left) {
            return vec![];
        }
        let entries = server_entries(self.snap.os);
        let cursor = App::move_cursor(cursor, entries.len(), key);
        self.stack.push(Screen::Server { cursor });
        if key != Key::Enter {
            return vec![];
        }
        self.run_server_entry(entries[cursor])
    }

    /// What an entry of the server area does: the page, the check or the question. Also the way the home page and the search run those actions.
    fn run_server_entry(&mut self, entry: ServerEntry) -> Vec<Effect> {
        // what changes something, or reads what only root may read, never starts without root: the menu does not call sudo, it says the
        // exact typed command
        if entry.needs_root && !self.snap.root {
            self.stack.push(Screen::Output {
                title: entry.title.into(),
                lines: needs_root_lines(entry.typed),
                scroll: 0,
            });
            return vec![];
        }
        let words = |a: &[&str]| -> Vec<String> { a.iter().map(|s| (*s).to_owned()).collect() };
        match entry.what {
            // the PC is connected by the command itself, in the terminal; the menu says first what it does, and the command asks again
            ServerWhat::Connect => {
                self.confirm(
                    "Diesen PC verbinden?".into(),
                    vec![
                        "Dieser PC wird mit Wave verbunden.".into(),
                        String::new(),
                        "Du meldest dich im Browser an. Dafür brauchst du keine Administrator-Rechte.".into(),
                        "Der Schlüssel dieses PCs bleibt in deinem Profil und ist nur für dein Konto lesbar.".into(),
                        "Danach läuft im Hintergrund eine Aufgabe deines Benutzers (`Stonewave-PC`). Sie schickt jede Minute einen Bericht nach außen und nimmt nichts von Wave an.".into(),
                        String::new(),
                        "Soll das Menü `stonewave connect` jetzt starten? Der Befehl fragt danach selbst noch einmal.".into(),
                    ],
                    Effect::Interactive {
                        args: vec!["connect".into()],
                    },
                    Await::ServerRan("Das Verbinden ist beendet."),
                );
                vec![]
            }
            // the same: the menu says first what happens, and the question has "Nein" as the answer that Enter gives
            ServerWhat::Disconnect => {
                self.confirm(
                    "Diesen PC von Wave trennen?".into(),
                    vec![
                        "Dieser PC wird von Wave getrennt.".into(),
                        String::new(),
                        "Er meldet sich dann nicht mehr; Wave zeigt ihn offline.".into(),
                        "Die Hintergrundaufgabe `Stonewave-PC` wird beendet und entfernt (nur sie, nur die gemerkten Prozesse).".into(),
                        "Der Schlüssel bleibt auf diesem PC. `stonewave connect` verbindet ihn wieder, ohne neue Anmeldung.".into(),
                        "Das geht ohne Internet und ohne Administrator-Rechte.".into(),
                        String::new(),
                        "Soll das Menü `stonewave revoke --yes` jetzt starten? Du hast hier schon gefragt, der Befehl fragt nicht noch einmal.".into(),
                    ],
                    Effect::Interactive {
                        args: vec!["revoke".into(), "--yes".into()],
                    },
                    Await::ServerRan("Das Trennen ist beendet."),
                );
                vec![]
            }
            ServerWhat::Check => self.capture(
                entry.title,
                words(&["doctor", "--json"]),
                Await::Report(ReportKind::Doctor),
                if self.snap.os == Os::Windows {
                    "Der PC wird geprüft …"
                } else {
                    "Der Server wird geprüft …"
                },
            ),
            ServerWhat::Health => self.capture(
                entry.title,
                words(&["doctor", "--health", "--json"]),
                Await::Report(ReportKind::Health),
                "Die Gesundheit wird geprüft …",
            ),
            ServerWhat::Updates => self.capture(
                entry.title,
                words(&["server", "updates", "--json"]),
                Await::Report(ReportKind::Updates),
                "Die Updates werden angesehen …",
            ),
            ServerWhat::Services => self.capture(
                entry.title,
                words(&["server", "services", "--json"]),
                Await::Report(ReportKind::Services),
                "Die Dienste werden angesehen …",
            ),
            ServerWhat::Logs => self.capture(
                entry.title,
                words(&["server", "logs", "--errors", "--since", "1h", "--json"]),
                Await::Report(ReportKind::Logs),
                if self.snap.os == Os::Windows {
                    "Die Logs werden gelesen …"
                } else {
                    "Das Journal wird gelesen …"
                },
            ),
            ServerWhat::Status => self.capture(
                entry.title,
                words(&["status", "--json"]),
                Await::Report(ReportKind::Status),
                if self.snap.os == Os::Windows {
                    "Der Zustand wird gelesen …"
                } else {
                    "Die Leitung wird angesehen …"
                },
            ),
            // the preview first: what the command itself says it would do (`--dry-run`), nothing is changed
            ServerWhat::Setup => self.capture(
                entry.title,
                words(&["setup", "--dry-run"]),
                Await::SetupPreview,
                "Die Vorschau wird erstellt …",
            ),
            ServerWhat::Revoke => self.capture(
                entry.title,
                words(&["revoke", "--dry-run"]),
                Await::RevokePreview,
                "Die Vorschau wird erstellt …",
            ),
        }
    }

    /// A command said it is not for this computer: its sentence on a normal output page (no red line, no JSON).
    fn show_not_here(&mut self, code: i32, lines: &[String]) {
        let message = not_here(code, lines).unwrap_or_default();
        self.stack.push(Screen::Output {
            title: crate::agent::words::AREA_SERVER.into(),
            lines: vec![message],
            scroll: 0,
        });
    }

    /// The preview of `setup` or `revoke` is there: it is shown whole, followed by the question (Nein is the default).
    fn ask_after_preview(&mut self, what: ServerWhat, code: i32, lines: Vec<String>) {
        let (title, typed, done) = match what {
            ServerWhat::Revoke => ("Zugang sperren?", "revoke", "Das Sperren ist beendet."),
            _ => ("Server einrichten?", "setup", "Das Einrichten ist beendet."),
        };
        if not_here(code, &lines).is_some() {
            self.show_not_here(code, &lines);
            return;
        }
        if code != 0 {
            self.stack.push(Screen::Output {
                title: title.into(),
                lines,
                scroll: 0,
            });
            self.say(
                Level::Bad,
                "Die Vorschau meldet ein Problem (siehe oben). Es wurde nichts geändert.",
            );
            return;
        }
        let mut text = lines;
        text.push(String::new());
        text.push("Das war nur die Vorschau: Es wurde nichts geändert.".into());
        let yes = Effect::Interactive {
            args: vec![typed.into()],
        };
        let await_ = Await::ServerRan(done);
        if what == ServerWhat::Revoke {
            text.push("Alle Agenten verlieren den Zugang zu diesem Server. Sperren?".into());
            let again = Confirm {
                title: "Wirklich sperren?".into(),
                lines: vec![
                    "Alle Agenten verlieren den Zugang zu diesem Server.".into(),
                    "Der Befehl `stonewave revoke` fragt danach selbst noch einmal.".into(),
                ],
                cursor: 0,
                scroll: 0,
                yes,
                await_,
                again: None,
            };
            self.stack.push(Screen::Confirm(Box::new(Confirm {
                title: title.into(),
                lines: text,
                cursor: 0,
                scroll: 0,
                yes: Effect::Refresh,
                await_: Await::Nothing,
                again: Some(Box::new(again)),
            })));
        } else {
            text.push("Soll das Menü `stonewave setup` jetzt starten? Der Befehl fragt danach selbst noch einmal.".into());
            self.confirm(title.into(), text, yes, await_);
        }
    }

    fn key_main(&mut self, cursor: usize, key: Key) -> Vec<Effect> {
        let n = if self.snap.root {
            1
        } else {
            self.snap.agents.len() + MAIN_EXTRAS
        };
        if matches!(key, Key::Char('q' | 'Q') | Key::Esc) {
            return vec![];
        }
        let cursor = App::move_cursor(cursor, n, key);
        if key != Key::Enter {
            self.stack.push(Screen::Main { cursor });
            return vec![];
        }
        if self.snap.root {
            self.stack.push(Screen::Main { cursor });
            return vec![];
        }
        let agents = self.snap.agents.len();
        if cursor < agents {
            let name = self.snap.agents[cursor].name.clone();
            self.stack.push(Screen::Main { cursor });
            self.stack.push(Screen::Agent { name, cursor: 0 });
            return vec![];
        }
        self.stack.push(Screen::Main { cursor });
        match cursor - agents {
            0 => self.stack.push(Screen::Add(Box::new(Add::start()))),
            1 => self.stack.push(Screen::Wizard(Box::new(Wizard::start()))),
            2 => {
                let lines = super::view::status_lines(&self.snap);
                self.stack.push(Screen::Output {
                    title: "Status".into(),
                    lines,
                    scroll: 0,
                });
            }
            _ => {
                self.stack.pop();
            }
        }
        vec![]
    }

    fn key_output(
        &mut self,
        title: String,
        lines: Vec<String>,
        scroll: usize,
        key: Key,
    ) -> Vec<Effect> {
        let scroll = match key {
            Key::Up | Key::Char('k') => scroll.saturating_sub(1),
            Key::Down | Key::Char('j') => scroll + 1,
            Key::PageUp => scroll.saturating_sub(10),
            Key::PageDown => scroll + 10,
            Key::Home => 0,
            Key::End => usize::MAX / 2,
            Key::Enter | Key::Esc | Key::Char('q') => return vec![],
            _ => scroll,
        };
        self.stack.push(Screen::Output {
            title,
            lines,
            scroll,
        });
        vec![]
    }

    fn confirm(&mut self, title: String, lines: Vec<String>, yes: Effect, await_: Await) {
        self.stack.push(Screen::Confirm(Box::new(Confirm {
            title,
            lines,
            cursor: 0,
            scroll: 0,
            yes,
            await_,
            again: None,
        })));
    }

    fn key_confirm(&mut self, mut c: Confirm, key: Key) -> Vec<Effect> {
        match key {
            Key::Esc | Key::Char('n' | 'N' | 'q') => return vec![],
            Key::Char('y' | 'Y' | 'j' | 'J') => return self.confirmed(c),
            Key::PageUp => c.scroll = c.scroll.saturating_sub(5),
            Key::PageDown => c.scroll += 5,
            Key::Up | Key::Down | Key::Left | Key::Right | Key::Tab | Key::BackTab => {
                c.cursor = 1 - c.cursor
            }
            Key::Enter if c.cursor == 1 => return self.confirmed(c),
            // Enter on "Nein" (the default) is a no
            Key::Enter => return vec![],
            _ => {}
        }
        self.stack.push(Screen::Confirm(Box::new(c)));
        vec![]
    }

    fn confirmed(&mut self, c: Confirm) -> Vec<Effect> {
        if let Some(next) = c.again {
            self.stack.push(Screen::Confirm(next));
            return vec![];
        }
        if !matches!(c.yes, Effect::Interactive { .. }) {
            self.busy = Some("Einen Moment …".into());
        }
        self.awaiting = c.await_;
        vec![c.yes]
    }

    fn key_agent(&mut self, name: String, cursor: usize, key: Key) -> Vec<Effect> {
        let Some(row) = self.snap.agent(&name).cloned() else {
            // the agent is gone (disconnected): back to the main screen
            return vec![];
        };
        let actions = agent_actions(&row, self.snap.os);
        if matches!(key, Key::Esc | Key::Char('q' | 'Q') | Key::Left) {
            return vec![];
        }
        let cursor =
            App::move_cursor(cursor, actions.len(), key).min(actions.len().saturating_sub(1));
        self.stack.push(Screen::Agent { name, cursor });
        if key != Key::Enter {
            return vec![];
        }
        let action = actions[cursor].clone();
        self.do_action(&row, action)
    }

    fn capture(&mut self, title: &str, args: Vec<String>, then: Await, busy: &str) -> Vec<Effect> {
        self.awaiting = then;
        self.busy = Some(busy.to_owned());
        vec![Effect::Capture {
            title: title.to_owned(),
            args,
        }]
    }

    fn do_action(&mut self, row: &AgentRow, action: AgentAction) -> Vec<Effect> {
        let name = row.name.clone();
        let claude = self.snap.claude.clone();
        let words = |a: &[&str]| -> Vec<String> { a.iter().map(|s| (*s).to_owned()).collect() };
        match action {
            AgentAction::Status => {
                let title = format!("Status von {name}");
                let args = words(&["agent", "station", "status", "--agent", &name]);
                self.capture(
                    &title,
                    args,
                    Await::Show(title.clone()),
                    "Status wird gelesen …",
                )
            }
            AgentAction::CheckWave => {
                let title = format!("Verbindung von {name} zu Wave");
                let args = words(&["agent", "status", "--agent", &name]);
                self.capture(
                    &title,
                    args,
                    Await::Show(title.clone()),
                    self.lang.pick("Wave wird gefragt …", "Asking Wave …"),
                )
            }
            AgentAction::SetUpStation => {
                let w = Wizard::for_agent(row, &self.snap);
                let fx = self.fetch_rooms(&w);
                self.stack.push(Screen::Wizard(Box::new(w)));
                fx
            }
            AgentAction::RunHere => {
                let Some(p) = &row.profile else { return vec![] };
                let mut args = vec!["agent".to_owned()];
                args.extend(station_command(p, claude.as_deref(), &[]));
                let mut lines = vec![
                    "Die Station läuft in diesem Terminal und wacht über den Posteingang von Wave."
                        .to_owned(),
                    "Strg-C beendet sie und bringt dich zurück ins Menü.".to_owned(),
                    String::new(),
                    format!("Räume: {}", p.room_names.join(", ")),
                ];
                if let (
                    Some(n),
                    KeyState::Env {
                        set_here: false, ..
                    },
                ) = (&p.key_env, &row.key)
                {
                    lines.push(String::new());
                    lines.push(format!(
                        "Achtung: die Variable {n} ist in dieser Shell nicht gesetzt. Beende das Menü und starte es durch den Secret-Store-Befehl."
                    ));
                }
                self.confirm(
                    format!("Station von {name} jetzt starten?"),
                    lines,
                    Effect::Interactive { args },
                    Await::Foreground,
                );
                vec![]
            }
            AgentAction::Test => {
                let Some(p) = &row.profile else { return vec![] };
                let mut args = vec!["agent".to_owned()];
                args.extend(station_command(p, claude.as_deref(), &["--once"]));
                self.confirm(
                    format!("Testlauf für {name}?"),
                    vec![
                        "Die Station schaut einmal in den Posteingang von Wave und hört wieder auf. Beim allerersten Start merkt sie sich nur den Stand und weckt niemanden. Gibt es schon einen Stand, kann ein offener Aufruf jetzt den Agenten wecken.".to_owned(),
                    ],
                    Effect::Interactive { args },
                    Await::Probe,
                );
                vec![]
            }
            AgentAction::Pause => {
                let said = "Pausiert: es startet kein neuer Weckruf (ein laufender endet normal).";
                self.confirm(
                    format!("Station von {name} pausieren?"),
                    vec!["Die Station startet keinen neuen Weckruf mehr, bis du sie fortsetzt. Ein Weckruf, der gerade läuft, endet normal.".to_owned()],
                    Effect::Capture { title: said.into(), args: words(&["agent", "station", "pause", "--agent", &name]) },
                    Await::Told(said.into()),
                );
                vec![]
            }
            AgentAction::Resume => {
                self.confirm(
                    format!("Station von {name} fortsetzen?"),
                    vec!["Die Station weckt den Agenten wieder.".to_owned()],
                    Effect::Capture {
                        title: "Fortgesetzt.".into(),
                        args: words(&["agent", "station", "resume", "--agent", &name]),
                    },
                    Await::Told("Fortgesetzt.".into()),
                );
                vec![]
            }
            AgentAction::StopService => {
                self.confirm(
                    format!("Station von {name} stoppen?"),
                    vec!["Der Dienst wird angehalten; ein laufender Weckruf wird beendet. Eingerichtet bleibt er: \"Dienst starten\" nimmt ihn wieder auf.".to_owned()],
                    Effect::ServiceControl { agent: name, what: "stop" },
                    Await::Told("Der Dienst ist angehalten.".into()),
                );
                vec![]
            }
            AgentAction::StartService => {
                self.confirm(
                    format!("Dienst von {name} starten?"),
                    vec!["Der eingerichtete Dienst wird gestartet.".to_owned()],
                    Effect::ServiceControl {
                        agent: name,
                        what: "start",
                    },
                    Await::Told("Der Dienst läuft.".into()),
                );
                vec![]
            }
            AgentAction::InstallService => {
                let Some(p) = &row.profile else { return vec![] };
                match self.install_confirm(p) {
                    Ok((title, lines)) => self.confirm(
                        title,
                        lines,
                        Effect::InstallService(p.clone()),
                        Await::Told("Der Dienst läuft.".into()),
                    ),
                    Err(e) => self.say(Level::Bad, &e),
                }
                vec![]
            }
            AgentAction::RemoveService => {
                self.confirm(
                    format!("Dienst von {name} entfernen?"),
                    vec!["Der Dienst wird angehalten und seine Datei gelöscht. Die Einrichtung des Agenten und der Schlüssel bleiben.".to_owned()],
                    Effect::RemoveService { agent: name },
                    Await::Told("Der Dienst ist entfernt.".into()),
                );
                vec![]
            }
            AgentAction::Disconnect => {
                let mut lines = Vec::new();
                if matches!(row.service, ServiceState::Installed { .. }) {
                    lines.push("Der Dienst wird angehalten und entfernt.".to_owned());
                }
                let (yes, await_) = if row.connected {
                    lines.push("Der Agent wird in Wave abgemeldet und sein Schlüssel auf diesem Computer gelöscht (`stonewave agent disconnect`). Danach wird alles Übrige gelöscht.".to_owned());
                    (
                        Effect::Interactive {
                            args: words(&["agent", "disconnect", "--agent", &name, "--yes"]),
                        },
                        Await::Disconnect(name.clone()),
                    )
                } else {
                    lines.push("Die Einrichtung des Agenten auf diesem Computer wird gelöscht. In Wave und im Secret-Store bleibt er unverändert.".to_owned());
                    (
                        Effect::Forget {
                            agent: name.clone(),
                        },
                        Await::Told(format!("{name} ist getrennt.")),
                    )
                };
                lines.push("Die Merkdatei der Station-Einrichtung wird gelöscht.".to_owned());
                self.confirm(format!("{name} trennen?"), lines, yes, await_);
                vec![]
            }
        }
    }

    /// The title and the lines of the question before a service is set up: the whole file, as it will be written.
    pub fn install_confirm(&self, p: &Profile) -> Result<(String, Vec<String>), String> {
        if p.key_env.is_some() && p.launcher.is_empty() {
            return Err("Der Dienst braucht den Befehl deines Secret-Stores, der den Schlüssel setzt. Richte die Station neu ein und trage ihn ein.".into());
        }
        let os = self.snap.os;
        let log =
            std::path::Path::new(&self.snap.state_dir).join(format!("{}.station.log", p.agent));
        let unit = service::file_text(
            os,
            p,
            &self.snap.exe,
            self.snap.claude.as_deref(),
            self.snap.path_env.as_deref(),
            &crate::agent::dirs::text(&log),
        );
        let mut lines = vec![
            format!(
                "Das Menü schreibt diese Datei ({}) und startet sie (`{}`, ohne Root):",
                service::file_hint(os, &p.agent),
                service::manager(os)
            ),
            String::new(),
        ];
        lines.extend(unit.lines().map(str::to_owned));
        Ok((format!("Station von {} dauerhaft starten?", p.agent), lines))
    }

    // ---------------------------------------------------------------- the wizard

    /// "Agent hinzufügen": kind, name, then the sign-in of the wizard (which asks Wave for the agent and writes the key).
    fn key_add(&mut self, mut a: Add, key: Key) -> Vec<Effect> {
        if key == Key::Esc {
            match a.step {
                // the first step closes it
                AddStep::Way => return vec![],
                AddStep::Kind | AddStep::Hosted | AddStep::Create => {
                    a.cursor = match a.step {
                        AddStep::Hosted => 1,
                        AddStep::Create => 2,
                        _ => 0,
                    };
                    a.step = AddStep::Way;
                    a.message = None;
                    self.stack.push(Screen::Add(Box::new(a)));
                    return vec![];
                }
                AddStep::Name => {
                    if a.skipped_kind {
                        a.step = AddStep::Way;
                        a.cursor = 0;
                        a.skipped_kind = false;
                    } else {
                        a.step = AddStep::Kind;
                    }
                    a.message = None;
                    self.stack.push(Screen::Add(Box::new(a)));
                    return vec![];
                }
            }
        }
        match a.step {
            AddStep::Way => {
                a.cursor = App::move_cursor(a.cursor, WAYS.len(), key);
                if key == Key::Enter {
                    match a.cursor {
                        0 => {
                            // exactly one program here: no question, straight to the name
                            let found: Vec<Kind> = kinds(&self.snap)
                                .into_iter()
                                .filter(|k| match k {
                                    Kind::Engine(e) => {
                                        self.snap.engine(*e).is_some_and(|r| r.found)
                                    }
                                })
                                .collect();
                            if let [Kind::Engine(e)] = found[..] {
                                a.kind = Some(Kind::Engine(e));
                                a.name = Input::with(&suggested_name(e, &self.snap.host));
                                a.skipped_kind = true;
                                a.step = AddStep::Name;
                            } else {
                                a.step = AddStep::Kind;
                                a.cursor = 0;
                            }
                        }
                        1 => a.step = AddStep::Hosted,
                        _ => a.step = AddStep::Create,
                    }
                }
            }
            AddStep::Kind => {
                let kinds = kinds(&self.snap);
                a.cursor = App::move_cursor(a.cursor, kinds.len(), key);
                a.kind = Some(kinds[a.cursor]);
                if key == Key::Enter {
                    match kinds[a.cursor] {
                        Kind::Engine(e) => {
                            let found = self.snap.engine(e).is_some_and(|r| r.found);
                            if !found {
                                a.message = Some((
                                    Level::Warn,
                                    format!(
                                        "{} ist hier nicht installiert. Installieren: {}",
                                        e.label(),
                                        install_hint(e)
                                    ),
                                ));
                            } else {
                                a.message = None;
                                a.name = Input::with(&suggested_name(e, &self.snap.host));
                                a.step = AddStep::Name;
                            }
                        }
                    }
                } else {
                    a.message = None;
                }
            }
            AddStep::Name => {
                if key == Key::Enter {
                    let name = a.name.value().trim().to_owned();
                    if name.is_empty() {
                        a.message = Some((Level::Warn, "Der Agent braucht einen Namen.".into()));
                    } else if name.chars().count() > AGENT_NAME_MAX {
                        a.message = Some((
                            Level::Warn,
                            format!(
                                "Höchstens {AGENT_NAME_MAX} Zeichen; Wave kürzt längere Namen."
                            ),
                        ));
                    } else if let Some(Kind::Engine(e)) = a.kind {
                        let mut w = Wizard::blank(Mode::New, Step::Connect);
                        w.engine = Some(e);
                        w.name = Input::with(&name);
                        w.preset = true;
                        self.stack.push(Screen::Wizard(Box::new(w)));
                        return vec![];
                    }
                } else if a.name.edit(key) {
                    a.message = None;
                }
            }
            AddStep::Hosted | AddStep::Create => {}
        }
        self.stack.push(Screen::Add(Box::new(a)));
        vec![]
    }

    fn key_wizard(&mut self, mut w: Wizard, key: Key) -> Vec<Effect> {
        let mut fx = Vec::new();
        if key == Key::Esc && w.step == Step::Mode && w.more {
            w.more = false;
            w.cursor = 0;
            self.stack.push(Screen::Wizard(Box::new(w)));
            return fx;
        }
        if key == Key::Esc || (key == Key::Left && !wizard_has_text(&w)) {
            // back one step; where the wizard was opened, it closes
            return match w.prev_step() {
                Some(prev) => {
                    w.message = None;
                    w.step = prev;
                    w.cursor = 0;
                    self.stack.push(Screen::Wizard(Box::new(w)));
                    vec![]
                }
                // the wizard closes; what it made (an agent, a profile) shows on the screen below
                None => vec![Effect::Refresh],
            };
        }
        match w.step {
            Step::Mode => {
                w.cursor = App::move_cursor(w.cursor, 2, key);
                if key == Key::Enter {
                    if !w.more && w.cursor == 0 {
                        w.mode = Mode::New;
                        self.advance(&mut w, &mut fx);
                    } else if !w.more {
                        w.more = true;
                        w.cursor = 0;
                    } else if w.cursor == 0 {
                        w.mode = Mode::Existing;
                        w.more = false;
                        self.advance(&mut w, &mut fx);
                    } else {
                        w.more = false;
                        w.cursor = 0;
                    }
                }
            }
            Step::Connect => {
                let list = connect_engines(&self.snap);
                if list.len() > 1 && !w.preset {
                    w.cursor = App::move_cursor(w.cursor, list.len(), key).min(list.len() - 1);
                    w.engine = Some(list[w.cursor]);
                }
                if key == Key::Enter {
                    match w.engine.or_else(|| list.first().copied()) {
                        None => {
                            w.message = Some((
                                Level::Warn,
                                format!(
                                    "Kein Coding-Agent gefunden. Installiere zum Beispiel Claude Code ({}) und starte das Menü noch einmal.",
                                    install_hint(Engine::ClaudeCode)
                                ),
                            ));
                        }
                        Some(e) => {
                            w.engine = Some(e);
                            w.message = None;
                            w.before = self
                                .snap
                                .agents
                                .iter()
                                .filter(|a| a.connected)
                                .map(|a| (a.name.clone(), a.connected_at.clone()))
                                .collect();
                            // Without "Agent hinzufügen" the name is not asked: it is the one the person picks in Wave, and it is read back afterwards.
                            // With it, the name typed is a suggestion for Wave's page (never a right), and it is read back the same way.
                            let mut args: Vec<String> = ["agent", "connect", "--engine", e.name()]
                                .iter()
                                .map(|s| (*s).to_owned())
                                .collect();
                            if w.preset {
                                args.push("--name".into());
                                args.push(w.agent());
                            }
                            args.extend(
                                ["--no-station", "--lang", "de"]
                                    .iter()
                                    .map(|s| (*s).to_owned()),
                            );
                            self.awaiting = Await::Connect;
                            fx.push(Effect::Interactive { args });
                        }
                    }
                }
            }
            Step::Engine => {
                let rows = engine_rows();
                w.cursor = App::move_cursor(w.cursor, rows.len(), key);
                if key == Key::Enter {
                    let e = rows[w.cursor];
                    let found = self.snap.engine(e).is_some_and(|r| r.found);
                    if !engine_choosable(e, w.mode) {
                        w.message = Some((
                            Level::Warn,
                            format!(
                                "{} lässt sich auf diesem Weg noch nicht anbinden.",
                                e.label()
                            ),
                        ));
                    } else if !found {
                        w.message = Some((
                            Level::Warn,
                            format!(
                                "{} ist hier nicht installiert. Installieren: {}",
                                e.label(),
                                install_hint(e)
                            ),
                        ));
                    } else {
                        w.engine = Some(e);
                        w.name = Input::with(&free_name(&self.snap, short_name(e)));
                        self.advance(&mut w, &mut fx);
                    }
                }
            }
            Step::Name => {
                if key == Key::Enter {
                    let n = w.agent();
                    if !is_agent_slug(&n) {
                        w.message = Some((Level::Bad, "Ein Name hat nur Kleinbuchstaben, Ziffern und Bindestriche (zum Beispiel demo).".into()));
                    } else if self.snap.agent(&n).is_some() {
                        w.message = Some((
                            Level::Bad,
                            "Diesen Namen gibt es hier schon. Wähle einen anderen.".into(),
                        ));
                    } else {
                        w.workdir = Input::with(&default_workdir(&self.snap, &n));
                        self.advance(&mut w, &mut fx);
                    }
                } else {
                    w.message = None;
                    w.name.edit(key);
                }
            }
            Step::WaveUrl => {
                if key == Key::Enter {
                    match Account::parse_as("Wave", w.wave_url.value().trim()) {
                        Ok(a) => {
                            if w.mode == Mode::New && w.rooms_for != a.base() {
                                w.rooms_loaded = false;
                                w.rooms.clear();
                            }
                            w.wave_url = Input::with(a.base());
                            self.advance(&mut w, &mut fx);
                        }
                        Err(e) => {
                            w.message = Some((Level::Bad, format!("Diese Adresse geht nicht: {e}")))
                        }
                    }
                } else {
                    w.message = None;
                    if w.wave_url.edit(key) {
                        w.wave_edited = true;
                    }
                }
            }
            Step::KeySource => match key {
                Key::Tab | Key::Down | Key::BackTab | Key::Up => w.field = 1 - w.field,
                Key::Enter => {
                    let var = w.key_env.value().trim().to_owned();
                    if !crate::agent::station_cli::env_name_ok(&var) {
                        w.message = Some((Level::Bad, "Das ist der NAME der Umgebungsvariable (Großbuchstaben, Ziffern, Unterstriche), nicht der Schlüssel.".into()));
                        w.field = 0;
                    } else if !w.launcher_words().iter().all(|x| plain_word(x)) {
                        w.message = Some((Level::Bad, "Im Befehl sind nur Buchstaben, Ziffern und - _ . / = : @ + , erlaubt, getrennt durch Leerzeichen.".into()));
                        w.field = 1;
                    } else {
                        self.advance(&mut w, &mut fx);
                    }
                }
                _ => {
                    w.message = None;
                    if w.field == 0 {
                        w.key_env.edit(key);
                    } else {
                        w.launcher.edit(key);
                    }
                }
            },
            Step::StationAsk => {
                w.cursor = App::move_cursor(w.cursor, 2, key);
                if key == Key::Enter {
                    if w.cursor == 1 {
                        self.advance(&mut w, &mut fx);
                    } else {
                        // the line the person just read ("Verbunden: …") is not repeated on a screen of its own: back on the agents
                        // page, one status line says where things stand
                        if w.notes.is_empty() {
                            let name = w.name.value();
                            self.say(
                                Level::Ok,
                                &format!("{name} ist verbunden. Die Station richtest du jederzeit auf der Seite des Agenten ein."),
                            );
                            return vec![Effect::Refresh];
                        }
                        // something to read (a step of the sign-in did not work): the screen stays
                        w.step = Step::Done;
                        w.notes.push(
                            "Die Station (der Agent wacht auf, wenn ihn jemand in Wave erwähnt) lässt sich jederzeit auf der Seite des Agenten einrichten."
                                .into(),
                        );
                    }
                }
            }
            Step::Defaults => match key {
                Key::Enter => {
                    if !w.rooms_loaded {
                        w.message = None;
                        fx = self.fetch_rooms(&w);
                    } else if w.chosen_rooms().is_empty() {
                        w.message = Some((
                            Level::Warn,
                            "Wähle mindestens einen Raum aus (r ändert die Auswahl).".into(),
                        ));
                    } else {
                        self.advance(&mut w, &mut fx);
                    }
                }
                Key::Char('r' | 'R') if w.rooms_loaded => {
                    w.step = Step::Rooms;
                    w.cursor = 0;
                    w.message = None;
                }
                Key::Char('o' | 'O') => {
                    w.step = Step::Workdir;
                    w.message = None;
                }
                Key::Char('w' | 'W') => {
                    w.step = Step::WaveUrl;
                    w.message = None;
                }
                _ => {}
            },
            Step::Rooms => {
                if !w.rooms_loaded {
                    // Enter or R tries again after a failure
                    if matches!(key, Key::Enter | Key::Char('r' | 'R')) {
                        w.message = None;
                        fx = self.fetch_rooms(&w);
                    }
                } else {
                    w.cursor = App::move_cursor(w.cursor, w.rooms.len(), key);
                    match key {
                        Key::Char(' ') => {
                            if let Some(r) = w.rooms.get_mut(w.cursor) {
                                r.on = !r.on;
                            }
                            w.message = None;
                        }
                        Key::Enter => {
                            if w.chosen_rooms().is_empty() {
                                w.message = Some((
                                    Level::Warn,
                                    "Wähle mindestens einen Raum aus (Leertaste).".into(),
                                ));
                            } else {
                                self.advance(&mut w, &mut fx);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Step::Workdir => {
                if key == Key::Enter {
                    let p = w.workdir.value().trim().to_owned();
                    if p.is_empty() || !super::profile::absolute(&p) {
                        w.message = Some((
                            Level::Bad,
                            "Gib einen vollständigen Pfad an (beginnt mit / oder einem Laufwerk)."
                                .into(),
                        ));
                    } else {
                        w.workdir = Input::with(&p);
                        self.advance(&mut w, &mut fx);
                    }
                } else {
                    w.message = None;
                    w.workdir.edit(key);
                }
            }
            Step::Limits => {
                if key == Key::Enter {
                    self.advance(&mut w, &mut fx);
                }
            }
            Step::Preview => match key {
                Key::Up | Key::Char('k') => w.scroll = w.scroll.saturating_sub(1),
                Key::Down | Key::Char('j') => w.scroll += 1,
                Key::PageUp => w.scroll = w.scroll.saturating_sub(10),
                Key::PageDown => w.scroll += 10,
                Key::Enter if w.preview_ok => self.advance(&mut w, &mut fx),
                Key::Char('r' | 'R') => self.start_preview(&mut w, &mut fx),
                _ => {}
            },
            Step::Test => match key {
                Key::Enter => {
                    let p = w.profile();
                    self.awaiting = Await::Test;
                    fx.push(Effect::Interactive {
                        args: with_agent(station_command(
                            &p,
                            self.snap.claude.as_deref(),
                            &["--once"],
                        )),
                    });
                }
                Key::Char('s' | 'S') => {
                    w.test_ok = false;
                    self.advance(&mut w, &mut fx);
                }
                _ => {}
            },
            Step::Service => self.key_service(&mut w, key, &mut fx),
            Step::Done => {
                if matches!(key, Key::Enter | Key::Char('q')) {
                    return vec![Effect::Refresh];
                }
            }
        }
        self.stack.push(Screen::Wizard(Box::new(w)));
        fx
    }

    /// Moves to the next step. Arriving at the rooms, they are fetched from Wave.
    fn advance(&mut self, w: &mut Wizard, fx: &mut Vec<Effect>) {
        w.message = None;
        w.cursor = 0;
        w.field = 0;
        w.scroll = 0;
        w.step = w.next_step();
        match w.step {
            Step::WaveUrl if !w.wave_edited => w.wave_url = Input::with(&self.wave_prefill(w)),
            Step::Rooms | Step::Defaults if !w.rooms_loaded => fx.extend(self.fetch_rooms(w)),
            Step::Preview => self.start_preview(w, fx),
            _ => {}
        }
    }

    /// The Wave address to propose: the one the sign-in made, else the one in the environment or of another agent here, else the default.
    fn wave_prefill(&self, w: &Wizard) -> String {
        self.snap
            .agent(&w.agent())
            .and_then(|a| a.wave_url.clone())
            .or_else(|| self.snap.wave_hint.clone())
            .unwrap_or_else(|| DEFAULT_WAVE.to_owned())
    }

    /// The dry run of what was decided. Nothing is remembered before it is clean.
    fn start_preview(&mut self, w: &mut Wizard, fx: &mut Vec<Effect>) {
        w.preview_ok = false;
        w.output.clear();
        w.message = None;
        let p = w.profile();
        self.awaiting = Await::Preview;
        self.busy = Some("Vorschau wird erstellt …".into());
        fx.push(Effect::Capture {
            title: "Vorschau".into(),
            args: with_agent(station_command(
                &p,
                self.snap.claude.as_deref(),
                &["--dry-run"],
            )),
        });
    }

    fn fetch_rooms(&mut self, w: &Wizard) -> Vec<Effect> {
        self.awaiting = Await::Rooms;
        self.reading = Some(ReadKind::Rooms);
        self.busy = Some("Die Räume werden von Wave geholt …".into());
        vec![Effect::FetchRooms {
            agent: w.agent(),
            key_env: w.key_env_name(),
            wave_url: w.wave_url.value().trim().to_owned(),
        }]
    }

    /// Whether a service can be set up for what the wizard has decided.
    pub fn service_possible(&self, p: &Profile) -> bool {
        service::supported(self.snap.os) && !(p.key_env.is_some() && p.launcher.is_empty())
    }

    fn key_service(&mut self, w: &mut Wizard, key: Key, fx: &mut Vec<Effect>) {
        let p = w.profile();
        if !self.service_possible(&p) {
            if key == Key::Enter {
                self.advance(w, fx);
            }
            return;
        }
        match key {
            Key::PageUp => w.scroll = w.scroll.saturating_sub(5),
            Key::PageDown => w.scroll += 5,
            _ => w.cursor = App::move_cursor(w.cursor, 2, key),
        }
        // the cursor starts on "Nein": Enter without a choice installs nothing
        if key == Key::Enter {
            if w.cursor == 1 {
                self.awaiting = Await::Install;
                self.busy = Some("Der Dienst wird eingerichtet …".into());
                fx.push(Effect::InstallService(p));
            } else {
                w.notes.push("Kein Dienst: die Station läuft nur, wenn du sie startest (Seite des Agenten, \"Station jetzt hier starten\").".into());
                self.advance(w, fx);
            }
        }
    }

    // ---------------------------------------------------------------- results

    pub fn on_event(&mut self, ev: Event) -> Vec<Effect> {
        // nothing waits for this one: the menu is where it was left
        if let Event::HandedBack(ended) = ev {
            self.handed_back(ended);
            return vec![];
        }
        if let Event::Fleet(r) = ev {
            self.fleet_read(r);
            return vec![];
        }
        if ev == Event::FleetSlow {
            self.fleet_slow();
            return vec![];
        }
        if let Event::Account(r) = ev {
            self.account_read(r);
            return vec![];
        }
        if ev == Event::AccountSlow {
            if self.account == AccountState::Loading {
                self.account = AccountState::Slow;
            }
            return vec![];
        }
        let awaiting = std::mem::replace(&mut self.awaiting, Await::Nothing);
        if !matches!(ev, Event::Snapshot(_)) {
            self.busy = None;
            self.reading = None;
        }
        match ev {
            Event::Snapshot(s) => {
                let fleet = std::mem::take(&mut self.snap.fleet);
                self.snap = *s;
                // an account read belongs to a sign-in: without one there is nothing to show
                if !matches!(self.snap.sign_in, State::SignedIn(_)) {
                    self.account = AccountState::Loading;
                }
                // a fleet read belongs to a sign-in: without one there is nothing to show
                self.snap.fleet = if matches!(self.snap.sign_in, State::SignedIn(_)) {
                    fleet
                } else {
                    FleetState::Unknown
                };
                self.fix_cursors();
                if awaiting == Await::ConnectDone {
                    self.finish_connect();
                } else {
                    self.awaiting = awaiting;
                }
            }
            Event::Output { code, lines } => match awaiting {
                Await::Preview => {
                    let mut save = None;
                    if let Some(w) = self.wizard() {
                        w.output = lines;
                        w.scroll = 0;
                        if code != 0 {
                            w.message = Some((Level::Bad, "Die Vorschau meldet ein Problem (siehe oben). Nichts wurde gemerkt. Mit Esc zurück und ändern, mit r noch einmal.".into()));
                        } else {
                            w.preview_ok = true;
                            save = Some(w.profile());
                        }
                    }
                    if let Some(p) = save {
                        self.awaiting = Await::SaveAfterPreview;
                        self.busy = Some("Die Einrichtung wird gemerkt …".into());
                        return vec![Effect::SaveProfile(p)];
                    }
                }
                Await::Show(title) => self.stack.push(Screen::Output {
                    title,
                    lines,
                    scroll: 0,
                }),
                Await::ShowAndRefresh(title) => {
                    self.stack.push(Screen::Output {
                        title,
                        lines,
                        scroll: 0,
                    });
                    return vec![Effect::Refresh];
                }
                // "not here" (exit 4, or `applicable: false`): the sentence, calmly, whatever report was expected
                Await::Report(_) if not_here(code, &lines).is_some() => {
                    self.show_not_here(code, &lines)
                }
                Await::Report(kind) => match read_report(kind, &lines) {
                    Some(r) => {
                        if matches!(kind, ReportKind::Doctor | ReportKind::Health) {
                            self.server_note = super::start::count_note(
                                r.count(report::Mark::Warn),
                                r.count(report::Mark::Bad),
                            );
                        }
                        self.stack.push(Screen::Report(Box::new(r)));
                    }
                    // not the report that was expected: what the command said is shown as it is
                    None => {
                        let mut lines = lines;
                        if lines.is_empty() {
                            lines
                                .push(format!("Das Programm hat nichts ausgegeben (Code {code})."));
                        }
                        self.stack.push(Screen::Output {
                            title: "Ergebnis".into(),
                            lines,
                            scroll: 0,
                        });
                    }
                },
                Await::UpdateCheck => self.after_update_check(code, lines),
                Await::SetupPreview => self.ask_after_preview(ServerWhat::Setup, code, lines),
                Await::RevokePreview => self.ask_after_preview(ServerWhat::Revoke, code, lines),
                Await::Told(msg) => {
                    if code == 0 {
                        self.say(Level::Ok, &msg);
                    } else {
                        let first = lines
                            .iter()
                            .find(|l| !l.trim().is_empty())
                            .cloned()
                            .unwrap_or_default();
                        self.say(Level::Bad, &format!("Das hat nicht geklappt: {first}"));
                    }
                    return vec![Effect::Refresh];
                }
                _ => {}
            },
            Event::Returned { code } => match awaiting {
                Await::SignIn => {
                    if code == 0 {
                        self.say(Level::Ok, "Angemeldet.");
                    } else {
                        self.say(
                            Level::Warn,
                            "Das Anmelden hat nicht geklappt. Mit Enter kannst du es noch einmal versuchen.",
                        );
                    }
                    return vec![Effect::Refresh];
                }
                Await::Connect => {
                    // also when the command says it failed: a late step (the entry in the program) can fail after the agent and its
                    // key were made, and then the agent is there all the same
                    if let Some(w) = self.wizard() {
                        w.connect_code = code;
                    }
                    self.awaiting = Await::ConnectDone;
                    return vec![Effect::Refresh];
                }
                Await::Probe => {
                    self.say(
                        if code == 0 { Level::Ok } else { Level::Warn },
                        "Der Testlauf ist beendet.",
                    );
                    return vec![Effect::Refresh];
                }
                Await::Test => {
                    if let Some(w) = self.wizard() {
                        if code == 0 {
                            w.test_ok = true;
                            w.message = None;
                            w.step = w.next_step();
                            w.cursor = 0;
                        } else {
                            w.message = Some((
                                Level::Bad,
                                format!(
                                    "Der Test meldet ein Problem (Code {code}). Enter wiederholt ihn, s überspringt ihn, Esc geht zurück."
                                ),
                            ));
                        }
                    }
                    return vec![Effect::Refresh];
                }
                Await::UpdateRan => {
                    if code == 0 {
                        self.say(
                            Level::Ok,
                            "Die neue Version ist da. Beende das Menü und starte das Programm neu.",
                        );
                    } else {
                        self.say(
                            Level::Warn,
                            "Das Aktualisieren ist nicht gelungen; es steht im Terminal darüber. Das alte Programm ist noch da.",
                        );
                    }
                    return vec![Effect::Refresh];
                }
                Await::ServerRan(msg) => {
                    let text = if code == 0 {
                        msg.to_owned()
                    } else {
                        format!("{msg} (Code {code})")
                    };
                    self.say(if code == 0 { Level::Ok } else { Level::Warn }, &text);
                    return vec![Effect::Refresh];
                }
                Await::Foreground => {
                    self.say(
                        if code == 0 { Level::Ok } else { Level::Warn },
                        "Die Station ist beendet.",
                    );
                    return vec![Effect::Refresh];
                }
                Await::Disconnect(agent) => {
                    if code == 0 {
                        // what is left of the agent here goes after the sign-off in Wave
                        self.awaiting = Await::Told(format!("{agent} ist getrennt."));
                        self.busy = Some("Einen Moment …".into());
                        return vec![Effect::Forget { agent }];
                    }
                    self.say(
                        Level::Bad,
                        "Das Trennen ist nicht gelungen; es wurde nichts weiter gelöscht.",
                    );
                    return vec![Effect::Refresh];
                }
                _ => {}
            },
            Event::Rooms(r) => {
                if let Some(w) = self.wizard() {
                    match r {
                        Ok(rooms) if rooms.is_empty() => {
                            w.message = Some((Level::Warn, "Der Agent darf noch keinen Raum lesen. Gib ihm in Wave Zugriff auf Räume und drücke dann Enter.".into()));
                        }
                        Ok(rooms) => {
                            // the simple way starts with every room the agent may read (it is only woken where a person mentions it);
                            // an agent whose station is set up again keeps its rooms; the server way starts with none
                            let all = w.mode == Mode::New;
                            let keep = w.preselect.clone();
                            w.rooms = rooms
                                .into_iter()
                                .map(|r| RoomChoice {
                                    on: if keep.is_empty() {
                                        all
                                    } else {
                                        keep.contains(&r.id)
                                    },
                                    id: r.id,
                                    name: r.name,
                                })
                                .collect();
                            w.rooms_loaded = true;
                            w.rooms_for = w.wave_url.value().trim().to_owned();
                            w.cursor = 0;
                            w.message = None;
                        }
                        Err(e) => {
                            w.message =
                                Some((Level::Bad, format!("{e} Enter versucht es noch einmal.")))
                        }
                    }
                }
            }
            Event::Done(r) => match awaiting {
                Await::Install => {
                    if let Some(w) = self.wizard() {
                        match r {
                            Ok(notes) => {
                                w.notes.extend(notes);
                                w.message = None;
                                w.step = Step::Done;
                            }
                            Err(e) => w.message = Some((Level::Bad, e)),
                        }
                    }
                    return vec![Effect::Refresh];
                }
                Await::Told(msg) => {
                    match r {
                        Ok(notes) => {
                            let extra = notes.first().cloned().unwrap_or_default();
                            self.say(
                                Level::Ok,
                                &if extra.is_empty() {
                                    msg
                                } else {
                                    format!("{msg} {extra}")
                                },
                            );
                        }
                        Err(e) => self.say(Level::Bad, &e),
                    }
                    return vec![Effect::Refresh];
                }
                Await::SaveAfterPreview => {
                    match r {
                        Err(e) => {
                            if let Some(w) = self.wizard() {
                                w.preview_ok = false;
                                w.message = Some((Level::Bad, e));
                            }
                        }
                        Ok(_) => {
                            // the simple way does not stop at the preview: the next question is the service (or the end)
                            let info = self.wizard().map(|w| (w.mode, w.profile()));
                            if let Some((Mode::New, p)) = info {
                                let possible = self.service_possible(&p);
                                if let Some(w) = self.wizard() {
                                    w.cursor = 0;
                                    w.scroll = 0;
                                    w.message = None;
                                    w.step = if possible { Step::Service } else { Step::Done };
                                    if !possible {
                                        w.notes.push("Einen Dienst kann das Menü hier noch nicht einrichten: starte die Station von der Seite des Agenten.".into());
                                    }
                                }
                            }
                        }
                    }
                    return vec![Effect::Refresh];
                }
                _ => {
                    if let Err(e) = r {
                        self.say(Level::Bad, &e);
                    }
                    return vec![Effect::Refresh];
                }
            },
            // read before the awaited result is looked at
            Event::CaptureSlow => self.say(Level::Bad, words::WAVE_SLOW_ASK_AGAIN),
            Event::Fleet(_)
            | Event::FleetSlow
            | Event::Account(_)
            | Event::AccountSlow
            | Event::HandedBack(_) => {}
        }
        vec![]
    }

    /// After the sign-in: which agent was made (or signed in again) is read from what is on the machine now. The wizard goes on with that
    /// agent's own name, its address of Wave and a folder that carries its name.
    fn finish_connect(&mut self) {
        let snap = self.snap.clone();
        let Some(w) = self.wizard() else { return };
        let mut fresh: Vec<&AgentRow> = snap
            .agents
            .iter()
            .filter(|a| {
                a.connected
                    && w.before
                        .iter()
                        .find(|(n, _)| *n == a.name)
                        .is_none_or(|(_, at)| *at != a.connected_at)
            })
            .collect();
        fresh.sort_by(|a, b| a.connected_at.cmp(&b.connected_at));
        let Some(a) = fresh.last() else {
            w.message = Some((
                Level::Bad,
                if w.connect_code == 0 {
                    "Es wurde kein Agent angelegt. Enter versucht es noch einmal.".to_owned()
                } else {
                    format!(
                        "Die Anmeldung wurde nicht abgeschlossen (Code {}). Enter versucht es noch einmal.",
                        w.connect_code
                    )
                },
            ));
            return;
        };
        if w.connect_code != 0 {
            w.notes.push("Ein Schritt beim Verbinden ist nicht gelungen (siehe die Ausgabe davor), der Agent ist aber angelegt. Die Seite des Agenten zeigt den Stand.".into());
        }
        w.name = Input::with(&a.name);
        w.signed_in = true;
        w.workdir = Input::with(&default_workdir(&snap, &a.name));
        w.wave_url = Input::with(a.wave_url.as_deref().unwrap_or(DEFAULT_WAVE));
        w.wave_edited = true;
        w.engine = Engine::parse(&a.engine).or(w.engine);
        w.message = None;
        w.cursor = 0;
        if w.engine == Some(Engine::ClaudeCode) {
            w.step = Step::StationAsk;
        } else {
            w.step = Step::Done;
            w.notes.push("Die Station gibt es bisher nur für Claude Code; für diesen Agenten kommt sie noch.".into());
        }
    }

    fn wizard(&mut self) -> Option<&mut Wizard> {
        match self.stack.last_mut() {
            Some(Screen::Wizard(w)) => Some(w),
            _ => None,
        }
    }

    /// After the agents changed: cursors and open agent pages must point at something that exists.
    fn fix_cursors(&mut self) {
        let n = self.snap.agents.len() + MAIN_EXTRAS;
        let snap = self.snap.clone();
        self.stack.retain(|s| match s {
            Screen::Agent { name, .. } => snap.agent(name).is_some(),
            _ => true,
        });
        for s in &mut self.stack {
            match s {
                Screen::Main { cursor } => *cursor = (*cursor).min(n - 1),
                Screen::Fleet { cursor, .. } => {
                    let len = match &snap.fleet {
                        FleetState::Loaded(f) => f.approvals.len(),
                        _ => 0,
                    };
                    *cursor = (*cursor).min(len.saturating_sub(1));
                }
                Screen::Agent { name, cursor } => {
                    if let Some(row) = snap.agent(name) {
                        let len = agent_actions(row, snap.os).len();
                        *cursor = (*cursor).min(len - 1);
                    }
                }
                _ => {}
            }
        }
    }
}

/// `agent ...` goes in front of `station ...` words the model builds.
fn with_agent(mut station: Vec<String>) -> Vec<String> {
    station.insert(0, "agent".into());
    station
}

fn wizard_has_text(w: &Wizard) -> bool {
    matches!(
        w.step,
        Step::Name | Step::WaveUrl | Step::KeySource | Step::Workdir
    )
}

/// The engines the wizard lists, in this order.
pub fn engine_rows() -> Vec<Engine> {
    vec![Engine::ClaudeCode, Engine::Codex, Engine::Grok]
}

// ------------------------------------------------------------------ the server area

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerWhat {
    /// On a Windows PC only: `stonewave connect`.
    Connect,
    /// On a Windows PC only: `stonewave revoke --yes` (the page asked first).
    Disconnect,
    Check,
    Health,
    Updates,
    Logs,
    Services,
    Status,
    Setup,
    Revoke,
}

#[derive(Debug, Clone, Copy)]
pub struct ServerEntry {
    pub what: ServerWhat,
    pub label: &'static str,
    pub title: &'static str,
    /// What the person types for the same thing (`stonewave server …`).
    pub typed: &'static str,
    pub needs_root: bool,
    /// One plain sentence on the page about what it does.
    pub about: &'static str,
}

/// The entries of the server area, in this order. Each starts a command that also exists typed.
pub const SERVER_ENTRIES: [ServerEntry; 8] = [
    ServerEntry {
        what: ServerWhat::Check,
        label: crate::agent::words::SRV_CHECK,
        title: "Prüfen",
        typed: "check",
        needs_root: false,
        about: "Kann dieser Rechner mit Wave verbunden werden? Es wird nur gelesen.",
    },
    ServerEntry {
        what: ServerWhat::Health,
        label: crate::agent::words::SRV_HEALTH,
        title: "Gesundheit",
        typed: "health",
        needs_root: false,
        about: "Ist dieser Server gesund? Dienste, Updates, Platz, Platten, Ports. Es wird nur gelesen.",
    },
    ServerEntry {
        what: ServerWhat::Updates,
        label: crate::agent::words::SRV_UPDATES,
        title: "Updates",
        typed: "updates",
        needs_root: false,
        about: "Welche Updates warten, und braucht der Server einen Neustart? Es wird nichts eingespielt.",
    },
    ServerEntry {
        what: ServerWhat::Logs,
        label: crate::agent::words::SRV_LOGS,
        title: "Logs",
        typed: "logs",
        needs_root: false,
        about: "Die letzten Fehler der letzten Stunde. Es wird nur gelesen; was du nicht lesen darfst, bleibt zu.",
    },
    ServerEntry {
        what: ServerWhat::Services,
        label: crate::agent::words::SRV_SERVICES,
        title: "Dienste auf diesem Server",
        typed: "services",
        needs_root: false,
        about: "Was läuft hier? Mailserver, Webserver, Apps, Git, Datenbank, Docker. Es wird nur gelesen; was ohne Rechte nicht lesbar ist, steht dabei.",
    },
    ServerEntry {
        what: ServerWhat::Status,
        label: crate::agent::words::SRV_STATUS,
        title: "Zustand der Leitung",
        typed: "status",
        needs_root: false,
        about: "Steht die Leitung zu Wave, und läuft der Zugang für Agenten?",
    },
    ServerEntry {
        what: ServerWhat::Setup,
        label: crate::agent::words::SRV_SETUP,
        title: "Einrichten",
        typed: "setup",
        needs_root: true,
        about: "Richtet den Zugang für Agenten ein. Zuerst siehst du, was geändert würde.",
    },
    ServerEntry {
        what: ServerWhat::Revoke,
        label: crate::agent::words::SRV_REVOKE,
        title: "Zugang sperren",
        typed: "revoke",
        needs_root: true,
        about: "Nimmt allen Agenten den Zugang zu diesem Server. Zuerst siehst du, was geändert würde.",
    },
];

/// The entries of the server area of a Windows PC: only what works there. No Linux setup and no Linux revoke; "Trennen" is the revoke of a PC.
pub const PC_ENTRIES: [ServerEntry; 6] = [
    ServerEntry {
        what: ServerWhat::Connect,
        label: crate::agent::words::SRV_CONNECT,
        title: "Verbinden",
        typed: "connect",
        needs_root: false,
        about: "Verbindet diesen PC mit Wave: Du meldest dich im Browser an, ohne Administrator-Rechte. Zuerst siehst du, was passiert.",
    },
    ServerEntry {
        what: ServerWhat::Check,
        label: crate::agent::words::SRV_CHECK,
        title: "Prüfen",
        typed: "check",
        needs_root: false,
        about: "Kann dieser PC mit Wave verbunden werden? Es wird nur gelesen.",
    },
    ServerEntry {
        what: ServerWhat::Status,
        label: crate::agent::words::SRV_STATE_PC,
        title: "Zustand",
        typed: "status",
        needs_root: false,
        about: "Ist dieser PC in Wave online, und läuft die Hintergrundaufgabe? Es wird nur gelesen.",
    },
    ServerEntry {
        what: ServerWhat::Updates,
        label: crate::agent::words::SRV_UPDATES,
        title: "Updates",
        typed: "updates",
        needs_root: false,
        about: "Muss dieser PC neu starten? Windows Update kümmert sich um die Updates, das Menü spielt nichts ein. Es wird nur gelesen.",
    },
    ServerEntry {
        what: ServerWhat::Logs,
        label: crate::agent::words::SRV_LOGS,
        title: "Logs",
        typed: "logs",
        needs_root: false,
        about: "Die Fehler der letzten Stunde aus den eigenen Dateien dieses PCs (Hintergrundaufgabe und Prüfprotokoll). Geheimnisse sind geschwärzt. Es wird nur gelesen.",
    },
    ServerEntry {
        what: ServerWhat::Disconnect,
        label: crate::agent::words::SRV_DISCONNECT,
        title: "Trennen",
        typed: "revoke",
        needs_root: false,
        about: "Trennt diesen PC von Wave: Die Hintergrundaufgabe wird beendet und entfernt, der Schlüssel bleibt. Zuerst siehst du, was passiert.",
    },
];

/// The entries of the server area on this system: those of a Windows PC, or the eight of a Linux server.
pub fn server_entries(os: Os) -> &'static [ServerEntry] {
    if os == Os::Windows {
        &PC_ENTRIES
    } else {
        &SERVER_ENTRIES
    }
}

/// How many entries the tool page offers.
pub const TOOL_ENTRIES: usize = 2;

/// What the menu says instead of starting something that needs root.
pub fn needs_root_lines(typed: &str) -> Vec<String> {
    vec![
        "Das geht nur mit Root-Rechten. Das Menü startet nichts mit sudo.".into(),
        String::new(),
        "Tippe im Terminal:".into(),
        String::new(),
        format!("  sudo stonewave server {typed}"),
        String::new(),
        "Oder starte das ganze Menü als root:  sudo stonewave".into(),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReportKind {
    Doctor,
    Health,
    Updates,
    Logs,
    Services,
    Status,
}

/// What a captured command says when it is not for this computer: exit code 4 ([`crate::platform::EXIT_NOT_HERE`]) or JSON with
/// `"applicable": false`. The sentence is its `message` (JSON), else the text it printed, else the one of this system.
pub fn not_here(code: i32, lines: &[String]) -> Option<String> {
    let json = serde_json::from_str::<serde_json::Value>(&lines.join(
        "
",
    ))
    .ok();
    let said_so = json
        .as_ref()
        .is_some_and(|v| v.get("applicable").and_then(serde_json::Value::as_bool) == Some(false));
    if code != i32::from(crate::platform::EXIT_NOT_HERE) && !said_so {
        return None;
    }
    let message = json
        .as_ref()
        .and_then(|v| v.get("message"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .or_else(|| {
            let text = lines.join(" ");
            (!text.trim().is_empty() && json.is_none()).then(|| text.trim().to_owned())
        });
    Some(message.unwrap_or_else(|| super::start::not_a_server_fallback().to_owned()))
}

pub fn read_report(kind: ReportKind, lines: &[String]) -> Option<Report> {
    match kind {
        ReportKind::Doctor => report::doctor(lines),
        ReportKind::Health => report::health(lines),
        ReportKind::Updates => report::updates(lines),
        ReportKind::Logs => report::logs(lines),
        ReportKind::Services => report::services(lines),
        ReportKind::Status => report::status(lines),
    }
}

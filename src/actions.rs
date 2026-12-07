//! Every action this program offers, kept as data.
//!
//! One list, so that the menu, the help, the search and the agents can all be built from the same facts and cannot drift apart. Each entry has a
//! stable id, an area, a short German and English label, the command that does the same thing as an argv list, the schema of its `--json`
//! output, the systems it runs on, what it needs, whether it is for people only, whether it asks before it acts, and whether it exists yet.
//!
//! `stonewave actions [--json] [--area <area>]` prints it. The text shows what this machine can do; the JSON lists everything, each entry with
//! `available_here` and, when it is false, a `reason`. Nothing here runs a command. `human_only` is enforced by agent mode (`agent::agent_mode`): with an agent's
//! own key, every action marked here as for people only is refused before anything happens.
//!
//! The systems an action runs on are not a second opinion: a test asks the real gates (`server_gate_in`, `logs_gate_in`, [`platform`]) for every
//! action, so a command that learns to run on another system makes the test fail until this list says so.
//!
//! ## Who may do what: the human-only list
//!
//! A new action is for people only unless it is released on purpose. [`AGENT_FREE`] is the list of releases; everything else is `human_only: true`
//! and must say why in [`HUMAN_ONLY`], by one of the groups of [`HUMAN_ONLY_GROUPS`] (approvals, kill switch, sign-in, team and billing, data-protection requests, own profile: what a person decides, never an agent) or as not
//! released yet. A test fails when an action is in neither list, in both, or has a `human_only` that disagrees with them.

use std::process::ExitCode;

use serde_json::{Value, json};

use crate::lang::Lang;
use crate::platform::Os;

/// The schema name of `stonewave actions --json`.
pub const SCHEMA: &str = "stonewave.actions/1";

/// Where an action belongs. The same areas the menu will show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Overview,
    Account,
    ThisComputer,
    Agents,
    Wave,
    Apps,
    Elara,
    Time,
    Connections,
}

/// The order of the areas, here and in the menu.
pub const AREAS: [Area; 9] = [
    Area::Overview,
    Area::Account,
    Area::ThisComputer,
    Area::Agents,
    Area::Wave,
    Area::Apps,
    Area::Elara,
    Area::Time,
    Area::Connections,
];

impl Area {
    /// The id in the JSON and the value of `--area`.
    pub fn id(self) -> &'static str {
        match self {
            Area::Overview => "overview",
            Area::Account => "account",
            Area::ThisComputer => "this_computer",
            Area::Agents => "agents",
            Area::Wave => "wave",
            Area::Apps => "apps",
            Area::Elara => "elara",
            Area::Time => "time",
            Area::Connections => "connections",
        }
    }

    pub fn label(self, lang: Lang) -> &'static str {
        match (self, lang) {
            (Area::Overview, Lang::De) => "Übersicht",
            (Area::Overview, Lang::En) => "Overview",
            (Area::Account, Lang::De) => "Konto",
            (Area::Account, Lang::En) => "Account",
            (Area::ThisComputer, Lang::De) => "Dieser Computer",
            (Area::ThisComputer, Lang::En) => "This computer",
            (Area::Agents, Lang::De) => "Agenten",
            (Area::Agents, Lang::En) => "Agents",
            (Area::Wave, _) => "Wave",
            (Area::Apps, _) => "Apps",
            (Area::Elara, _) => "Elara",
            (Area::Time, _) => "Time",
            (Area::Connections, Lang::De) => "Verbindungen",
            (Area::Connections, Lang::En) => "Connections",
        }
    }

    /// The area `--area` names (`this_computer` and `this-computer` are the same).
    pub fn parse(s: &str) -> Option<Area> {
        let s = s.replace('-', "_");
        AREAS.into_iter().find(|a| a.id() == s)
    }
}

/// The systems an action may run on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Linux,
    Windows,
    Macos,
}

impl Platform {
    /// The name in the JSON: the same as [`Os::name`].
    pub fn name(self) -> &'static str {
        match self {
            Platform::Linux => "linux",
            Platform::Windows => "windows",
            Platform::Macos => "macos",
        }
    }
}

const ALL: &[Platform] = &[Platform::Linux, Platform::Windows, Platform::Macos];
const LINUX_WINDOWS: &[Platform] = &[Platform::Linux, Platform::Windows];
const LINUX: &[Platform] = &[Platform::Linux];
const WINDOWS: &[Platform] = &[Platform::Windows];
const DESKTOP: &[Platform] = &[Platform::Windows, Platform::Macos];

/// What an action needs before it can work.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Nothing: it can run at once.
    None,
    /// A person signed in on this computer (`stonewave login`).
    SignIn,
    /// Root on a Linux server.
    Root,
    /// An agent connected on this computer (`stonewave agent connect`), which has its own key.
    AgentKey,
}

impl Needs {
    pub fn name(self) -> &'static str {
        match self {
            Needs::None => "none",
            Needs::SignIn => "sign_in",
            Needs::Root => "root",
            Needs::AgentKey => "agent_key",
        }
    }
}

/// Whether the action exists yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Available,
    /// An area that is announced and has nothing to run yet: one placeholder, no command.
    Coming,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Available => "available",
            State::Coming => "coming",
        }
    }
}

/// One action.
#[derive(Clone, Copy, Debug)]
pub struct Action {
    /// Stable: `<area>.<name>`. Never reused for something else.
    pub id: &'static str,
    pub area: Area,
    /// Three to five plain words, German.
    pub de: &'static str,
    /// Three to five plain words, English.
    pub en: &'static str,
    /// The command that does the same, without the program name; empty for [`State::Coming`]. It includes `--json` when [`Action::json`] is set.
    pub argv: &'static [&'static str],
    /// The schema name of the `--json` output, or `None`.
    pub json: Option<&'static str>,
    pub platforms: &'static [Platform],
    pub needs: Needs,
    /// For people only. True unless the id is in [`AGENT_FREE`]; see the module comment.
    pub human_only: bool,
    /// Agent mode answers it with the agent's own key although it reads with a person's sign-in otherwise. Only the three reads in
    /// `agent::agent_mode::OWN_KEY_READS` have it (a test ties both). `actions --json` does not call these human-only for agents.
    pub agent_self: bool,
    /// A confirmation comes before it acts. Where the command itself does not ask (`logout`, `update`), the menu asks; the command line does not.
    pub risky: bool,
    /// Whether the full-screen menu lists it. The `admin` commands do not: they ask for a passphrase on the terminal, and no menu page may stand
    /// between a person and that question. They are still in `actions --json` and in the search of `actions`.
    pub in_menu: bool,
    pub state: State,
}

impl Action {
    /// A new action is for people only and asks nothing; the other fields say what is different.
    // one argument per column of the table: a struct of arguments would only repeat the struct
    #[allow(clippy::too_many_arguments)]
    const fn new(
        id: &'static str,
        area: Area,
        de: &'static str,
        en: &'static str,
        argv: &'static [&'static str],
        json: Option<&'static str>,
        platforms: &'static [Platform],
        needs: Needs,
    ) -> Action {
        Action {
            id,
            area,
            de,
            en,
            argv,
            json,
            platforms,
            needs,
            human_only: true,
            agent_self: false,
            risky: false,
            in_menu: true,
            state: State::Available,
        }
    }

    /// An announced area: one placeholder with no command, so that a menu can show "kommt".
    const fn coming(
        id: &'static str,
        area: Area,
        de: &'static str,
        en: &'static str,
        platforms: &'static [Platform],
    ) -> Action {
        let mut a = Action::new(id, area, de, en, &[], None, platforms, Needs::None);
        a.state = State::Coming;
        a
    }

    /// Released for agents on purpose: the id must also be in [`AGENT_FREE`] (a test checks it).
    const fn free(mut self) -> Action {
        self.human_only = false;
        self
    }

    /// Read with the agent's own key in agent mode; the id must also be in `OWN_KEY_READS` (a test checks it).
    const fn own_key(mut self) -> Action {
        self.agent_self = true;
        self
    }

    /// Not listed by the full-screen menu (the command is typed in a terminal).
    const fn not_in_menu(mut self) -> Action {
        self.in_menu = false;
        self
    }

    /// Asks before it acts.
    const fn risky(mut self) -> Action {
        self.risky = true;
        self
    }

    pub fn label(&self, lang: Lang) -> &'static str {
        lang.pick(self.de, self.en)
    }

    /// `None` when this system can run it; otherwise why not: `coming` or `not_for_this_system`.
    pub fn unavailable_on(&self, os: &Os) -> Option<&'static str> {
        if self.state == State::Coming {
            return Some("coming");
        }
        if self.platforms.iter().any(|p| p.name() == os.name()) {
            None
        } else {
            Some("not_for_this_system")
        }
    }

    /// The command as a person types it, with the program name.
    pub fn command_line(&self) -> String {
        let mut s = String::from("stonewave");
        for w in self.argv {
            s.push(' ');
            s.push_str(w);
        }
        s
    }
}

use Area as A;
use Needs as N;

/// Every action the program offers today, and one placeholder for each area that is announced and not built.
pub static ACTIONS: &[Action] = &[
    // ---- overview
    Action::new(
        "overview.start",
        A::Overview,
        "Startseite als Text zeigen",
        "Show the start page",
        &["--plain"],
        None,
        ALL,
        N::None,
    )
    .free(),
    Action::new(
        "overview.actions",
        A::Overview,
        "Alle Aktionen auflisten",
        "List all actions",
        &["actions", "--json"],
        Some(SCHEMA),
        ALL,
        N::None,
    )
    .free(),
    // ---- account
    Action::new(
        "account.login",
        A::Account,
        "Bei Stonewave anmelden",
        "Sign in to Stonewave",
        &["login"],
        None,
        ALL,
        N::None,
    ),
    Action::new(
        "account.logout",
        A::Account,
        "Von Stonewave abmelden",
        "Sign out of Stonewave",
        &["logout"],
        None,
        ALL,
        N::None,
    )
    .risky(),
    Action::new(
        "account.whoami",
        A::Account,
        "Zeigen, wer angemeldet ist",
        "Show who is signed in",
        &["whoami", "--json"],
        Some("stonewave.whoami/1"),
        ALL,
        N::SignIn,
    )
    .own_key(),
    Action::new(
        "account.company",
        A::Account,
        "Firma und Einheiten ansehen",
        "Show company and units",
        &["company", "show", "--json"],
        Some("stonewave.company/1"),
        ALL,
        N::SignIn,
    )
    .own_key(),
    Action::new(
        "account.show",
        A::Account,
        "Konto, Plan und Abo zeigen",
        "Show account, plan and subscription",
        &["account", "--json"],
        Some("stonewave.account/1"),
        ALL,
        N::SignIn,
    ),
    // ---- this computer
    Action::new(
        "this_computer.status",
        A::ThisComputer,
        "Zustand dieses Computers zeigen",
        "Show this computer's state",
        &["status", "--json"],
        Some(crate::status::SCHEMA),
        LINUX_WINDOWS,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.doctor",
        A::ThisComputer,
        "Diesen Computer prüfen",
        "Check this computer",
        &["doctor", "--json"],
        Some(crate::doctor::SCHEMA),
        LINUX_WINDOWS,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.health",
        A::ThisComputer,
        "Gesundheit des Servers prüfen",
        "Check server health",
        &["doctor", "--health", "--json"],
        Some(crate::health_checks::SCHEMA),
        LINUX,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.updates",
        A::ThisComputer,
        "Wartende Updates zeigen",
        "Show waiting updates",
        &["server", "updates", "--json"],
        Some(crate::updates::SCHEMA),
        LINUX_WINDOWS,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.services",
        A::ThisComputer,
        "Dienste auf diesem Server zeigen",
        "Show services on this server",
        &["server", "services", "--json"],
        Some(crate::services::SCHEMA),
        LINUX,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.module_list",
        A::ThisComputer,
        "Alle Vorlagen-Module auflisten",
        "List template modules",
        &["module", "list", "--json"],
        Some(crate::templates::LIST_SCHEMA),
        ALL,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.module_check",
        A::ThisComputer,
        "Vorlage mit Server vergleichen",
        "Check a template module",
        &["module", "check", "web", "--json"],
        Some(crate::templates::CHECK_SCHEMA),
        LINUX,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.module_plan",
        A::ThisComputer,
        "Plan einer Vorlage zeigen",
        "Show a template plan",
        &[
            "module",
            "plan",
            "web",
            "--param",
            "domain=example.com",
            "--json",
        ],
        Some(crate::templates::PLAN_SCHEMA),
        LINUX,
        N::None,
    )
    .free(),
    // Changes this machine: installs software, writes files, opens ports. A person gives the plan_hash; agent mode refuses both.
    // The module, the parameter and the hash in the argv are placeholders that show the shape (like `module_plan`); agent mode refuses every
    // `module apply` and `module remove` line, listed or not.
    Action::new(
        "this_computer.module_apply",
        A::ThisComputer,
        "Vorlage einrichten (sudo)",
        "Apply a template module (sudo)",
        &[
            "module",
            "apply",
            "web",
            "--param",
            "domain=example.com",
            "--plan-hash",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "--json",
        ],
        Some(crate::apply::APPLY_SCHEMA),
        LINUX,
        N::Root,
    )
    .risky(),
    Action::new(
        "this_computer.module_remove",
        A::ThisComputer,
        "Vorlage entfernen (sudo)",
        "Remove a template module (sudo)",
        &[
            "module",
            "remove",
            "web",
            "--plan-hash",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "--json",
        ],
        Some(crate::apply::REMOVE_SCHEMA),
        LINUX,
        N::Root,
    )
    .risky(),
    // The interim signer for agent certificates (`admin.rs`, `admin_server.rs`). `init` and `sign` run on the admin's own PC and ask for a passphrase on
    // the terminal; the other four run as root on the server. All six are CLI actions, not operations of the agent shell, and for people only: agent mode
    // refuses every `admin` line, listed or not. The files and the fingerprint in the argv are placeholders that show the shape.
    Action::new(
        "this_computer.admin_init",
        A::ThisComputer,
        "Admin-Signierschlüssel jetzt anlegen",
        "Make the admin key",
        &["admin", "init", "--json"],
        Some(crate::admin::INIT_SCHEMA),
        ALL,
        N::None,
    )
    .not_in_menu(),
    Action::new(
        "this_computer.admin_sign",
        A::ThisComputer,
        "Agenten-Zertifikat jetzt unterschreiben",
        "Sign an agent certificate",
        &[
            "admin",
            "sign",
            "--key",
            "agent.pub",
            "--principal",
            "sw.read",
            "--valid",
            "15m",
            "--json",
        ],
        Some(crate::admin::SIGN_SCHEMA),
        ALL,
        N::None,
    )
    .not_in_menu(),
    Action::new(
        "this_computer.admin_trust",
        A::ThisComputer,
        "Admin-Schlüssel eintragen (sudo)",
        "Trust an admin key (sudo)",
        &["admin", "trust", "admin.pub", "--json"],
        Some(crate::admin_server::TRUST_SCHEMA),
        LINUX,
        N::Root,
    )
    .not_in_menu()
    .risky(),
    Action::new(
        "this_computer.admin_untrust",
        A::ThisComputer,
        "Admin-Schlüssel austragen (sudo)",
        "Untrust an admin key (sudo)",
        &["admin", "untrust", "admin.pub", "--json"],
        Some(crate::admin_server::UNTRUST_SCHEMA),
        LINUX,
        N::Root,
    )
    .not_in_menu()
    .risky(),
    Action::new(
        "this_computer.admin_list",
        A::ThisComputer,
        "Vertraute Admin-Schlüssel zeigen (sudo)",
        "List trusted admin keys (sudo)",
        &["admin", "list", "--json"],
        Some(crate::admin_server::LIST_SCHEMA),
        LINUX,
        N::Root,
    )
    .not_in_menu(),
    Action::new(
        "this_computer.admin_revoke_cert",
        A::ThisComputer,
        "Einzelnes Zertifikat sperren (sudo)",
        "Revoke one certificate (sudo)",
        &[
            "admin",
            "revoke-cert",
            "1",
            "--key",
            "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "--json",
        ],
        Some(crate::admin_server::REVOKE_CERT_SCHEMA),
        LINUX,
        N::Root,
    )
    .not_in_menu()
    .risky(),
    Action::new(
        "this_computer.logs",
        A::ThisComputer,
        "Letzte Protokollzeilen ansehen",
        "Show recent log lines",
        &["server", "logs", "--json"],
        Some(crate::logs::SCHEMA),
        LINUX_WINDOWS,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.connect_server",
        A::ThisComputer,
        "Server mit Wave verbinden",
        "Connect server to Wave",
        &["connect"],
        None,
        LINUX,
        N::Root,
    )
    .risky(),
    Action::new(
        "this_computer.connect_pc",
        A::ThisComputer,
        "PC mit Wave verbinden",
        "Connect this PC to Wave",
        &["connect"],
        None,
        WINDOWS,
        N::None,
    )
    .risky(),
    Action::new(
        "this_computer.setup_server",
        A::ThisComputer,
        "Server für Agenten einrichten",
        "Set up server for agents",
        &["setup"],
        None,
        LINUX,
        N::Root,
    )
    .risky(),
    Action::new(
        "this_computer.revoke_server",
        A::ThisComputer,
        "Agenten-Zugang zum Server sperren",
        "Block agent access to server",
        &["revoke"],
        None,
        LINUX,
        N::Root,
    )
    .risky(),
    Action::new(
        "this_computer.disconnect_pc",
        A::ThisComputer,
        "PC von Wave trennen",
        "Disconnect PC from Wave",
        &["revoke"],
        None,
        WINDOWS,
        N::None,
    )
    .risky(),
    Action::new(
        "this_computer.update_check",
        A::ThisComputer,
        "Nach Programm-Updates suchen",
        "Check for program updates",
        &["update", "--check", "--json"],
        Some("stonewave.update/1"),
        ALL,
        N::None,
    )
    .free(),
    Action::new(
        "this_computer.update_install",
        A::ThisComputer,
        "Dieses Programm aktualisieren",
        "Update this program",
        &["update"],
        None,
        ALL,
        N::None,
    )
    .risky(),
    // ---- agents
    Action::new(
        "agents.list",
        A::Agents,
        "Agenten auf diesem Computer",
        "Agents on this computer",
        &["agents", "--plain"],
        None,
        ALL,
        N::None,
    )
    .free(),
    Action::new(
        "agents.fleet",
        A::Agents,
        "Flotte und Freigaben ansehen",
        "Show fleet and approvals",
        &["fleet", "--json"],
        Some("stonewave.fleet/1"),
        ALL,
        N::SignIn,
    )
    .own_key(),
    Action::new(
        "agents.connect",
        A::Agents,
        "Agenten mit Wave verbinden",
        "Connect an agent to Wave",
        &["agent", "connect"],
        None,
        ALL,
        N::None,
    )
    .risky(),
    Action::new(
        "agents.status",
        A::Agents,
        "Zustand des Agenten zeigen",
        "Show agent status",
        &["agent", "status", "--json"],
        Some(crate::agent::manage::SCHEMA),
        ALL,
        N::None,
    )
    .free(),
    Action::new(
        "agents.rotate",
        A::Agents,
        "Den Agenten-Schlüssel erneuern",
        "Replace the agent key",
        &["agent", "rotate"],
        None,
        ALL,
        N::AgentKey,
    ),
    Action::new(
        "agents.disconnect",
        A::Agents,
        "Agenten von Wave trennen",
        "Disconnect an agent",
        &["agent", "disconnect"],
        None,
        ALL,
        N::AgentKey,
    )
    .risky(),
    Action::new(
        "agents.run",
        A::Agents,
        "Befehl mit Schlüssel starten",
        "Run command with agent key",
        &["agent", "run"],
        None,
        ALL,
        N::AgentKey,
    ),
    Action::new(
        "agents.station_status",
        A::Agents,
        "Weck-Station: Zustand zeigen",
        "Show wake station status",
        &["agent", "station", "status"],
        None,
        ALL,
        N::AgentKey,
    )
    .free(),
    Action::new(
        "agents.station_run",
        A::Agents,
        "Die Weck-Station starten",
        "Start the wake station",
        &["agent", "station", "run"],
        None,
        ALL,
        N::AgentKey,
    ),
    Action::new(
        "agents.station_pause",
        A::Agents,
        "Die Weck-Station pausieren",
        "Pause the wake station",
        &["agent", "station", "pause"],
        None,
        ALL,
        N::AgentKey,
    ),
    Action::new(
        "agents.station_resume",
        A::Agents,
        "Die Weck-Station fortsetzen",
        "Resume the wake station",
        &["agent", "station", "resume"],
        None,
        ALL,
        N::AgentKey,
    ),
    // ---- announced, not built: one placeholder each, no command
    Action::coming(
        "wave.quick",
        A::Wave,
        "Kurzaktionen in Wave",
        "Quick actions in Wave",
        ALL,
    ),
    Action::coming(
        "apps.overview",
        A::Apps,
        "Stonewave-Apps und Updates",
        "Stonewave apps and updates",
        DESKTOP,
    ),
    Action::coming(
        "elara.ask",
        A::Elara,
        "Elara etwas fragen",
        "Ask Elara something",
        DESKTOP,
    ),
    Action::coming(
        "time.today",
        A::Time,
        "Termine von heute zeigen",
        "Show today's schedule",
        DESKTOP,
    ),
    Action::coming(
        "connections.overview",
        A::Connections,
        "Verbundene Dienste verwalten",
        "Manage connected services",
        ALL,
    ),
];

/// Commands that are not in the table on purpose: `banner` plays a demo, `daemon` is the service part of a connected machine and `agent-shell`
/// is the forced command of the agent's ssh; none is something a user does. (`connect --demo` and `status --demo` are demos of listed commands.)
pub const NOT_ACTIONS: &[&str] = &["banner", "daemon", "agent-shell"];

/// The actions that are released for agents, on purpose. Everything not in this list is for people only. These only read: this computer's
/// own state, or (`update --check`) the public release list, which is the one that contacts a server. None changes anything or shows a secret.
// Read by the tests that check the rule. At run time agent mode reads `human_only` of each action, which is `true` unless the id is in this list.
#[cfg_attr(not(test), allow(dead_code))]
pub const AGENT_FREE: &[&str] = &[
    "overview.start",
    "overview.actions",
    "this_computer.status",
    "this_computer.doctor",
    "this_computer.health",
    "this_computer.updates",
    "this_computer.services",
    "this_computer.module_list",
    "this_computer.module_check",
    "this_computer.module_plan",
    "this_computer.logs",
    "this_computer.update_check",
    "agents.list",
    "agents.status",
    "agents.station_status",
];

/// The things a person decides and an agent never does (actions only a person may take). The CLI maps its actions onto these; most groups have no CLI action
/// today, and the list is here so that a new one is put into the right group instead of being released by accident.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HumanGroup {
    /// Giving approvals and making decisions: a person approves, never an agent.
    Decisions,
    /// Approval modes, mandates and the kill switch for agents (stop, resume, disconnect).
    Mandates,
    /// Signing in and one's own security, mailbox and OAuth connections (credentials, consent).
    SignInSecurity,
    /// Team, invitations, roles, company settings and billing.
    TeamCompanyBilling,
    /// Data protection: deletion and access requests, lifting an opt-out.
    DataProtection,
    /// One's own name and picture, and a thumbs-down on a knock.
    OwnProfile,
}

pub struct GroupInfo {
    pub group: HumanGroup,
    pub id: &'static str,
    pub de: &'static str,
    pub en: &'static str,
}

/// The six groups of things only a person does.
pub const HUMAN_ONLY_GROUPS: &[GroupInfo] = &[
    GroupInfo {
        group: HumanGroup::Decisions,
        id: "decisions",
        de: "Freigaben erteilen und Entscheidungen treffen",
        en: "Giving approvals and making decisions",
    },
    GroupInfo {
        group: HumanGroup::Mandates,
        id: "mandates",
        de: "Freigabe-Modi, Mandate und der Not-Aus für Agenten",
        en: "Approval modes, mandates and the kill switch for agents",
    },
    GroupInfo {
        group: HumanGroup::SignInSecurity,
        id: "sign_in_security",
        de: "Anmelden, eigene Sicherheit, Postfach- und OAuth-Verbindungen",
        en: "Signing in, own security, mailbox and OAuth connections",
    },
    GroupInfo {
        group: HumanGroup::TeamCompanyBilling,
        id: "team_company_billing",
        de: "Team, Einladungen, Rollen, Firmen-Einstellungen und Abrechnung",
        en: "Team, invitations, roles, company settings and billing",
    },
    GroupInfo {
        group: HumanGroup::DataProtection,
        id: "data_protection",
        de: "Löschung und Auskunft nach Datenschutz, Widerspruch aufheben",
        en: "Data-protection deletion and access, lifting an opt-out",
    },
    GroupInfo {
        group: HumanGroup::OwnProfile,
        id: "own_profile",
        de: "Eigener Name und eigenes Bild, Daumen runter",
        en: "Own name and picture, thumbs-down",
    },
];

/// Why a human-only action is for people only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// It falls into one of the groups of things only a person does.
    Group(HumanGroup),
    /// It is not on that list but is not released either: nobody has decided that an agent may do it. It stays for people until someone does.
    NotReleased,
}

impl Reason {
    /// The id in the JSON (`human_only_group`).
    pub fn id(self) -> &'static str {
        match self {
            Reason::Group(g) => HUMAN_ONLY_GROUPS
                .iter()
                .find(|i| i.group == g)
                .map_or("unknown", |i| i.id),
            Reason::NotReleased => "not_released",
        }
    }
}

use HumanGroup as G;
use Reason::{Group, NotReleased};

/// Every action that is for people only, with the reason. An action is in this list or in [`AGENT_FREE`], never in both and never in neither.
pub const HUMAN_ONLY: &[(&str, Reason)] = &[
    // Signing in is a person's own: the device code is confirmed in the person's browser, and the sign-in stays in the keychain of this computer.
    ("account.login", Group(G::SignInSecurity)),
    // Ending the sign-in ends the person's own access everywhere.
    ("account.logout", Group(G::SignInSecurity)),
    // These three read with the person's own sign-in, which is never handed to an agent. An agent reads with its own key (a later change).
    ("account.whoami", Group(G::SignInSecurity)),
    ("account.company", Group(G::SignInSecurity)),
    // The plan and the end date of a subscription are billing facts of the person; they come from the person's own sign-in and have no agent twin.
    ("account.show", Group(G::TeamCompanyBilling)),
    ("agents.fleet", Group(G::SignInSecurity)),
    // Connecting a machine asks a person to confirm in the browser, and enrols the machine in the company.
    ("this_computer.connect_server", Group(G::SignInSecurity)),
    ("this_computer.connect_pc", Group(G::SignInSecurity)),
    // `agent connect` needs a person's browser confirmation (device code) and creates the agent's key.
    ("agents.connect", Group(G::SignInSecurity)),
    // The agent's own key is its own security: replacing it or handing it to another program is not for the agent itself.
    ("agents.rotate", Group(G::SignInSecurity)),
    ("agents.run", Group(G::SignInSecurity)),
    // Opening a way in for agents is a mandate.
    ("this_computer.setup_server", Group(G::Mandates)),
    // Cutting agent access is the kill switch (stop, disconnect); it belongs to the person.
    ("this_computer.revoke_server", Group(G::Mandates)),
    ("this_computer.disconnect_pc", Group(G::Mandates)),
    ("agents.disconnect", Group(G::Mandates)),
    // Pausing and resuming the wake station is stop and resume; running it spends the agent's limits (turns, budget, wakes per hour).
    ("agents.station_run", Group(G::Mandates)),
    ("agents.station_pause", Group(G::Mandates)),
    ("agents.station_resume", Group(G::Mandates)),
    // Setting up or taking down a service changes the machine (packages, files, firewall, units) and needs the plan_hash a person has seen.
    ("this_computer.module_apply", NotReleased),
    ("this_computer.module_remove", NotReleased),
    // Replacing the program itself is not one of those groups, and nobody has decided an agent may do it.
    ("this_computer.update_install", NotReleased),
    // The admin key is the person's own security; what it may sign, who trusts it and which certificates are revoked is a mandate: it decides what an
    // agent may do on a server. Never an agent's.
    ("this_computer.admin_init", Group(G::SignInSecurity)),
    ("this_computer.admin_sign", Group(G::Mandates)),
    ("this_computer.admin_trust", Group(G::Mandates)),
    ("this_computer.admin_untrust", Group(G::Mandates)),
    ("this_computer.admin_list", Group(G::Mandates)),
    ("this_computer.admin_revoke_cert", Group(G::Mandates)),
    // Announced areas: nothing exists to release.
    ("wave.quick", NotReleased),
    ("apps.overview", NotReleased),
    ("elara.ask", NotReleased),
    ("time.today", NotReleased),
    ("connections.overview", NotReleased),
];

/// Why an action is for people only; `None` when it is free for agents.
pub fn human_only_reason(id: &str) -> Option<Reason> {
    HUMAN_ONLY.iter().find(|(i, _)| *i == id).map(|(_, r)| *r)
}

/// One action as the JSON of `stonewave actions --json` shows it for `os`.
fn action_json(a: &Action, os: &Os) -> Value {
    let why_not = a.unavailable_on(os);
    json!({
        "id": a.id,
        "area": a.area.id(),
        "label_de": a.de,
        "label_en": a.en,
        "command": if a.argv.is_empty() { Value::Null } else { json!(a.argv) },
        "json": a.json,
        "platforms": a.platforms.iter().map(|p| p.name()).collect::<Vec<_>>(),
        "needs": a.needs.name(),
        // what an agent is told: the reads it answers with its own key are not people-only for it
        "human_only": a.human_only && !a.agent_self,
        "human_only_group": if a.agent_self { None } else { human_only_reason(a.id).map(Reason::id) },
        "agent_self": a.agent_self,
        "risky": a.risky,
        "state": a.state.name(),
        "available_here": why_not.is_none(),
        "reason": why_not,
    })
}

/// The whole list as one JSON object: every action (of `area`, when given), each with `available_here` for `os`.
pub fn to_json(os: &Os, area: Option<Area>) -> Value {
    let actions: Vec<Value> = ACTIONS
        .iter()
        .filter(|a| area.is_none_or(|x| a.area == x))
        .map(|a| action_json(a, os))
        .collect();
    let groups: Vec<Value> = HUMAN_ONLY_GROUPS
        .iter()
        .map(|g| json!({"id": g.id, "label_de": g.de, "label_en": g.en}))
        .collect();
    json!({
        "schema": SCHEMA,
        "stonewave": crate::VERSION,
        "os": os.name(),
        "area": area.map(Area::id),
        "human_only_groups": groups,
        "actions": actions,
        "server_operations": crate::operations::to_json(),
    })
}

/// What this machine can do, grouped by area, in `lang`. Only what is available here; an area with nothing here is left out.
pub fn to_text(os: &Os, lang: Lang, area: Option<Area>) -> String {
    let here: Vec<&Action> = ACTIONS
        .iter()
        .filter(|a| area.is_none_or(|x| a.area == x) && a.unavailable_on(os).is_none())
        .collect();
    let mut out = String::new();
    out.push_str(&lang.pick(
        format!("Was auf diesem Computer geht ({})\n", os.name()),
        format!("What works on this computer ({})\n", os.name()),
    ));
    if here.is_empty() {
        out.push('\n');
        out.push_str(lang.pick(
            "Hier gibt es dazu nichts.\n",
            "There is nothing for that here.\n",
        ));
    }
    let label_w = here
        .iter()
        .map(|a| a.label(lang).chars().count())
        .max()
        .unwrap_or(0);
    let cmd_w = here
        .iter()
        .map(|a| a.command_line().chars().count())
        .max()
        .unwrap_or(0);
    for area in AREAS {
        let rows: Vec<&&Action> = here.iter().filter(|a| a.area == area).collect();
        if rows.is_empty() {
            continue;
        }
        out.push('\n');
        out.push_str(area.label(lang));
        out.push('\n');
        for a in rows {
            let mut notes: Vec<&str> = Vec::new();
            if a.human_only {
                notes.push(lang.pick("nur Mensch", "people only"));
            }
            match a.needs {
                Needs::None => {}
                Needs::SignIn => notes.push(lang.pick("braucht Anmeldung", "needs sign-in")),
                Needs::Root => notes.push(lang.pick("braucht root", "needs root")),
                Needs::AgentKey => {
                    notes.push(lang.pick("braucht verbundenen Agenten", "needs a connected agent"))
                }
            }
            if a.risky {
                notes.push(lang.pick("Menü fragt nach", "menu asks first"));
            }
            let note = if notes.is_empty() {
                String::new()
            } else {
                format!("  ({})", notes.join(", "))
            };
            let line = format!(
                "  {:<lw$}  {:<cw$}{note}",
                a.label(lang),
                a.command_line(),
                lw = label_w,
                cw = cmd_w,
            );
            out.push_str(line.trim_end());
            out.push('\n');
        }
    }
    out.push('\n');
    out.push_str(lang.pick(
        "Für Agenten und Skripte: `stonewave actions --json` listet alles, mit `available_here` und `human_only`.\n",
        "For agents and scripts: `stonewave actions --json` lists everything, with `available_here` and `human_only`.\n",
    ));
    out
}

const HELP_DE: &str = "\
Aufruf: stonewave actions [--json] [--area <Bereich>]

Listet alles, was dieses Programm kann: Bereich, Aktion, der Befehl dazu, ob es nur ein Mensch tun soll.
Ohne --json: ein gruppierter Text mit dem, was auf diesem Computer geht.
Mit --json: ein JSON-Objekt (Schema stonewave.actions/1) mit ALLEN Aktionen, jede mit `available_here` und, wenn es nicht geht, `reason`.
Der Befehl in der Liste ist genau der, den du tippst; hat die Aktion eine JSON-Ausgabe, steht --json schon darin.
Die Liste ändert nichts und fragt nichts. `human_only: true` heißt: Das soll ein Mensch tun, kein Agent (der Agenten-Modus lehnt es ab, wenn ein Agenten-Schlüssel benutzt wird).

Optionen:
  --json           ein JSON-Objekt statt des Textes
  --area <Bereich> nur ein Bereich: overview, account, this_computer, agents, wave, apps, elara, time, connections
  --lang <de|en>   die Sprache des Textes (Standard: de); JSON ändert sich nicht
  -h, --help       Diese Hilfe
";

const HELP_EN: &str = "\
Usage: stonewave actions [--json] [--area <area>]

Lists everything this program does: area, action, the command for it, and whether only a person should do it.
Without --json: a grouped text with what works on this computer.
With --json: one JSON object (schema stonewave.actions/1) with ALL actions, each with `available_here` and, when it does not work here, `reason`.
The command in the list is exactly what you type; when the action has a JSON output, --json is already in it.
The list changes nothing and asks nothing. `human_only: true` means a person should do it, not an agent (agent mode refuses it when an agent key is in use).

Options:
  --json           one JSON object instead of the text
  --area <area>    only one area: overview, account, this_computer, agents, wave, apps, elara, time, connections
  --lang <de|en>   the language of the text (default: de); JSON does not change
  -h, --help       This help
";

#[derive(Debug, PartialEq, Eq)]
struct Opts {
    json: bool,
    area: Option<Area>,
    help: bool,
}

fn parse(raw: &[String], lang: Lang) -> Result<Opts, String> {
    let mut o = Opts {
        json: false,
        area: None,
        help: false,
    };
    let mut it = raw.iter();
    while let Some(arg) = it.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f, Some(v.to_owned())),
            _ => (arg.as_str(), None),
        };
        match flag {
            "-h" | "--help" | "help" => o.help = true,
            "--json" => o.json = true,
            "--area" => {
                let v = inline.or_else(|| it.next().cloned()).ok_or_else(|| {
                    lang.pick("--area braucht einen Wert", "--area needs a value")
                        .to_owned()
                })?;
                o.area = Some(Area::parse(&v).ok_or_else(|| {
                    let names: Vec<&str> = AREAS.iter().map(|a| a.id()).collect();
                    lang.pick(
                        format!(
                            "--area: unbekannter Bereich {v} (einer von: {})",
                            names.join(", ")
                        ),
                        format!("--area: unknown area {v} (one of: {})", names.join(", ")),
                    )
                })?);
            }
            s if s.starts_with('-') => {
                return Err(lang.pick(
                    format!("unbekannte Option {s}"),
                    format!("unknown option {s}"),
                ));
            }
            w => {
                return Err(lang.pick(
                    format!("unerwartetes Argument {w}"),
                    format!("unexpected argument {w}"),
                ));
            }
        }
    }
    Ok(o)
}

/// `stonewave actions [--json] [--area <area>]`. Exit code 0; 2 is a wrong command line.
pub fn main(raw: &[String], lang: Lang) -> ExitCode {
    let o = match parse(raw, lang) {
        Ok(o) => o,
        Err(e) => {
            eprintln!(
                "stonewave actions: {e}\n{}",
                lang.pick(
                    "Hilfe: `stonewave actions --help`.",
                    "Try `stonewave actions --help`."
                )
            );
            return ExitCode::from(2);
        }
    };
    if o.help {
        print!("{}", lang.pick(HELP_DE, HELP_EN));
        return ExitCode::SUCCESS;
    }
    let os = Os::current();
    if o.json {
        println!("{}", to_json(&os, o.area));
    } else {
        print!("{}", to_text(&os, lang, o.area));
    }
    ExitCode::SUCCESS
}

/// Whether these words are a command line of `stonewave actions` (the list is tested against the parsers).
#[cfg(test)]
pub(crate) fn accepts(raw: &[String]) -> bool {
    parse(raw, Lang::En).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn words(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    fn systems() -> Vec<Os> {
        vec![Os::Linux, Os::Windows, Os::Mac, Os::from_name("freebsd")]
    }

    #[test]
    fn applying_and_removing_a_module_need_root_and_are_for_people_only() {
        for id in ["this_computer.module_apply", "this_computer.module_remove"] {
            let a = ACTIONS.iter().find(|a| a.id == id).expect(id);
            assert_eq!(a.needs.name(), "root", "{id}");
            assert!(a.human_only && a.risky, "{id}");
        }
    }

    #[test]
    fn the_admin_actions_are_people_only_cli_actions_and_the_server_ones_need_root() {
        for (id, root) in [
            ("this_computer.admin_init", false),
            ("this_computer.admin_sign", false),
            ("this_computer.admin_trust", true),
            ("this_computer.admin_untrust", true),
            ("this_computer.admin_list", true),
            ("this_computer.admin_revoke_cert", true),
        ] {
            let a = ACTIONS.iter().find(|a| a.id == id).expect(id);
            assert!(a.human_only, "{id}");
            assert!(!a.agent_self && !AGENT_FREE.contains(&id), "{id}");
            assert_eq!(a.needs == Needs::Root, root, "{id}");
            assert_eq!(a.argv[0], "admin", "{id}");
            // the server parts are for a Linux server only; the two on the admin's PC for every system
            assert_eq!(a.platforms.len(), if root { 1 } else { 3 }, "{id}");
            assert!(human_only_reason(id).is_some(), "{id}");
            // a passphrase is asked on the terminal: no page of the full-screen menu stands in front of it
            assert!(!a.in_menu, "{id}");
        }
        assert!(
            ACTIONS
                .iter()
                .filter(|a| !a.id.starts_with("this_computer.admin_"))
                .all(|a| a.in_menu),
            "only the admin actions are left out of the menu"
        );
    }

    #[test]
    fn ids_are_unique_and_start_with_their_area() {
        let mut seen = HashSet::new();
        for a in ACTIONS {
            assert!(seen.insert(a.id), "twice: {}", a.id);
            let (area, name) = a.id.split_once('.').expect("area.name");
            assert_eq!(area, a.area.id(), "{}", a.id);
            assert!(
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '_' || c.is_ascii_digit()),
                "{}",
                a.id
            );
        }
    }

    #[test]
    fn labels_are_three_to_five_plain_words_in_both_languages() {
        for a in ACTIONS {
            for (lang, text) in [("de", a.de), ("en", a.en)] {
                let n = text.split_whitespace().count();
                assert!(
                    (3..=5).contains(&n),
                    "{} {lang}: {text:?} has {n} words",
                    a.id
                );
                assert!(
                    !text.contains('`') && !text.contains("--"),
                    "{} {lang}",
                    a.id
                );
            }
        }
    }

    #[test]
    fn a_json_action_says_so_in_its_command_and_names_a_real_schema() {
        for a in ACTIONS {
            let has_flag = a.argv.contains(&"--json");
            assert_eq!(a.json.is_some(), has_flag, "{}", a.id);
            if let Some(s) = a.json {
                let (name, n) = s.rsplit_once('/').expect("name/n");
                assert!(name.starts_with("stonewave."), "{s}");
                assert!(n.parse::<u32>().is_ok_and(|n| n >= 1), "{s}");
            }
        }
    }

    #[test]
    fn each_announced_area_has_exactly_one_placeholder_without_a_command() {
        for area in [
            Area::Wave,
            Area::Apps,
            Area::Elara,
            Area::Time,
            Area::Connections,
        ] {
            let own: Vec<&Action> = ACTIONS.iter().filter(|a| a.area == area).collect();
            assert_eq!(own.len(), 1, "{}", area.id());
            let a = own[0];
            assert_eq!(a.state, State::Coming);
            assert!(
                a.argv.is_empty() && a.json.is_none(),
                "{}: no invented command",
                a.id
            );
        }
        for a in ACTIONS {
            if a.state == State::Available {
                assert!(!a.argv.is_empty(), "{}", a.id);
            }
        }
        for area in [
            Area::Overview,
            Area::Account,
            Area::ThisComputer,
            Area::Agents,
        ] {
            assert!(
                ACTIONS
                    .iter()
                    .any(|a| a.area == area && a.state == State::Available),
                "{}",
                area.id()
            );
        }
    }

    /// The rule: an action is for people only unless it was released on purpose. Adding an action without deciding fails here.
    #[test]
    fn every_action_is_decided_and_new_ones_default_to_people_only() {
        for a in ACTIONS {
            let free = AGENT_FREE.contains(&a.id);
            let reason = human_only_reason(a.id);
            assert!(
                free != reason.is_some(),
                "{}: decide it. Put it in AGENT_FREE (agents may do it) or in HUMAN_ONLY with a reason, not in both and not in neither",
                a.id
            );
            assert_eq!(
                a.human_only, !free,
                "{}: human_only disagrees with the lists",
                a.id
            );
        }
        for id in AGENT_FREE {
            assert!(
                ACTIONS.iter().any(|a| a.id == *id),
                "AGENT_FREE names {id}, which does not exist"
            );
        }
        for (id, _) in HUMAN_ONLY {
            assert!(
                ACTIONS.iter().any(|a| a.id == *id),
                "HUMAN_ONLY names {id}, which does not exist"
            );
        }
        // a placeholder is never released: there is nothing to release
        for a in ACTIONS.iter().filter(|a| a.state == State::Coming) {
            assert!(a.human_only, "{}", a.id);
        }
    }

    #[test]
    fn the_constructor_makes_people_only_actions_and_free_is_the_only_way_out() {
        let a = Action::new(
            "x.y",
            A::Overview,
            "a b c",
            "a b c",
            &["x"],
            None,
            ALL,
            N::None,
        );
        assert!(a.human_only && !a.risky && a.state == State::Available);
        assert!(!a.free().human_only);
    }

    #[test]
    fn nothing_that_changes_a_machine_or_a_key_or_the_sign_in_is_free_for_agents() {
        for id in [
            "account.login",
            "account.logout",
            "this_computer.connect_server",
            "this_computer.connect_pc",
            "this_computer.setup_server",
            "this_computer.revoke_server",
            "this_computer.disconnect_pc",
            "this_computer.update_install",
            "agents.connect",
            "agents.rotate",
            "agents.disconnect",
            "agents.run",
            "agents.station_run",
            "agents.station_pause",
            "agents.station_resume",
        ] {
            let a = ACTIONS.iter().find(|a| a.id == id).expect(id);
            assert!(a.human_only, "{id}");
        }
        // everything that asks before it acts is for people
        for a in ACTIONS.iter().filter(|a| a.risky) {
            assert!(a.human_only, "{}", a.id);
        }
        // whatever needs the person's own sign-in is for people: that sign-in is never handed to an agent
        for a in ACTIONS.iter().filter(|a| a.needs == Needs::SignIn) {
            assert!(a.human_only, "{}", a.id);
        }
    }

    #[test]
    fn the_d285_groups_are_the_six_of_the_decision() {
        assert_eq!(HUMAN_ONLY_GROUPS.len(), 6);
        let ids: HashSet<&str> = HUMAN_ONLY_GROUPS.iter().map(|g| g.id).collect();
        assert_eq!(ids.len(), 6);
        for g in HUMAN_ONLY_GROUPS {
            assert!(!g.de.is_empty() && !g.en.is_empty());
        }
        for (id, r) in HUMAN_ONLY {
            assert_ne!(r.id(), "unknown", "{id}");
        }
    }

    // ---------------------------------------------------------------- the platforms against the real gates

    fn is_other_parser(first: &str) -> bool {
        matches!(
            first,
            "agent"
                | "admin"
                | "update"
                | "login"
                | "logout"
                | "whoami"
                | "company"
                | "fleet"
                | "account"
                | "actions"
        )
    }

    /// Whether the real gates let `argv` run on `os`. A command that is not a server command has no gate and runs anywhere.
    fn gate_allows(os: &Os, argv: &[&str]) -> bool {
        let raw = words(argv);
        // `admin init|sign` are for every system, the other parts for a Linux server: the parser of `admin` says which
        if raw.first().map(String::as_str) == Some("admin") {
            return crate::admin::runs_on(os, &raw[1..]);
        }
        if raw.first().is_none_or(|f| is_other_parser(f)) {
            return true;
        }
        let raw = crate::expand_server(raw, Lang::En).expect("a server word");
        let Ok(args) = crate::parse(raw, Lang::En) else {
            // `--plain` and the like are handled before the parser: no gate
            return true;
        };
        let mut sink = Vec::new();
        if args.command == crate::Command::ServerLogs {
            crate::logs_gate_in(os, args.json, Lang::En, &mut sink).is_none()
        } else {
            crate::server_gate_in(os, &args, Lang::En, &mut sink).is_none()
        }
    }

    #[test]
    fn the_platforms_of_every_action_are_what_the_real_gates_say() {
        // the three systems a release is built for; any other system is not listed at all and never `available_here`
        for os in [Os::Linux, Os::Windows, Os::Mac] {
            for a in ACTIONS.iter().filter(|a| a.state == State::Available) {
                let gate = gate_allows(&os, a.argv);
                let listed = a.platforms.iter().any(|p| p.name() == os.name());
                // an action that is listed for this system must be let through by the gate
                if listed {
                    assert!(
                        gate,
                        "{} is listed for {} but the gate says exit 4",
                        a.id,
                        os.name()
                    );
                }
                // the same command may be split in two entries (server and PC): between them they cover what the gate lets through
                let covered = ACTIONS.iter().any(|b| {
                    b.state == State::Available
                        && b.argv == a.argv
                        && b.platforms.iter().any(|p| p.name() == os.name())
                });
                assert_eq!(
                    gate,
                    covered,
                    "{} on {}: the gate says {gate}, the list says {covered}",
                    a.id,
                    os.name()
                );
            }
        }
    }

    #[test]
    fn the_server_gates_are_the_ones_that_decide_status_doctor_and_the_rest() {
        // spot checks that the test above does not pass by accident (every row is a fact of platform.rs)
        assert!(gate_allows(&Os::Windows, &["status", "--json"]));
        assert!(!gate_allows(&Os::Mac, &["status", "--json"]));
        assert!(gate_allows(&Os::Linux, &["doctor", "--health", "--json"]));
        assert!(!gate_allows(
            &Os::Windows,
            &["doctor", "--health", "--json"]
        ));
        assert!(!gate_allows(&Os::Windows, &["setup"]));
        assert!(gate_allows(&Os::Windows, &["revoke"]));
        assert!(!gate_allows(&Os::Mac, &["server", "logs", "--json"]));
        assert!(gate_allows(&Os::Windows, &["server", "logs", "--json"]));
        assert!(gate_allows(&Os::Mac, &["update", "--check", "--json"]));
        assert!(crate::platform::has_pc_doctor(&Os::Windows));
    }

    /// The other way round: every command the help names is in the table or on the list of what is left out on purpose.
    #[test]
    fn every_command_of_the_help_is_a_listed_action_or_left_out_on_purpose() {
        let help = crate::HELP_EN;
        let block = help
            .split(
                "Commands:
",
            )
            .nth(1)
            .and_then(|t| {
                t.split(
                    "
Options:",
                )
                .next()
            })
            .expect("a commands block");
        let mut seen = 0;
        for line in block.lines() {
            let Some(rest) = line.strip_prefix("  ") else {
                continue;
            };
            let word = rest.split_whitespace().next().unwrap_or("");
            if word.is_empty()
                || rest.starts_with(' ')
                || !word.chars().all(|c| c.is_ascii_lowercase() || c == '-')
            {
                continue;
            }
            seen += 1;
            let listed = ACTIONS.iter().any(|a| a.argv.first() == Some(&word));
            assert!(
                listed || NOT_ACTIONS.contains(&word),
                "`stonewave {word}` is in the help but neither in the table nor in NOT_ACTIONS"
            );
        }
        assert!(seen >= 15, "the help block was read ({seen} commands)");
    }

    // ---------------------------------------------------------------- the commands are real

    #[test]
    fn every_command_in_the_list_is_accepted_by_its_parser() {
        for a in ACTIONS.iter().filter(|a| a.state == State::Available) {
            let raw = words(a.argv);
            let ok = match a.argv[0] {
                "agent" if a.argv.get(1) == Some(&"station") => {
                    crate::agent::station_cli::parse(&raw[2..], Lang::En).is_ok()
                }
                // `agent run` needs a command after `--`; the word itself is what is checked
                "agent" if a.argv.get(1) == Some(&"run") => {
                    let mut r = raw[1..].to_vec();
                    r.extend(words(&["--", "x"]));
                    crate::agent::cli::parse(&r, Lang::En).is_ok()
                }
                "agent" => crate::agent::cli::parse(&raw[1..], Lang::En).is_ok(),
                "update" => crate::update::accepts(&raw[1..]),
                "login" | "logout" | "whoami" | "company" | "fleet" | "account" => {
                    crate::agent::signin::accepts(&raw)
                }
                "actions" => accepts(&raw[1..]),
                "admin" => crate::admin::accepts(&raw[1..]),
                // the menu: `--plain`, `agents --plain`
                "--plain" | "agents" => crate::menu_request(&raw).is_some_and(|r| r.plain),
                _ => {
                    let raw = crate::expand_server(raw, Lang::En).expect("server word");
                    crate::parse(raw, Lang::En).is_ok()
                }
            };
            assert!(
                ok,
                "{}: `stonewave {}` is not accepted",
                a.id,
                a.argv.join(" ")
            );
        }
    }

    // ---------------------------------------------------------------- the output

    #[test]
    fn the_json_lists_every_action_with_available_here_and_a_reason() {
        for os in systems() {
            let v = to_json(&os, None);
            assert_eq!(v["schema"], SCHEMA);
            assert_eq!(v["os"], os.name());
            let list = v["actions"].as_array().unwrap();
            assert_eq!(list.len(), ACTIONS.len());
            for (a, j) in ACTIONS.iter().zip(list) {
                let here = a.unavailable_on(&os).is_none();
                assert_eq!(j["available_here"], here, "{}", a.id);
                if here {
                    assert!(j["reason"].is_null());
                } else {
                    let r = j["reason"].as_str().unwrap();
                    assert!(matches!(r, "coming" | "not_for_this_system"), "{r}");
                }
                assert_eq!(j["human_only"], a.human_only && !a.agent_self);
                assert_eq!(j["agent_self"], a.agent_self);
                assert_eq!(
                    j["human_only_group"].is_null(),
                    !a.human_only || a.agent_self,
                    "{}",
                    a.id
                );
                assert_eq!(j["command"].is_null(), a.argv.is_empty());
            }
            assert_eq!(v["human_only_groups"].as_array().unwrap().len(), 6);
        }
    }

    #[test]
    fn the_json_carries_the_catalogue_of_server_operations_with_its_own_schema() {
        for os in systems() {
            let v = to_json(&os, None);
            assert_eq!(v["schema"], SCHEMA);
            let s = &v["server_operations"];
            assert_eq!(s["schema"], "stonewave.server_operations/1");
            assert_eq!(s["classes"].as_array().unwrap().len(), 4);
            let names: Vec<&str> = s["operations"]
                .as_array()
                .unwrap()
                .iter()
                .map(|o| o["name"].as_str().unwrap())
                .collect();
            for want in [
                "health",
                "services",
                "logs",
                "logs errors",
                "service.status",
                "service.restart",
                "deploy.status",
                "deploy.plan",
                "deploy.deploy",
                "deploy.rollback",
                "mail.status",
                "mail.domains",
                "mail.dns.expected",
            ] {
                assert!(names.contains(&want), "{want}");
            }
            // the same on every system and in both languages: it is the catalogue, not a local state
            assert_eq!(*s, crate::operations::to_json());
        }
    }

    #[test]
    fn a_mac_has_no_server_commands_and_a_server_has_no_pc_connect() {
        let on = |os: &Os, id: &str| {
            let v = to_json(os, None);
            v["actions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|j| j["id"] == id)
                .unwrap()["available_here"]
                .as_bool()
                .unwrap()
        };
        assert!(!on(&Os::Mac, "this_computer.status"));
        assert!(on(&Os::Windows, "this_computer.status"));
        assert!(on(&Os::Linux, "this_computer.connect_server"));
        assert!(!on(&Os::Windows, "this_computer.connect_server"));
        assert!(on(&Os::Windows, "this_computer.connect_pc"));
        assert!(!on(&Os::Linux, "this_computer.connect_pc"));
        assert!(!on(&Os::Linux, "elara.ask"));
        assert!(
            !on(&Os::Windows, "elara.ask"),
            "announced, so not available"
        );
    }

    #[test]
    fn the_area_filter_keeps_one_area() {
        let v = to_json(&Os::Linux, Some(Area::Agents));
        assert_eq!(v["area"], "agents");
        for j in v["actions"].as_array().unwrap() {
            assert_eq!(j["area"], "agents");
        }
        assert_eq!(Area::parse("this-computer"), Some(Area::ThisComputer));
        assert_eq!(Area::parse("nope"), None);
    }

    #[test]
    fn the_json_does_not_depend_on_the_language_and_has_no_escape_codes() {
        let one_line = to_json(&Os::Windows, None).to_string();
        assert!(!one_line.contains('\n') && !one_line.contains('\u{1b}'));
        // the text differs, the JSON is built without a language at all
        assert_eq!(one_line, to_json(&Os::Windows, None).to_string());
    }

    #[test]
    fn the_text_shows_only_what_is_available_here_in_the_language_asked() {
        let de = to_text(&Os::Mac, Lang::De, None);
        assert!(de.contains("Dieser Computer") || !de.contains("stonewave status"));
        assert!(!de.contains("stonewave status"), "{de}");
        assert!(de.contains("stonewave agent connect"), "{de}");
        assert!(
            !de.contains("Elara"),
            "an announced area is not shown: {de}"
        );
        assert!(de.contains("nur Mensch"), "{de}");
        let en = to_text(&Os::Windows, Lang::En, None);
        assert!(en.contains("Show this computer's state"), "{en}");
        assert!(en.contains("stonewave status --json"), "{en}");
        assert!(en.contains("people only"), "{en}");
        assert!(!en.contains("Server mit Wave"), "{en}");
        assert!(!en.contains('\u{1b}'));
    }

    #[test]
    fn the_command_line_parses_json_area_and_help() {
        let p = |a: &[&str]| parse(&words(a), Lang::En);
        assert_eq!(
            p(&[]).unwrap(),
            Opts {
                json: false,
                area: None,
                help: false
            }
        );
        assert_eq!(
            p(&["--json", "--area", "agents"]).unwrap(),
            Opts {
                json: true,
                area: Some(Area::Agents),
                help: false
            }
        );
        assert_eq!(p(&["--area=wave"]).unwrap().area, Some(Area::Wave));
        assert!(p(&["--help"]).unwrap().help);
        assert!(p(&["--area"]).is_err());
        assert!(p(&["--area", "x"]).is_err());
        assert!(p(&["--bogus"]).is_err());
        assert!(p(&["extra"]).is_err());
    }

    #[test]
    fn the_own_key_marker_and_agent_modes_list_are_the_same_three_ids() {
        let marked: Vec<&str> = ACTIONS
            .iter()
            .filter(|a| a.agent_self)
            .map(|a| a.id)
            .collect();
        let mut listed = crate::agent::agent_mode::OWN_KEY_READS.to_vec();
        listed.sort_unstable();
        let mut marked_sorted = marked.clone();
        marked_sorted.sort_unstable();
        assert_eq!(marked_sorted, listed);
        for a in ACTIONS.iter().filter(|a| a.agent_self) {
            // still people-only in the table (agent mode answers them differently), and needs a sign-in
            assert!(a.human_only && a.needs == Needs::SignIn, "{}", a.id);
        }
    }
}

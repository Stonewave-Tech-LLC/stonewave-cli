//! `stonewave fleet [--json]`: the agents the person may see and the open approvals, read only.
//!
//! Two reads, both `GET`: `/v1/cli/agents` (name, kind, the presence Wave computed, last session, what it works on) and
//! `/v1/cli/approvals` (how many are open, their titles and the link into Wave). The CLI shows `presence` exactly as Wave delivers it
//! and never decides an approval. Where the Wave server does not have these routes yet, the answer is one sentence, never a code.

use serde_json::{Value, json};

use super::{
    Account, Ctx, Fail, Keychain, MAX_ITEMS, Opts, Reader, Timing, env_url, exec, get, open_link,
    real_http, text,
};
use crate::agent::timefmt;
use crate::agent::ui::Ui;
use crate::connect::tame;
use crate::lang::Lang;

/// What the person reads where Wave does not (yet) have the fleet routes.
pub const UNAVAILABLE: &str = "Die Flotte ist auf diesem Wave-Server noch nicht verfügbar.";
const UNAVAILABLE_EN: &str = "The fleet is not available on this Wave server yet.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetAgent {
    pub id: String,
    pub name: String,
    /// `wave`, `own` or `hosted`, as Wave says it.
    pub kind: String,
    /// `working`, `active`, `idle`, `never` or `stopped`, as Wave computed it.
    pub state: String,
    pub last_active_at: Option<String>,
    pub last_session_at: Option<String>,
    /// (room name, what) of the work card, when there is one.
    pub working_on: Option<(String, String)>,
}

impl FleetAgent {
    /// Working or active: the two states the start page counts as "aktiv".
    pub fn is_active(&self) -> bool {
        matches!(self.state.as_str(), "working" | "active")
    }

    pub fn kind_in(&self, lang: Lang) -> &'static str {
        match (self.kind.as_str(), lang) {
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

    pub fn state_in(&self, lang: Lang) -> &'static str {
        match (self.state.as_str(), lang) {
            ("working", Lang::De) => "arbeitet",
            ("active", Lang::De) => "aktiv",
            ("idle", Lang::De) => "ruht",
            ("never", Lang::De) => "noch nie aktiv",
            ("stopped", Lang::De) => "angehalten",
            (_, Lang::De) => "unbekannt",
            ("working", Lang::En) => "working",
            ("active", Lang::En) => "active",
            ("idle", Lang::En) => "idle",
            ("never", Lang::En) => "never active",
            ("stopped", Lang::En) => "stopped",
            (_, Lang::En) => "unknown",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Approval {
    pub id: String,
    pub title: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetView {
    pub agents: Vec<FleetAgent>,
    /// How many approvals are open (Wave's count; the list may be shorter).
    pub open: u64,
    pub approvals: Vec<Approval>,
    /// Wave's address: a link is only opened in the browser when it belongs to it.
    pub wave: String,
}

impl FleetView {
    pub fn active(&self) -> usize {
        self.agents.iter().filter(|a| a.is_active()).count()
    }

    /// "6 Agenten · 2 aktiv · 1 Freigabe offen"
    pub fn summary(&self, de: bool) -> String {
        let n = self.agents.len();
        let agents = match (n, de) {
            (0, true) => "keine Agenten".to_owned(),
            (1, true) => "1 Agent".to_owned(),
            (n, true) => format!("{n} Agenten"),
            (0, false) => "no agents".to_owned(),
            (1, false) => "1 agent".to_owned(),
            (n, false) => format!("{n} agents"),
        };
        let active = if de {
            format!("{} aktiv", self.active())
        } else {
            format!("{} active", self.active())
        };
        let approvals = match (self.open, de) {
            (0, true) => "keine Freigabe offen".to_owned(),
            (1, true) => "1 Freigabe offen".to_owned(),
            (n, true) => format!("{n} Freigaben offen"),
            (0, false) => "no approval open".to_owned(),
            (1, false) => "1 approval open".to_owned(),
            (n, false) => format!("{n} approvals open"),
        };
        if n == 0 {
            format!("{agents} · {approvals}")
        } else {
            format!("{agents} · {active} · {approvals}")
        }
    }

    /// Whether the link of an approval is Wave's own, so it may be opened in the browser.
    pub fn link_is_waves(&self, url: &str) -> bool {
        let base = self.wave.trim_end_matches('/');
        !base.is_empty() && url.starts_with(&format!("{base}/"))
    }
}

/// What the start page and the Flotte page know about the fleet.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum FleetState {
    /// Not read (yet): nobody asked, or nobody is signed in.
    #[default]
    Unknown,
    Loaded(FleetView),
    /// This Wave server does not have the routes yet.
    Unavailable,
    /// Anything else, as the sentence the person reads.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FleetErr {
    Unavailable,
    Other(String),
}

impl FleetErr {
    /// The sentence in the language of the text for people. `Other` holds a sentence that is already in the language it was made in.
    pub fn sentence_in(&self, lang: Lang) -> String {
        match self {
            FleetErr::Unavailable => lang.pick(UNAVAILABLE, UNAVAILABLE_EN).to_owned(),
            FleetErr::Other(s) => s.clone(),
        }
    }
}

/// A 5xx from Wave: no number on the main line.
const UNAVAILABLE_NOW: &str = "Wave antwortet gerade nicht. Versuche es gleich noch einmal.";
const UNAVAILABLE_NOW_EN: &str = "Wave is not answering right now. Try again in a moment.";

/// Turns what Wave refused into the fleet's words: a server without the routes (or without the read access they need) is "not yet".
pub(super) fn refusal(f: &Fail, lang: Lang) -> FleetErr {
    match f {
        Fail::NotYet | Fail::Method => FleetErr::Unavailable,
        Fail::Other(s) if (500..600).contains(s) => {
            FleetErr::Other(lang.pick(UNAVAILABLE_NOW, UNAVAILABLE_NOW_EN).to_owned())
        }
        other => FleetErr::Other(other.sentence(lang)),
    }
}

fn opt_text(v: &Value, k: &str, max: usize) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|s| tame(s, max))
}

fn parse_agents(v: &Value) -> Result<Vec<FleetAgent>, Fail> {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .ok_or(Fail::Shape)?;
    let mut out = Vec::new();
    for a in items.iter().take(MAX_ITEMS) {
        let presence = a.get("presence").ok_or(Fail::Shape)?;
        let working_on = a.get("working_on").filter(|w| w.is_object()).map(|w| {
            (
                opt_text(w, "room_name", 120).unwrap_or_default(),
                opt_text(w, "label", 200).unwrap_or_default(),
            )
        });
        out.push(FleetAgent {
            id: tame(text(a, "id")?, 80),
            name: tame(text(a, "name")?, 120),
            kind: tame(text(a, "kind")?, 20),
            state: tame(text(presence, "state")?, 20),
            last_active_at: opt_text(presence, "last_active_at", 40),
            last_session_at: opt_text(a, "last_session_at", 40),
            working_on,
        });
    }
    Ok(out)
}

fn parse_approvals(v: &Value) -> Result<(u64, Vec<Approval>), Fail> {
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .ok_or(Fail::Shape)?;
    let mut out = Vec::new();
    for i in items.iter().take(MAX_ITEMS) {
        out.push(Approval {
            id: tame(text(i, "id")?, 80),
            title: tame(text(i, "title")?, 200),
            url: tame(text(i, "url")?, 500),
        });
    }
    let open = v
        .get("open")
        .and_then(Value::as_u64)
        .unwrap_or(out.len() as u64);
    Ok((open, out))
}

impl Reader<'_> {
    pub fn fleet(&self, ui: Option<&mut dyn Ui>) -> Result<FleetView, FleetErr> {
        let lang = self.ctx.lang;
        let (mut s, kept) = self.session(ui).map_err(FleetErr::Other)?;
        let agents = get(self.ctx, &mut s, kept, "/v1/cli/agents")
            .and_then(|v| parse_agents(&v))
            .map_err(|f| refusal(&f, lang))?;
        let (open, approvals) = get(self.ctx, &mut s, kept, "/v1/cli/approvals")
            .and_then(|v| parse_approvals(&v))
            .map_err(|f| refusal(&f, lang))?;
        Ok(FleetView {
            agents,
            open,
            approvals,
            wave: s.info.wave.clone(),
        })
    }
}

pub fn fleet_json(f: &FleetView) -> String {
    json!({
        "schema": "stonewave.fleet/1",
        "agents": f.agents.iter().map(|a| json!({
            "id": a.id, "name": a.name, "kind": a.kind,
            "presence": { "state": a.state, "last_active_at": a.last_active_at },
            "last_session_at": a.last_session_at,
            "working_on": a.working_on.as_ref().map(|(r, l)| json!({"room_name": r, "label": l})),
        })).collect::<Vec<_>>(),
        "approvals": {
            "open": f.open,
            "items": f.approvals.iter().map(|a| json!({"id": a.id, "title": a.title, "url": a.url})).collect::<Vec<_>>(),
        },
    })
    .to_string()
}

/// One agent as a line (or two): name, kind, how it is, what it works on, the last session. German, for the menu.
pub fn agent_line(a: &FleetAgent) -> String {
    agent_line_in(a, Lang::De)
}

/// [`agent_line`] in the language of the text for people.
pub fn agent_line_in(a: &FleetAgent, lang: Lang) -> String {
    let mut o = format!("{} ({}) · {}", a.name, a.kind_in(lang), a.state_in(lang));
    if let Some((room, label)) = &a.working_on {
        match (label.is_empty(), room.is_empty(), lang) {
            (false, false, Lang::De) => {
                o.push_str(&format!(" · arbeitet gerade an „{label}“ in {room}"));
            }
            (false, true, Lang::De) => o.push_str(&format!(" · arbeitet gerade an „{label}“")),
            (false, false, Lang::En) => {
                o.push_str(&format!(" · working on “{label}” in {room} right now"));
            }
            (false, true, Lang::En) => {
                o.push_str(&format!(" · working on “{label}” right now"));
            }
            _ => {}
        }
    }
    if let Some(t) = &a.last_session_at {
        o.push_str(&format!(
            " · {} {}",
            lang.pick("letzte Sitzung", "last session"),
            timefmt::date_of(t)
        ));
    }
    o
}

pub fn fleet_text(f: &FleetView, lang: Lang) -> String {
    let mut o = format!(
        "{}: {}\n",
        lang.pick("Flotte", "Fleet"),
        f.summary(lang.is_de())
    );
    if !f.agents.is_empty() {
        o.push_str(lang.pick("\nAgenten:\n", "\nAgents:\n"));
        for a in &f.agents {
            o.push_str(&format!("  {}\n", agent_line_in(a, lang)));
        }
    }
    if f.open > 0 || !f.approvals.is_empty() {
        o.push_str(lang.pick(
            "\nOffene Freigaben (entschieden wird in Wave):\n",
            "\nOpen approvals (decided in Wave):\n",
        ));
        for a in &f.approvals {
            o.push_str(&format!("  {}\n    {}\n", a.title, a.url));
        }
    }
    o
}

// ------------------------------------------------------------------ for the menu: the real machine

/// Runs `f` with the real machine behind a [`Ctx`] (curl, the system's programs), the way the typed commands do.
fn on_this_machine<R>(dirs: &crate::agent::dirs::Dirs, f: impl FnOnce(&Ctx<'_>) -> R) -> R {
    let host = crate::flow::Host::detect(None, None, None);
    let system = exec::System;
    let ctx = Ctx {
        dirs,
        exec: &system,
        http_for: &real_http,
        host: &host.name,
        os: &host.os,
        timing: Timing::default(),
        // the menu speaks German
        lang: Lang::De,
    };
    f(&ctx)
}

/// The fleet for the menu: the kept sign-in of this computer, the same two reads as `stonewave fleet`. Never asks for a sign-in (the menu
/// only reads where somebody is signed in), so there is nothing to type here.
pub fn read_fleet(dirs: &crate::agent::dirs::Dirs) -> Result<FleetView, FleetErr> {
    let named = env_url("STONEWAVE_ACCOUNT_URL");
    let account_said = named.is_some();
    let account =
        Account::parse(&named.unwrap_or_else(|| crate::connect::DEFAULT_ACCOUNT.to_owned()))
            .map_err(|e| FleetErr::Other(format!("Die Konto-Adresse geht nicht: {e}")))?;
    let wave = match env_url("STONEWAVE_WAVE_URL") {
        None => None,
        Some(w) => Some(
            Account::parse_as("Wave", &w)
                .map_err(|e| FleetErr::Other(format!("Die Wave-Adresse geht nicht: {e}")))?,
        ),
    };
    let opts = Opts {
        account,
        account_said,
        wave,
        no_browser: true,
        env: crate::agent::connect_flow::real_env,
    };
    let vault = Keychain::system();
    on_this_machine(dirs, |ctx| {
        Reader {
            ctx,
            vault: &vault,
            opts: &opts,
        }
        .fleet(None)
    })
}

/// Opens a link in the browser, when it is a normal web link and there is a browser to open it in.
pub fn open_in_browser(dirs: &crate::agent::dirs::Dirs, url: &str) -> bool {
    on_this_machine(dirs, |ctx| {
        open_link(ctx, false, crate::agent::connect_flow::real_env, url)
    })
}

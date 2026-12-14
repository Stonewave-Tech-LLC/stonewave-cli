//! A sign-in that was started (`agent connect --start`) and waits to be fetched (`--finish`).
//!
//! A sandboxed agent usually sees the output of a command only when the command has ended, so one command cannot both show the code
//! and wait for the person. The file holds the device code: whoever reads it can fetch the sign-in once it is confirmed, so it is
//! written like a key (only the user can read it). Once confirmed it also holds the short-lived token until the key is saved, so a
//! `--finish` that was cut off while Wave was still making the key goes on where it was, without a new confirmation.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::engine::Engine;
use super::key::{Acl, write_private_file};
use crate::connect::{AgentGrant, Approved, Started, Token};

/// Not `.json`: the folder's `<name>.json` files are the connected agents.
const FILE: &str = "connect.pending";

pub fn file(config: &Path) -> PathBuf {
    config.join(FILE)
}

/// How long a confirmed sign-in is kept: a little less than the account's token lives.
pub const APPROVED_KEPT_S: i64 = 840;

pub struct Pending {
    pub started: Started,
    /// Unix seconds: when the code runs out.
    pub expires_at: i64,
    pub account: String,
    pub wave: Option<String>,
    pub engine: Engine,
    /// Asked with a link from Wave: the person confirms there, and a new try needs a new link.
    pub link: bool,
    /// The confirmed sign-in, once there is one and until the key is saved.
    pub approved: Option<Approved>,
}

impl Pending {
    pub fn save(&self, path: &Path, acl: &Acl<'_>) -> std::io::Result<Option<String>> {
        let v = json!({
            "device_code": self.started.device_code,
            "user_code": self.started.user_code,
            "words": self.started.words,
            "interval": self.started.interval,
            "expires_at": self.expires_at,
            "account": self.account,
            "wave": self.wave,
            "engine": self.engine.name(),
            "link": self.link,
            "approved": self.approved.as_ref().and_then(|a| {
                let g = a.agent.as_deref()?;
                Some(json!({
                    "token": a.token.secret(),
                    "company": a.company,
                    "company_name": a.company_name,
                    "team": g.team,
                    "team_name": g.team_name,
                    "agent": g.agent,
                    "agent_name": g.agent_name,
                    "engine": g.engine,
                    "wave_url": g.wave_url,
                }))
            }),
        });
        write_private_file(path, v.to_string().as_bytes(), acl)
    }

    /// `None` when nothing waits or the file cannot be understood.
    pub fn load(path: &Path) -> Option<Pending> {
        let v: Value = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
        let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
        let words: Vec<String> = v
            .get("words")?
            .as_array()?
            .iter()
            .filter_map(|w| w.as_str().map(str::to_owned))
            .collect();
        Some(Pending {
            started: Started {
                device_code: text("device_code")?,
                user_code: text("user_code")?,
                expires_in: 0,
                interval: v.get("interval")?.as_u64()?.clamp(1, 60),
                words: words.try_into().ok()?,
                verification_uri_complete: None,
            },
            expires_at: v.get("expires_at")?.as_i64()?,
            account: text("account")?,
            wave: text("wave"),
            engine: Engine::parse(&text("engine")?)?,
            link: v.get("link").and_then(Value::as_bool).unwrap_or(false),
            approved: v.get("approved").and_then(approved),
        })
    }
}

fn approved(v: &Value) -> Option<Approved> {
    let text = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_owned);
    let agent = text("agent")?;
    // the name of the agent names the key file
    if !crate::connect::is_agent_slug(&agent) {
        return None;
    }
    Some(Approved {
        token: Token::parse(&text("token")?)?,
        company: text("company")?,
        company_name: text("company_name")?,
        cli: None,
        agent: Some(Box::new(AgentGrant {
            team: text("team")?,
            team_name: text("team_name")?,
            agent,
            agent_name: text("agent_name")?,
            engine: text("engine")?,
            wave_url: text("wave_url"),
        })),
    })
}

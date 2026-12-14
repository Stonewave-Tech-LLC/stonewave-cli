//! A sign-in that was started (`agent connect --start`) and waits to be fetched (`--finish`).
//!
//! A sandboxed agent usually sees the output of a command only when the command has ended, so one command cannot both show the code
//! and wait for the person. The file holds the device code: whoever reads it can fetch the sign-in once it is confirmed, so it is
//! written like a key (only the user can read it), lives at most as long as the code, and goes away as soon as it is used up.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::engine::Engine;
use super::key::{Acl, write_private_file};
use crate::connect::Started;

/// Not `.json`: the folder's `<name>.json` files are the connected agents.
const FILE: &str = "connect.pending";

pub fn file(config: &Path) -> PathBuf {
    config.join(FILE)
}

#[derive(Debug)]
pub struct Pending {
    pub started: Started,
    /// Unix seconds: when the code runs out.
    pub expires_at: i64,
    pub account: String,
    pub wave: Option<String>,
    pub engine: Engine,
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
        })
    }
}

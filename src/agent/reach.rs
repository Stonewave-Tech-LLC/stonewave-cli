//! Where an agent key may be sent: to the address recorded when the agent was connected, and nowhere else.
//!
//! A request takes a key only from [`Key::for_request`], which gives it out for one address, and this file is the one place that sets
//! that address. `--wave`, `STONEWAVE_WAVE_URL` and saved settings may name the recorded address again; they cannot name another one.
//! A connection without a usable record sends nothing. Only a key that was never connected on this computer (a variable filled from a
//! secret store, say) has no record to go by: for it, `--wave` or `STONEWAVE_WAVE_URL` say where Wave is.
//!
//! Whoever can set the variables that name the configuration folder, or edit the files in it, already holds the key: this binding is
//! not meant against that. For https, the system's proxy and certificate variables still apply (company proxies need them).

use super::agent_mode::key_agent_id;
use super::dirs::Dirs;
use super::key::{Key, read_key_file, scrub};
use super::state::{self, State};
use super::wave;
use crate::connect::{Account, tame};
use crate::lang::Lang;

/// What was said about Wave's address besides the record.
#[derive(Debug, Clone, Copy, Default)]
pub struct Said<'a> {
    /// `--wave`, or the address typed into the menu.
    pub flag: Option<&'a str>,
    /// `STONEWAVE_WAVE_URL`.
    pub env: Option<&'a str>,
}

/// A key that is bound to its address, and that address.
#[derive(Debug)]
pub struct Reach {
    pub key: Key,
    pub wave: Account,
    pub mcp_url: String,
}

/// Why nothing is sent.
#[derive(Debug)]
pub enum Refused {
    /// The agent of this name has no usable record of where it was connected.
    NotRecorded(String),
    /// Something names another address than the recorded one.
    Differs {
        by: &'static str,
        said: String,
        recorded: String,
    },
    /// No record for this key, and nothing said where Wave is.
    NoAddress,
    /// An address that cannot be used (the reason, German and English).
    BadAddress(String, String),
}

impl Refused {
    pub fn text(&self, lang: Lang) -> String {
        let text = match self {
            Refused::NotRecorded(agent) => {
                let agent = tame(agent, 40);
                lang.pick(
                    format!("nichts gesendet: für den Agenten `{agent}` gibt es keinen Verbindungseintrag mit einer Wave-Adresse. Verbinde ihn mit `stonewave agent connect` neu."),
                    format!("nothing was sent: there is no connection record with a Wave address for the agent `{agent}`. Connect it again with `stonewave agent connect`."),
                )
            }
            Refused::Differs { by, said, recorded } => {
                let (said, recorded) = (tame(said, 120), tame(recorded, 120));
                lang.pick(
                    format!("nichts gesendet: {by} nennt eine andere Wave-Adresse ({said}) als die, mit der dieser Agent verbunden wurde ({recorded}). Lass {by} weg."),
                    format!("nothing was sent: {by} names another Wave address ({said}) than the one this agent was connected with ({recorded}). Leave {by} out."),
                )
            }
            Refused::NoAddress => lang.pick(
                "Ich finde nicht, wo Wave ist: für diesen Schlüssel gibt es hier keine Verbindungsdatei. Nimm --wave <url> oder STONEWAVE_WAVE_URL.".to_owned(),
                "I cannot tell where Wave is: there is no connection record for this key here. Use --wave <url> or STONEWAVE_WAVE_URL.".to_owned(),
            ),
            Refused::BadAddress(de, en) => lang.pick(
                format!("die Wave-Adresse ist nicht brauchbar: {de}"),
                format!("the Wave address is not usable: {en}"),
            ),
        };
        // an address is whatever somebody typed there
        scrub(&text)
    }
}

/// Binds `key` to the one address it may be sent to. `agent` is the one whose key file it was read from; `None` for a key that came
/// in a variable, which is then matched to the connections on this computer.
pub fn reach(
    dirs: Option<&Dirs>,
    key: Key,
    agent: Option<&str>,
    said: Said<'_>,
) -> Result<Reach, Refused> {
    let names = match agent {
        Some(a) => vec![a.to_owned()],
        None => dirs.map_or_else(Vec::new, |d| connections_of(d, &key)),
    };
    let mut recorded: Option<(Account, String)> = None;
    for name in names {
        let Some(dirs) = dirs else {
            return Err(Refused::NotRecorded(name));
        };
        let this = record(dirs, &name)?;
        // two records that do not agree say nothing
        if recorded.as_ref().is_some_and(|(w, _)| !w.same_as(&this.0)) {
            return Err(Refused::NotRecorded(name));
        }
        recorded = Some(this);
    }
    let mut named = None;
    let env = said.env.filter(|v| !v.is_empty());
    for (by, value) in [("--wave", said.flag), ("STONEWAVE_WAVE_URL", env)] {
        let Some(value) = value else { continue };
        let w = Account::parse_as("Wave", value)
            .map_err(|e| Refused::BadAddress(e.to_string(), e.to_string()))?;
        if let Some((r, _)) = &recorded
            && !r.same_as(&w)
        {
            return Err(Refused::Differs {
                by,
                said: w.base().to_owned(),
                recorded: r.base().to_owned(),
            });
        }
        named.get_or_insert(w);
    }
    let (wave, mcp_url) = match recorded {
        Some(r) => r,
        None => {
            let w = named.ok_or(Refused::NoAddress)?;
            let u = mcp_of(&w, None)?;
            (w, u)
        }
    };
    Ok(Reach {
        key: key.bound_to(wave.base()),
        wave,
        mcp_url,
    })
}

fn mcp_of(wave: &Account, sent: Option<&str>) -> Result<String, Refused> {
    wave::mcp_address(wave, sent)
        .map_err(|e| Refused::BadAddress(e.text(Lang::De), e.text(Lang::En)))
}

/// What `agent connect` recorded for this agent.
fn record(dirs: &Dirs, agent: &str) -> Result<(Account, String), Refused> {
    let missing = || Refused::NotRecorded(agent.to_owned());
    let st = State::load(&dirs.state_file(agent)).map_err(|_| missing())?;
    let wave = Account::parse_as("Wave", &st.wave_url).map_err(|_| missing())?;
    let mcp = mcp_of(&wave, Some(&st.mcp_url))?;
    Ok((wave, mcp))
}

/// The agents on this computer this key belongs to: a key file holds it, or a record names the agent id inside it.
fn connections_of(dirs: &Dirs, key: &Key) -> Vec<String> {
    let mut names: Vec<String> = state::list_keys(&dirs.config)
        .into_iter()
        .filter(|n| read_key_file(&dirs.key_file(n)).is_ok_and(|k| k.expose() == key.expose()))
        .collect();
    if let Some(id) = key_agent_id(key) {
        names.extend(
            state::list(&dirs.config)
                .into_iter()
                .filter(|(_, p)| State::load(p).is_ok_and(|s| s.agent_id.eq_ignore_ascii_case(id)))
                .map(|(name, _)| name),
        );
    }
    names
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    fn sources(dir: &Path, found: &mut Vec<(String, String)>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let path = e.path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            if path.is_dir() {
                sources(&path, found);
            } else if name.ends_with(".rs") && !name.ends_with("tests.rs") {
                // a checkout may have CRLF line endings
                let text = std::fs::read_to_string(&path)
                    .unwrap()
                    .replace("\r\n", "\n");
                let code = text.split("#[cfg(test)]\nmod ").next().unwrap().to_owned();
                found.push((name, code));
            }
        }
    }

    /// By construction: a key is bound to an address here only, and no request is given the key without asking for that address.
    #[test]
    fn a_key_is_bound_in_one_place_and_no_request_takes_it_unbound() {
        let mut found = Vec::new();
        sources(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
            &mut found,
        );
        assert!(found.len() > 40);
        for (name, code) in found {
            for line in code.lines() {
                assert!(
                    !(line.contains("Some(") && line.contains(".expose()")),
                    "{name}: a request takes the key from Key::for_request: {line}"
                );
                if name != "reach.rs" && name != "key.rs" {
                    assert!(!line.contains(".bound_to("), "{name}: {line}");
                }
            }
        }
    }
}

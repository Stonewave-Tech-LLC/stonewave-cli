//! `connect --link --json`, `connect --start --json` and `connect --finish --json`: one JSON object on stdout for an agent that reads the
//! answer with a program.
//!
//! The commands run unchanged; [`JsonUi`] keeps what they would have shown to itself and takes the [`Report`] they hand over.
//! Nothing secret can be in the answer: a report has no field for the device code, a token or a key, and every text is scrubbed again.
//! (The code a person types on the account page is in the answer of `--start`: the agent has to hand it over.)

use std::time::Duration;

use serde_json::{Map, Value, json};

use super::key::scrub;
use super::ui::{Kind, Ui};
use crate::connect::Pace;
use crate::term::Result;

/// Exit codes of `--finish --json`; every other command keeps 0 (done), 1 (failed) and 2 (command line refused).
pub const EXIT_PENDING: u8 = 3;
pub const EXIT_DECLINED: u8 = 4;
pub const EXIT_EXPIRED: u8 = 5;

/// Where a connect stands.
#[derive(Debug, Clone)]
pub enum Report {
    /// The request is in Wave; the person has not confirmed it yet. Seconds.
    Pending {
        words: Vec<String>,
        expires_in: u64,
        retry_after: u64,
        /// Without a link: the page the person opens and the code they type there.
        sign_in: Option<(String, String)>,
    },
    /// Confirmed, but Wave has not handed out the key yet.
    PendingSetup {
        message: String,
        retry_after: u64,
    },
    Connected {
        agent: String,
        /// The agent's name on this computer, when it is not the key it has in Wave.
        local_name: Option<String>,
        team: String,
        company: String,
    },
    Declined,
    Expired,
    /// It failed, but the request is kept: the same command is worth another try.
    Retry {
        message: String,
        retry_after: u64,
    },
}

/// Where the sign-in wait and the pauses come from: the clock of a real run, a scripted one in tests.
pub trait Clock {
    fn pause(&mut self, d: Duration) -> Result<()>;
    fn pace(&mut self) -> Box<dyn Pace + '_>;
}

/// Waits without drawing anything.
#[derive(Default)]
pub struct Quiet;

struct QuietPace(std::time::Instant);

impl Pace for QuietPace {
    fn elapsed(&self) -> Duration {
        self.0.elapsed()
    }

    fn tick(&mut self, left: Duration) -> Result<()> {
        std::thread::sleep(left.min(Duration::from_millis(50)));
        Ok(())
    }
}

impl Clock for Quiet {
    fn pause(&mut self, d: Duration) -> Result<()> {
        std::thread::sleep(d);
        Ok(())
    }

    fn pace(&mut self) -> Box<dyn Pace + '_> {
        Box::new(QuietPace(std::time::Instant::now()))
    }
}

pub struct JsonUi<C: Clock> {
    clock: C,
    report: Option<Report>,
    /// The last failure and what was said about it.
    failed: Vec<String>,
    warnings: Vec<String>,
}

impl<C: Clock> JsonUi<C> {
    pub fn new(clock: C) -> JsonUi<C> {
        JsonUi {
            clock,
            report: None,
            failed: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// The object to print and the exit code. `finishing`: this was `--finish`, where "not yet" is not "done".
    pub fn answer(self, finishing: bool) -> (Value, u8) {
        let finish = "stonewave agent connect --finish --json";
        let (mut v, code) = match self.report {
            Some(Report::Pending {
                words,
                expires_in,
                retry_after,
                sign_in,
            }) => {
                let next = if finishing {
                    format!(
                        "There is no confirmation yet. Run `{finish}` once more after retry_after_seconds. If it is still pending, tell your person, ask them to confirm and to write you again, and end your answer."
                    )
                } else if sign_in.is_some() {
                    format!(
                        "Give your person the page, the code and the four words, ask them to confirm there and to write you that they did, all within expires_in_seconds. End your answer and wait. Only then run `{finish}`."
                    )
                } else {
                    format!(
                        "Give your person the four words, ask them to confirm in Wave and to write you that they did, both within expires_in_seconds. End your answer and wait. Only then run `{finish}`."
                    )
                };
                let mut v = json!({
                    "state": "pending_approval",
                    "words": words.iter().map(|w| scrub(w)).collect::<Vec<_>>(),
                    "expires_in_seconds": expires_in,
                    "retry_after_seconds": retry_after,
                    "next": next,
                });
                if let Some((page, code)) = sign_in {
                    v["page"] = json!(scrub(&page));
                    v["code"] = json!(scrub(&code));
                }
                (v, if finishing { EXIT_PENDING } else { 0 })
            }
            Some(Report::PendingSetup {
                message,
                retry_after,
            }) => (
                json!({
                    "state": "pending_setup",
                    "message": scrub(&message),
                    "retry_after_seconds": retry_after,
                    "next": format!("Your person has confirmed. Run `{finish}` again after retry_after_seconds."),
                }),
                EXIT_PENDING,
            ),
            Some(Report::Connected {
                agent,
                local_name,
                team,
                company,
            }) => {
                let mut v = json!({
                    "state": "connected",
                    "agent": scrub(&agent),
                    "team": scrub(&team),
                    "company": scrub(&company),
                    "next": "Run `stonewave agent call start_here`, then `stonewave agent inbox`.",
                });
                if let Some(name) = local_name {
                    v["next"] = json!(format!(
                        "On this computer this connection is called `{name}`: add `--agent {name}` to every `stonewave agent` command. Run `stonewave agent call start_here --agent {name}`, then `stonewave agent inbox --agent {name}`."
                    ));
                    v["local_name"] = json!(name);
                }
                (v, 0)
            }
            Some(Report::Declined) => (
                json!({"state": "declined", "next": "Tell your person and stop."}),
                EXIT_DECLINED,
            ),
            Some(Report::Expired) => (
                json!({"state": "expired", "next": "Tell your person and stop; they can start a new connection in Wave."}),
                EXIT_EXPIRED,
            ),
            Some(Report::Retry {
                message,
                retry_after,
            }) => (
                json!({
                    "state": "error",
                    "message": scrub(&message),
                    "retry_after_seconds": retry_after,
                    "next": format!("The request is kept. Run `{finish}` again after retry_after_seconds."),
                }),
                1,
            ),
            None => {
                let message = if self.failed.is_empty() {
                    "The command did not finish.".to_owned()
                } else {
                    self.failed.join(" ")
                };
                (json!({"state": "error", "message": message}), 1)
            }
        };
        if !self.warnings.is_empty()
            && let Value::Object(m) = &mut v
        {
            let m: &mut Map<String, Value> = m;
            m.insert("warnings".to_owned(), json!(self.warnings));
        }
        (v, code)
    }
}

impl<C: Clock> Ui for JsonUi<C> {
    fn emit(&mut self, kind: Kind, a: &str, _b: &str) {
        match kind {
            Kind::Fail => self.failed = vec![a.to_owned()],
            Kind::Note if !self.failed.is_empty() && !a.is_empty() => {
                self.failed.push(a.to_owned())
            }
            Kind::Warn => self.warnings.push(a.to_owned()),
            _ => {}
        }
    }

    fn report(&mut self, r: Report) {
        self.report = Some(r);
    }

    fn ask_raw(&mut self, _question: &str) -> Result<bool> {
        Ok(false)
    }

    fn pause(&mut self, d: Duration, _msg: &str) -> Result<()> {
        self.clock.pause(d)
    }

    fn pace(&mut self) -> Box<dyn Pace + '_> {
        self.clock.pace()
    }

    fn banner(&mut self) -> Result<()> {
        Ok(())
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }

    fn mark(&self) -> usize {
        0
    }

    fn finish_wait(&mut self, _mark: usize) {}

    fn can_ask(&self) -> bool {
        false
    }
}

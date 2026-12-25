//! `stonewave agent call` and `agent inbox`: Wave's tools from a shell, with the key this machine holds. For an agent that cannot
//! take Wave as an MCP server (a sandbox whose settings it cannot reach) but can run commands.
//!
//! What comes back is written by other people and agents: control and invisible characters are removed before it is printed, and
//! a key is never printed.

use std::io::Read;
use std::path::Path;

use serde_json::{Value, json};

use super::Ctx;
use super::key::{Key, is_invisible, read_key_file, scrub};
use super::manage;
use super::reach::{self, Said};
use crate::connect::{Account, ConnectError};
use crate::lang::Lang;

/// What to print, and whether it went well. `Err` is a sentence for the person.
pub struct Answer {
    pub text: String,
    pub refused: bool,
}

struct Session {
    url: String,
    wave: Account,
    key: Key,
}

fn session(ctx: &Ctx<'_>, agent: Option<&str>, said: Said<'_>) -> Result<Session, String> {
    let lang = ctx.lang;
    let name = manage::pick_agent(ctx.dirs, agent, false, lang)?;
    let key = read_key_file(&ctx.dirs.key_file(&name)).map_err(|e| scrub(&e.text(lang)))?;
    let to = reach::reach(Some(ctx.dirs), key, Some(&name), said)
        .map_err(|why| scrub(&why.text(lang)))?;
    Ok(Session {
        url: to.mcp_url,
        wave: to.wave,
        key: to.key,
    })
}

/// What a person would not see but a reading agent would: also the tag block (it can spell out whole sentences) and the line
/// separators.
fn hidden(c: char) -> bool {
    is_invisible(c)
        || matches!(
            c,
            '\u{180E}' | '\u{2028}' | '\u{2029}' | '\u{E0000}'..='\u{E0FFF}'
        )
}

/// Text from Wave as it may be shown: line breaks and tabs stay, other control and invisible characters go, keys are cut out.
fn clean(s: &str) -> String {
    s.split('\n')
        .map(|line| {
            line.split('\t')
                .map(|part| scrub(&part.chars().filter(|c| !hidden(*c)).collect::<String>()))
                .collect::<Vec<_>>()
                .join("\t")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// One JSON-RPC request; the `result` object.
fn rpc(ctx: &Ctx<'_>, s: &Session, method: &str, params: Value) -> Result<Value, String> {
    let lang = ctx.lang;
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params }).to_string();
    let http = (ctx.http_for)(&s.wave);
    let bearer = s.key.for_request(&s.url).ok_or_else(|| {
        lang.pick(
            "nichts gesendet: der Schlüssel gehört nicht zu dieser Adresse",
            "nothing was sent: the key is not for this address",
        )
        .to_owned()
    })?;
    let r = http
        .send("POST", &s.url, Some(bearer), Some(&body))
        .map_err(|e| {
            let why = match e {
                ConnectError::Network(m) => scrub(&m),
                other => scrub(&other.to_string()),
            };
            lang.pick(
                format!("keine Antwort von Wave: {why}"),
                format!("no answer from Wave: {why}"),
            )
        })?;
    match r.status {
        200 => {}
        401 | 403 => {
            return Err(lang
                .pick(
                    "Wave nimmt den Schlüssel dieses Agenten nicht an; `stonewave agent status` sagt mehr",
                    "Wave does not accept this agent's key; `stonewave agent status` says more",
                )
                .to_owned());
        }
        429 => {
            return Err(lang
                .pick(
                    "Wave bittet, einen Moment zu warten",
                    "Wave asks you to wait a moment",
                )
                .to_owned());
        }
        other => {
            return Err(lang.pick(
                format!("Wave antwortet mit HTTP {other}"),
                format!("Wave answered HTTP {other}"),
            ));
        }
    }
    let shape = || {
        lang.pick(
            "Wave hat unerwartet geantwortet",
            "Wave's answer has an unexpected shape",
        )
        .to_owned()
    };
    let v: Value = serde_json::from_str(&r.body).map_err(|_| shape())?;
    if let Some(e) = v.get("error") {
        let m = e.get("message").and_then(Value::as_str).unwrap_or("error");
        return Err(clean(&m.chars().take(300).collect::<String>()));
    }
    v.get("result").cloned().ok_or_else(shape)
}

/// Every text part of a tool result: Wave puts its notes about text from outside before the data, so none may be dropped.
fn tool(
    ctx: &Ctx<'_>,
    s: &Session,
    name: &str,
    args: Value,
) -> Result<(Vec<String>, bool), String> {
    let result = rpc(
        ctx,
        s,
        "tools/call",
        json!({ "name": name, "arguments": args }),
    )?;
    let parts = result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("text").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    Ok((parts, result["isError"].as_bool() == Some(true)))
}

/// The most the arguments of a call may be, wherever they come from.
const MAX_ARGUMENTS: usize = 1024 * 1024;

/// The JSON of `agent call`: written after the tool, read from standard input (`-`) or from the file named with `--file`. Nothing else is read,
/// and no error says what was in it. It is UTF-8; a byte order mark in front (PowerShell writes one) is dropped.
pub fn arguments(
    inline: Option<&str>,
    file: Option<&Path>,
    stdin: &mut dyn Read,
    lang: Lang,
) -> Result<Option<String>, String> {
    let too_large = || {
        lang.pick(
            "die Angaben sind größer als 1 MiB",
            "the arguments are larger than 1 MiB",
        )
        .to_owned()
    };
    // one byte more than allowed tells that there is too much
    let capped = |from: &mut dyn Read| -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        from.take(MAX_ARGUMENTS as u64 + 1)
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let bytes = match (inline, file) {
        (None, None) => return Ok(None),
        (Some("-"), None) => capped(stdin).map_err(|e| {
            lang.pick(
                format!("die Standardeingabe lässt sich nicht lesen: {}", e.kind()),
                format!("cannot read standard input: {}", e.kind()),
            )
        })?,
        (Some(text), None) => text.as_bytes().to_vec(),
        (None, Some(path)) => {
            let cannot = |why: String| {
                let name = scrub(&path.display().to_string());
                lang.pick(
                    format!("{name} lässt sich nicht lesen: {why}"),
                    format!("cannot read {name}: {why}"),
                )
            };
            // only a file: a folder or a device named by mistake is not read
            let meta = std::fs::metadata(path).map_err(|e| cannot(e.kind().to_string()))?;
            if !meta.is_file() {
                return Err(cannot(
                    lang.pick("das ist keine Datei", "this is not a file")
                        .into(),
                ));
            }
            std::fs::File::open(path)
                .and_then(|mut f| capped(&mut f))
                .map_err(|e| cannot(e.kind().to_string()))?
        }
        (Some(_), Some(_)) => {
            return Err(lang
                .pick(
                    "gib die Angaben eines Aufrufs genau einmal an",
                    "give the arguments of a call once",
                )
                .to_owned());
        }
    };
    if bytes.len() > MAX_ARGUMENTS {
        return Err(too_large());
    }
    let text = String::from_utf8(bytes).map_err(|_| {
        lang.pick(
            "die Angaben sind kein UTF-8 (in Windows PowerShell: die Datei mit -Encoding utf8 schreiben)",
            "the arguments are not UTF-8 (in Windows PowerShell: write the file with -Encoding utf8)",
        )
        .to_owned()
    })?;
    Ok(Some(
        text.strip_prefix('\u{feff}').unwrap_or(&text).to_owned(),
    ))
}

/// `agent call [<tool> [<json>]]`. Without a tool: the list of tools with their arguments.
pub fn call(
    ctx: &Ctx<'_>,
    agent: Option<&str>,
    name: Option<&str>,
    args: Option<&str>,
    said: Said<'_>,
) -> Result<Answer, String> {
    let lang = ctx.lang;
    let args: Value = match args {
        None => json!({}),
        Some(a) => serde_json::from_str::<Value>(a)
            .ok()
            .filter(Value::is_object)
            .ok_or_else(|| {
                lang.pick(
                    "die Angaben müssen ein JSON-Objekt sein, z. B. '{\"room_id\":\"...\"}'",
                    "the arguments must be one JSON object, e.g. '{\"room_id\":\"...\"}'",
                )
                .to_owned()
            })?,
    };
    let s = session(ctx, agent, said)?;
    let Some(name) = name else {
        let result = rpc(ctx, &s, "tools/list", json!({}))?;
        let lines: Vec<String> = result["tools"]
            .as_array()
            .into_iter()
            .flatten()
            .map(Value::to_string)
            .collect();
        return Ok(Answer {
            text: clean(&lines.join("\n")),
            refused: false,
        });
    };
    let (parts, refused) = tool(ctx, &s, name, args)?;
    Ok(Answer {
        text: clean(&parts.join("\n")),
        refused,
    })
}

const INBOX_PAGE: u32 = 20;
/// More entries than this in one run are not passed over one after the other.
const INBOX_SKIPS: usize = 20;

struct Page {
    parts: Vec<String>,
    refused: bool,
    limit: u32,
    skipped: Vec<u64>,
}

/// One page of the inbox after `since`. When Wave refuses it as too large (`result_too_large`), fewer entries are asked for, down to one.
/// At one, Wave names the entry that does not fit (`error.details.seq`): that one is passed over. Without the number nothing is.
fn inbox_page(ctx: &Ctx<'_>, s: &Session, mut since: u64) -> Result<Page, String> {
    let mut limit = INBOX_PAGE;
    let mut skipped = Vec::new();
    loop {
        let (parts, refused) = tool(
            ctx,
            s,
            "inbox",
            json!({ "since_seq": since, "limit": limit }),
        )?;
        let error = refused
            .then(|| parts.last())
            .flatten()
            .and_then(|t| serde_json::from_str::<Value>(t).ok())
            .map(|v| v["error"].clone())
            .filter(|e| e["code"].as_str() == Some("result_too_large"));
        if let Some(error) = error {
            if limit > 1 {
                limit /= 2;
                continue;
            }
            match error["details"]["seq"].as_u64() {
                Some(seq) if seq > since && skipped.len() < INBOX_SKIPS => {
                    skipped.push(seq);
                    since = seq;
                    limit = INBOX_PAGE;
                    continue;
                }
                _ => {}
            }
        }
        return Ok(Page {
            parts,
            refused,
            limit,
            skipped,
        });
    }
}

/// `agent inbox`: what is new since Wave's own bookmark for this agent (`new_since`), with the content (`inbox`). Nothing is
/// remembered here, so a sandbox that starts from nothing misses nothing; the agent says `seen_until` when it has handled it.
pub fn inbox(ctx: &Ctx<'_>, agent: Option<&str>, said: Said<'_>) -> Result<Answer, String> {
    let s = session(ctx, agent, said)?;
    let (head, refused) = tool(ctx, &s, "new_since", json!({}))?;
    let data: Option<Value> = head.last().and_then(|t| serde_json::from_str(t).ok());
    let mut out = head;
    let number = |k: &str| {
        data.as_ref().and_then(|d| d.get(k)).and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|x| x.parse().ok()))
        })
    };
    let mut bad = refused;
    let new = data.as_ref().and_then(|d| d["new"].as_bool()) == Some(true);
    if new && !refused {
        let page = inbox_page(ctx, &s, number("since_seq").unwrap_or(0))?;
        // if less was read than `new_since` counted, only what was shown may be marked as handled
        let part = page.limit < INBOX_PAGE || !page.skipped.is_empty();
        // Wave's own answer says how far to mark as handled (`next_seq` and a `hint` naming it): not true for a part or a refusal
        if (part || page.refused)
            && let Some(last) = out.last_mut()
            && let Ok(Value::Object(mut d)) = serde_json::from_str::<Value>(last)
        {
            d.remove("next_seq");
            d.remove("hint");
            *last = Value::Object(d).to_string();
        }
        let next = if part {
            page.parts
                .last()
                .and_then(|t| serde_json::from_str::<Value>(t).ok())
                .and_then(|d| d["next_seq"].as_u64())
        } else {
            number("next_seq")
        };
        for seq in &page.skipped {
            out.push(match ctx.lang {
                Lang::De => format!(
                    "Ein Eintrag (seq {seq}) ist zu groß zum Lesen und wurde übergangen; er bleibt in Wave."
                ),
                Lang::En => format!(
                    "One entry (seq {seq}) is too large to read and was passed over; it stays in Wave."
                ),
            });
        }
        out.extend(page.parts);
        bad = page.refused;
        if let Some(next) = next.filter(|_| !page.refused) {
            out.push(match ctx.lang {
                Lang::De => {
                    format!("Wenn erledigt: stonewave agent call seen_until '{{\"seq\":{next}}}'")
                }
                Lang::En => {
                    format!("When handled: stonewave agent call seen_until '{{\"seq\":{next}}}'")
                }
            });
            if page.limit < INBOX_PAGE {
                out.push(
                    ctx.lang
                        .pick(
                            "Das war nur ein Teil (die ganze Antwort war zu groß). Danach, frühestens nach 15 Sekunden, noch einmal: stonewave agent inbox",
                            "This was only a part (the whole answer was too large). Afterwards, at the earliest in 15 seconds, run again: stonewave agent inbox",
                        )
                        .to_owned(),
                );
            }
        }
    }
    Ok(Answer {
        text: clean(&out.join("\n")),
        refused: bad,
    })
}

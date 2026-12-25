//! `stonewave connect`: the real device code sign-in (RFC 8628) against the
//! Stonewave account.
//!
//! The server shows a code, the admin enters it at `<account>/link` while
//! signed in, compares four words and confirms. The account then hands out a
//! short token that is bound to that person and their company. This build only
//! proves the token works (`GET /v1/cli/whoami`) and drops it: it is never
//! written to disk, never printed, and nothing on this machine is changed.
//!
//! HTTP goes through the system `curl` (the install command needs it anyway),
//! so TLS and the certificate store are the system's, and the binary stays
//! free of C code and static. Secrets reach curl on stdin, never in arguments.
//!
//! Everything here is plain data in, plain data out behind the [`Http`] trait,
//! so the flow is tested against a scripted fake and against a real local
//! server (see the tests at the bottom).

use std::fmt;
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};

/// Where the account lives unless `--account` or `STONEWAVE_ACCOUNT_URL` says otherwise.
pub const DEFAULT_ACCOUNT: &str = "https://account.stonewavetech.com";
/// Where the relay of Wave lives unless `--relay` or `STONEWAVE_RELAY_URL` says otherwise. The name is chosen, but the DNS entry only
/// exists once Stonewave switches the relay on; until then `connect` ends with "no connection" and changes nothing.
pub const DEFAULT_RELAY: &str = "https://relay.stonewavetech.com";
const CLIENT_ID: &str = "stonewave-cli";
const GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// Polling never goes faster than this, whatever the server says.
const MIN_INTERVAL: u64 = 1;
/// Polling never goes slower than this; a server answering `slow_down` forever must not stall the admin for hours.
const MAX_INTERVAL: u64 = 60;
/// This many network errors in a row end the wait.
pub const MAX_FAILURES: u32 = 5;

// ------------------------------------------------------------------ errors

#[derive(Debug, PartialEq, Eq)]
pub enum ConnectError {
    /// No answer: curl missing, DNS, TLS, timeout.
    Network(String),
    /// The account answered with an error we cannot work with.
    Server(String),
    /// The answer did not have the shape of the contract.
    Protocol(String),
    /// The `--account` address is not acceptable.
    BadAddress(String),
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConnectError::Network(m) => write!(f, "no connection to the account: {m}"),
            ConnectError::Server(m) => write!(f, "the account refused: {m}"),
            ConnectError::Protocol(m) => write!(f, "unexpected answer from the account: {m}"),
            ConnectError::BadAddress(m) => write!(f, "{m}"),
        }
    }
}

/// Text from outside, cut and cleaned before it reaches a terminal: no control or escape codes, no invisible
/// or direction-changing characters, no long lines. Letters of any language stay (a company can be "Müller & Söhne").
pub(crate) fn tame(s: &str, max: usize) -> String {
    let bad = |c: char| {
        c.is_control()
            || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
    };
    s.chars()
        .map(|c| if bad(c) { '?' } else { c })
        .take(max)
        .collect()
}

// ------------------------------------------------------------------ address

/// The account's base address: `https://host[:port]`, or `http://` for this machine only (tests, local development).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    base: String,
}

impl Account {
    pub fn parse(raw: &str) -> Result<Account, ConnectError> {
        Account::parse_as("account", raw)
    }

    /// The same rules for another kind of address (`what` is only used in the messages: "Wave address ...").
    pub fn parse_as(what: &str, raw: &str) -> Result<Account, ConnectError> {
        let bad = |why: &str| {
            ConnectError::BadAddress(format!("{what} address {why}: {}", tame(raw, 80)))
        };
        let raw = raw.trim().trim_end_matches('/');
        let (scheme, rest) = raw.split_once("://").ok_or_else(|| bad("needs https://"))?;
        if rest.is_empty()
            || rest.contains(['/', '?', '#', '@', '\\', ' '])
            || !rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c))
        {
            return Err(bad("must be just a host, like https://account.example.com"));
        }
        let Some((host, _)) = host_and_port(rest) else {
            return Err(bad("must be just a host, like https://account.example.com"));
        };
        match scheme {
            "https" => {}
            "http" if matches!(host, "127.0.0.1" | "localhost" | "::1") => {}
            "http" => {
                return Err(bad(
                    "must use https (http is only allowed for this machine)",
                ));
            }
            _ => return Err(bad("needs https://")),
        }
        Ok(Account {
            base: format!("{scheme}://{rest}"),
        })
    }

    /// Where a request to this address goes: the scheme, the host in lower case without a closing dot, and the port as a number
    /// (the scheme's own where none is written).
    fn target(&self) -> (&str, String, u16) {
        let (scheme, rest) = self.base.split_once("://").expect("parsed");
        let (host, port) = host_and_port(rest).expect("parsed");
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        let host = host
            .parse::<std::net::Ipv6Addr>()
            .map_or(host, |ip| ip.to_string());
        let own = if scheme == "https" { 443 } else { 80 };
        (scheme, host, port.unwrap_or(own))
    }

    /// The same scheme, host and port, however each is written. Every comparison that decides where a secret goes uses this.
    pub fn same_as(&self, other: &Account) -> bool {
        self.target() == other.target()
    }

    /// Whether a sign-in of this account may be handed to `relay`: the built-in account goes with the built-in relay only; another
    /// account (another environment) says itself which relay it uses.
    pub fn may_use_relay(&self, relay: &Account) -> bool {
        let is = |a: &Account, raw: &str| Account::parse(raw).is_ok_and(|b| a.same_as(&b));
        !is(self, DEFAULT_ACCOUNT) || is(relay, DEFAULT_RELAY)
    }

    /// `https://host[:port]`
    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// The host part, without the scheme.
    pub fn host_text(&self) -> String {
        self.base
            .split_once("://")
            .map_or(self.base.as_str(), |x| x.1)
            .to_owned()
    }

    /// What the admin types in the browser (shown without the scheme, like a link).
    pub fn link_text(&self) -> String {
        format!("{}/link", self.host_text())
    }

    pub fn is_https(&self) -> bool {
        self.base.starts_with("https://")
    }
}

/// `host`, `host:port`, `[v6]` or `[v6]:port`. A port is the digits of a valid number, or nothing after the colon.
fn host_and_port(rest: &str) -> Option<(&str, Option<u16>)> {
    let (host, after) = match rest.strip_prefix('[') {
        Some(v6) => v6.split_once(']')?,
        None => rest.split_at(rest.find(':').unwrap_or(rest.len())),
    };
    let port = match after.strip_prefix(':') {
        None if after.is_empty() => None,
        None => return None,
        Some("") => None,
        Some(p) if p.bytes().all(|b| b.is_ascii_digit()) => Some(p.parse().ok()?),
        Some(_) => return None,
    };
    let named = !host.trim_end_matches('.').is_empty() && !host.contains(['[', ']']);
    named.then_some((host, port))
}

/// A URL as the address it goes to and what follows it (without a closing slash, in lower case).
fn url_parts(url: &str) -> Option<(Account, String)> {
    let url = url.trim().trim_end_matches('/').to_ascii_lowercase();
    let start = url.find("://")? + 3;
    let end = url[start..].find('/').map_or(url.len(), |i| start + i);
    let address = Account::parse_as("Wave", &url[..end]).ok()?;
    Some((address, url[end..].to_owned()))
}

/// Whether two URLs lead to the same place (addresses as `Account::same_as` compares them). What cannot be read as an address is
/// compared as text.
pub(crate) fn same_url(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.trim().trim_end_matches('/').to_ascii_lowercase();
    match (url_parts(a), url_parts(b)) {
        (Some((x, p)), Some((y, q))) => x.same_as(&y) && p == q,
        _ => plain(a) == plain(b),
    }
}

/// Whether `url`, whatever its path, goes to `address`. No, where it cannot be read.
pub(crate) fn url_goes_to(url: &str, address: &Account) -> bool {
    url_parts(url).is_some_and(|(a, _)| a.same_as(address))
}

// ------------------------------------------------------------------ http

pub struct Reply {
    pub status: u16,
    pub body: String,
    /// Seconds from a `Retry-After` header (capped at an hour), if the server sent one.
    pub retry_after: Option<u64>,
}

pub trait Http {
    /// One request. `bearer` and `body` are secrets and must not be shown to other processes.
    fn send(
        &self,
        method: &str,
        url: &str,
        bearer: Option<&str>,
        body: Option<&str>,
    ) -> Result<Reply, ConnectError>;
}

/// The system's curl, fed through a config on stdin.
pub struct Curl {
    pub allow_plain_http: bool,
}

/// A value inside double quotes in a curl config file.
pub(crate) fn cfg_quote(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn curl_config(
    method: &str,
    url: &str,
    bearer: Option<&str>,
    body: Option<&str>,
    allow_plain_http: bool,
) -> String {
    let mut c = String::new();
    c.push_str("silent\nshow-error\nmax-time = 20\nconnect-timeout = 10\nmax-filesize = 1048576\n");
    c.push_str(if allow_plain_http {
        "proto = \"=http,https\"\n"
    } else {
        "proto = \"=https\"\n"
    });
    // plain http only ever means this computer: a proxy named in the environment has no business with it
    if url.starts_with("http://") {
        c.push_str("noproxy = \"*\"\n");
    }
    // the headers come first on stdout (only `Retry-After` is read), then the body, then the status line
    c.push_str("dump-header = \"-\"\n");
    c.push_str("write-out = \"\\n%{http_code}\"\n");
    c.push_str(&format!(
        "user-agent = {}\n",
        cfg_quote(&format!("stonewave/{}", crate::VERSION))
    ));
    c.push_str(&format!(
        "request = {}\nurl = {}\n",
        cfg_quote(method),
        cfg_quote(url)
    ));
    c.push_str("header = \"Accept: application/json\"\n");
    if let Some(b) = bearer {
        c.push_str(&format!(
            "header = {}\n",
            cfg_quote(&format!("Authorization: Bearer {b}"))
        ));
    }
    if let Some(b) = body {
        c.push_str("header = \"Content-Type: application/json\"\n");
        c.push_str(&format!("data-binary = {}\n", cfg_quote(b)));
    }
    c
}

/// The curl to run. On Windows the one in the system folder (`curl.exe` ships with Windows 10 from version 1803), found the way the updater
/// and the doctor find it, never one that merely stands first on the PATH. Elsewhere the name `curl`.
pub(crate) fn curl_program() -> std::ffi::OsString {
    #[cfg(windows)]
    if let Some(dir) = crate::update::system_directory() {
        return dir.join("curl.exe").into_os_string();
    }
    "curl".into()
}

/// What to say when there is no curl.
fn curl_missing() -> &'static str {
    if cfg!(windows) {
        "curl.exe is missing (Windows 10 version 1803 or later has it in the system folder; update Windows and try again)"
    } else {
        "curl is not installed (install it with your package manager and try again)"
    }
}

impl Http for Curl {
    fn send(
        &self,
        method: &str,
        url: &str,
        bearer: Option<&str>,
        body: Option<&str>,
    ) -> Result<Reply, ConnectError> {
        let config = curl_config(method, url, bearer, body, self.allow_plain_http);
        let mut child = Command::new(curl_program())
            // `-q` first: curl then ignores ~/.curlrc, which could add a proxy, headers or a trusted certificate.
            .args(["-q", "--config", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    ConnectError::Network(curl_missing().into())
                } else {
                    ConnectError::Network(tame(&e.to_string(), 120))
                }
            })?;
        // curl reads its whole config before it answers; a failed write shows up in its exit code
        let _ = child
            .stdin
            .take()
            .map(|mut s| s.write_all(config.as_bytes()));
        let out = child
            .wait_with_output()
            .map_err(|e| ConnectError::Network(tame(&e.to_string(), 120)))?;
        if !out.status.success() {
            let why = String::from_utf8_lossy(&out.stderr);
            let first = why.lines().next().unwrap_or("curl failed");
            return Err(ConnectError::Network(tame(
                first.trim_start_matches("curl: "),
                160,
            )));
        }
        split_reply(&String::from_utf8_lossy(&out.stdout))
    }
}

/// curl's stdout: header block(s), a blank line, the body, a newline and the status code.
fn split_reply(text: &str) -> Result<Reply, ConnectError> {
    let (mut rest, code) = text
        .rsplit_once('\n')
        .ok_or_else(|| ConnectError::Protocol("no status line".into()))?;
    let status = code
        .trim()
        .parse::<u16>()
        .map_err(|_| ConnectError::Protocol("no status code".into()))?;
    let mut retry_after = None;
    // more than one block when the server sent `100 Continue` first
    while rest.starts_with("HTTP/") {
        let Some((head, tail)) = rest.split_once("\r\n\r\n") else {
            break;
        };
        retry_after = retry_after_of(head);
        rest = tail;
    }
    Ok(Reply {
        status,
        body: rest.to_owned(),
        retry_after,
    })
}

/// Seconds of a `Retry-After` header in a header block; an HTTP date is not understood (None). At most an hour.
fn retry_after_of(head: &str) -> Option<u64> {
    head.lines().find_map(|l| {
        let (name, value) = l.split_once(':')?;
        if !name.trim().eq_ignore_ascii_case("retry-after") {
            return None;
        }
        value.trim().parse::<u64>().ok().map(|s| s.min(3600))
    })
}

// ------------------------------------------------------------------ protocol

#[derive(Debug, PartialEq, Eq)]
pub struct Started {
    pub device_code: String,
    pub user_code: String,
    pub expires_in: u64,
    pub interval: u64,
    pub words: [String; 4],
    /// RFC 8628 `verification_uri_complete`: a link with the code in it, if the account sends one. Only used through [`Started::link`].
    pub verification_uri_complete: Option<String>,
}

impl Started {
    /// The page to open in the browser: the link with the code in it when the account sent one **for its own `/link` page**
    /// (anything else is ignored), else the plain `/link` page, where the code is typed.
    pub fn link(&self, acct: &Account) -> (String, bool) {
        let plain = acct.url("/link");
        let Some(u) = &self.verification_uri_complete else {
            return (plain, false);
        };
        let own = u
            .strip_prefix(&plain)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('?') || rest.starts_with('/'));
        if own && u.len() <= 300 && !u.chars().any(|c| c.is_control() || c.is_whitespace()) {
            (u.clone(), true)
        } else {
            (plain, false)
        }
    }
}

/// The token never shows up in `Debug` or `Display`.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    /// A token from text that came out of the keychain (shape checked like an answer of the account).
    pub(crate) fn parse(s: &str) -> Option<Token> {
        token_shaped(s).then(|| Token(s.to_owned()))
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }

    pub(crate) fn secret(&self) -> &str {
        &self.0
    }

    #[cfg(test)]
    pub(crate) fn for_test(s: &str) -> Token {
        Token(s.to_owned())
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token(..)")
    }
}

#[derive(Debug)]
pub struct Approved {
    pub token: Token,
    pub company: String,
    pub company_name: String,
    /// Only for a sign-in with `purpose: "cli"`: what the account sent beside the token (all optional).
    pub cli: Option<Box<CliGrant>>,
    /// Only for a sign-in with `purpose: "agent"`.
    pub agent: Option<Box<AgentGrant>>,
}

/// What the account sends with a `purpose: "cli"` token. Every field is optional: the CLI asks Wave who it is and does not trust these.
#[derive(Debug, Clone)]
pub struct CliGrant {
    /// For the renewal (`POST /v1/auth/refresh`), when the account hands one out.
    pub refresh_token: Option<Token>,
    pub expires_in: Option<u64>,
    pub wave_url: Option<String>,
}

/// What the account confirmed for an agent sign-in (all text is shaped or tamed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentGrant {
    pub team: String,
    pub team_name: String,
    /// The agent's key in Wave (a slug); it names the files on this machine.
    pub agent: String,
    pub agent_name: String,
    pub engine: String,
    pub wave_url: Option<String>,
}

/// What the poll answer must look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Server,
    Agent,
    /// `stonewave login`: a read-only token for the CLI (`purpose: "cli"`).
    Cli,
}

/// A slug as Wave makes them for agents: `^[a-z0-9][a-z0-9-]{1,39}$`.
pub(crate) fn is_agent_slug(s: &str) -> bool {
    (2..=40).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn agent_grant(v: &Value) -> Result<AgentGrant, ConnectError> {
    let slug = |k: &str| -> Result<String, ConnectError> {
        let s = str_field(v, k)?;
        if !is_agent_slug(s) {
            return Err(ConnectError::Protocol(format!(
                "{k} has an unexpected form"
            )));
        }
        Ok(s.to_owned())
    };
    if str_field(v, "scope")? != "agent:connect" {
        return Err(ConnectError::Protocol(
            "this sign-in is not for an agent".into(),
        ));
    }
    if v.get("token_type").and_then(Value::as_str) != Some("Bearer") {
        return Err(ConnectError::Protocol("token type is not Bearer".into()));
    }
    if v.get("expires_in").and_then(Value::as_u64).is_none() {
        return Err(ConnectError::Protocol("field expires_in missing".into()));
    }
    let name = |k: &str| -> Result<String, ConnectError> {
        let t = tame(str_field(v, k)?, 80);
        if t.trim().is_empty() {
            return Err(ConnectError::Protocol(format!("field {k} is empty")));
        }
        Ok(t)
    };
    let wave_url = match v.get("wave_url") {
        None | Some(Value::Null) => None,
        Some(Value::String(u)) => Some(u.clone()),
        Some(_) => {
            return Err(ConnectError::Protocol(
                "wave_url has an unexpected form".into(),
            ));
        }
    };
    Ok(AgentGrant {
        team: slug("team")?,
        team_name: name("team_name")?,
        agent: slug("agent")?,
        agent_name: name("agent_name")?,
        engine: shaped(
            str_field(v, "engine")?,
            |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-',
            2,
            30,
            "engine",
        )?,
        wave_url,
    })
}

#[derive(Debug)]
pub enum Poll {
    Pending,
    /// The account asked for a longer interval (seconds).
    SlowDown(u64),
    Approved(Approved),
    Denied,
    Expired,
}

fn json(r: &Reply) -> Result<Value, ConnectError> {
    serde_json::from_str::<Value>(&r.body)
        .map_err(|_| ConnectError::Protocol(format!("HTTP {} without JSON", r.status)))
}

fn str_field<'a>(v: &'a Value, k: &str) -> Result<&'a str, ConnectError> {
    v.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| ConnectError::Protocol(format!("field {k} missing")))
}

/// The longest token the CLI keeps: the Windows Credential Manager takes about 2560 bytes per entry.
pub(crate) const MAX_CLI_TOKEN: usize = 2560;
/// What a poll answer may carry for a CLI token before it is refused outright; between the two limits the sign-in says "too long to keep".
const MAX_CLI_TOKEN_SEEN: usize = 4096;

pub(crate) fn token_shaped(s: &str) -> bool {
    (20..=MAX_CLI_TOKEN).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn shaped(
    s: &str,
    ok: impl Fn(char) -> bool,
    min: usize,
    max: usize,
    what: &str,
) -> Result<String, ConnectError> {
    if s.len() < min || s.len() > max || !s.chars().all(ok) {
        return Err(ConnectError::Protocol(format!(
            "{what} has an unexpected form"
        )));
    }
    Ok(s.to_owned())
}

/// The error code of an RFC 8628 error answer, or of the house shape `{"error": {"code": ...}}`.
pub(crate) fn error_code(v: &Value) -> String {
    let e = v.get("error");
    // the account says "try later" and names the reason in `error_description` (RFC 6749 shape)
    if e.and_then(Value::as_str) == Some("temporarily_unavailable")
        && let Some(d) = v.get("error_description").and_then(Value::as_str)
    {
        return tame(d, 40);
    }
    let code = e
        .and_then(Value::as_str)
        .or_else(|| e.and_then(|x| x.get("code")).and_then(Value::as_str));
    tame(code.unwrap_or("unknown_error"), 40)
}

/// What a person wants to connect as an agent (`purpose: "agent"`). Only a suggestion for the confirmation page, never a right.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Want {
    pub engine: String,
    pub agent_name: Option<String>,
    pub company: Option<String>,
    /// The code of a one-time link from Wave: the account binds the request to that agent, and the person confirms in Wave.
    pub link: Option<String>,
}

// a used link may mean that somebody else asked with it: the person must not confirm what they did not get from this agent
pub const LINK_USED: &str = "this link was used already. If that was not you, tell your person to press Decline and to send you a new line";
pub const LINK_INVALID: &str = "this link is not valid any more";

/// The code of a one-time link `<account>/c/<code>`. Only links of the account this program talks to: a link from anywhere else
/// would sign the agent in to somebody else's Wave.
pub fn link_code(acct: &Account, link: &str) -> Option<String> {
    let code = link
        .trim()
        .trim_end_matches(['.', ',', ';', '"', '\'', ')', '>'])
        .strip_prefix(&acct.url("/c/"))?;
    let shaped = code.len() == 22
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    shaped.then(|| code.to_owned())
}

/// Starts a sign-in: the account answers with the codes and the four words.
pub fn start(
    http: &dyn Http,
    acct: &Account,
    host: &str,
    os: &str,
) -> Result<Started, ConnectError> {
    start_with(http, acct, host, os, None)
}

/// `stonewave login`: a sign-in whose token is for the CLI's read access (`purpose: "cli"`, no `want`).
pub fn start_cli(
    http: &dyn Http,
    acct: &Account,
    host: &str,
    os: &str,
) -> Result<Started, ConnectError> {
    start_as(http, acct, host, os, None, true)
}

/// [`start`], or with `want` a sign-in for an agent (`purpose` and `want` are sent only then).
pub fn start_with(
    http: &dyn Http,
    acct: &Account,
    host: &str,
    os: &str,
    want: Option<&Want>,
) -> Result<Started, ConnectError> {
    start_as(http, acct, host, os, want, false)
}

fn start_as(
    http: &dyn Http,
    acct: &Account,
    host: &str,
    os: &str,
    want: Option<&Want>,
    cli: bool,
) -> Result<Started, ConnectError> {
    let mut body =
        json!({ "client_id": CLIENT_ID, "host": host, "os": os, "version": crate::VERSION });
    if let Some(w) = want {
        let mut x = json!({ "engine": w.engine });
        if let Some(n) = &w.agent_name {
            x["agent_name"] = json!(n);
        }
        if let Some(c) = &w.company {
            x["company"] = json!(c);
        }
        body["purpose"] = json!("agent");
        body["want"] = x;
        if let Some(code) = &w.link {
            body["link"] = json!(code);
        }
    }
    if cli {
        body["purpose"] = json!("cli");
    }
    let body = body.to_string();
    let r = http.send("POST", &acct.url("/v1/device/code"), None, Some(&body))?;
    let v = json(&r)?;
    if r.status == 429 {
        return Err(ConnectError::Server(
            "too many tries from this address; wait a few minutes".into(),
        ));
    }
    if r.status != 200 {
        if want.is_some_and(|w| w.link.is_some()) {
            match v.get("error_description").and_then(Value::as_str) {
                Some("link_used") => return Err(ConnectError::Server(LINK_USED.into())),
                Some("link_invalid") => return Err(ConnectError::Server(LINK_INVALID.into())),
                _ => {}
            }
        }
        return Err(ConnectError::Server(error_code(&v)));
    }
    // an account that does not know links would start an ordinary sign-in: nothing would show up in Wave
    if want.is_some_and(|w| w.link.is_some())
        && v.get("link").and_then(Value::as_bool) != Some(true)
    {
        return Err(ConnectError::Server(
            "this account does not know links yet".into(),
        ));
    }
    let words = v
        .get("words")
        .and_then(Value::as_array)
        .filter(|w| w.len() == 4)
        .ok_or_else(|| ConnectError::Protocol("words missing".into()))?;
    let mut w: [String; 4] = Default::default();
    for (i, x) in words.iter().enumerate() {
        w[i] = shaped(
            x.as_str().unwrap_or(""),
            |c| c.is_ascii_lowercase(),
            2,
            12,
            "word",
        )?;
    }
    let num = |k: &str| {
        v.get(k)
            .and_then(Value::as_u64)
            .ok_or_else(|| ConnectError::Protocol(format!("field {k} missing")))
    };
    Ok(Started {
        device_code: shaped(
            str_field(&v, "device_code")?,
            |c| c.is_ascii_alphanumeric() || c == '-' || c == '_',
            16,
            200,
            "device code",
        )?,
        user_code: shaped(
            str_field(&v, "user_code")?,
            |c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '-',
            4,
            24,
            "code",
        )?,
        expires_in: num("expires_in")?.clamp(30, 3600),
        interval: num("interval")?.clamp(MIN_INTERVAL, MAX_INTERVAL),
        words: w,
        verification_uri_complete: v
            .get("verification_uri_complete")
            .and_then(Value::as_str)
            .filter(|u| u.starts_with("https://") && u.len() <= 300)
            .map(str::to_owned),
    })
}

/// One poll. RFC 8628 section 3.5 errors become [`Poll`] values; anything else is an error.
#[cfg_attr(not(test), allow(dead_code))]
pub fn poll_once(http: &dyn Http, acct: &Account, device_code: &str) -> Result<Poll, ConnectError> {
    poll_once_as(http, acct, device_code, Purpose::Server)
}

/// [`poll_once`] for a sign-in of the given purpose: an agent sign-in must come back with the agent fields, checked strictly.
pub fn poll_once_as(
    http: &dyn Http,
    acct: &Account,
    device_code: &str,
    purpose: Purpose,
) -> Result<Poll, ConnectError> {
    let body = json!({ "grant_type": GRANT, "device_code": device_code, "client_id": CLIENT_ID })
        .to_string();
    let r = http.send("POST", &acct.url("/v1/device/token"), None, Some(&body))?;
    if r.status >= 500 {
        // a proxy or a restart in between: not an answer of the account, so the wait loop tries again
        return Err(ConnectError::Network(format!(
            "the account answered HTTP {}",
            r.status
        )));
    }
    let v = json(&r)?;
    if r.status == 200 {
        let token = Token(shaped(
            str_field(&v, "access_token")?,
            |c| c.is_ascii_alphanumeric() || "-_.".contains(c),
            20,
            // a CLI token over MAX_CLI_TOKEN is read, so the sign-in can say that it cannot be kept
            if purpose == Purpose::Cli {
                MAX_CLI_TOKEN_SEEN
            } else {
                2048
            },
            "token",
        )?);
        // a CLI sign-in does not need the company fields (Wave tells who it is); when they come they are checked the same way
        let (company, company_name) = if purpose == Purpose::Cli {
            (
                v.get("company")
                    .and_then(Value::as_str)
                    .filter(|c| is_agent_slug(c))
                    .unwrap_or("")
                    .to_owned(),
                tame(
                    v.get("company_name").and_then(Value::as_str).unwrap_or(""),
                    120,
                ),
            )
        } else {
            (
                shaped(
                    str_field(&v, "company")?,
                    |c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-',
                    2,
                    40,
                    "company",
                )?,
                tame(
                    v.get("company_name").and_then(Value::as_str).unwrap_or(""),
                    120,
                ),
            )
        };
        // a renewal token that is there but unusable is an error, never silently dropped
        if purpose == Purpose::Cli
            && let Some(r) = v.get("refresh_token").filter(|r| !r.is_null())
            && !r.as_str().is_some_and(|t| {
                (20..=MAX_CLI_TOKEN_SEEN).contains(&t.len())
                    && t.chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            })
        {
            return Err(ConnectError::Protocol(
                "refresh token has an unexpected form".into(),
            ));
        }
        return Ok(Poll::Approved(Approved {
            token,
            company,
            company_name,
            agent: match purpose {
                Purpose::Server | Purpose::Cli => None,
                Purpose::Agent => Some(Box::new(agent_grant(&v)?)),
            },
            cli: (purpose == Purpose::Cli).then(|| {
                Box::new(CliGrant {
                    refresh_token: v
                        .get("refresh_token")
                        .and_then(Value::as_str)
                        .filter(|t| {
                            (20..=MAX_CLI_TOKEN_SEEN).contains(&t.len())
                                && t.chars()
                                    .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
                        })
                        .map(|t| Token(t.to_owned())),
                    expires_in: v.get("expires_in").and_then(Value::as_u64),
                    wave_url: v
                        .get("wave_url")
                        .and_then(Value::as_str)
                        .filter(|u| u.len() <= 200)
                        .map(str::to_owned),
                })
            }),
        }));
    }
    match error_code(&v).as_str() {
        "authorization_pending" => Ok(Poll::Pending),
        "slow_down" => Ok(Poll::SlowDown(
            v.get("interval")
                .and_then(Value::as_u64)
                .unwrap_or(0)
                .clamp(MIN_INTERVAL, MAX_INTERVAL),
        )),
        "access_denied" => Ok(Poll::Denied),
        "expired_token" | "invalid_grant" => Ok(Poll::Expired),
        "rate_limited" => Ok(Poll::SlowDown(MAX_INTERVAL.min(30))),
        other => Err(ConnectError::Server(other.to_owned())),
    }
}

/// Asks the account who the token belongs to; proves the token works. Returns the company name.
pub fn whoami(http: &dyn Http, acct: &Account, token: &Token) -> Result<String, ConnectError> {
    let r = http.send(
        "GET",
        &acct.url("/v1/cli/whoami"),
        Some(token.secret()),
        None,
    )?;
    let v = json(&r)?;
    if r.status != 200 {
        return Err(ConnectError::Server(error_code(&v)));
    }
    Ok(tame(
        v.get("company_name").and_then(Value::as_str).unwrap_or(""),
        120,
    ))
}

// ------------------------------------------------------------------ waiting

#[derive(Debug, PartialEq, Eq)]
pub enum Wait {
    Approved,
    Denied,
    Expired,
}

/// Time and screen for the wait loop. The real one draws a spinner and listens for Ctrl-C; the test one is a fake clock.
pub trait Pace {
    /// Time since the sign-in started.
    fn elapsed(&self) -> Duration;
    /// Let a moment pass (about 50 ms). `left` is the time until the code expires. May fail with Ctrl-C.
    fn tick(&mut self, left: Duration) -> Result<(), crate::term::Error>;
}

pub struct Waited {
    pub end: Wait,
    pub approved: Option<Approved>,
}

/// Polls until approved, denied or expired. Obeys `slow_down`; gives up after [`MAX_FAILURES`] network errors in a row.
pub fn wait_for_approval(
    http: &dyn Http,
    acct: &Account,
    st: &Started,
    pace: &mut dyn Pace,
) -> Result<Result<Waited, ConnectError>, crate::term::Error> {
    wait_for_approval_as(http, acct, st, pace, Purpose::Server)
}

/// [`wait_for_approval`] for a sign-in of the given purpose.
pub fn wait_for_approval_as(
    http: &dyn Http,
    acct: &Account,
    st: &Started,
    pace: &mut dyn Pace,
    purpose: Purpose,
) -> Result<Result<Waited, ConnectError>, crate::term::Error> {
    let expires = Duration::from_secs(st.expires_in);
    let mut interval = Duration::from_secs(st.interval);
    let mut next = interval;
    let mut failures = 0;
    loop {
        let now = pace.elapsed();
        if now >= expires {
            return Ok(Ok(Waited {
                end: Wait::Expired,
                approved: None,
            }));
        }
        if now >= next {
            match poll_once_as(http, acct, &st.device_code, purpose) {
                Ok(Poll::Pending) => failures = 0,
                Ok(Poll::SlowDown(s)) => {
                    failures = 0;
                    interval = Duration::from_secs(s).max(interval);
                }
                Ok(Poll::Approved(a)) => {
                    return Ok(Ok(Waited {
                        end: Wait::Approved,
                        approved: Some(a),
                    }));
                }
                Ok(Poll::Denied) => {
                    return Ok(Ok(Waited {
                        end: Wait::Denied,
                        approved: None,
                    }));
                }
                Ok(Poll::Expired) => {
                    return Ok(Ok(Waited {
                        end: Wait::Expired,
                        approved: None,
                    }));
                }
                Err(ConnectError::Network(m)) => {
                    failures += 1;
                    if failures >= MAX_FAILURES {
                        return Ok(Err(ConnectError::Network(m)));
                    }
                }
                Err(e) => return Ok(Err(e)),
            }
            next = pace.elapsed() + interval;
        }
        pace.tick(expires.saturating_sub(pace.elapsed()))?;
    }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    #[test]
    fn the_built_in_account_goes_with_the_built_in_relay_only() {
        let at = |a: &str| super::Account::parse(a).unwrap();
        let (account, relay) = (at(super::DEFAULT_ACCOUNT), at(super::DEFAULT_RELAY));
        let other = at("http://127.0.0.1:9");
        assert!(account.may_use_relay(&relay));
        assert!(!account.may_use_relay(&other));
        // another account is another environment, with a relay of its own
        assert!(other.may_use_relay(&other));
    }

    #[test]
    fn an_address_is_the_same_however_it_is_written() {
        let at = |a: &str| super::Account::parse(a).unwrap();
        let (account, relay) = (at(super::DEFAULT_ACCOUNT), at(super::DEFAULT_RELAY));
        let other = at("http://127.0.0.1:9");
        for written in [
            "https://account.stonewavetech.com:443",
            "https://account.stonewavetech.com:0443",
            "https://account.stonewavetech.com:",
            "https://account.stonewavetech.com.",
            "https://account.stonewavetech.com.:443",
            "https://ACCOUNT.StonewaveTech.com/",
        ] {
            let a = at(written);
            assert!(a.same_as(&account) && account.same_as(&a), "{written}");
            assert!(!a.may_use_relay(&other), "{written}");
            assert!(a.may_use_relay(&relay), "{written}");
            let r = at(&written
                .replace("account.", "relay.")
                .replace("ACCOUNT.", "RELAY."));
            assert!(account.may_use_relay(&r), "{written}");
        }
        for different in [
            "https://account.stonewavetech.com:444",
            "https://account.stonewavetech.com.example",
            "https://account-stonewavetech.com",
        ] {
            assert!(!at(different).same_as(&account), "{different}");
        }
        assert!(at("http://localhost").same_as(&at("http://localhost:080")));
        assert!(at("https://[::1]:443").same_as(&at("https://[0:0:0:0:0:0:0:1]")));
        for unusable in [
            "https://:443",
            "https://.",
            "https://host:65536",
            "https://host:4a",
            "https://host:1:2",
            "https://[::1]x",
            "https://host]",
        ] {
            assert!(super::Account::parse(unusable).is_err(), "{unusable}");
        }
    }

    #[test]
    fn urls_are_compared_by_where_they_go() {
        assert!(super::same_url(
            "https://wave.test/mcp",
            "https://Wave.test.:0443/mcp/"
        ));
        assert!(!super::same_url(
            "https://wave.test/mcp",
            "https://wave.test:444/mcp"
        ));
        assert!(!super::same_url(
            "https://wave.test/mcp",
            "https://a@wave.test/mcp"
        ));
        let wave = super::Account::parse("https://wave.test").unwrap();
        assert!(super::url_goes_to("https://wave.test:443/other", &wave));
        assert!(!super::url_goes_to("https://elsewhere.test/mcp", &wave));
        assert!(!super::url_goes_to("nonsense", &wave));
    }

    use super::*;
    use std::cell::{Cell, RefCell};
    use std::collections::VecDeque;
    use std::rc::Rc;

    fn acct() -> Account {
        Account::parse("https://account.test").unwrap()
    }

    #[test]
    fn address_rules() {
        assert_eq!(
            Account::parse("https://account.stonewavetech.com/")
                .unwrap()
                .url("/x"),
            "https://account.stonewavetech.com/x"
        );
        assert_eq!(
            Account::parse("https://a.test:8443").unwrap().link_text(),
            "a.test:8443/link"
        );
        assert!(Account::parse("http://127.0.0.1:3013").is_ok());
        assert!(Account::parse("http://localhost:1").is_ok());
        assert!(Account::parse("http://[::1]:3013").is_ok());
        for bad in [
            "http://account.stonewavetech.com",
            "account.test",
            "ftp://a.test",
            "https://",
            "https://a.test/path",
            "https://a.test?x=1",
            "https://user@a.test",
            "https://a.test#f",
            "https://a b.test",
            "http://127.0.0.1.evil.com",
            "http://localhost.evil.com",
            "https://a.test\\x",
        ] {
            assert!(Account::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn curl_config_keeps_secrets_out_of_arguments_and_escapes() {
        let c = curl_config(
            "POST",
            "https://a.test/x",
            Some("tok.en"),
            Some("{\"a\":\"b\\\"\n\"}"),
            false,
        );
        assert!(c.contains("proto = \"=https\""));
        assert!(c.contains("header = \"Authorization: Bearer tok.en\""));
        assert!(
            c.contains("data-binary = \"{\\\"a\\\":\\\"b\\\\\\\"\\n\\\"}\""),
            "{c}"
        );
        assert!(!c.contains("{\n"), "no raw newline inside a value");
        assert!(
            curl_config("GET", "http://127.0.0.1:1/x", None, None, true).contains("=http,https")
        );
        // a hostile value cannot add a config line
        let evil = curl_config(
            "GET",
            "https://a.test/\"\nurl = \"https://evil.test/",
            None,
            None,
            false,
        );
        assert_eq!(evil.matches("\nurl = ").count(), 1, "{evil}");
    }

    /// One request as the fake saw it: method, url, bearer, body, virtual time.
    type Seen = (String, String, Option<String>, Option<String>, Duration);

    /// Scripted answers; remembers the requests and the virtual time of each.
    struct Fake {
        replies: RefCell<VecDeque<Result<Reply, ConnectError>>>,
        seen: RefCell<Vec<Seen>>,
        clock: Rc<Cell<Duration>>,
    }

    impl Fake {
        fn new(clock: &Rc<Cell<Duration>>, replies: Vec<Result<Reply, ConnectError>>) -> Fake {
            Fake {
                replies: RefCell::new(replies.into()),
                seen: RefCell::new(vec![]),
                clock: clock.clone(),
            }
        }
    }

    impl Http for Fake {
        fn send(
            &self,
            m: &str,
            u: &str,
            b: Option<&str>,
            body: Option<&str>,
        ) -> Result<Reply, ConnectError> {
            self.seen.borrow_mut().push((
                m.into(),
                u.into(),
                b.map(Into::into),
                body.map(Into::into),
                self.clock.get(),
            ));
            self.replies
                .borrow_mut()
                .pop_front()
                .expect("unexpected request")
        }
    }

    fn ok(body: &str) -> Result<Reply, ConnectError> {
        Ok(Reply {
            status: 200,
            body: body.into(),
            retry_after: None,
        })
    }
    fn err(status: u16, code: &str) -> Result<Reply, ConnectError> {
        Ok(Reply {
            status,
            body: format!("{{\"error\":\"{code}\"}}"),
            retry_after: None,
        })
    }
    const STARTED: &str = r#"{"device_code":"abcdefghijklmnopqrstuvwxyz0123456789ABCDEFG","user_code":"WAVE-7K4Q-X2MP","verification_uri":"https://account.test/link","expires_in":600,"interval":5,"words":["amber","river","cedar","fox"]}"#;
    const TOKEN: &str = r#"{"access_token":"aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc","token_type":"Bearer","expires_in":900,"scope":"server:register","company":"acme","company_name":"Acme GmbH"}"#;

    struct Clock(Rc<Cell<Duration>>, u32);
    impl Pace for Clock {
        fn elapsed(&self) -> Duration {
            self.0.get()
        }
        fn tick(&mut self, _: Duration) -> Result<(), crate::term::Error> {
            self.1 += 1;
            self.0.set(self.0.get() + Duration::from_millis(100));
            Ok(())
        }
    }

    #[test]
    fn start_reads_the_contract_and_sends_what_the_account_needs() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, vec![ok(STARTED)]);
        let s = start(&f, &acct(), "web-01", "Ubuntu 24.04").unwrap();
        assert_eq!(s.user_code, "WAVE-7K4Q-X2MP");
        assert_eq!(
            s.words,
            ["amber", "river", "cedar", "fox"].map(String::from)
        );
        assert_eq!((s.expires_in, s.interval), (600, 5));
        let seen = f.seen.borrow();
        assert_eq!(
            (seen[0].0.as_str(), seen[0].1.as_str()),
            ("POST", "https://account.test/v1/device/code")
        );
        let body: Value = serde_json::from_str(seen[0].3.as_ref().unwrap()).unwrap();
        assert_eq!(body["client_id"], "stonewave-cli");
        assert_eq!(body["host"], "web-01");
        assert!(seen[0].2.is_none(), "no bearer on start");
    }

    #[test]
    fn start_refuses_bad_answers() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let bad = |b: &str| start(&Fake::new(&clock, vec![ok(b)]), &acct(), "h", "o");
        assert!(matches!(bad("not json"), Err(ConnectError::Protocol(_))));
        assert!(
            matches!(
                bad(&STARTED.replace("\"fox\"", "\"\\u001b[31mfox\"")),
                Err(ConnectError::Protocol(_))
            ),
            "escape codes in a word"
        );
        assert!(
            matches!(
                bad(&STARTED.replace(",\"fox\"", "")),
                Err(ConnectError::Protocol(_))
            ),
            "three words"
        );
        assert!(matches!(
            bad(&STARTED.replace("WAVE-7K4Q-X2MP", "WAVE 7K4Q\\n")),
            Err(ConnectError::Protocol(_))
        ));
        assert!(matches!(
            bad(&STARTED.replace("\"device_code\"", "\"dc\"")),
            Err(ConnectError::Protocol(_))
        ));
        let limited = start(
            &Fake::new(&clock, vec![err(429, "rate_limited")]),
            &acct(),
            "h",
            "o",
        );
        assert!(matches!(limited, Err(ConnectError::Server(m)) if m.contains("too many")));
        let nope = start(
            &Fake::new(&clock, vec![err(400, "invalid_client")]),
            &acct(),
            "h",
            "o",
        );
        assert_eq!(
            nope.unwrap_err(),
            ConnectError::Server("invalid_client".into())
        );
    }

    #[test]
    fn tame_keeps_letters_and_drops_control_and_direction_tricks() {
        assert_eq!(tame("Müller & Söhne GmbH", 40), "Müller & Söhne GmbH");
        assert_eq!(tame("a\u{1b}[31mb\nc\u{202e}d", 40), "a?[31mb?c?d");
        assert_eq!(tame("abcdef", 3), "abc");
    }

    #[test]
    fn a_server_error_in_between_is_retried_not_fatal() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let bad = Ok(Reply {
            status: 502,
            body: "<html>Bad gateway</html>".into(),
            retry_after: None,
        });
        let f = Fake::new(&clock, vec![bad, ok(TOKEN)]);
        let w = wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0))
            .unwrap()
            .unwrap();
        assert_eq!(w.end, Wait::Approved);
    }

    #[test]
    fn poll_maps_the_rfc_errors() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let p = |r| poll_once(&Fake::new(&clock, vec![r]), &acct(), "dc").unwrap();
        assert!(matches!(
            p(err(400, "authorization_pending")),
            Poll::Pending
        ));
        assert!(matches!(
            p(Ok(Reply {
                status: 400,
                body: r#"{"error":"slow_down","interval":10}"#.into(),
                retry_after: None,
            })),
            Poll::SlowDown(10)
        ));
        assert!(matches!(p(err(400, "access_denied")), Poll::Denied));
        assert!(matches!(p(err(400, "expired_token")), Poll::Expired));
        assert!(matches!(p(err(400, "invalid_grant")), Poll::Expired));
        assert!(
            matches!(p(ok(TOKEN)), Poll::Approved(a) if a.company == "acme" && a.company_name == "Acme GmbH")
        );
        assert!(
            poll_once(
                &Fake::new(&clock, vec![err(400, "invalid_client")]),
                &acct(),
                "dc"
            )
            .is_err()
        );
        // house-shaped errors read too
        let house = Ok(Reply {
            status: 429,
            body: r#"{"error":{"code":"rate_limited"}}"#.into(),
            retry_after: None,
        });
        assert!(matches!(p(house), Poll::SlowDown(_)));
    }

    #[test]
    fn token_stays_secret_in_debug_and_travels_only_as_bearer() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let Poll::Approved(a) =
            poll_once(&Fake::new(&clock, vec![ok(TOKEN)]), &acct(), "dc").unwrap()
        else {
            panic!()
        };
        assert!(!format!("{a:?}").contains("aaaaaaaa"));
        let f = Fake::new(
            &clock,
            vec![ok(r#"{"company":"acme","company_name":"Acme GmbH"}"#)],
        );
        assert_eq!(whoami(&f, &acct(), &a.token).unwrap(), "Acme GmbH");
        let seen = f.seen.borrow();
        assert_eq!(
            (seen[0].0.as_str(), seen[0].1.as_str()),
            ("GET", "https://account.test/v1/cli/whoami")
        );
        assert_eq!(
            seen[0].2.as_deref(),
            Some("aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc")
        );
    }

    fn started() -> Started {
        Started {
            device_code: "d".repeat(43),
            user_code: "WAVE-AAAA-BBBB".into(),
            expires_in: 600,
            interval: 5,
            words: ["a", "b", "c", "d"].map(String::from),
            verification_uri_complete: None,
        }
    }

    #[test]
    fn waits_pending_then_approved_at_the_interval() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(
            &clock,
            vec![
                err(400, "authorization_pending"),
                err(400, "authorization_pending"),
                ok(TOKEN),
            ],
        );
        let w = wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0))
            .unwrap()
            .unwrap();
        assert_eq!(w.end, Wait::Approved);
        let times: Vec<u64> = f.seen.borrow().iter().map(|s| s.4.as_secs()).collect();
        assert_eq!(times, vec![5, 10, 15], "never before the interval");
    }

    #[test]
    fn slow_down_makes_the_wait_longer_for_good() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let slow = Ok(Reply {
            status: 400,
            body: r#"{"error":"slow_down","interval":10}"#.into(),
            retry_after: None,
        });
        let f = Fake::new(
            &clock,
            vec![slow, err(400, "authorization_pending"), ok(TOKEN)],
        );
        wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0))
            .unwrap()
            .unwrap();
        let times: Vec<u64> = f.seen.borrow().iter().map(|s| s.4.as_secs()).collect();
        assert_eq!(times, vec![5, 15, 25]);
    }

    #[test]
    fn denied_and_expired_end_the_wait() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, vec![err(400, "access_denied")]);
        assert_eq!(
            wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0))
                .unwrap()
                .unwrap()
                .end,
            Wait::Denied
        );
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, vec![err(400, "expired_token")]);
        assert_eq!(
            wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0))
                .unwrap()
                .unwrap()
                .end,
            Wait::Expired
        );
        // the local clock runs out even when the account keeps saying "pending"
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(
            &clock,
            (0..200)
                .map(|_| err(400, "authorization_pending"))
                .collect(),
        );
        let mut st = started();
        st.expires_in = 30;
        assert_eq!(
            wait_for_approval(&f, &acct(), &st, &mut Clock(clock.clone(), 0))
                .unwrap()
                .unwrap()
                .end,
            Wait::Expired
        );
        assert!(f.seen.borrow().len() <= 6);
    }

    #[test]
    fn network_errors_are_retried_a_few_times_then_reported() {
        let net = || Err(ConnectError::Network("timeout".into()));
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(
            &clock,
            vec![
                net(),
                net(),
                err(400, "authorization_pending"),
                net(),
                net(),
                ok(TOKEN),
            ],
        );
        assert_eq!(
            wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0))
                .unwrap()
                .unwrap()
                .end,
            Wait::Approved
        );
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, (0..MAX_FAILURES).map(|_| net()).collect());
        assert!(matches!(
            wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0)).unwrap(),
            Err(ConnectError::Network(_))
        ));
        // a protocol problem stops at once
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, vec![err(400, "server_error")]);
        assert!(matches!(
            wait_for_approval(&f, &acct(), &started(), &mut Clock(clock.clone(), 0)).unwrap(),
            Err(ConnectError::Server(_))
        ));
    }

    // ---- against a real local server, through the real curl ----

    fn have_curl() -> bool {
        Command::new("curl")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    type Route = (&'static str, &'static str, u16, String);
    type Logged = Vec<(String, String, String)>;

    /// A tiny HTTP server: answers each request from `routes` (method + path -> status + body) and records (path, authorization, body).
    fn serve(routes: Vec<Route>) -> (String, std::thread::JoinHandle<Logged>) {
        use std::io::{BufRead, BufReader, Read};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", l.local_addr().unwrap());
        let h = std::thread::spawn(move || {
            let mut log = vec![];
            for (method, path, status, body) in routes {
                let (s, _) = l.accept().unwrap();
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                rd.read_line(&mut line).unwrap();
                let (mut auth, mut len) = (String::new(), 0usize);
                loop {
                    let mut h = String::new();
                    rd.read_line(&mut h).unwrap();
                    if h.trim().is_empty() {
                        break;
                    }
                    let l = h.to_ascii_lowercase();
                    if let Some(v) = l.strip_prefix("content-length:") {
                        len = v.trim().parse().unwrap();
                    }
                    if l.starts_with("authorization:") {
                        auth = h.split_once(':').unwrap().1.trim().to_owned();
                    }
                }
                let mut b = vec![0; len];
                rd.read_exact(&mut b).unwrap();
                assert_eq!(line.trim(), format!("{method} {path} HTTP/1.1"));
                log.push((path.to_owned(), auth, String::from_utf8(b).unwrap()));
                let mut s = s;
                write!(s, "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
            log
        });
        (addr, h)
    }

    #[test]
    fn end_to_end_against_a_local_server_with_the_real_curl() {
        if !have_curl() {
            eprintln!("curl not installed: skipped");
            return;
        }
        let started = STARTED.replace("\"interval\":5", "\"interval\":1");
        let (addr, server) = serve(vec![
            ("POST", "/v1/device/code", 200, started),
            (
                "POST",
                "/v1/device/token",
                400,
                r#"{"error":"authorization_pending"}"#.into(),
            ),
            ("POST", "/v1/device/token", 200, TOKEN.into()),
            (
                "GET",
                "/v1/cli/whoami",
                200,
                r#"{"company":"acme","company_name":"Acme GmbH"}"#.into(),
            ),
        ]);
        let acct = Account::parse(&addr).unwrap();
        let http = Curl {
            allow_plain_http: !acct.is_https(),
        };
        let st = start(&http, &acct, "web-01", "Ubuntu").unwrap();
        struct Real(std::time::Instant);
        impl Pace for Real {
            fn elapsed(&self) -> Duration {
                self.0.elapsed()
            }
            fn tick(&mut self, _: Duration) -> Result<(), crate::term::Error> {
                std::thread::sleep(Duration::from_millis(50));
                Ok(())
            }
        }
        let w = wait_for_approval(&http, &acct, &st, &mut Real(std::time::Instant::now()))
            .unwrap()
            .unwrap();
        let a = w.approved.unwrap();
        assert_eq!(whoami(&http, &acct, &a.token).unwrap(), "Acme GmbH");
        let log = server.join().unwrap();
        assert!(log[0].2.contains("\"client_id\":\"stonewave-cli\""));
        assert!(log[2].2.contains(&st.device_code));
        assert_eq!(
            log[3].1,
            "Bearer aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc"
        );
        assert_eq!(log[0].1, "");
    }

    #[test]
    fn plain_http_is_refused_unless_allowed_and_a_dead_port_is_a_network_error() {
        if !have_curl() {
            return;
        }
        let strict = Curl {
            allow_plain_http: false,
        };
        assert!(matches!(
            strict.send("GET", "http://127.0.0.1:1/x", None, None),
            Err(ConnectError::Network(_))
        ));
        let lax = Curl {
            allow_plain_http: true,
        };
        assert!(matches!(
            lax.send("GET", "http://127.0.0.1:1/x", None, None),
            Err(ConnectError::Network(_))
        ));
    }

    // ---- sign-in for an agent (`purpose: "agent"`)

    #[test]
    fn the_server_sign_in_request_is_unchanged_byte_for_byte() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, vec![ok(STARTED)]);
        start(&f, &acct(), "web-01", "Ubuntu 24.04").unwrap();
        let body = f.seen.borrow()[0].3.clone().unwrap();
        assert_eq!(
            body,
            format!(
                "{{\"client_id\":\"stonewave-cli\",\"host\":\"web-01\",\"os\":\"Ubuntu 24.04\",\"version\":\"{}\"}}",
                crate::VERSION
            )
        );
    }

    #[test]
    fn the_agent_sign_in_sends_purpose_and_want() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, vec![ok(STARTED), ok(STARTED)]);
        let want = Want {
            engine: "grok".into(),
            agent_name: Some("Grok (Mac)".into()),
            company: None,
            link: None,
        };
        start_with(&f, &acct(), "mac", "macOS", Some(&want)).unwrap();
        let v: Value = serde_json::from_str(f.seen.borrow()[0].3.as_ref().unwrap()).unwrap();
        assert_eq!(v["purpose"], "agent");
        assert_eq!(
            v["want"],
            json!({"engine": "grok", "agent_name": "Grok (Mac)"})
        );
        assert_eq!(v["client_id"], "stonewave-cli");
        let want = Want {
            link: None,
            engine: "codex".into(),
            ..Want::default()
        };
        start_with(&f, &acct(), "mac", "macOS", Some(&want)).unwrap();
        let v: Value = serde_json::from_str(f.seen.borrow()[1].3.as_ref().unwrap()).unwrap();
        assert_eq!(v["want"], json!({"engine": "codex"}));
    }

    #[test]
    fn the_cli_sign_in_asks_for_a_cli_token_and_reads_the_answer_leniently() {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let f = Fake::new(&clock, vec![ok(STARTED), ok(STARTED)]);
        start_cli(&f, &acct(), "mac", "macOS").unwrap();
        let v: Value = serde_json::from_str(f.seen.borrow()[0].3.as_ref().unwrap()).unwrap();
        assert_eq!(v["purpose"], "cli");
        assert!(v.get("want").is_none());
        // the other sign-ins are unchanged: no purpose for a server
        start(&f, &acct(), "mac", "macOS").unwrap();
        let v: Value = serde_json::from_str(f.seen.borrow()[1].3.as_ref().unwrap()).unwrap();
        assert!(v.get("purpose").is_none());

        let poll = |body: &str| {
            let clock = Rc::new(Cell::new(Duration::ZERO));
            poll_once_as(
                &Fake::new(&clock, vec![ok(body)]),
                &acct(),
                "dc",
                Purpose::Cli,
            )
        };
        // only the token is needed; the rest is optional and never trusted
        let Poll::Approved(a) = poll(r#"{"access_token":"aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc","token_type":"Bearer"}"#).unwrap() else {
            panic!("approved")
        };
        assert!(a.agent.is_none() && a.company.is_empty());
        let g = a.cli.expect("the grant");
        assert!(g.refresh_token.is_none() && g.expires_in.is_none() && g.wave_url.is_none());
        let Poll::Approved(a) = poll(r#"{"access_token":"aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc","refresh_token":"rrrrrrrrrrrrrrrrrrrrrrrr","expires_in":900,"wave_url":"https://wave.test","company":"acme","company_name":"Acme GmbH"}"#).unwrap() else {
            panic!("approved")
        };
        assert_eq!(a.company, "acme");
        let g = a.cli.unwrap();
        assert_eq!(
            g.refresh_token.unwrap().secret(),
            "rrrrrrrrrrrrrrrrrrrrrrrr"
        );
        assert_eq!(
            (g.expires_in, g.wave_url.as_deref()),
            (Some(900), Some("https://wave.test"))
        );
        // a token that would not fit the Windows Credential Manager is refused, as is a token with odd characters
        let long = format!(
            r#"{{"access_token":"{}"}}"#,
            "a".repeat(MAX_CLI_TOKEN_SEEN + 1)
        );
        assert!(matches!(poll(&long), Err(ConnectError::Protocol(_))));
        assert!(poll(r#"{"access_token":"aaaaaaaaaaaaaaaa bbbbbbbbbbbbbbb"}"#).is_err());
        // the server sign-in still wants its company
        assert!(
            poll_server(r#"{"access_token":"aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc"}"#)
                .is_err()
        );
    }

    fn poll_server(body: &str) -> Result<Poll, ConnectError> {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        poll_once_as(
            &Fake::new(&clock, vec![ok(body)]),
            &acct(),
            "dc",
            Purpose::Server,
        )
    }

    const AGENT_TOKEN: &str = r#"{"access_token":"aaaaaaaaaaaaaaaa.bbbbbbbbbbbbbbbbb.cccccccccccccc","token_type":"Bearer","expires_in":900,"scope":"agent:connect","company":"acme","company_name":"Acme GmbH","team":"ops","team_name":"Ops","agent":"agent-demo","agent_name":"Grok (Mac)","engine":"grok","wave_url":"https://wave.test"}"#;

    fn poll_agent(body: &str) -> Result<Poll, ConnectError> {
        let clock = Rc::new(Cell::new(Duration::ZERO));
        poll_once_as(
            &Fake::new(&clock, vec![ok(body)]),
            &acct(),
            "dc",
            Purpose::Agent,
        )
    }

    #[test]
    fn the_agent_answer_is_read_strictly() {
        let Poll::Approved(a) = poll_agent(AGENT_TOKEN).unwrap() else {
            panic!("not approved")
        };
        let g = a.agent.clone().expect("agent fields");
        assert_eq!(
            (g.team.as_str(), g.agent.as_str(), g.engine.as_str()),
            ("ops", "agent-demo", "grok")
        );
        assert_eq!(g.agent_name, "Grok (Mac)");
        assert_eq!(g.wave_url.as_deref(), Some("https://wave.test"));
        assert!(
            !format!("{a:?}").contains("aaaaaaaa"),
            "the token stays secret"
        );
        // wave_url is optional
        let no_url = AGENT_TOKEN.replace(",\"wave_url\":\"https://wave.test\"", "");
        let Poll::Approved(a) = poll_agent(&no_url).unwrap() else {
            panic!()
        };
        assert_eq!(a.agent.unwrap().wave_url, None);
        // every one of these is a protocol error
        for bad in [
            AGENT_TOKEN.replace("agent:connect", "server:register"),
            AGENT_TOKEN.replace("\"Bearer\"", "\"Basic\""),
            AGENT_TOKEN.replace("\"expires_in\":900,", ""),
            AGENT_TOKEN.replace("\"agent\":\"agent-demo\"", "\"agent\":\"Agent Demo\""),
            AGENT_TOKEN.replace("\"agent\":\"agent-demo\"", "\"agent\":\"../etc\""),
            AGENT_TOKEN.replace("\"agent\":\"agent-demo\"", "\"agent\":\"a\""),
            AGENT_TOKEN.replace("\"team\":\"ops\"", "\"team\":\"OPS\""),
            AGENT_TOKEN.replace("\"team\":\"ops\",", ""),
            AGENT_TOKEN.replace("\"team_name\":\"Ops\"", "\"team_name\":\"\""),
            AGENT_TOKEN.replace("\"engine\":\"grok\"", "\"engine\":\"Grok Build!\""),
            AGENT_TOKEN.replace("\"wave_url\":\"https://wave.test\"", "\"wave_url\":5"),
            AGENT_TOKEN.replace(
                "\"access_token\":\"aaaaaaaaaaaaaaaa",
                "\"access_token\":\"a b",
            ),
        ] {
            assert!(
                matches!(poll_agent(&bad), Err(ConnectError::Protocol(_))),
                "{bad}"
            );
        }
        // an answer for a server sign-in has no agent fields to demand
        let clock = Rc::new(Cell::new(Duration::ZERO));
        let Poll::Approved(s) =
            poll_once(&Fake::new(&clock, vec![ok(TOKEN)]), &acct(), "dc").unwrap()
        else {
            panic!()
        };
        assert!(s.agent.is_none());
        // control characters in names are tamed
        let tame_name = AGENT_TOKEN.replace("Grok (Mac)", "Grok\\u001b[31m");
        let Poll::Approved(a) = poll_agent(&tame_name).unwrap() else {
            panic!()
        };
        assert!(!a.agent.unwrap().agent_name.contains('\u{1b}'));
    }

    #[test]
    fn curl_output_is_split_into_headers_body_and_status() {
        let r = split_reply(
            "HTTP/1.1 429 Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: 17\r\n\r\n{\"error\":1}\n429",
        )
        .unwrap();
        assert_eq!(
            (r.status, r.body.as_str(), r.retry_after),
            (429, "{\"error\":1}", Some(17))
        );
        // a `100 Continue` block first
        let r = split_reply("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 201 Created\r\n\r\n{}\n201")
            .unwrap();
        assert_eq!(
            (r.status, r.body.as_str(), r.retry_after),
            (201, "{}", None)
        );
        // an empty body, an HTTP date and an absurd value
        let r = split_reply(
            "HTTP/1.1 204 No Content\r\nretry-after: Wed, 21 Oct 2026 07:28:00 GMT\r\n\r\n\n204",
        )
        .unwrap();
        assert_eq!((r.body.as_str(), r.retry_after), ("", None));
        let r = split_reply("HTTP/1.1 429 X\r\nRETRY-AFTER: 999999\r\n\r\nx\n429").unwrap();
        assert_eq!(r.retry_after, Some(3600));
        assert!(split_reply("no status").is_err());
        // the config asks curl for the headers
        assert!(
            curl_config("GET", "https://a.test/x", None, None, false)
                .contains("dump-header = \"-\"")
        );
    }

    #[test]
    fn other_address_kinds_use_the_same_rules_with_their_own_name() {
        assert!(Account::parse_as("Wave", "https://wave.test").is_ok());
        assert!(Account::parse_as("Wave", "http://127.0.0.1:9").is_ok());
        let e = Account::parse_as("Wave", "http://wave.test").unwrap_err();
        assert!(e.to_string().starts_with("Wave address"), "{e}");
        let e = Account::parse("http://account.test").unwrap_err();
        assert!(e.to_string().starts_with("account address"), "{e}");
    }
}

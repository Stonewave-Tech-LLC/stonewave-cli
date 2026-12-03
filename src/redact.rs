//! Obvious secrets are blacked out of a log line before the line leaves the server (`stonewave agent-shell logs`).
//!
//! What it catches, by shape and by the word in front of it: bearer tokens, JWT shapes, PEM blocks (also line by line, as a journal splits
//! them), `ssh-…` and `ecdsa-…` keys, well-known token prefixes, long base64 or hex values after words like `key`, `secret` and `token`,
//! values after `password`, `passwd`, `pwd` and `passphrase`, and the password in `scheme://user:password@host`.
//!
//! It is a net, not a guarantee: a secret in a shape nobody thought of passes. That is why the agent reads only the logs of our own service,
//! and why the limits and the audit log stay. Plain text such as `Failed password for root` is left alone: after those words only an
//! explicit `=` or `:` marks a value.

/// What a redacted value is replaced with.
pub const MARK: &str = "[geschwärzt]";
/// What a line of a PEM block is replaced with.
pub const MARK_BLOCK: &str = "[geschwärzt: Schlüsselblock]";

/// Reads lines in order, because a PEM block spans lines.
#[derive(Debug, Default)]
pub struct Redactor {
    in_block: bool,
    /// The previous line was the body of a key block (a bare run of base64 as long as a PEM line): the next short run is its last line.
    after_body: bool,
}

impl Redactor {
    pub fn new() -> Self {
        Self::default()
    }

    /// The line with its secrets replaced, and whether anything was replaced.
    pub fn line(&mut self, line: &str) -> (String, bool) {
        if self.in_block {
            if line.contains("-----END ") {
                self.in_block = false;
            }
            return (MARK_BLOCK.to_owned(), true);
        }
        if let Some(at) = line.find("-----BEGIN ") {
            let rest = &line[at..];
            // a block that ends on the same line (a key written with `\n` in one line) is not open afterwards
            self.in_block = !rest.contains("-----END ");
            let before = line[..at].trim_end();
            let out = if before.is_empty() {
                MARK_BLOCK.to_owned()
            } else {
                format!("{before} {MARK_BLOCK}")
            };
            return (out, true);
        }
        if line.contains("-----END ") {
            // the end of a block whose start was not read (it fell outside what was read)
            return (MARK_BLOCK.to_owned(), true);
        }
        // Body lines of a key block whose BEGIN and END lines were not read (they fell outside the window, or another process wrote
        // between them): a line that ends in a bare run of base64 as long as a PEM line, and the short last line after it.
        let was_body = std::mem::take(&mut self.after_body);
        if let Some(cut) = body_token(line, was_body) {
            self.after_body = line.len() - cut >= PEM_BODY_MIN;
            return (format!("{}{MARK}", &line[..cut]), true);
        }
        let step = url_password(line);
        let step = cookie(&step.0, step.1);
        let (out, words) = words(&step.0);
        (out, step.1 || words)
    }
}

/// The shortest run that counts as a line of a key block (PEM lines are 64 characters, OpenSSH ones 70).
const PEM_BODY_MIN: usize = 60;

/// Strict base64: letters, digits, `+`, `/`, and `=` at the end.
fn strict_base64(w: &str) -> bool {
    let body = w.trim_end_matches('=');
    w.len() - body.len() <= 2
        && !body.is_empty()
        && body
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/'))
}

fn mixed_case_digit(w: &str) -> bool {
    w.chars().any(|c| c.is_ascii_uppercase())
        && w.chars().any(|c| c.is_ascii_lowercase())
        && w.chars().any(|c| c.is_ascii_digit())
}

/// Where the last word of the line starts, when that word is a body line of a key block: a bare run of base64 of at least
/// [`PEM_BODY_MIN`] characters (with upper case, lower case and digits, so a hash or a word does not count), or, right after such a
/// line, a shorter run of at least 4 characters (the last line of the block).
fn body_token(line: &str, after_body: bool) -> Option<usize> {
    let trimmed = line.trim_end();
    let start = trimmed.rfind(char::is_whitespace).map_or(0, |i| i + 1);
    let w = &trimmed[start..];
    if w.starts_with('/') || w.starts_with('.') {
        return None;
    }
    let long = w.len() >= PEM_BODY_MIN && strict_base64(w) && mixed_case_digit(w);
    let upper = w.chars().filter(char::is_ascii_uppercase).count();
    let last = after_body
        && strict_base64(w)
        && ((w.len() >= 8 && upper >= 2 && w.chars().any(|c| c.is_ascii_lowercase()))
            || (w.len() >= 4 && w.ends_with('=')));
    (long || last).then_some(start)
}

/// Convenience for a single line (no block state).
#[cfg(test)]
pub fn line(text: &str) -> String {
    Redactor::new().line(text).0
}

// ---------------------------------------------------------------- the password in a URL

/// `scheme://user:password@host` → `scheme://user:[geschwärzt]@host`.
fn url_password(line: &str) -> (String, bool) {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    let mut hit = false;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace() || c == '"')
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match (authority.rfind('@'), authority.find(':')) {
            (Some(a), Some(c)) if c < a => {
                out.push_str(&authority[..=c]);
                out.push_str(MARK);
                out.push_str(&authority[a..]);
                hit = true;
            }
            _ => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    (out, hit)
}

/// `Cookie: …` and `Set-Cookie: …`: everything after the colon is a secret.
fn cookie(line: &str, hit: bool) -> (String, bool) {
    let lower = line.to_ascii_lowercase();
    for key in ["cookie:", "cookie\":", "cookie=", "cookie\":"] {
        if let Some(at) = lower.find(key) {
            let end = at + key.len();
            return (format!("{} {MARK}", &line[..end]), true);
        }
    }
    (line.to_owned(), hit)
}

// ---------------------------------------------------------------- words

fn is_delim(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '"' | '\''
                | ','
                | ';'
                | '('
                | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | '|'
                | '='
                | ':'
                | '&'
                | '?'
                | '\\'
        )
}

/// Characters of base64, base64url and hex values.
fn is_blob_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '_' | '-' | '=' | '.' | '~' | '%')
}

fn blob(word: &str) -> bool {
    !word.is_empty() && word.chars().all(is_blob_char)
}

fn has_digit_and_letter(word: &str) -> bool {
    word.chars().any(|c| c.is_ascii_digit()) && word.chars().any(|c| c.is_ascii_alphabetic())
}

fn is_jwt(w: &str) -> bool {
    let parts: Vec<&str> = w.split('.').collect();
    w.starts_with("eyJ")
        && w.len() >= 20
        && parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        })
}

/// A word that is a token by its prefix alone.
fn known_prefix(w: &str) -> bool {
    let after = |p: &str| w.strip_prefix(p).map_or(0, str::len);
    after("github_pat_") >= 20
        || ["ghp_", "gho_", "ghu_", "ghs_", "ghr_"]
            .iter()
            .any(|p| after(p) >= 20)
        || ["xoxb-", "xoxp-", "xoxa-", "xoxs-"]
            .iter()
            .any(|p| after(p) >= 15)
        || after("sk-") >= 24
        || (w.len() == 20
            && (w.starts_with("AKIA") || w.starts_with("ASIA"))
            && w.chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()))
        || (w.len() == 39 && w.starts_with("AIza") && blob(w))
}

fn is_key_type(w: &str) -> bool {
    w.starts_with("ssh-")
        || w.starts_with("ecdsa-sha2-")
        || w.starts_with("sk-ssh-")
        || w.starts_with("sk-ecdsa-")
}

/// `password`, `passwd`, `pwd`, `passphrase`, `db_pass`: the value after them is a password.
fn password_word(w: &str) -> bool {
    let l = w.to_ascii_lowercase();
    l.contains("passw") || l == "pwd" || l == "pass" || l.ends_with("_pass") || l.ends_with("_pwd")
}

/// `key`, `secret`, `token`, `api_key`, `client_secret`, `credential`: a long blob after them is a secret.
fn secret_word(w: &str) -> bool {
    let l = w.to_ascii_lowercase();
    ["key", "secret", "token", "credential"]
        .iter()
        .any(|k| l.contains(k))
}

/// What stands between two words, and whether it is a plain gap (spaces and quotes) or has an explicit `=` or `:`.
fn gap(between: &str) -> Option<bool> {
    if between.is_empty() || between.len() > 8 {
        return None;
    }
    if !between
        .chars()
        .all(|c| c.is_whitespace() || matches!(c, '=' | ':' | '"' | '\'' | '\\'))
    {
        return None;
    }
    Some(between.contains('=') || between.contains(':'))
}

/// The word after "the secret is": a password counts unless it is plainly a remark ("password is required"); anything else counts only
/// when it is not an ordinary word (it has a digit or a sign in it), so "the key is missing" stays.
fn sentence_value(subject: &str, value: &str) -> bool {
    if value.len() < 4 || !blob_or_sign(value) {
        return false;
    }
    let l = value.to_ascii_lowercase();
    let remark = [
        "required",
        "empty",
        "wrong",
        "invalid",
        "incorrect",
        "missing",
        "expired",
        "correct",
        "too",
        "not",
        "set",
        "valid",
        "changed",
        "unset",
        "unknown",
        "none",
        "null",
        "ok",
        "true",
        "false",
        "stored",
        "hashed",
    ];
    if remark.contains(&l.as_str()) {
        return false;
    }
    if password_word(subject) {
        return true;
    }
    value.len() >= 6 && value.chars().any(|c| !c.is_ascii_alphabetic())
}

fn blob_or_sign(w: &str) -> bool {
    w.chars().all(|c| !c.is_whitespace() && !c.is_control())
}

/// Wrappers that Rust's `Debug` puts around a value: `password: Some("x")`.
fn wrapper(w: &str) -> bool {
    matches!(w, "Some" | "Secret" | "SecretString" | "Ok" | "Box")
}

/// Replaces the secrets of the words of one line.
fn words(line: &str) -> (String, bool) {
    // alternate pieces: (is_word, text)
    let mut parts: Vec<(bool, String)> = Vec::new();
    for c in line.chars() {
        let word = !is_delim(c);
        match parts.last_mut() {
            Some((w, t)) if *w == word => t.push(c),
            _ => parts.push((word, c.to_string())),
        }
    }
    let n = parts.len();
    let mut hit = vec![false; n];
    // pieces that vanish because they are inside a secret value (a password that holds `:` or `;`)
    let mut gone = vec![false; n];
    let next_word =
        |from: usize, parts: &[(bool, String)]| (from..parts.len()).find(|k| parts[*k].0);
    for i in 0..n {
        if !parts[i].0 {
            continue;
        }
        let w = parts[i].1.clone();
        if is_jwt(&w) || known_prefix(&w) {
            hit[i] = true;
            continue;
        }
        // an AWS secret access key on its own: 40 characters of base64 with all three kinds of character (a git hash has no capitals)
        if w.len() == 40 && !w.starts_with('/') && strict_base64(&w) && mixed_case_digit(&w) {
            hit[i] = true;
            continue;
        }
        // a long run of base64 on its own (the body of a key whose first line is out of the window)
        if w.len() >= 80 && blob(&w) && has_digit_and_letter(&w) {
            hit[i] = true;
            continue;
        }
        let Some(mut j) = next_word(i + 1, &parts) else {
            continue;
        };
        // "the secret is X", "password was X": a sentence, not a `key=value`
        if (password_word(&w) || secret_word(&w))
            && matches!(parts[j].1.to_ascii_lowercase().as_str(), "is" | "was")
            && let Some(j2) = next_word(j + 1, &parts)
            && parts[i + 1..j]
                .iter()
                .all(|p| p.1.chars().all(char::is_whitespace))
            && sentence_value(&w, &parts[j2].1)
        {
            let inner: String = parts[j + 1..j2].iter().map(|p| p.1.as_str()).collect();
            if inner.len() <= 3
                && inner
                    .chars()
                    .all(|c| c.is_whitespace() || c == '"' || c == '\'' || c == ':')
            {
                hit[j2] = true;
                continue;
            }
        }
        let between: String = parts[i + 1..j].iter().map(|p| p.1.as_str()).collect();
        let Some(explicit) = gap(&between) else {
            continue;
        };
        let lower = w.to_ascii_lowercase();
        let prev_lower = (0..i)
            .rev()
            .find(|k| parts[*k].0)
            .map(|k| parts[k].1.to_ascii_lowercase())
            .unwrap_or_default();
        // `Debug` of an option or a secret type: the value is the word after the wrapper
        let mut quote_from = between.clone();
        if (password_word(&w) || secret_word(&w))
            && explicit
            && wrapper(&parts[j].1)
            && let Some(j2) = next_word(j + 1, &parts)
        {
            let inner: String = parts[j + 1..j2].iter().map(|p| p.1.as_str()).collect();
            if inner.len() <= 3 {
                j = j2;
                quote_from = inner;
            }
        }
        let next = parts[j].1.clone();
        let secret = if lower == "bearer" {
            blob(&next)
        } else if matches!(lower.as_str(), "response" | "cnonce") && explicit {
            // the answer of a Digest login is made from the password: it is a secret too
            next.len() >= 16 && blob(&next)
        } else if (lower == "basic" && prev_lower.contains("authorization"))
            || (lower.contains("authorization")
                && explicit
                && !matches!(
                    next.to_ascii_lowercase().as_str(),
                    "bearer" | "basic" | "digest"
                ))
        {
            next.len() >= 8 && blob(&next)
        } else if is_key_type(&w) {
            !explicit && next.len() >= 20 && blob(&next)
        } else if password_word(&w) {
            explicit && !next.is_empty()
        } else if secret_word(&w) {
            let long = if explicit {
                next.len() >= 12
            } else {
                next.len() >= 24 && has_digit_and_letter(&next)
            };
            long && blob(&next)
        } else {
            false
        };
        if !secret {
            continue;
        }
        hit[j] = true;
        // the value goes on until a space, an `&`, or the closing quote: a password may hold `:` `;` `,`
        if password_word(&w) || secret_word(&w) {
            let quote = quote_from.chars().rev().find(|c| matches!(c, '"' | '\''));
            let mut k = j + 1;
            while k < n {
                if !parts[k].0 {
                    let d = &parts[k].1;
                    let ends = match quote {
                        Some(q) => d.contains(q) || d.contains('&'),
                        None => d
                            .chars()
                            .any(|c| c.is_whitespace() || c == '&' || c == '"' || c == '\''),
                    };
                    if ends {
                        break;
                    }
                }
                gone[k] = true;
                k += 1;
            }
            // do not swallow the delimiter that ends the value: if the last gone piece is a delimiter, keep it
            while k > j + 1 && gone[k - 1] && !parts[k - 1].0 {
                gone[k - 1] = false;
                k -= 1;
            }
        }
    }
    let mut out = String::with_capacity(line.len());
    let mut any = false;
    for (i, (_, t)) in parts.iter().enumerate() {
        if gone[i] {
            continue;
        }
        if hit[i] {
            out.push_str(MARK);
            any = true;
        } else {
            out.push_str(t);
        }
    }
    (out, any)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made-up secrets, one per shape. None of them is real.
    const SECRETS: [&str; 14] = [
        "abcDEF123456789xyzTOKEN",
        "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJtYWRlLXVwIn0.c2lnbmF0dXJlLW1hZGUtdXA",
        "AAAAC3NzaC1lZDI1NTE5AAAAIMadeUpMadeUpMadeUpMadeUpMadeUp123",
        "3f9a1c7e5b2d4f60a8c9e1b3d5f70a2c",
        "0123456789abcdef0123456789abcdef",
        "hunter2",
        "s3cr3t!pass",
        "letmein99",
        "pa55w0rd",
        "ghp_madeUpMadeUpMadeUpMadeUp1234",
        "AKIAMADEUPMADEUP1234",
        "xoxb-1234567890-madeupmadeup",
        "Zm9vYmFyYmF6cXV4MTIzNDU2Nzg5MGFiY2RlZg",
        "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7madeupmadeupmadeupmadeup1234567890",
    ];

    fn assert_gone(line_in: &str, secret: &str) {
        let out = line(line_in);
        assert!(!out.contains(secret), "{secret} survived in {out:?}");
        assert!(out.contains(MARK), "no mark in {out:?}");
    }

    #[test]
    fn tokens_keys_and_passwords_in_their_usual_shapes_are_gone() {
        assert_gone("Authorization: Bearer abcDEF123456789xyzTOKEN", SECRETS[0]);
        assert_gone(
            &format!("got token {} from the relay", SECRETS[1]),
            SECRETS[1],
        );
        assert_gone(
            &format!("offered ssh-ed25519 {} for admin", SECRETS[2]),
            SECRETS[2],
        );
        assert_gone(&format!("api_key={}", SECRETS[3]), SECRETS[3]);
        assert_gone(&format!("client secret: {}", SECRETS[4]), SECRETS[4]);
        assert_gone("connect password=hunter2 failed", SECRETS[5]);
        assert_gone("db passwd: s3cr3t!pass", SECRETS[6]);
        assert_gone("login pwd=letmein99", SECRETS[7]);
        assert_gone(r#"{"password":"hunter2","user":"a"}"#, SECRETS[5]);
        assert_gone("opening https://admin:pa55w0rd@db.example/x", SECRETS[8]);
        assert_gone(&format!("push {}", SECRETS[9]), SECRETS[9]);
        assert_gone(&format!("aws {}", SECRETS[10]), SECRETS[10]);
        assert_gone(&format!("slack {}", SECRETS[11]), SECRETS[11]);
        assert_gone(&format!("the key {} was used", SECRETS[12]), SECRETS[12]);
        assert_gone(&format!("Dec 3 host app[1]: {}", SECRETS[13]), SECRETS[13]);
    }

    #[test]
    fn a_pem_block_is_gone_line_by_line_and_the_text_after_it_stays() {
        let mut r = Redactor::new();
        let lines = [
            "Dec 3 x app[1]: before",
            "Dec 3 x app[1]: -----BEGIN OPENSSH PRIVATE KEY-----",
            "Dec 3 x app[1]: b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAABAAAAMadeUp",
            "Dec 3 x app[1]: AAAAMadeUpMadeUp",
            "Dec 3 x app[1]: -----END OPENSSH PRIVATE KEY-----",
            "Dec 3 x app[1]: after",
        ];
        let out: Vec<String> = lines.iter().map(|l| r.line(l).0).collect();
        let joined = out.join("\n");
        assert!(!joined.contains("b3BlbnNz") && !joined.contains("MadeUp"));
        assert!(!joined.contains("BEGIN") && !joined.contains("END OPENSSH"));
        assert_eq!(out[0], lines[0]);
        assert_eq!(out[5], lines[5]);
        assert_eq!(
            out.iter().filter(|l| l.contains("Schlüsselblock")).count(),
            4
        );
        // a block that ends on the same line leaves nothing open
        let mut r = Redactor::new();
        let (a, _) = r.line("k=-----BEGIN PRIVATE KEY-----MadeUp-----END PRIVATE KEY-----");
        assert!(!a.contains("MadeUp"));
        assert_eq!(r.line("next line").0, "next line");
    }

    #[test]
    fn ordinary_log_text_is_left_alone() {
        for l in [
            "Dec  3 10:00:01 host sshd[12]: Failed password for root from 10.0.0.1 port 22 ssh2",
            "Accepted publickey for stonewave-agent from 127.0.0.1 ECDSA-CERT SHA256:AbCdEfGhIjKlMnOpQrStUvWxYz0123456789abcdef",
            "stonewaved: relay connected, 12 frames, key rotated",
            "Started Stonewave daemon (only connects outbound, executes nothing).",
            "keyboard layout changed",
            "token expired",
            "disk /dev/sda1 is 91% full",
            "the key file /etc/stonewave/ssh/ssh_host_ed25519_key is in place",
        ] {
            let (out, hit) = Redactor::new().line(l);
            assert_eq!(out, l);
            assert!(!hit, "{l}");
        }
    }

    #[test]
    fn every_made_up_secret_is_gone_from_a_mixed_batch() {
        let batch = [
            "a: Bearer abcDEF123456789xyzTOKEN end",
            "b: eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJtYWRlLXVwIn0.c2lnbmF0dXJlLW1hZGUtdXA",
            "c: ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIMadeUpMadeUpMadeUpMadeUpMadeUp123",
            "d: api-key: 3f9a1c7e5b2d4f60a8c9e1b3d5f70a2c",
            "e: secret=0123456789abcdef0123456789abcdef",
            "f: password=hunter2",
            "g: passwd: s3cr3t!pass",
            "h: pwd=letmein99",
            "i: url=https://u:pa55w0rd@h/",
            "j: ghp_madeUpMadeUpMadeUpMadeUp1234",
            "k: AKIAMADEUPMADEUP1234",
            "l: xoxb-1234567890-madeupmadeup",
        ];
        let mut r = Redactor::new();
        let out: String = batch.iter().map(|l| r.line(l).0 + "\n").collect();
        for s in SECRETS.iter().take(12) {
            assert!(!out.contains(s), "{s} survived in\n{out}");
        }
    }

    #[test]
    fn the_shapes_a_review_found_are_gone() {
        let cases: [(&str, &[&str]); 14] = [
            (
                r#"{\"password\":\"hunter2xyz\",\"user\":\"a\"}"#,
                &["hunter2xyz"],
            ),
            (
                r#"{"password":"p:a;s,s w0rd","user":"a"}"#,
                &["p:a", "a;s", "s w0rd", "w0rd"],
            ),
            (
                "Authorization: Basic dXNlcjpwYXNzd29yZA==",
                &["dXNlcjpwYXNzd29yZA"],
            ),
            ("Authorization: abcdefgh12345678", &["abcdefgh12345678"]),
            (
                "Cookie: session=abc123def456; theme=dark",
                &["abc123def456", "theme=dark"],
            ),
            ("Set-Cookie: sid=zzTop99secret; Path=/", &["zzTop99secret"]),
            (
                "GET /x?access_token=AbCd%2FeFgH%2B12345678&x=1",
                &["AbCd%2FeFgH"],
            ),
            ("req password=P%40ss%3Aw0rd&user=a", &["P%40ss"]),
            (
                r#"cfg { user: "a", password: Some("hunter2xyz") }"#,
                &["hunter2xyz"],
            ),
            ("login password=a:b;c d", &["a:b;c"]),
            ("pwd=top:secret;more&x=1", &["top:secret", "more"]),
            ("Authorization: Bearer ab", &[" ab"]),
            ("token: Secret(\"abcdefghijkl1234\")", &["abcdefghijkl1234"]),
            (
                r#"{"command":"api_key=0123456789abcdef0123456789abcdef"}"#,
                &["0123456789abcdef"],
            ),
        ];
        for (input, gone) in cases {
            let out = line(input);
            for g in gone {
                assert!(
                    !out.contains(g),
                    "{g:?} survived in {out:?} (from {input:?})"
                );
            }
            assert!(out.contains(MARK), "{out:?}");
        }
        // what comes after the value stays
        assert!(
            line("password=a:b;c d next").ends_with("d next")
                || line("password=a:b;c d next").contains("next")
        );
        assert!(line("pwd=top&x=1").contains("&x=1"));
        // a block whose start is not there
        assert_eq!(
            Redactor::new().line("x: -----END PRIVATE KEY-----").0,
            MARK_BLOCK
        );
    }

    #[test]
    fn the_gaps_of_the_last_review_are_closed() {
        // 1. PEM body lines inside a block whose BEGIN and END were not read
        let l1 = "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC7madeUpMadeUp12";
        let l2 = "q7Zr0madeUpMadeUpMadeUpMadeUpMadeUpMadeUpMadeUpMadeUpMadeUpMad1AB";
        let l3 = "Zm9vbWFkZXVwcw==";
        assert!(l1.len() >= PEM_BODY_MIN && l2.len() >= PEM_BODY_MIN);
        let mut r = Redactor::new();
        let out: Vec<String> = [
            "Dec 3 x app[1]: before",
            &format!("Dec 3 x app[1]: {l1}"),
            &format!("Dec 3 x app[1]: {l2}"),
            &format!("Dec 3 x app[1]: {l3}"),
            "Dec 3 x app[1]: after",
        ]
        .iter()
        .map(|l| r.line(l).0)
        .collect();
        let joined = out.join("\n");
        for s in [&l1[..20], &l2[..20], l3] {
            assert!(!joined.contains(s), "{s} survived in {joined}");
        }
        assert_eq!(out[0], "Dec 3 x app[1]: before");
        assert_eq!(out[4], "Dec 3 x app[1]: after");
        // 2. AWS keys: both prefixes, and the 40 character secret on its own and after a word
        let secret = "wJalrXUtnFEMI/K7MDENG/bPxRfiCYMADEUPKEY1";
        assert_eq!(secret.len(), 40);
        for (input, gone) in [
            ("aws ASIAMADEUPMADEUP1234 used", "ASIAMADEUPMADEUP1234"),
            ("aws AKIAMADEUPMADEUP1234 used", "AKIAMADEUPMADEUP1234"),
            (&format!("creds {secret} loaded"), secret),
            (&format!("aws_secret_access_key={secret}"), secret),
        ] {
            assert_gone(input, gone);
        }
        // a git hash and a path stay
        for ok in [
            "commit 0123456789abcdef0123456789abcdef01234567 merged",
            "open /usr/local/share/stonewave/some/long/path/name/file.txt",
        ] {
            assert_eq!(line(ok), ok);
        }
        // 3. "the secret is X"
        assert_gone(
            "the client secret is zX9-madeup-Qq7 for now",
            "zX9-madeup-Qq7",
        );
        assert_gone("the password is hunter2x, sorry", "hunter2x");
        for ok in [
            "the password is required",
            "the key is missing",
            "the token is expired",
            "the secret is not set",
        ] {
            assert_eq!(line(ok), ok);
        }
        // 4. Digest response
        let digest = r#"Authorization: Digest username="a", realm="r", nonce="n0nce", response="6629fae49393a05397450978507c4ef1", cnonce="abcdef0123456789""#;
        let out = line(digest);
        assert!(
            !out.contains("6629fae49393a053") && !out.contains("abcdef0123456789"),
            "{out}"
        );
    }
}

//! The catalogue of named server operations: the single source of truth for what `stonewave agent-shell` knows.
//!
//! Every operation is a fixed word (or two), optionally followed by one `id` and the word `dry-run`. Nothing the caller writes is ever
//! free text: an `id` has to have a strict shape, has to appear in the current `server services` discovery and, for operations that change
//! something, has to be on the admin's allow list. `stonewave actions --json` publishes this table as `server_operations`
//! (see `docs/json.md`), so no other system has to keep a second copy.
//!
//! This module only describes and reads. Whether an operation runs in this build is decided by the executor (see `agent_shell`).

use serde_json::{Value, json};

/// The schema name of the `server_operations` list in `stonewave actions --json`.
pub const SCHEMA: &str = "stonewave.server_operations/1";

/// Where the admin's allow list lives: root-owned, nobody else may write it. Format: see [`AllowList::parse`].
pub const ALLOW_LIST_FILE: &str = "/etc/stonewave/allowed-operations";

/// What an operation may do, in the order of weight.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Reads only.
    Read,
    /// Changes something that can be undone; allowed per service by the admin.
    Internal,
    /// Always needs a person's approval.
    Critical,
    /// Takes rights away or restores an earlier state.
    Lowers,
}

impl Class {
    pub fn id(self) -> &'static str {
        match self {
            Class::Read => "read",
            Class::Internal => "internal",
            Class::Critical => "critical",
            Class::Lowers => "lowers",
        }
    }
}

/// All classes, for the JSON.
pub const CLASSES: [Class; 4] = [Class::Read, Class::Internal, Class::Critical, Class::Lowers];

/// The argument an operation takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arg {
    /// No argument at all.
    None,
    /// One service `id` as `stonewave server services` names it. It must be in the current discovery; `allow_list` also asks for the
    /// admin's allow list.
    Service { allow_list: bool },
}

/// One entry of the catalogue.
#[derive(Debug, PartialEq, Eq)]
pub struct Operation {
    /// The fixed words, one or two, single spaces.
    pub name: &'static str,
    pub class: Class,
    /// Only a person may start it (never an agent on its own).
    pub human_only: bool,
    pub arg: Arg,
    /// The certificate principals that are all needed. `<id>` stands for the argument. Empty: no role needed.
    pub principals: &'static [&'static str],
    /// The schema of the answer.
    pub result: &'static str,
    /// Whether a trailing `dry-run` is understood.
    pub dry_run: bool,
    /// One fixed sentence for `dry-run`; `<id>` stands for the argument.
    pub effect: &'static str,
    /// An operation from before the catalogue: it answers first and writes its audit line after (see `agent_shell`), and takes no `dry-run`.
    pub classic: bool,
}

/// The table. New entries go here and nowhere else.
pub const OPERATIONS: &[Operation] = &[
    Operation {
        name: "health",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &[],
        result: "stonewave.health/1",
        dry_run: false,
        effect: "report the health of this server",
        classic: true,
    },
    Operation {
        name: "services",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &[],
        result: "stonewave.services/1",
        dry_run: false,
        effect: "list what runs on this server",
        classic: true,
    },
    Operation {
        name: "logs",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &["sw.logs"],
        result: "stonewave.logs/1",
        dry_run: false,
        effect: "return the logs of our own service",
        classic: true,
    },
    Operation {
        name: "logs errors",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &["sw.logs"],
        result: "stonewave.logs/1",
        dry_run: false,
        effect: "return the errors in the logs of our own service",
        classic: true,
    },
    Operation {
        name: "service.status",
        class: Class::Read,
        human_only: false,
        arg: Arg::Service { allow_list: false },
        principals: &["sw.read"],
        result: "stonewave.service_status/1",
        dry_run: true,
        effect: "report the state, restarts and ports of service <id>",
        classic: false,
    },
    Operation {
        name: "service.restart",
        class: Class::Internal,
        human_only: false,
        arg: Arg::Service { allow_list: true },
        principals: &["sw.restart@<id>"],
        result: "stonewave.service_restart/1",
        dry_run: true,
        effect: "restart the units of service <id>",
        classic: false,
    },
    Operation {
        name: "deploy.status",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &["sw.read"],
        result: "stonewave.deploy_status/1",
        dry_run: true,
        effect: "report the state of the deploy layer",
        classic: false,
    },
    Operation {
        name: "deploy.plan",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &["sw.read"],
        result: "stonewave.deploy_plan/1",
        dry_run: true,
        effect: "show what a deploy would change",
        classic: false,
    },
    Operation {
        name: "deploy.deploy",
        class: Class::Internal,
        human_only: false,
        arg: Arg::Service { allow_list: true },
        principals: &["sw.deploy@<id>"],
        result: "stonewave.deploy_result/1",
        dry_run: true,
        effect: "deploy service <id> to the staging target",
        classic: false,
    },
    Operation {
        name: "deploy.rollback",
        class: Class::Lowers,
        human_only: false,
        arg: Arg::Service { allow_list: false },
        principals: &["sw.rollback@<id>"],
        result: "stonewave.deploy_result/1",
        dry_run: true,
        effect: "roll service <id> back to the previous deployed version",
        classic: false,
    },
    Operation {
        name: "mail.status",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &["sw.read"],
        result: "stonewave.mail_status/1",
        dry_run: true,
        effect: "report the state of the mail server",
        classic: false,
    },
    Operation {
        name: "mail.domains",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &["sw.read"],
        result: "stonewave.mail_domains/1",
        dry_run: true,
        effect: "list the domains the mail server handles",
        classic: false,
    },
    Operation {
        name: "mail.dns.expected",
        class: Class::Read,
        human_only: false,
        arg: Arg::None,
        principals: &["sw.read"],
        result: "stonewave.mail_dns_expected/1",
        dry_run: true,
        effect: "list the DNS records the mail server expects",
        classic: false,
    },
];

impl Operation {
    /// The principals this call needs, with `<id>` filled in.
    pub fn required(&self, id: Option<&str>) -> Vec<String> {
        self.principals
            .iter()
            .map(|p| p.replace("<id>", id.unwrap_or("")))
            .collect()
    }

    /// The sentence `dry-run` answers with.
    pub fn would(&self, id: Option<&str>) -> String {
        self.effect.replace("<id>", id.unwrap_or(""))
    }

    /// Whether the call needs the admin's allow list.
    pub fn needs_allow_list(&self) -> bool {
        matches!(self.arg, Arg::Service { allow_list: true })
    }
}

/// A strictly read call.
#[derive(Debug, PartialEq, Eq)]
pub struct Call {
    pub op: &'static Operation,
    pub id: Option<String>,
    pub dry_run: bool,
}

/// The shape of an `id`: what `server services` produces (`systemd:caddy.service`, `container:app-1`, `kamal:app:web:staging`) and nothing
/// more. At most 100 characters, starts with a letter or digit, then letters, digits and `. _ : - @` (`@` for templated units such as `systemd:postgresql@16-main.service`); no `..`, no `@@`.
pub fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s != "dry-run"
        && s.len() <= 100
        && s.starts_with(|c: char| c.is_ascii_alphanumeric())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-' | '@'))
        && !s.contains("..")
        && !s.contains("@@")
}

/// Reads the line strictly against the catalogue: single spaces only, the fixed words, the arguments the entry has, an optional trailing
/// `dry-run`. Anything else is refused with a sentence.
pub fn parse(asked: &str) -> Result<Call, String> {
    let line = asked.trim();
    let words: Vec<&str> = line.split(' ').collect();
    // the longest name that fits wins (`logs errors` before `logs`)
    let found = OPERATIONS
        .iter()
        .filter(|o| {
            let n: Vec<&str> = o.name.split(' ').collect();
            words.len() >= n.len() && words[..n.len()] == n[..]
        })
        .max_by_key(|o| o.name.len());
    let Some(op) = found else {
        return Err(unknown());
    };
    let mut rest: Vec<&str> = words[op.name.split(' ').count()..].to_vec();
    if op.classic {
        if !rest.is_empty() {
            return Err(if op.name.starts_with("logs") {
                "logs takes no service, no path and no option: only `logs` and `logs errors` exist"
                    .to_owned()
            } else {
                format!("`{}` takes no argument: send exactly the word", op.name)
            });
        }
        return Ok(Call {
            op,
            id: None,
            dry_run: false,
        });
    }
    let mut dry_run = false;
    if op.dry_run && rest.last() == Some(&"dry-run") {
        dry_run = true;
        rest.pop();
    }
    let id = match op.arg {
        Arg::None => {
            if !rest.is_empty() {
                return Err(format!(
                    "`{}` takes no argument (only a trailing `dry-run` is understood)",
                    op.name
                ));
            }
            None
        }
        Arg::Service { .. } => match rest.as_slice() {
            [id] if valid_id(id) => Some((*id).to_owned()),
            [_] => return Err(format!("`{}`: the service id has a wrong shape", op.name)),
            [] => {
                return Err(format!(
                    "`{}` needs one service id from `services`",
                    op.name
                ));
            }
            _ => {
                return Err(format!(
                    "`{}` takes exactly one service id (and an optional trailing `dry-run`)",
                    op.name
                ));
            }
        },
    };
    Ok(Call { op, id, dry_run })
}

fn unknown() -> String {
    let names: Vec<String> = OPERATIONS.iter().map(|o| format!("`{}`", o.name)).collect();
    format!(
        "operation not available (this build knows {})",
        names.join(", ")
    )
}

/// What the admin allowed per service: lines `<operation> <id>` in [`ALLOW_LIST_FILE`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct AllowList(Vec<(String, String)>);

impl AllowList {
    /// Empty lines and lines starting with `#` are skipped. A line has to be exactly two words (an operation of the catalogue that takes
    /// the allow list, and a valid id); every other line is ignored, so a broken file allows less, never more.
    pub fn parse(text: &str) -> AllowList {
        let mut out = Vec::new();
        for line in text.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let w: Vec<&str> = line.split_whitespace().collect();
            if let [op, id] = w.as_slice() {
                let known = OPERATIONS
                    .iter()
                    .any(|o| o.name == *op && o.needs_allow_list());
                if known && valid_id(id) {
                    out.push(((*op).to_owned(), (*id).to_owned()));
                }
            }
        }
        AllowList(out)
    }

    pub fn allows(&self, op: &str, id: &str) -> bool {
        self.0.iter().any(|(o, i)| o == op && i == id)
    }

    /// The file, read with the same checks as the principals file (root-owned, not a link, not writable by others). Missing or odd: empty.
    pub fn read() -> AllowList {
        AllowList::read_from(ALLOW_LIST_FILE, false)
    }

    /// Like [`AllowList::read`] for another path (the tests); `user_too` also accepts a file of the current user.
    pub fn read_from(path: &str, user_too: bool) -> AllowList {
        crate::agent_shell::read_trusted_file(path, user_too)
            .map(|t| AllowList::parse(&t))
            .unwrap_or_default()
    }
}

/// The catalogue as the `server_operations` object of `stonewave actions --json`.
pub fn to_json() -> Value {
    let ops: Vec<Value> = OPERATIONS
        .iter()
        .map(|o| {
            let args: Vec<Value> = match o.arg {
                Arg::None => Vec::new(),
                Arg::Service { allow_list } => vec![json!({
                    "name": "id",
                    "kind": "service_id",
                    "must_be_discovered": true,
                    "must_be_allow_listed": allow_list,
                })],
            };
            json!({
                "name": o.name,
                "class": o.class.id(),
                "human_only": o.human_only,
                "args": args,
                "principals": o.principals,
                "supports_dry_run": o.dry_run,
                "result_schema": o.result,
                "runs_in_this_build": crate::agent_shell::runs_in_this_build(o),
            })
        })
        .collect();
    json!({
        "schema": SCHEMA,
        "classes": CLASSES.iter().map(|c| c.id()).collect::<Vec<_>>(),
        "operations": ops,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_fixed_words_and_results_are_versioned() {
        let mut seen = std::collections::BTreeSet::new();
        for o in OPERATIONS {
            assert!(seen.insert(o.name), "{} twice", o.name);
            assert!(
                o.name
                    .split(' ')
                    .all(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase() || c == '.')),
                "{}",
                o.name
            );
            assert!(o.result.starts_with("stonewave."), "{}", o.name);
            assert!(
                o.result
                    .rsplit_once('/')
                    .is_some_and(|(_, v)| v.parse::<u32>().is_ok())
            );
            // `<id>` only where there is an id
            let has_id = !matches!(o.arg, Arg::None);
            for p in o.principals {
                assert_eq!(p.contains("<id>"), has_id && p.contains('@'), "{}", o.name);
            }
            assert_eq!(o.effect.contains("<id>"), has_id, "{}", o.name);
        }
    }

    #[test]
    fn the_first_entries_are_all_there_with_their_classes() {
        let want = [
            ("services", Class::Read),
            ("service.status", Class::Read),
            ("service.restart", Class::Internal),
            ("deploy.status", Class::Read),
            ("deploy.plan", Class::Read),
            ("deploy.deploy", Class::Internal),
            ("deploy.rollback", Class::Lowers),
            ("mail.status", Class::Read),
            ("mail.domains", Class::Read),
            ("mail.dns.expected", Class::Read),
            ("health", Class::Read),
            ("logs", Class::Read),
            ("logs errors", Class::Read),
        ];
        assert_eq!(OPERATIONS.len(), want.len());
        for (name, class) in want {
            let o = OPERATIONS.iter().find(|o| o.name == name).expect(name);
            assert_eq!(o.class, class, "{name}");
        }
        // the layer is called `deploy`
        assert!(OPERATIONS.iter().any(|o| o.name.starts_with("deploy.")));
    }

    #[test]
    fn ids_have_a_strict_shape() {
        assert!(!valid_id("dry-run"));
        for good in [
            "app-1",
            "systemd:caddy.service",
            "container:app-1",
            "kamal:app:web:staging",
            "a",
        ] {
            assert!(valid_id(good), "{good}");
        }
        for bad in [
            "",
            "-x",
            ".x",
            ":x",
            "a b",
            "a;b",
            "a|b",
            "a&b",
            "a$b",
            "a`b`",
            "a/b",
            "../x",
            "a..b",
            "/etc/passwd",
            "a\nb",
            "a\tb",
            "ä",
            "a*",
            "a'b",
            "a\"b",
            "a>b",
            &"a".repeat(101),
        ] {
            assert!(!valid_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn every_operation_parses_with_good_args() {
        for o in OPERATIONS {
            let base = match o.arg {
                Arg::None => o.name.to_owned(),
                Arg::Service { .. } => format!("{} systemd:caddy.service", o.name),
            };
            let c = parse(&base).unwrap_or_else(|e| panic!("{base}: {e}"));
            assert_eq!(c.op.name, o.name);
            assert!(!c.dry_run);
            assert_eq!(c.id.is_some(), !matches!(o.arg, Arg::None));
            let dry = format!("{base} dry-run");
            if o.dry_run {
                let c = parse(&dry).unwrap_or_else(|e| panic!("{dry}: {e}"));
                assert!(c.dry_run && c.op.name == o.name);
            } else {
                assert!(parse(&dry).is_err(), "{dry}");
            }
        }
        // spaces around the line are trimmed, as before
        assert_eq!(parse("  mail.status  ").unwrap().op.name, "mail.status");
    }

    #[test]
    fn every_operation_refuses_bad_args() {
        for o in OPERATIONS {
            let name = o.name;
            let mut bad: Vec<String> = vec![
                // (`{name} extra` is a well formed id for the operations that take one: the discovery refuses it, see agent_shell)
                if matches!(o.arg, Arg::None) {
                    format!("{name} extra")
                } else {
                    format!("{name} extra extra")
                },
                format!("{name} extra extra"),
                format!("{name}; id"),
                format!("{name} && id"),
                format!("{name} | sh"),
                format!("{name} `id`"),
                format!("{name} $(id)"),
                format!("{name}\nid"),
                format!("{name}\tid"),
                format!("{name}  extra"),
                format!("{name} /etc/shadow"),
                format!("{name} ../../etc"),
                format!("{name} --all"),
                format!("{name} dry-run dry-run"),
                format!("{name} dry-run extra"),
                name.to_uppercase(),
                format!("sudo {name}"),
            ];
            if matches!(o.arg, Arg::Service { .. }) {
                bad.extend([
                    name.to_owned(),
                    format!("{name} dry-run"),
                    format!("{name} app-1 app-2"),
                    format!("{name} app-1;id"),
                    format!("{name} app-1 && id"),
                    format!("{name} $(id)"),
                    format!("{name} /etc/shadow"),
                    format!("{name} ../app-1"),
                    format!("{name} app-1 -f"),
                    format!("{name} app-1  dry-run"),
                    format!("{name} app-1 dry-run now"),
                    format!("{name} app-1\ndry-run"),
                    format!("{name} 'app-1'"),
                    format!("{name} dry-run app-1"),
                ]);
            }
            for b in bad {
                assert!(parse(&b).is_err(), "{b:?} was accepted");
            }
        }
        for b in [
            "",
            " ",
            "ls",
            "rm -rf /",
            "service",
            "service.",
            "deploy",
            "mail",
            "health;id",
            "mail.dns",
        ] {
            assert!(parse(b).is_err(), "{b:?}");
        }
    }

    #[test]
    fn the_refusal_names_the_known_words() {
        let why = parse("nope").unwrap_err();
        for o in OPERATIONS {
            assert!(why.contains(&format!("`{}`", o.name)), "{why}");
        }
    }

    #[test]
    fn principals_are_filled_with_the_id() {
        let c = parse("service.restart app-1").unwrap();
        assert_eq!(c.op.required(c.id.as_deref()), ["sw.restart@app-1"]);
        let c = parse("deploy.deploy app-1").unwrap();
        assert_eq!(c.op.required(c.id.as_deref()), ["sw.deploy@app-1"]);
        let c = parse("deploy.rollback app-1").unwrap();
        assert_eq!(c.op.required(c.id.as_deref()), ["sw.rollback@app-1"]);
        let c = parse("logs").unwrap();
        assert_eq!(c.op.required(None), ["sw.logs"]);
        assert!(parse("health").unwrap().op.required(None).is_empty());
        assert_eq!(c.op.would(None), "return the logs of our own service");
    }

    #[test]
    fn the_allow_list_is_read_strictly() {
        let l = AllowList::parse(
            "# made up\n\nservice.restart app-1\n  deploy.deploy   app-2  \nservice.restart\nservice.restart app-1 extra\n\
             service.status app-1\nservice.restart a;b\nunknown.op app-1\nservice.restart app-3 # note\n",
        );
        assert!(l.allows("service.restart", "app-1"));
        assert!(l.allows("deploy.deploy", "app-2"));
        // not an operation that takes the list, bad shape, too many words: ignored
        assert!(!l.allows("service.status", "app-1"));
        assert!(!l.allows("service.restart", "a;b"));
        assert!(!l.allows("service.restart", "app-3"));
        assert!(!l.allows("deploy.deploy", "app-1"));
        assert!(!l.allows("service.restart", "app-2"));
        assert_eq!(AllowList::parse(""), AllowList::default());
    }

    #[test]
    fn the_json_has_the_documented_keys() {
        let v = to_json();
        assert_eq!(v["schema"], SCHEMA);
        assert_eq!(
            v["classes"],
            json!(["read", "internal", "critical", "lowers"])
        );
        let ops = v["operations"].as_array().unwrap();
        assert_eq!(ops.len(), OPERATIONS.len());
        for j in ops {
            let mut keys: Vec<&str> = j.as_object().unwrap().keys().map(String::as_str).collect();
            keys.sort_unstable();
            assert_eq!(
                keys,
                [
                    "args",
                    "class",
                    "human_only",
                    "name",
                    "principals",
                    "result_schema",
                    "runs_in_this_build",
                    "supports_dry_run"
                ]
            );
            for a in j["args"].as_array().unwrap() {
                let mut k: Vec<&str> = a.as_object().unwrap().keys().map(String::as_str).collect();
                k.sort_unstable();
                assert_eq!(
                    k,
                    ["kind", "must_be_allow_listed", "must_be_discovered", "name"]
                );
            }
        }
        let restart = ops.iter().find(|j| j["name"] == "service.restart").unwrap();
        assert_eq!(restart["class"], "internal");
        assert_eq!(restart["args"][0]["must_be_allow_listed"], true);
        assert_eq!(restart["principals"], json!(["sw.restart@<id>"]));
        assert_eq!(restart["runs_in_this_build"], false);
        let health = ops.iter().find(|j| j["name"] == "health").unwrap();
        assert_eq!(health["runs_in_this_build"], true);
    }

    #[test]
    fn templated_ids_are_accepted_but_not_a_leading_or_double_at() {
        for good in [
            "systemd:postgresql@16-main.service",
            "systemd:a@b.service",
            "container:a@b",
        ] {
            assert!(valid_id(good), "{good}");
            let c = parse(&format!("service.restart {good}")).unwrap();
            assert_eq!(c.id.as_deref(), Some(good));
            // the principal is the plain text, matched by `==` only
            assert_eq!(
                c.op.required(c.id.as_deref()),
                [format!("sw.restart@{good}")]
            );
        }
        for bad in [
            "@a",
            "a@@b",
            "systemd:a@@b.service",
            "@",
            "a@@",
            "a@/b",
            "a@ b",
        ] {
            assert!(!valid_id(bad), "{bad}");
            assert!(parse(&format!("service.status {bad}")).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_allow_list_file_is_read_with_its_checks() {
        let dir = std::env::temp_dir().join(format!("sw-allow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("allowed-operations");
        let path = file.to_str().unwrap();
        // missing: nothing is allowed
        assert_eq!(AllowList::read_from(path, true), AllowList::default());
        std::fs::write(
            &file,
            "# Example Co\n\nservice.restart app-1\nservice.restart\nbad line here\nservice.restart a;b\ndeploy.deploy systemd:a@b.service\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let l = AllowList::read_from(path, true);
        assert!(l.allows("service.restart", "app-1"));
        assert!(l.allows("deploy.deploy", "systemd:a@b.service"));
        assert!(!l.allows("service.restart", "a;b"));
        assert!(!l.allows("service.restart", "Example"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // writable by others: not read at all
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o666)).unwrap();
            assert_eq!(AllowList::read_from(path, true), AllowList::default());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

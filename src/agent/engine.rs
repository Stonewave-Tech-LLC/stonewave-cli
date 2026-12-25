//! The coding agents Wave can be connected to, and how each one learns about Wave.
//!
//! The key is never part of a registration: Claude Code and Grok get the header `Authorization: Bearer ${WAVE_AGENT_KEY}` with the
//! variable name spelled out (they fill it in from their environment), Codex gets `bearer_token_env_var = "WAVE_AGENT_KEY"`.
//! `stonewave agent run -- <engine>` sets the variable for that one process.

use std::path::PathBuf;

use super::codex;
use super::dirs::Dirs;
use super::exec::Exec;
use super::key::scrub;
use crate::lang::Lang;

/// The name of the server entry in every engine.
pub const SERVER_NAME: &str = "wave";
/// The variable the engines read the key from.
pub const KEY_VAR: &str = "WAVE_AGENT_KEY";
/// Literally this text goes into the engine's configuration; nothing expands it here.
pub const HEADER: &str = "Authorization: Bearer ${WAVE_AGENT_KEY}";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    ClaudeCode,
    Codex,
    Grok,
    Other,
}

pub const ALL: [Engine; 4] = [
    Engine::ClaudeCode,
    Engine::Codex,
    Engine::Grok,
    Engine::Other,
];

impl Engine {
    pub fn parse(s: &str) -> Option<Engine> {
        match s {
            "claude-code" | "claude" => Some(Engine::ClaudeCode),
            "codex" => Some(Engine::Codex),
            "grok" => Some(Engine::Grok),
            "other" => Some(Engine::Other),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Engine::ClaudeCode => "claude-code",
            Engine::Codex => "codex",
            Engine::Grok => "grok",
            Engine::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Engine::ClaudeCode => "Claude Code",
            Engine::Codex => "Codex",
            Engine::Grok => "Grok Build",
            Engine::Other => "another agent",
        }
    }

    /// The name in the reader's language: only `other` has a word of its own.
    pub fn label_in(self, lang: Lang) -> &'static str {
        match self {
            Engine::Other => lang.pick("ein anderer Agent", "another agent"),
            e => e.label(),
        }
    }

    /// [`Engine::label_in`] as the object of a German sentence ("ich richte einen anderen Agenten ein").
    pub fn label_acc(self, lang: Lang) -> &'static str {
        match self {
            Engine::Other => lang.pick("einen anderen Agenten", "another agent"),
            e => e.label(),
        }
    }

    /// The program on the PATH; none for `other`.
    pub fn program(self) -> Option<&'static str> {
        match self {
            Engine::ClaudeCode => Some("claude"),
            Engine::Codex => Some("codex"),
            Engine::Grok => Some("grok"),
            Engine::Other => None,
        }
    }
}

/// Engines whose program is on the PATH.
pub fn detect(exec: &dyn Exec) -> Vec<Engine> {
    ALL.iter()
        .copied()
        .filter(|e| e.program().is_some_and(|p| exec.which(p).is_some()))
        .collect()
}

/// The program of an engine, or what is missing. `other` needs none.
pub fn locate(engine: Engine, exec: &dyn Exec, lang: Lang) -> Result<Option<PathBuf>, String> {
    match engine.program() {
        None => Ok(None),
        Some(p) => exec.which(p).map(Some).ok_or_else(|| {
            lang.pick(
                format!(
                    "`{p}` wurde in deinem PATH nicht gefunden, darum lässt sich {} nicht einrichten. Installiere es (oder öffne eine Shell, in der es läuft) und starte noch einmal, oder nimm `--engine other`.",
                    engine.label()
                ),
                format!(
                    "`{p}` was not found on your PATH, so {} cannot be set up. Install it (or open a shell where it works) and run this again, or use `--engine other`.",
                    engine.label()
                ),
            )
        }),
    }
}

fn strings(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

/// The arguments that add the server (Claude Code, Grok). None for the other engines.
pub fn add_args(engine: Engine, mcp_url: &str) -> Option<Vec<String>> {
    match engine {
        Engine::ClaudeCode => Some(strings(&[
            "mcp",
            "add",
            "--transport",
            "http",
            "--scope",
            "user",
            SERVER_NAME,
            mcp_url,
            "--header",
            HEADER,
        ])),
        Engine::Grok => Some(strings(&[
            "mcp",
            "add",
            "--transport",
            "http",
            "-H",
            HEADER,
            SERVER_NAME,
            mcp_url,
        ])),
        Engine::Codex | Engine::Other => None,
    }
}

pub fn remove_args(engine: Engine) -> Option<Vec<String>> {
    match engine {
        Engine::ClaudeCode => Some(strings(&["mcp", "remove", SERVER_NAME, "--scope", "user"])),
        Engine::Grok => Some(strings(&["mcp", "remove", SERVER_NAME])),
        Engine::Codex | Engine::Other => None,
    }
}

/// What a registration did.
#[derive(Debug, PartialEq, Eq)]
pub enum Registered {
    Added,
    /// There was a `wave` entry, it was removed first.
    Replaced,
    /// Nothing is written for this engine (`other`).
    NothingToWrite,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RegisterError {
    /// A `wave` server that is not ours is in the way (Codex).
    Foreign(PathBuf),
    /// The `wave` entry belongs to this connected agent, which uses another Wave address.
    OtherWave(String),
    Failed(String),
}

fn failed(msg: impl AsRef<str>) -> RegisterError {
    RegisterError::Failed(scrub(msg.as_ref()))
}

/// Tells the engine about Wave. `program` is where the engine's program is (not used for Codex and `other`). `keep` names another agent
/// whose `wave` entry may be there although none was found: then nothing is removed to make room.
pub fn register(
    engine: Engine,
    exec: &dyn Exec,
    program: Option<&std::path::Path>,
    mcp_url: &str,
    dirs: &Dirs,
    keep: Option<&str>,
    lang: Lang,
) -> Result<Registered, RegisterError> {
    match engine {
        Engine::Other => Ok(Registered::NothingToWrite),
        Engine::Codex => {
            let cfg = dirs.codex_config();
            match codex::install(&cfg, mcp_url) {
                Ok(codex::Done::Replaced) => Ok(Registered::Replaced),
                Ok(_) => Ok(Registered::Added),
                Err(codex::FileError::Problem(codex::Problem::Foreign)) => {
                    Err(RegisterError::Foreign(cfg))
                }
                Err(codex::FileError::Problem(codex::Problem::Damaged)) => Err(failed(lang.pick(
                    format!(
                        "In {} fehlt zu einer stonewave-Markierung (Anfang oder Ende) die andere. Bring die Markierungszeilen in Ordnung oder lösche sie und starte noch einmal.",
                        cfg.display()
                    ),
                    format!(
                        "{} has a stonewave begin or end marker without its partner; fix or remove the marker lines and run this again",
                        cfg.display()
                    ),
                ))),
                Err(codex::FileError::Io(e)) => Err(failed(format!("{}: {e}", cfg.display()))),
            }
        }
        Engine::ClaudeCode | Engine::Grok => {
            let program = program
                .ok_or_else(|| {
                    failed(lang.pick(
                        "Wo das Programm des Agenten liegt, ist nicht bekannt",
                        "the program of the engine is not known",
                    ))
                })?
                .to_string_lossy()
                .into_owned();
            let add = add_args(engine, mcp_url).expect("this engine has an add command");
            let cannot_run = |e: &dyn std::fmt::Display| {
                failed(lang.pick(
                    format!("{} lässt sich nicht starten: {e}", engine.name()),
                    format!("cannot run {}: {e}", engine.name()),
                ))
            };
            let first = exec.run(&program, &add).map_err(|e| cannot_run(&e))?;
            if first.ok {
                return Ok(Registered::Added);
            }
            if let Some(other) = keep {
                return Err(failed(lang.pick(
                    format!(
                        "`{} mcp add` ist fehlgeschlagen: {}. Ein vorhandener Eintrag `wave` wurde nicht entfernt, weil der Agent {other} einen für eine andere Wave-Adresse eingerichtet hat",
                        engine.program().unwrap_or("engine"),
                        first.problem()
                    ),
                    format!(
                        "`{} mcp add` failed: {}. No existing `wave` entry was removed, because agent {other} set one up for another Wave address",
                        engine.program().unwrap_or("engine"),
                        first.problem()
                    ),
                )));
            }
            // Claude Code refuses a name that is taken. Removing a `wave` entry only works when there is one.
            let rm = remove_args(engine).expect("this engine has a remove command");
            let removed = exec.run(&program, &rm).map(|o| o.ok).unwrap_or(false);
            if !removed {
                return Err(failed(lang.pick(
                    format!(
                        "`{} mcp add` ist fehlgeschlagen: {}",
                        engine.program().unwrap_or("engine"),
                        first.problem()
                    ),
                    format!(
                        "`{} mcp add` failed: {}",
                        engine.program().unwrap_or("engine"),
                        first.problem()
                    ),
                )));
            }
            let second = exec.run(&program, &add).map_err(|e| cannot_run(&e))?;
            if second.ok {
                Ok(Registered::Replaced)
            } else {
                Err(failed(lang.pick(
                    format!(
                        "`{} mcp add` ist fehlgeschlagen, nachdem der alte Eintrag `wave` entfernt war: {}",
                        engine.program().unwrap_or("engine"),
                        second.problem()
                    ),
                    format!(
                        "`{} mcp add` failed after removing the old `wave` entry: {}",
                        engine.program().unwrap_or("engine"),
                        second.problem()
                    ),
                )))
            }
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Unregistered {
    Removed,
    NotThere,
}

/// Removes the `wave` entry this CLI made.
pub fn unregister(
    engine: Engine,
    exec: &dyn Exec,
    program: Option<&std::path::Path>,
    dirs: &Dirs,
) -> Result<Unregistered, String> {
    match engine {
        Engine::Other => Ok(Unregistered::NotThere),
        Engine::Codex => match codex::uninstall(&dirs.codex_config()) {
            Ok(true) => Ok(Unregistered::Removed),
            Ok(false) => Ok(Unregistered::NotThere),
            Err(codex::FileError::Problem(_)) => Err(format!(
                "{} has a damaged stonewave block; remove the marker lines by hand",
                dirs.codex_config().display()
            )),
            Err(codex::FileError::Io(e)) => Err(e),
        },
        Engine::ClaudeCode | Engine::Grok => {
            let program = program
                .ok_or_else(|| {
                    format!(
                        "`{}` was not found on your PATH, so its `wave` entry cannot be removed",
                        engine.program().unwrap_or("engine")
                    )
                })?
                .to_string_lossy()
                .into_owned();
            let rm = remove_args(engine).expect("this engine has a remove command");
            let out = exec
                .run(&program, &rm)
                .map_err(|e| scrub(&format!("cannot run {}: {e}", engine.name())))?;
            if out.ok {
                Ok(Unregistered::Removed)
            } else {
                // `remove` of a missing entry fails too; that is not a problem for us
                let p = out.problem();
                if p.to_lowercase().contains("no mcp server")
                    || p.to_lowercase().contains("not found")
                    || p.to_lowercase().contains("no server")
                {
                    Ok(Unregistered::NotThere)
                } else {
                    Err(scrub(&p))
                }
            }
        }
    }
}

/// The `wave` entry of an engine, as far as its own file says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// There is none.
    Absent,
    /// There is one, with this address.
    At(String),
    /// There is one, but no address can be read from it.
    Unreadable,
    /// The file cannot be found, read or understood: there may be one.
    Unknown,
}

/// Read from the engine's own files, without starting it (it could connect somewhere).
pub fn entry(engine: Engine, dirs: &Dirs) -> Entry {
    match engine {
        Engine::Other => Entry::Unknown,
        Engine::Codex => match std::fs::read_to_string(dirs.codex_config()) {
            Ok(t) => toml_entry(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Entry::Absent,
            Err(_) => Entry::Unknown,
        },
        Engine::ClaudeCode => claude_entry(dirs).unwrap_or(Entry::Unknown),
        Engine::Grok => {
            std::fs::read_to_string(dirs.grok_config()).map_or(Entry::Unknown, |t| toml_entry(&t))
        }
    }
}

fn claude_entry(dirs: &Dirs) -> Option<Entry> {
    let t = std::fs::read_to_string(dirs.claude_config()?).ok()?;
    let v: serde_json::Value = serde_json::from_str(&t).ok()?;
    let Some(wave) = v.get("mcpServers").and_then(|m| m.get(SERVER_NAME)) else {
        return Some(Entry::Absent);
    };
    Some(match wave.get("url").and_then(|u| u.as_str()) {
        // Claude Code fills `${...}` in itself: what it then is cannot be told here
        Some(u) if !u.contains("${") => Entry::At(u.to_owned()),
        _ => Entry::Unreadable,
    })
}

/// The `wave` server in the TOML of Codex or Grok, read line by line (no TOML library).
fn toml_entry(text: &str) -> Entry {
    fn segments(s: &str) -> Vec<String> {
        s.split('.')
            .map(|p| p.trim().trim_matches(['"', '\'']).to_owned())
            .collect()
    }
    // where `wave` stands in the path of a server: `mcp_servers.wave`, `mcp.servers.wave`
    fn wave_at(path: &[String]) -> Option<usize> {
        if !path.first()?.starts_with("mcp") {
            return None;
        }
        match path.get(1)?.as_str() {
            SERVER_NAME => Some(1),
            "servers" => path.get(2).filter(|p| *p == SERVER_NAME).map(|_| 2),
            _ => None,
        }
    }
    let mut table: Vec<String> = Vec::new();
    let mut there = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('#') {
            continue;
        }
        if let Some(head) = line.strip_prefix('[') {
            table = segments(head.trim_start_matches('[').split(']').next().unwrap_or(""));
            there |= wave_at(&table).is_some();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let mut path = table.clone();
        path.extend(segments(key));
        let value = value.trim();
        let Some(at) = wave_at(&path) else {
            // `mcp_servers = { wave = { ... } }`
            there |=
                path[0].starts_with("mcp") && value.starts_with('{') && value.contains(SERVER_NAME);
            continue;
        };
        there = true;
        if path[at + 1..] == ["url"] {
            let quoted = value
                .chars()
                .next()
                .filter(|q| matches!(q, '"' | '\''))
                .and_then(|q| value[1..].split(q).next());
            if let Some(url) = quoted.filter(|u| !u.contains(['\\', '$'])) {
                return Entry::At(url.to_owned());
            }
        }
    }
    if there {
        Entry::Unreadable
    } else {
        Entry::Absent
    }
}

/// The same MCP address, give or take how it is written.
pub fn same_address(a: &str, b: &str) -> bool {
    let plain = |s: &str| s.trim().trim_end_matches('/').to_ascii_lowercase();
    plain(a) == plain(b)
}

#[cfg(test)]
mod tests {
    use super::super::exec::fake::{Fake, failed as fail_out};
    use super::super::key::testdir::TempDir;
    use super::*;

    const URL: &str = "https://wave.test/mcp";

    #[test]
    fn the_object_form_is_grammatical_german() {
        assert_eq!(Engine::Other.label_acc(Lang::De), "einen anderen Agenten");
        assert_eq!(Engine::Other.label_acc(Lang::En), "another agent");
        assert_eq!(Engine::Codex.label_acc(Lang::De), Engine::Codex.label());
    }

    #[test]
    fn engine_names_round_trip() {
        for e in ALL {
            assert_eq!(Engine::parse(e.name()), Some(e));
        }
        assert_eq!(Engine::parse("claude"), Some(Engine::ClaudeCode));
        assert_eq!(Engine::parse("cursor"), None);
    }

    #[test]
    fn claude_and_grok_arguments_are_exact_and_hold_no_key() {
        let c = add_args(Engine::ClaudeCode, URL).unwrap();
        assert_eq!(
            c,
            [
                "mcp",
                "add",
                "--transport",
                "http",
                "--scope",
                "user",
                "wave",
                "https://wave.test/mcp",
                "--header",
                "Authorization: Bearer ${WAVE_AGENT_KEY}"
            ]
        );
        let g = add_args(Engine::Grok, URL).unwrap();
        assert_eq!(
            g,
            [
                "mcp",
                "add",
                "--transport",
                "http",
                "-H",
                "Authorization: Bearer ${WAVE_AGENT_KEY}",
                "wave",
                "https://wave.test/mcp"
            ]
        );
        assert_eq!(
            remove_args(Engine::ClaudeCode).unwrap(),
            ["mcp", "remove", "wave", "--scope", "user"]
        );
        assert_eq!(
            remove_args(Engine::Grok).unwrap(),
            ["mcp", "remove", "wave"]
        );
        assert!(add_args(Engine::Codex, URL).is_none());
        assert!(c.iter().chain(&g).all(|a| !a.contains("wak_")));
    }

    #[test]
    fn register_runs_one_add_per_engine_through_the_runner() {
        let t = TempDir::new("reg");
        let dirs = Dirs::under(t.path());
        for engine in [Engine::ClaudeCode, Engine::Grok] {
            let fake = Fake::new(&[engine.program().unwrap()]);
            let program = locate(engine, &fake, Lang::En).unwrap();
            let r = register(
                engine,
                &fake,
                program.as_deref(),
                URL,
                &dirs,
                None,
                Lang::En,
            )
            .unwrap();
            assert_eq!(r, Registered::Added);
            let lines = fake.lines();
            assert_eq!(lines.len(), 1, "{lines:?}");
            let p = engine.program().unwrap();
            assert!(
                lines[0].starts_with(&format!("/fake/bin/{p} mcp add --transport http")),
                "{lines:?}"
            );
            assert!(
                lines[0].contains("Bearer ${WAVE_AGENT_KEY}"),
                "literal, not expanded: {lines:?}"
            );
        }
    }

    #[test]
    fn an_existing_entry_is_removed_first_and_said() {
        let t = TempDir::new("reg2");
        let dirs = Dirs::under(t.path());
        let fake = Fake::new(&["claude"]).with(|_, args| {
            // the first add fails (name taken), everything else works
            if args.first().map(String::as_str) == Some("mcp")
                && args.get(1).map(String::as_str) == Some("add")
            {
                static FIRST: std::sync::atomic::AtomicBool =
                    std::sync::atomic::AtomicBool::new(true);
                if FIRST.swap(false, std::sync::atomic::Ordering::SeqCst) {
                    return Some(fail_out("MCP server wave already exists in user config"));
                }
            }
            None
        });
        let program = locate(Engine::ClaudeCode, &fake, Lang::En).unwrap();
        let r = register(
            Engine::ClaudeCode,
            &fake,
            program.as_deref(),
            URL,
            &dirs,
            None,
            Lang::En,
        )
        .unwrap();
        assert_eq!(r, Registered::Replaced);
        let lines = fake.lines();
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(
            lines[1].ends_with("mcp remove wave --scope user"),
            "{lines:?}"
        );
        assert!(lines[2].contains("mcp add"));
    }

    #[test]
    fn a_failing_add_with_nothing_to_remove_reports_the_reason() {
        let t = TempDir::new("reg3");
        let dirs = Dirs::under(t.path());
        let fake = Fake::new(&["grok"]).with(|_, _| Some(fail_out("boom wak_secretsecretsecret")));
        let program = locate(Engine::Grok, &fake, Lang::En).unwrap();
        let e = register(
            Engine::Grok,
            &fake,
            program.as_deref(),
            URL,
            &dirs,
            None,
            Lang::En,
        )
        .unwrap_err();
        let RegisterError::Failed(m) = e else {
            panic!("{e:?}")
        };
        assert!(m.contains("boom"), "{m}");
        assert!(!m.contains("secretsecret"), "{m}");
    }

    #[test]
    fn missing_program_is_said_before_anything_is_written() {
        let fake = Fake::new(&[]);
        let e = locate(Engine::Grok, &fake, Lang::En).unwrap_err();
        assert!(e.contains("`grok` was not found"), "{e}");
        assert_eq!(locate(Engine::Other, &fake, Lang::En), Ok(None));
        assert!(detect(&fake).is_empty());
        let fake = Fake::new(&["codex", "grok"]);
        assert_eq!(detect(&fake), vec![Engine::Codex, Engine::Grok]);
    }

    #[test]
    fn codex_goes_through_the_file_and_foreign_tables_stop_the_step() {
        let t = TempDir::new("reg4");
        let dirs = Dirs::under(t.path());
        let fake = Fake::new(&[]);
        assert_eq!(
            register(Engine::Codex, &fake, None, URL, &dirs, None, Lang::En).unwrap(),
            Registered::Added
        );
        assert!(fake.lines().is_empty());
        assert!(codex::has_block(
            &std::fs::read_to_string(dirs.codex_config()).unwrap()
        ));
        assert_eq!(entry(Engine::Codex, &dirs), Entry::At(URL.into()));
        assert_eq!(
            unregister(Engine::Codex, &fake, None, &dirs).unwrap(),
            Unregistered::Removed
        );
        assert_eq!(entry(Engine::Codex, &dirs), Entry::Absent);
        std::fs::write(dirs.codex_config(), "[mcp_servers.wave]\nurl = \"x\"\n").unwrap();
        assert!(matches!(
            register(Engine::Codex, &fake, None, URL, &dirs, None, Lang::En),
            Err(RegisterError::Foreign(_))
        ));
    }

    #[test]
    fn unregister_uses_the_remove_commands_and_tolerates_a_missing_entry() {
        let t = TempDir::new("unreg");
        let dirs = Dirs::under(t.path());
        let fake = Fake::new(&["claude"]);
        let program = locate(Engine::ClaudeCode, &fake, Lang::En).unwrap();
        assert_eq!(
            unregister(Engine::ClaudeCode, &fake, program.as_deref(), &dirs).unwrap(),
            Unregistered::Removed
        );
        assert_eq!(
            fake.lines(),
            vec!["/fake/bin/claude mcp remove wave --scope user"]
        );
        let fake = Fake::new(&["grok"]).with(|_, _| Some(fail_out("No MCP server named wave")));
        let program = locate(Engine::Grok, &fake, Lang::En).unwrap();
        assert_eq!(
            unregister(Engine::Grok, &fake, program.as_deref(), &dirs).unwrap(),
            Unregistered::NotThere
        );
        let fake = Fake::new(&["grok"]).with(|_, _| Some(fail_out("permission denied")));
        assert!(unregister(Engine::Grok, &fake, program.as_deref(), &dirs).is_err());
    }

    #[test]
    fn the_entry_and_its_address_are_read_from_the_engine_files_only() {
        let t = TempDir::new("present");
        let mut dirs = Dirs::under(t.path());
        let claude = |dirs: &Dirs, text: &str| {
            std::fs::write(dirs.claude_config().unwrap(), text).unwrap();
            entry(Engine::ClaudeCode, dirs)
        };
        assert_eq!(entry(Engine::ClaudeCode, &dirs), Entry::Unknown);
        std::fs::create_dir_all(&dirs.home).unwrap();
        let with_url = r#"{"mcpServers":{"wave":{"type":"http","url":"https://wave.test/mcp"}}}"#;
        assert_eq!(claude(&dirs, with_url), Entry::At(URL.into()));
        for no_address in [
            r#"{"mcpServers":{"wave":{"type":"http"}}}"#,
            r#"{"mcpServers":{"wave":{"url":"${WAVE_URL}/mcp"}}}"#,
        ] {
            assert_eq!(claude(&dirs, no_address), Entry::Unreadable);
        }
        assert_eq!(claude(&dirs, r#"{"mcpServers":{}}"#), Entry::Absent);
        assert_eq!(claude(&dirs, "half a fi"), Entry::Unknown);
        assert_eq!(entry(Engine::Other, &dirs), Entry::Unknown);

        // with CLAUDE_CONFIG_DIR the file is in that folder; the one at home says nothing any more
        claude(&dirs, r#"{"mcpServers":{}}"#);
        let folder = t.path().join("claude-folder");
        std::fs::create_dir_all(&folder).unwrap();
        (dirs.claude_home, dirs.claude_config_dir) = (folder.clone(), Some(folder.clone()));
        assert_eq!(dirs.claude_config(), Some(folder.join(".claude.json")));
        assert_eq!(entry(Engine::ClaudeCode, &dirs), Entry::Unknown);
        assert_eq!(claude(&dirs, with_url), Entry::At(URL.into()));
        std::fs::write(folder.join(".config.json"), r#"{"mcpServers":{}}"#).unwrap();
        assert_eq!(entry(Engine::ClaudeCode, &dirs), Entry::Absent);
        dirs.claude_config_dir = Some("not/absolute".into());
        assert_eq!(entry(Engine::ClaudeCode, &dirs), Entry::Unknown);
    }

    #[test]
    fn the_address_is_found_in_the_forms_toml_has() {
        let at = |url: &str| Entry::At(url.to_owned());
        for (text, found) in [
            ("", Entry::Absent),
            (
                "[mcp_servers.wavefront]\nurl = \"u\"\n[mcp_servers.other.wave]\nurl = \"v\"\n",
                Entry::Absent,
            ),
            ("# [mcp_servers.wave]\n# url = \"u\"\n", Entry::Absent),
            (
                "[mcp_servers.wave]\nbearer_token_env_var = \"K\"\nurl = \"u\" # here\n",
                at("u"),
            ),
            ("[ mcp_servers . \"wave\" ]\r\nurl='u'\r\n", at("u")),
            ("[mcp.servers.wave]\nurl = \"u\"\n", at("u")),
            ("mcp_servers.wave.url = \"u\"\n", at("u")),
            ("[mcp_servers]\nwave.url = \"u\"\n", at("u")),
            ("[mcp_servers.wave]\n", Entry::Unreadable),
            (
                "[mcp_servers.wave]\ncommand = \"x\"\n[mcp_servers.other]\nurl = \"v\"\n",
                Entry::Unreadable,
            ),
            (
                "[mcp_servers.wave.headers]\nurl = \"v\"\n",
                Entry::Unreadable,
            ),
            (
                "mcp_servers = { wave = { url = \"u\" } }\n",
                Entry::Unreadable,
            ),
        ] {
            assert_eq!(toml_entry(text), found, "{text}");
        }
        assert!(same_address(
            "https://Wave.test/mcp/",
            "https://wave.test/mcp"
        ));
        assert!(!same_address(
            "https://wave.test/mcp",
            "https://wave.other.test/mcp"
        ));
    }
}

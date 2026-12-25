//! The wake service ("station"): a small background program that asks Wave what was addressed to the agent and writes one line per
//! new thing to a log file. A running session follows that file and wakes up on each line.
//!
//! - the script `fleet-watch.mjs` is part of this program (`include_str!`) and needs Node 18 or newer
//! - it runs under the current user, never as root: systemd `--user` (Linux), a LaunchAgent (macOS), a scheduled task at logon (Windows)
//! - its output goes to `~/.local/state/wave/<agent>.wake.log` (Windows `%LOCALAPPDATA%\wave`), 0600, cut to the last 1000 lines
//!   whenever the service is installed again
//! - the key is not in any service file: the script reads it from the key file named by `WAVE_AGENT_KEY_FILE`
//!
//! The text of each service file comes from a pure function (tested on every OS); installing goes through [`Exec`].

use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::dirs::{Dirs, Os, text};
use super::exec::Exec;
use super::key::{Acl, atomic_write, ensure_private_dir, plain_path, scrub};
use super::state::ServiceRec;
use super::winproc;
use crate::lang::Lang;

pub const SCRIPT: &str = include_str!("../../assets/fleet-watch.mjs");
pub const MIN_NODE_MAJOR: u32 = 18;
pub const LOG_LINES: usize = 1000;
/// The most of an old log that is looked at when it is cut.
const LOG_READ_MAX: u64 = 8 * 1024 * 1024;

pub fn unit_name(agent: &str) -> String {
    format!("stonewave-wave-{agent}.service")
}

pub fn launchd_label(agent: &str) -> String {
    format!("tech.stonewave.wave.{agent}")
}

pub fn task_name(agent: &str) -> String {
    format!("StonewaveWave-{agent}")
}

/// What a service needs to know.
pub struct Unit<'a> {
    pub agent: &'a str,
    pub node: &'a str,
    pub script: &'a str,
    pub mcp_url: &'a str,
    pub key_file: &'a str,
    pub log: &'a str,
}

// ------------------------------------------------------------------ systemd

/// A word of an `ExecStart=` line: double quotes, `\` and `"` escaped, `%` (specifiers) and `$` (variables) doubled.
pub fn systemd_exec_word(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '%' => o.push_str("%%"),
            '$' => o.push_str("$$"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// A whole `Environment=` assignment in double quotes (no variable expansion happens in there, only `%` specifiers).
pub fn systemd_env(name: &str, value: &str) -> String {
    let mut o = String::from("\"");
    for c in format!("{name}={value}").chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '%' => o.push_str("%%"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// A path after `append:`: no quoting exists there, only `%` is doubled.
fn systemd_path(s: &str) -> String {
    s.replace('%', "%%")
}

pub fn systemd_unit(u: &Unit<'_>) -> String {
    format!(
        "[Unit]\n\
Description=Stonewave wake service for the Wave agent {agent}\n\
After=network-online.target\n\
Wants=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
Restart=always\n\
RestartSec=20\n\
Environment={url}\n\
Environment={keyfile}\n\
ExecStart={node} {script} --session {session}\n\
StandardOutput=append:{log}\n\
StandardError=append:{log}\n\
\n\
[Install]\n\
WantedBy=default.target\n",
        agent = u.agent,
        url = systemd_env("WAVE_MCP_URL", u.mcp_url),
        keyfile = systemd_env("WAVE_AGENT_KEY_FILE", u.key_file),
        node = systemd_exec_word(u.node),
        script = systemd_exec_word(u.script),
        session = systemd_exec_word(u.agent),
        log = systemd_path(u.log),
    )
}

// ------------------------------------------------------------------ launchd

pub fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            c => o.push(c),
        }
    }
    o
}

pub fn launchd_plist(u: &Unit<'_>) -> String {
    let s = |v: &str| format!("<string>{}</string>", xml_escape(v));
    let mut p = String::new();
    p.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    p.push_str("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n");
    p.push_str("<plist version=\"1.0\">\n<dict>\n");
    p.push_str(&format!(
        "  <key>Label</key>\n  {}\n",
        s(&launchd_label(u.agent))
    ));
    p.push_str("  <key>ProgramArguments</key>\n  <array>\n");
    for a in [u.node, u.script, "--session", u.agent] {
        p.push_str(&format!("    {}\n", s(a)));
    }
    p.push_str("  </array>\n");
    p.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
    p.push_str(&format!(
        "    <key>WAVE_MCP_URL</key>\n    {}\n",
        s(u.mcp_url)
    ));
    p.push_str(&format!(
        "    <key>WAVE_AGENT_KEY_FILE</key>\n    {}\n",
        s(u.key_file)
    ));
    p.push_str("  </dict>\n");
    p.push_str("  <key>RunAtLoad</key>\n  <true/>\n");
    p.push_str("  <key>KeepAlive</key>\n  <true/>\n");
    p.push_str("  <key>ThrottleInterval</key>\n  <integer>20</integer>\n");
    p.push_str(&format!("  <key>StandardOutPath</key>\n  {}\n", s(u.log)));
    p.push_str(&format!("  <key>StandardErrorPath</key>\n  {}\n", s(u.log)));
    p.push_str("</dict>\n</plist>\n");
    p
}

// ------------------------------------------------------------------ Windows

/// The task definition: at logon of this user, with the rights of this user, no time limit, PowerShell with a hidden window.
/// `schtasks /Create /SC ONLOGON` needs an elevated shell, a task made from a definition like this one does not.
pub fn windows_task_xml(user: &str, wrapper: &str) -> String {
    let user = xml_escape(user);
    let arguments = xml_escape(&winproc::task_arguments(wrapper));
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n\
<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n\
  <Triggers>\r\n    <LogonTrigger>\r\n      <Enabled>true</Enabled>\r\n      <UserId>{user}</UserId>\r\n    </LogonTrigger>\r\n  </Triggers>\r\n\
  <Principals>\r\n    <Principal id=\"Author\">\r\n      <UserId>{user}</UserId>\r\n      <LogonType>InteractiveToken</LogonType>\r\n      <RunLevel>LeastPrivilege</RunLevel>\r\n    </Principal>\r\n  </Principals>\r\n\
  <Settings>\r\n    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n    <StartWhenAvailable>true</StartWhenAvailable>\r\n    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n    <Enabled>true</Enabled>\r\n  </Settings>\r\n\
  <Actions Context=\"Author\">\r\n    <Exec>\r\n      <Command>powershell.exe</Command>\r\n      <Arguments>{arguments}</Arguments>\r\n    </Exec>\r\n  </Actions>\r\n\
</Task>\r\n"
    )
}

/// What `schtasks /XML` reads: UTF-16 little endian with a byte order mark.
pub fn utf16le_with_bom(s: &str) -> Vec<u8> {
    let mut b = vec![0xFF, 0xFE];
    for u in s.encode_utf16() {
        b.extend_from_slice(&u.to_le_bytes());
    }
    b
}

pub fn schtasks_create_args(task: &str, xml_file: &str) -> Vec<String> {
    vec![
        "/Create".into(),
        "/TN".into(),
        task.into(),
        "/XML".into(),
        xml_file.into(),
        "/F".into(),
    ]
}

// ------------------------------------------------------------------ reading a definition back

/// What the definition of a wake service (unit, plist, wrapper) says it starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// The program it starts (Node.js), by its full path.
    pub program: PathBuf,
    /// The folders of a PATH the definition sets itself; empty when it sets none.
    pub path: Vec<PathBuf>,
}

/// Reads a definition of the kind this program writes. `None`: it does not say which program it starts.
pub fn definition(kind: &str, text: &str) -> Option<Definition> {
    let (program, path, separator) = match kind {
        "systemd" => {
            let program =
                systemd_first_word(text.lines().find_map(|l| l.strip_prefix("ExecStart="))?);
            let path = text.lines().find_map(|l| {
                let v = l.strip_prefix("Environment=")?.trim();
                v.trim_start_matches('"')
                    .strip_prefix("PATH=")
                    .map(|p| p.trim_end_matches('"').to_owned())
            });
            (program, path, ':')
        }
        "launchd" => {
            let string_after = |mark: &str| {
                let rest = text.split_once(mark)?.1;
                let v = rest.split_once("<string>")?.1.split_once("</string>")?.0;
                Some(xml_unescape(v))
            };
            (
                string_after("<key>ProgramArguments</key>")?,
                string_after("<key>PATH</key>"),
                ':',
            )
        }
        "schtasks" => {
            let value = |name: &str| {
                let v = text
                    .lines()
                    .find_map(|l| l.trim_start_matches('\u{feff}').trim().strip_prefix(name))?;
                Some(v.strip_prefix('\'')?.strip_suffix('\'')?.replace("''", "'"))
            };
            (value("$node = ")?, value("$env:PATH = "), ';')
        }
        _ => return None,
    };
    let program = PathBuf::from(program);
    program.has_root().then(|| Definition {
        program,
        path: path
            .iter()
            .flat_map(|p| p.split(separator))
            .map(PathBuf::from)
            .filter(|p| p.has_root())
            .collect(),
    })
}

/// The first word of an `ExecStart=` line, the way [`systemd_exec_word`] writes it.
fn systemd_first_word(line: &str) -> String {
    let line = line.trim();
    let word = match line.strip_prefix('"') {
        Some(quoted) => {
            let mut word = String::new();
            let mut chars = quoted.chars();
            while let Some(c) = chars.next() {
                match c {
                    '"' => break,
                    '\\' => word.extend(chars.next()),
                    c => word.push(c),
                }
            }
            word
        }
        None => line.split_whitespace().next().unwrap_or("").to_owned(),
    };
    word.replace("%%", "%").replace("$$", "$")
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

// ------------------------------------------------------------------ helpers

/// `v18.19.0` -> 18.
pub fn node_major(version_output: &str) -> Option<u32> {
    version_output
        .trim()
        .strip_prefix('v')?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// The last `keep` lines, or None when the text is not longer than that.
pub fn trim_lines(text: &str, keep: usize) -> Option<String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    if lines.len() <= keep {
        return None;
    }
    Some(lines[lines.len() - keep..].concat())
}

/// The command that follows the log, for a person to copy (or a session to put into a monitor).
pub fn follow_command(os: Os, log: &str) -> String {
    if os == Os::Windows {
        format!(
            "Get-Content -Wait -Tail 0 -LiteralPath {}",
            winproc::ps_quote(log)
        )
    } else {
        format!("tail -n 0 -F '{}'", log.replace('\'', "'\\''"))
    }
}

/// Node 18 or newer: its absolute path, or why not.
pub fn find_node(exec: &dyn Exec, lang: Lang) -> Result<PathBuf, String> {
    let path = exec.which("node").ok_or_else(|| {
        lang.pick(
            "Node.js (Version 18 oder neuer) wurde in deinem PATH nicht gefunden",
            "Node.js (version 18 or newer) was not found on your PATH",
        )
        .to_owned()
    })?;
    let out = exec
        .run(&text(&path), &["--version".to_owned()])
        .map_err(|e| {
            lang.pick(
                format!("node lässt sich nicht starten: {}", scrub(&e.to_string())),
                format!("cannot run node: {}", scrub(&e.to_string())),
            )
        })?;
    match node_major(&out.stdout) {
        Some(m) if m >= MIN_NODE_MAJOR => Ok(path),
        Some(m) => Err(lang.pick(
            format!("Node.js {m} ist zu alt (nötig ist Version 18 oder neuer)"),
            format!("Node.js {m} is too old (version 18 or newer is needed)"),
        )),
        None => Err(lang
            .pick(
                "Welche Version von Node.js das ist, ließ sich nicht feststellen",
                "could not tell which version of Node.js this is",
            )
            .to_owned()),
    }
}

fn uid() -> u32 {
    #[cfg(unix)]
    {
        // SAFETY: getuid has no arguments and cannot fail.
        unsafe { libc::getuid() }
    }
    #[cfg(not(unix))]
    {
        0
    }
}

// ------------------------------------------------------------------ files

/// Makes the wake log (private, appendable) and cuts it to the last [`LOG_LINES`] lines.
pub fn prepare_log(dirs: &Dirs, agent: &str, acl: &Acl<'_>) -> io::Result<PathBuf> {
    ensure_private_dir(&dirs.state, acl)?;
    let log = dirs.wake_log(agent);
    {
        let mut o = fs::OpenOptions::new();
        o.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            o.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        o.open(&log)?.flush()?;
    }
    let len = fs::metadata(&log)?.len();
    let bytes = if len > LOG_READ_MAX {
        let mut f = fs::File::open(&log)?;
        f.seek(SeekFrom::Start(len - LOG_READ_MAX))?;
        let mut b = Vec::new();
        f.read_to_end(&mut b)?;
        b
    } else {
        fs::read(&log)?
    };
    let body = String::from_utf8_lossy(&bytes).into_owned();
    // a cut in the middle of a line leaves a partial first line: drop it
    let body = if len > LOG_READ_MAX {
        body.split_once('\n')
            .map_or(String::new(), |x| x.1.to_owned())
    } else {
        body
    };
    let trimmed = trim_lines(&body, LOG_LINES);
    if let Some(new) = trimmed {
        atomic_write(&log, new.as_bytes(), 0o600)?;
    } else if len > LOG_READ_MAX {
        atomic_write(&log, body.as_bytes(), 0o600)?;
    }
    Ok(log)
}

// ------------------------------------------------------------------ can the service read?

/// How much of the end of the wake log is searched for the reason.
const LOG_TAIL: u64 = 64 * 1024;

/// Where the wake script of an agent keeps what it told (`defaultStatePath` in `fleet-watch.mjs`; both sides pin the same example).
pub fn watch_state_file(home: &Path, mcp_url: &str, agent_id: &str) -> PathBuf {
    let sum = Sha256::digest(format!("{mcp_url}|{}", agent_id.to_ascii_lowercase()));
    let name: String = sum[..8].iter().map(|b| format!("{b:02x}")).collect();
    home.join(".fleet-watch").join(format!("{name}.json"))
}

/// `Some` when the last ask of the wake service for the inbox failed: the script then keeps `outage` in its state file and clears it
/// when Wave answers again. The reason is the newest such line of the log, when there is one.
pub fn inbox_outage(state_file: &Path, log: Option<&Path>) -> Option<Option<String>> {
    let state: serde_json::Value = serde_json::from_slice(&fs::read(state_file).ok()?).ok()?;
    (state["outage"].as_bool() == Some(true)).then(|| log.and_then(last_inbox_error))
}

fn last_inbox_error(log: &Path) -> Option<String> {
    let mut f = fs::File::open(log).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(LOG_TAIL))).ok()?;
    let mut bytes = Vec::new();
    f.take(LOG_TAIL).read_to_end(&mut bytes).ok()?;
    String::from_utf8_lossy(&bytes).lines().rev().find_map(|l| {
        // only the whole line the script writes: a line with an entry from Wave carries `|` and never matches
        let why = l
            .strip_prefix("fleet: cannot read the inbox: ")?
            .strip_suffix(". Trying again; no news until it works.")?;
        (why.chars().count() <= 80 && !why.contains('|') && !why.chars().any(char::is_control))
            .then(|| scrub(why))
    })
}

pub fn write_script(dirs: &Dirs) -> io::Result<PathBuf> {
    let p = dirs.wake_script();
    atomic_write(&p, SCRIPT.as_bytes(), 0o644)?;
    Ok(p)
}

/// The result of installing: what was written (always recorded) and what went wrong, if anything.
pub struct Installed {
    pub rec: ServiceRec,
    pub problem: Option<String>,
    /// Things worth telling (a stale process id that was left alone).
    pub notes: Vec<String>,
}

pub struct Request<'a> {
    pub agent: &'a str,
    pub mcp_url: &'a str,
    pub node: &'a Path,
    pub dirs: &'a Dirs,
    pub exec: &'a dyn Exec,
    /// The language of what is reported.
    pub lang: Lang,
}

pub(crate) fn run_ok(
    exec: &dyn Exec,
    program: &str,
    args: &[&str],
    lang: Lang,
) -> Result<(), String> {
    let args: Vec<String> = args.iter().map(|s| (*s).to_owned()).collect();
    match exec.run(program, &args) {
        Ok(o) if o.ok => Ok(()),
        Ok(o) => Err(lang.pick(
            format!(
                "`{program} {}` ist fehlgeschlagen: {}",
                args.join(" "),
                scrub(&o.problem())
            ),
            format!(
                "`{program} {}` failed: {}",
                args.join(" "),
                scrub(&o.problem())
            ),
        )),
        Err(e) => Err(lang.pick(
            format!(
                "{program} lässt sich nicht starten: {}",
                scrub(&e.to_string())
            ),
            format!("cannot run {program}: {}", scrub(&e.to_string())),
        )),
    }
}

/// Writes the script and the service file(s) and starts the service. The key file must exist already (the script reads it).
pub fn install(r: &Request<'_>, acl: &Acl<'_>) -> Installed {
    let mut rec = ServiceRec {
        kind: String::new(),
        name: String::new(),
        files: Vec::new(),
    };
    let mut notes = Vec::new();
    let result = install_inner(r, acl, &mut rec, &mut notes);
    Installed {
        rec,
        problem: result.err(),
        notes,
    }
}

fn cannot_make(lang: Lang, dir: &Path, e: &io::Error) -> String {
    lang.pick(
        format!("{} lässt sich nicht anlegen: {e}", dir.display()),
        format!("cannot make {}: {e}", dir.display()),
    )
}

fn cannot_write(lang: Lang, file: &Path, e: &io::Error) -> String {
    lang.pick(
        format!(
            "{} lässt sich nicht schreiben: {}",
            file.display(),
            scrub(&e.to_string())
        ),
        format!("cannot write {}: {}", file.display(), scrub(&e.to_string())),
    )
}

fn install_inner(
    r: &Request<'_>,
    acl: &Acl<'_>,
    rec: &mut ServiceRec,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    let dirs = r.dirs;
    let lang = r.lang;
    let script = write_script(dirs).map_err(|e| {
        lang.pick(
            format!(
                "das Weck-Skript lässt sich nicht schreiben: {}",
                scrub(&e.to_string())
            ),
            format!("cannot write the wake script: {}", scrub(&e.to_string())),
        )
    })?;
    let log = prepare_log(dirs, r.agent, acl).map_err(|e| {
        lang.pick(
            format!(
                "das Weck-Protokoll lässt sich nicht vorbereiten: {}",
                scrub(&e.to_string())
            ),
            format!("cannot prepare the wake log: {}", scrub(&e.to_string())),
        )
    })?;
    let key_file = dirs.key_file(r.agent);
    let paths = [script.as_path(), log.as_path(), key_file.as_path(), r.node];
    for p in paths {
        plain_path(p, lang)?;
    }
    plain_path(&dirs.config, lang)?;
    let (script_s, log_s, key_s, node_s) =
        (text(&script), text(&log), text(&key_file), text(r.node));
    let unit = Unit {
        agent: r.agent,
        node: &node_s,
        script: &script_s,
        mcp_url: r.mcp_url,
        key_file: &key_s,
        log: &log_s,
    };
    match dirs.os {
        Os::Linux => {
            let name = unit_name(r.agent);
            let file = dirs.systemd_user.join(&name);
            plain_path(&file, lang)?;
            let existed = file.exists();
            fs::create_dir_all(&dirs.systemd_user)
                .map_err(|e| cannot_make(lang, &dirs.systemd_user, &e))?;
            atomic_write(&file, systemd_unit(&unit).as_bytes(), 0o644)
                .map_err(|e| cannot_write(lang, &file, &e))?;
            rec.kind = "systemd".into();
            rec.name = name.clone();
            rec.files.push(text(&file));
            run_ok(r.exec, "systemctl", &["--user", "daemon-reload"], lang)?;
            run_ok(
                r.exec,
                "systemctl",
                &["--user", "enable", "--now", &name],
                lang,
            )?;
            if existed {
                // the file changed under a running service: make it read the new one
                run_ok(r.exec, "systemctl", &["--user", "restart", &name], lang)?;
            }
        }
        Os::Mac => {
            let label = launchd_label(r.agent);
            let file = dirs.launch_agents.join(format!("{label}.plist"));
            plain_path(&file, lang)?;
            fs::create_dir_all(&dirs.launch_agents)
                .map_err(|e| cannot_make(lang, &dirs.launch_agents, &e))?;
            atomic_write(&file, launchd_plist(&unit).as_bytes(), 0o644)
                .map_err(|e| cannot_write(lang, &file, &e))?;
            rec.kind = "launchd".into();
            rec.name = label.clone();
            rec.files.push(text(&file));
            let domain = format!("gui/{}", uid());
            // a service that is loaded already must be unloaded first; failing here only means it was not loaded
            let _ = r.exec.run(
                "launchctl",
                &["bootout".to_owned(), format!("{domain}/{label}")],
            );
            run_ok(
                r.exec,
                "launchctl",
                &["bootstrap", &domain, &text(&file)],
                lang,
            )?;
        }
        Os::Windows => {
            let name = task_name(r.agent);
            let file = dirs.config.join(format!("stonewave-wave-{}.ps1", r.agent));
            plain_path(&file, lang)?;
            let pid_file = winproc::pid_file_of(&text(&file));
            plain_path(Path::new(&pid_file), lang)?;
            let wrapper = winproc::wrapper_script(&unit, &pid_file);
            atomic_write(&file, &winproc::script_bytes(&wrapper), 0o644)
                .map_err(|e| cannot_write(lang, &file, &e))?;
            rec.kind = "schtasks".into();
            rec.name = name.clone();
            rec.files.push(text(&file));
            if dirs.win_user.is_empty() {
                return Err(lang
                    .pick(
                        "Unter welchem Windows-Konto die Aufgabe laufen soll, ist nicht bekannt",
                        "cannot tell which Windows account to run the task as",
                    )
                    .into());
            }
            super::key::check_text("account name", &dirs.win_user, lang)?;
            let task_file = dirs
                .config
                .join(format!("stonewave-wave-{}.task.xml", r.agent));
            plain_path(&task_file, lang)?;
            let xml = windows_task_xml(&dirs.win_user, &text(&file));
            atomic_write(&task_file, &utf16le_with_bom(&xml), 0o644)
                .map_err(|e| cannot_write(lang, &task_file, &e))?;
            rec.files.push(text(&task_file));
            // a service that runs already is stopped first: the processes it recorded, checked one by one
            let stopped = winproc::stop(rec, r.exec, lang);
            notes.extend(stopped.notes);
            if let Some(p) = stopped.problems.into_iter().next() {
                return Err(p);
            }
            let args = schtasks_create_args(&name, &text(&task_file));
            let out = r.exec.run("schtasks", &args).map_err(|e| {
                lang.pick(
                    format!(
                        "schtasks lässt sich nicht starten: {}",
                        scrub(&e.to_string())
                    ),
                    format!("cannot run schtasks: {}", scrub(&e.to_string())),
                )
            })?;
            if !out.ok {
                return Err(lang.pick(
                    format!(
                        "`schtasks /Create` ist fehlgeschlagen: {}",
                        scrub(&out.problem())
                    ),
                    format!("`schtasks /Create` failed: {}", scrub(&out.problem())),
                ));
            }
            run_ok(r.exec, "schtasks", &["/Run", "/TN", &name], lang)?;
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct ServiceStatus {
    /// The service file is there.
    pub installed: bool,
    /// What the service manager says; None when it could not be asked.
    pub active: Option<bool>,
}

pub fn status(rec: &ServiceRec, exec: &dyn Exec) -> ServiceStatus {
    let installed = !rec.files.is_empty() && rec.files.iter().all(|f| Path::new(f).exists());
    let ask = |program: &str, args: Vec<String>| exec.run(program, &args).ok().map(|o| o.ok);
    let active = match rec.kind.as_str() {
        "systemd" => ask(
            "systemctl",
            vec![
                "--user".into(),
                "is-active".into(),
                "--quiet".into(),
                rec.name.clone(),
            ],
        ),
        "launchd" => ask(
            "launchctl",
            vec!["print".into(), format!("gui/{}/{}", uid(), rec.name)],
        ),
        "schtasks" => ask(
            "schtasks",
            vec!["/Query".into(), "/TN".into(), rec.name.clone()],
        ),
        _ => None,
    };
    ServiceStatus { installed, active }
}

/// Makes a running service read the key file again (the script reads it once, when it starts).
/// Returns what is worth telling (a stale process id that was left alone).
pub fn restart(rec: &ServiceRec, exec: &dyn Exec, lang: Lang) -> Result<Vec<String>, String> {
    match rec.kind.as_str() {
        "systemd" => {
            run_ok(exec, "systemctl", &["--user", "restart", &rec.name], lang).map(|()| vec![])
        }
        "launchd" => run_ok(
            exec,
            "launchctl",
            &["kickstart", "-k", &format!("gui/{}/{}", uid(), rec.name)],
            lang,
        )
        .map(|()| vec![]),
        "schtasks" => {
            let stopped = winproc::stop(rec, exec, lang);
            if let Some(p) = stopped.problems.into_iter().next() {
                return Err(p);
            }
            run_ok(exec, "schtasks", &["/Run", "/TN", &rec.name], lang).map(|()| stopped.notes)
        }
        other => Err(lang.pick(
            format!("unbekannte Art von Dienst: {other}"),
            format!("unknown service kind {other}"),
        )),
    }
}

#[derive(Debug, Default)]
pub struct Removal {
    pub removed: Vec<String>,
    pub problems: Vec<String>,
    /// Things worth telling (a stale process id that was left alone).
    pub notes: Vec<String>,
}

/// Stops the service and removes the files recorded for it.
pub fn uninstall(rec: &ServiceRec, exec: &dyn Exec, lang: Lang) -> Removal {
    let mut out = Removal::default();
    let quiet = |program: &str, args: Vec<String>| {
        let _ = exec.run(program, &args);
    };
    match rec.kind.as_str() {
        "systemd" => quiet(
            "systemctl",
            vec![
                "--user".into(),
                "disable".into(),
                "--now".into(),
                rec.name.clone(),
            ],
        ),
        "launchd" => quiet(
            "launchctl",
            vec!["bootout".into(), format!("gui/{}/{}", uid(), rec.name)],
        ),
        "schtasks" => {
            let stopped = winproc::stop(rec, exec, lang);
            out.removed.extend(
                stopped
                    .ended
                    .iter()
                    .map(|p| lang.pick(format!("Prozess {p}"), format!("process {p}"))),
            );
            out.notes.extend(stopped.notes);
            out.problems.extend(stopped.problems);
            let del = exec.run(
                "schtasks",
                &[
                    "/Delete".to_owned(),
                    "/TN".to_owned(),
                    rec.name.clone(),
                    "/F".to_owned(),
                ],
            );
            match del {
                Ok(o) if o.ok => out.removed.push(lang.pick(
                    format!("geplante Aufgabe {}", rec.name),
                    format!("scheduled task {}", rec.name),
                )),
                Ok(o) => {
                    // gone already is fine
                    let gone = exec
                        .run(
                            "schtasks",
                            &["/Query".to_owned(), "/TN".to_owned(), rec.name.clone()],
                        )
                        .map(|q| !q.ok)
                        .unwrap_or(false);
                    if !gone {
                        out.problems.push(lang.pick(
                            format!(
                                "Die geplante Aufgabe {} ließ sich nicht entfernen: {}",
                                rec.name,
                                scrub(&o.problem())
                            ),
                            format!(
                                "scheduled task {} could not be removed: {}",
                                rec.name,
                                scrub(&o.problem())
                            ),
                        ));
                    }
                }
                Err(e) => out.problems.push(lang.pick(
                    format!(
                        "schtasks lässt sich nicht starten: {}",
                        scrub(&e.to_string())
                    ),
                    format!("cannot run schtasks: {}", scrub(&e.to_string())),
                )),
            }
        }
        _ => {}
    }
    for f in &rec.files {
        match super::key::remove_if_there(Path::new(f)) {
            Ok(true) => out.removed.push(f.clone()),
            Ok(false) => {}
            Err(e) => out.problems.push(lang.pick(
                format!("{f} ließ sich nicht entfernen: {}", scrub(&e.to_string())),
                format!("cannot remove {f}: {}", scrub(&e.to_string())),
            )),
        }
    }
    if rec.kind == "systemd" {
        quiet("systemctl", vec!["--user".into(), "daemon-reload".into()]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::exec::fake::{Fake, failed as fail_out};
    use super::super::key::testdir::TempDir;
    use super::*;

    #[test]
    fn the_program_is_read_back_from_each_kind_of_definition() {
        let node = if cfg!(windows) {
            "C:\\a $b%c's & d\\node.exe"
        } else {
            "/opt/a $b%c's & d/node"
        };
        let u = unit(node, "/s.mjs", "/l.log", "/k.key");
        let wrapper = winproc::wrapper_script(&u, "/p.json");
        for (kind, text) in [
            ("systemd", systemd_unit(&u)),
            ("launchd", launchd_plist(&u)),
            ("schtasks", wrapper),
        ] {
            let d = definition(kind, &text).unwrap();
            assert_eq!(d.program, PathBuf::from(node), "{kind}");
            assert!(d.path.is_empty(), "{kind}: it sets no PATH");
        }
        let with_path = "ExecStart=/usr/bin/node x\nEnvironment=\"PATH=/opt/a:/opt/b\"\n";
        let d = definition("systemd", with_path).unwrap();
        assert_eq!(d.path.len(), 2);
        assert_eq!(definition("systemd", "[Service]\n"), None);
        assert_eq!(definition("other", with_path), None);
    }

    fn unit<'a>(node: &'a str, script: &'a str, log: &'a str, key: &'a str) -> Unit<'a> {
        Unit {
            agent: "agent-demo",
            node,
            script,
            mcp_url: "https://wave.test/mcp",
            key_file: key,
            log,
        }
    }

    /// Is there text like `X-123` or `X-word-123` (a letter, a dash and a number: the shape of a ticket or decision id)?
    fn id_like(text: &str) -> Option<String> {
        let b = text.as_bytes();
        for i in 1..b.len().saturating_sub(2) {
            let starts_word = i < 2 || !b[i - 2].is_ascii_alphanumeric();
            if b[i] == b'-' && b[i - 1].is_ascii_uppercase() && starts_word {
                let rest = &text[i + 1..];
                let word = rest.chars().take_while(char::is_ascii_lowercase).count();
                let after = &rest[word..];
                let digits = |t: &str| t.chars().take_while(char::is_ascii_digit).count();
                let hit = (word == 0 && digits(rest) >= 2)
                    || (word > 0 && after.starts_with('-') && digits(&after[1..]) >= 2);
                if hit {
                    return Some(text[i - 1..(i + 12).min(text.len())].to_owned());
                }
            }
        }
        None
    }

    #[test]
    fn the_script_is_generic_and_holds_no_internal_ids() {
        assert_eq!(
            id_like(SCRIPT),
            None,
            "an id-like text in the embedded script"
        );
        // the check itself finds what it is meant to find
        assert!(id_like("see M-abc-103 for it").is_some());
        assert!(id_like("see X-123.").is_some());
        assert!(id_like("UTF-16 and U+E0000-E007F and Node-18").is_none());
        // nothing but a placeholder where an address would be, no company names, no section signs
        assert!(!SCRIPT.contains("stonewavetech"));
        assert!(!SCRIPT.contains('\u{a7}'));
        for (n, _) in SCRIPT.match_indices("https://") {
            let next = SCRIPT[n + 8..].chars().next();
            assert!(
                next.is_none_or(|c| matches!(c, '<' | '$' | '\'' | ' ' | '(' | '"' | '`')),
                "{}",
                &SCRIPT[n..n + 24]
            );
        }
        assert!(SCRIPT.starts_with("#!/usr/bin/env node"));
    }

    /// The key is a Bearer header: a redirect must never carry it to another address. Node's fetch is told `redirect: 'error'`;
    /// here a stand-in for Wave answers 302 to a second address, and that second address must never be contacted.
    #[test]
    fn the_script_never_follows_a_redirect_with_the_key() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;
        assert!(SCRIPT.contains("redirect: 'error'"));
        let Some(node) = super::super::exec::System.which("node") else {
            eprintln!("node not installed: skipped");
            return;
        };
        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let first = TcpListener::bind("127.0.0.1:0").unwrap();
        first.set_nonblocking(true).unwrap();
        let (first_port, target_port) = (
            first.local_addr().unwrap().port(),
            target.local_addr().unwrap().port(),
        );
        let server = std::thread::spawn(move || {
            let end = std::time::Instant::now() + Duration::from_secs(20);
            let mut asked = 0;
            while std::time::Instant::now() < end {
                match first.accept() {
                    Ok((mut s, _)) => {
                        s.set_nonblocking(false).unwrap();
                        let mut buf = [0u8; 4096];
                        let _ = s.read(&mut buf);
                        let _ = write!(
                            s,
                            "HTTP/1.1 302 Found\r\nlocation: http://127.0.0.1:{target_port}/leak\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
                        );
                        asked += 1;
                        if asked == 2 {
                            break;
                        }
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(20)),
                }
            }
            asked
        });
        let t = TempDir::new("redirect");
        let script = t.path().join("fleet-watch.mjs");
        fs::write(&script, SCRIPT).unwrap();
        let out = std::process::Command::new(node)
            .arg(&script)
            .args(["--once", "--state"])
            .arg(t.path().join("state.json"))
            .env("WAVE_MCP_URL", format!("http://127.0.0.1:{first_port}/mcp"))
            .env("WAVE_AGENT_KEY", "wak_redirecttestkey0000")
            // the script reads the folder `agent connect` writes to: here it is the test's own
            .env("LOCALAPPDATA", t.path())
            .env("XDG_CONFIG_HOME", t.path())
            .output()
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        // the redirect was refused like any other error: one line, no key in it
        assert!(
            said.contains("fleet: cannot read the inbox: Wave answered with a redirect"),
            "{said} / {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!said.contains("redirecttestkey"));
        assert_eq!(out.status.code(), Some(1));
        // and the address it pointed to was never contacted
        assert!(
            target.accept().is_err(),
            "the redirect target was contacted with the key"
        );
        // let the stand-in stop waiting
        let _ = std::net::TcpStream::connect(("127.0.0.1", first_port));
        let _ = server.join();
    }

    /// The live line: the script holds one connection to Wave's doorbell, and a frame makes it read the inbox at once, although its polling interval is a minute.
    /// A stand-in for Wave answers the doorbell (`GET /mcp/stream`) with one frame after 0.8 s, and the inbox call with an item only after that.
    #[test]
    fn the_script_wakes_on_the_doorbell_and_not_by_polling() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};
        let Some(node) = super::super::exec::System.which("node") else {
            eprintln!("node not installed: skipped");
            return;
        };
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let (rung, stop, doorbells) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicUsize::new(0)),
        );
        let (rung_s, stop_s, bells_s) = (rung.clone(), stop.clone(), doorbells.clone());
        let server = std::thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_s.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((s, _)) => {
                        s.set_nonblocking(false).unwrap();
                        let (rung, stop, bells) = (rung_s.clone(), stop_s.clone(), bells_s.clone());
                        workers.push(std::thread::spawn(move || {
                            serve_doorbell_stand_in(s, &rung, &stop, &bells)
                        }));
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(10)),
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });
        fn serve_doorbell_stand_in(
            s: TcpStream,
            rung: &AtomicBool,
            stop: &AtomicBool,
            bells: &AtomicUsize,
        ) {
            let mut rd = BufReader::new(s.try_clone().unwrap());
            let mut first = String::new();
            if rd.read_line(&mut first).is_err() {
                return;
            }
            let mut len = 0usize;
            loop {
                let mut h = String::new();
                if rd.read_line(&mut h).unwrap_or(0) == 0 || h.trim().is_empty() {
                    break;
                }
                if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; len];
            let _ = rd.read_exact(&mut body);
            let mut s = s;
            if first.starts_with("GET /mcp/stream") {
                bells.fetch_add(1, Ordering::SeqCst);
                let _ = write!(
                    s,
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n: open\n\n"
                );
                std::thread::sleep(Duration::from_millis(800));
                rung.store(true, Ordering::SeqCst);
                let _ = write!(
                    s,
                    "event: inbox.entry\ndata: {{\"type\":\"inbox.entry\"}}\n\n"
                );
                while !stop.load(Ordering::SeqCst) {
                    if write!(s, ": keep-alive\n\n").is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
                return;
            }
            let said = String::from_utf8_lossy(&body);
            let data = if said.contains("\"name\":\"inbox\"") {
                let items = if rung.load(Ordering::SeqCst) {
                    r#"[{"id":"entry-7","room_id":"room-1","kind":"message","version":1,"seq":7,"status":"posted","title":null,"body":"@Agent ring ring","untrusted":false,"author_kind":"member","author_id":"m","author_name":"Alex","author_engine":null,"data":{}}]"#
                } else {
                    "[]"
                };
                let next = if rung.load(Ordering::SeqCst) { 7 } else { 0 };
                format!(
                    r#"{{"notice":"n","items":{items},"tasks":[],"stuck":[],"next_seq":{next}}}"#
                )
            } else {
                r#"{"items":[{"id":"room-1","name":"fleet"}]}"#.to_owned()
            };
            let result = format!(
                r#"{{"jsonrpc":"2.0","id":1,"result":{{"isError":false,"content":[{{"type":"text","text":{}}}]}}}}"#,
                serde_json::to_string(&data).unwrap()
            );
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{result}",
                result.len()
            );
        }
        let t = TempDir::new("doorbell");
        let script = t.path().join("fleet-watch.mjs");
        fs::write(&script, SCRIPT).unwrap();
        let mut child = std::process::Command::new(node)
            .arg(&script)
            .args(["--interval", "60", "--state"])
            .arg(t.path().join("state.json"))
            .env("WAVE_MCP_URL", format!("http://127.0.0.1:{port}/mcp"))
            .env("WAVE_AGENT_KEY", "wak_doorbelltestkey0000")
            // the script reads the folder `agent connect` writes to: here it is the test's own
            .env("LOCALAPPDATA", t.path())
            .env("XDG_CONFIG_HOME", t.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = tx.send(l);
            }
        });
        let started = Instant::now();
        let mut lines = Vec::new();
        while started.elapsed() < Duration::from_secs(40) {
            if let Ok(l) = rx.recv_timeout(Duration::from_millis(100)) {
                let done = l.contains("entry-7");
                lines.push(l);
                if done {
                    break;
                }
            }
        }
        let took = started.elapsed();
        let _ = child.kill();
        let _ = child.wait();
        stop.store(true, Ordering::SeqCst);
        let _ = server.join();
        let said = lines.join("\n");
        assert!(said.contains("entry-7"), "no line for the ring: {said}");
        assert!(
            took < Duration::from_secs(30),
            "took {took:?} with a polling interval of a minute"
        );
        assert!(
            doorbells.load(Ordering::SeqCst) >= 1,
            "the script never opened the live line"
        );
        assert!(!said.contains("doorbelltestkey"), "the key was printed");
        assert!(
            lines.iter().all(|l| l.starts_with("fleet:")),
            "every line starts with fleet: {said}"
        );
        assert!(
            !lines
                .iter()
                .any(|l| l.to_lowercase().contains("stream")
                    || l.to_lowercase().contains("doorbell")),
            "nothing is said about the line itself: {said}"
        );
    }

    #[test]
    fn the_script_passes_node_check() {
        let Some(node) = super::super::exec::System.which("node") else {
            eprintln!("node not installed: skipped");
            return;
        };
        let t = TempDir::new("nodecheck");
        let f = t.path().join("fleet-watch.mjs");
        fs::write(&f, SCRIPT).unwrap();
        let out = std::process::Command::new(node)
            .arg("--check")
            .arg(&f)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    #[test]
    fn systemd_unit_text() {
        let t = systemd_unit(&unit(
            "/usr/bin/node",
            "/home/a/.config/wave/fleet-watch.mjs",
            "/home/a/.local/state/wave/agent-demo.wake.log",
            "/home/a/.config/wave/agent-demo.key",
        ));
        for line in [
            "Type=simple",
            "Restart=always",
            "RestartSec=20",
            "Environment=\"WAVE_MCP_URL=https://wave.test/mcp\"",
            "Environment=\"WAVE_AGENT_KEY_FILE=/home/a/.config/wave/agent-demo.key\"",
            "ExecStart=\"/usr/bin/node\" \"/home/a/.config/wave/fleet-watch.mjs\" --session \"agent-demo\"",
            "StandardOutput=append:/home/a/.local/state/wave/agent-demo.wake.log",
            "StandardError=append:/home/a/.local/state/wave/agent-demo.wake.log",
            "WantedBy=default.target",
        ] {
            assert!(t.lines().any(|l| l == line), "missing {line}\n{t}");
        }
        assert!(!t.contains("wak_"));
    }

    #[test]
    fn systemd_quoting_survives_spaces_quotes_percent_dollar_and_ampersand() {
        let node = "/opt/my node/bin/node";
        let script = "/home/a b/\"q\"/100%/$HOME/a&b.mjs";
        let t = systemd_unit(&unit(node, script, "/l og/%h/x", "/k $ey"));
        let exec = t.lines().find(|l| l.starts_with("ExecStart=")).unwrap();
        assert_eq!(
            exec,
            "ExecStart=\"/opt/my node/bin/node\" \"/home/a b/\\\"q\\\"/100%%/$$HOME/a&b.mjs\" --session \"agent-demo\""
        );
        assert!(t.contains("StandardOutput=append:/l og/%%h/x\n"), "{t}");
        assert!(
            t.contains("Environment=\"WAVE_AGENT_KEY_FILE=/k $ey\"\n"),
            "{t}"
        );
        assert_eq!(systemd_env("A", "x\"y\\z%"), "\"A=x\\\"y\\\\z%%\"");
    }

    #[test]
    fn launchd_plist_text_and_xml_escaping() {
        let p = launchd_plist(&unit(
            "/usr/local/bin/node",
            "/Users/a/.config/wave/fleet-watch.mjs",
            "/Users/a/.local/state/wave/agent-demo.wake.log",
            "/Users/a/.config/wave/agent-demo.key",
        ));
        for needle in [
            "<key>Label</key>\n  <string>tech.stonewave.wave.agent-demo</string>",
            "<string>/usr/local/bin/node</string>",
            "<string>--session</string>",
            "<string>agent-demo</string>",
            "<key>WAVE_MCP_URL</key>\n    <string>https://wave.test/mcp</string>",
            "<key>WAVE_AGENT_KEY_FILE</key>",
            "<key>RunAtLoad</key>\n  <true/>",
            "<key>KeepAlive</key>\n  <true/>",
            "<key>StandardOutPath</key>\n  <string>/Users/a/.local/state/wave/agent-demo.wake.log</string>",
            "<key>StandardErrorPath</key>",
        ] {
            assert!(p.contains(needle), "missing {needle}\n{p}");
        }
        let tricky = launchd_plist(&unit("/n/<node>", "/s/a&b \"q\" 'x'.mjs", "/l", "/k"));
        assert!(tricky.contains("<string>/n/&lt;node&gt;</string>"));
        assert!(tricky.contains("<string>/s/a&amp;b &quot;q&quot; &apos;x&apos;.mjs</string>"));
        assert!(!tricky.contains("a&b"));
        assert!(!p.contains("wak_"));
    }

    #[test]
    fn schtasks_arguments_and_the_task_definition() {
        assert_eq!(
            schtasks_create_args("StonewaveWave-agent-demo", "C:\\a b\\x.task.xml"),
            [
                "/Create",
                "/TN",
                "StonewaveWave-agent-demo",
                "/XML",
                "C:\\a b\\x.task.xml",
                "/F"
            ]
        );
        let x = windows_task_xml("PC\\ada", "C:\\Users\\a & b\\x.ps1");
        assert!(x.contains("<LogonTrigger>"));
        assert!(x.contains("<UserId>PC\\ada</UserId>"));
        assert!(x.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(x.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert!(x.contains("<Command>powershell.exe</Command>"));
        assert!(
            x.contains(
                "<Arguments>-NoProfile -NonInteractive -WindowStyle Hidden -ExecutionPolicy Bypass -File &quot;C:\\Users\\a &amp; b\\x.ps1&quot;</Arguments>"
            ),
            "{x}"
        );
        assert!(!x.contains("conhost") && !x.contains("cmd.exe"));
        assert!(!x.contains("wak_"));
        let b = utf16le_with_bom("A\u{e4}");
        assert_eq!(b, vec![0xFF, 0xFE, b'A', 0, 0xE4, 0]);
    }

    #[test]
    fn node_versions() {
        assert_eq!(node_major("v18.19.0\n"), Some(18));
        assert_eq!(node_major("v24.20.0"), Some(24));
        assert_eq!(node_major("v16.20.2"), Some(16));
        assert_eq!(node_major("nope"), None);
        let ok =
            Fake::new(&["node"]).with(|_, _| Some(super::super::exec::fake::ok_out("v20.1.0\n")));
        assert!(find_node(&ok, Lang::En).is_ok());
        let old =
            Fake::new(&["node"]).with(|_, _| Some(super::super::exec::fake::ok_out("v16.0.0\n")));
        assert!(find_node(&old, Lang::En).unwrap_err().contains("too old"));
        assert!(
            find_node(&Fake::new(&[]), Lang::En)
                .unwrap_err()
                .contains("not found")
        );
    }

    #[test]
    fn log_trimming_and_follow_commands() {
        let long: String = (0..1500).map(|i| format!("line {i}\n")).collect();
        let t = trim_lines(&long, 1000).unwrap();
        assert_eq!(t.lines().count(), 1000);
        assert!(t.starts_with("line 500\n") && t.ends_with("line 1499\n"));
        assert_eq!(trim_lines("a\nb\n", 1000), None);
        // an unfinished last line is kept as it is
        assert_eq!(trim_lines("a\nb\nc", 2).unwrap(), "b\nc");
        assert_eq!(
            follow_command(Os::Linux, "/home/a b/it's.log"),
            "tail -n 0 -F '/home/a b/it'\\''s.log'"
        );
        assert_eq!(
            follow_command(Os::Windows, "C:\\a\\it's.log"),
            "Get-Content -Wait -Tail 0 -LiteralPath 'C:\\a\\it''s.log'"
        );
    }

    #[test]
    fn prepare_log_creates_private_file_and_cuts_it() {
        let t = TempDir::new("log");
        let dirs = Dirs::under(t.path());
        let fake = Fake::new(&[]);
        let acl = Acl {
            exec: &fake,
            user: "x",
        };
        let log = prepare_log(&dirs, "agent-demo", &acl).unwrap();
        assert!(log.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&log).unwrap().permissions().mode() & 0o777,
                0o600
            );
            assert_eq!(
                fs::metadata(&dirs.state).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        let long: String = (0..1500).map(|i| format!("line {i}\n")).collect();
        fs::write(&log, long).unwrap();
        prepare_log(&dirs, "agent-demo", &acl).unwrap();
        let after = fs::read_to_string(&log).unwrap();
        assert_eq!(after.lines().count(), 1000);
        assert!(after.starts_with("line 500\n"));
        // a short log is left alone
        prepare_log(&dirs, "agent-demo", &acl).unwrap();
        assert_eq!(fs::read_to_string(&log).unwrap(), after);
    }

    fn request<'a>(dirs: &'a Dirs, exec: &'a Fake, node: &'a Path) -> Request<'a> {
        Request {
            agent: "agent-demo",
            mcp_url: "https://wave.test/mcp",
            node,
            dirs,
            exec,
            lang: Lang::En,
        }
    }

    #[test]
    fn install_per_os_calls_the_service_manager_with_exact_arguments() {
        let t = TempDir::new("inst");
        let node = Path::new("/usr/bin/node");
        for os in [Os::Linux, Os::Mac, Os::Windows] {
            let mut dirs = Dirs::under(&t.path().join(format!("{os:?}")));
            dirs.os = os;
            fs::create_dir_all(&dirs.config).unwrap();
            let fake = Fake::new(&[]);
            let acl = Acl {
                exec: &fake,
                user: "x",
            };
            let done = install(&request(&dirs, &fake, node), &acl);
            assert_eq!(done.problem, None, "{os:?}");
            let lines: Vec<String> = fake
                .lines()
                .into_iter()
                .filter(|l| !l.starts_with("icacls"))
                .collect();
            match os {
                Os::Linux => {
                    assert_eq!(done.rec.kind, "systemd");
                    assert_eq!(
                        lines,
                        vec![
                            "systemctl --user daemon-reload",
                            "systemctl --user enable --now stonewave-wave-agent-demo.service"
                        ]
                    );
                    assert!(Path::new(&done.rec.files[0]).exists());
                }
                Os::Mac => {
                    assert_eq!(done.rec.kind, "launchd");
                    assert!(lines[0].starts_with("launchctl bootout gui/"), "{lines:?}");
                    assert!(lines[0].ends_with("/tech.stonewave.wave.agent-demo"));
                    assert!(
                        lines[1].starts_with("launchctl bootstrap gui/"),
                        "{lines:?}"
                    );
                    assert!(lines[1].ends_with(".plist"));
                }
                Os::Windows => {
                    assert_eq!(done.rec.kind, "schtasks");
                    assert!(
                        lines[0].starts_with("schtasks /Create /TN StonewaveWave-agent-demo /XML ")
                            && lines[0].ends_with(".task.xml /F"),
                        "{lines:?}"
                    );
                    assert_eq!(done.rec.files.len(), 2);
                    let raw = fs::read(&done.rec.files[1]).unwrap();
                    assert_eq!(&raw[..2], &[0xFF, 0xFE], "UTF-16 with a byte order mark");
                    assert_eq!(lines[1], "schtasks /Run /TN StonewaveWave-agent-demo");
                    assert_eq!(
                        lines.len(),
                        2,
                        "no process is ended by a command: {lines:?}"
                    );
                    assert!(done.rec.files[0].ends_with(".ps1"));
                    let ps1 = fs::read(&done.rec.files[0]).unwrap();
                    assert_eq!(
                        &ps1[..3],
                        &[0xEF, 0xBB, 0xBF],
                        "a UTF-8 script with a byte order mark"
                    );
                }
            }
            // the script is on disk, the log exists, nothing holds a key
            assert!(dirs.wake_script().exists());
            assert!(dirs.wake_log("agent-demo").exists());
        }
    }

    #[test]
    fn a_second_install_restarts_a_systemd_service_and_a_failure_is_reported_with_what_was_written()
    {
        let t = TempDir::new("inst2");
        let mut dirs = Dirs::under(t.path());
        dirs.os = Os::Linux;
        fs::create_dir_all(&dirs.config).unwrap();
        let fake = Fake::new(&[]);
        let acl = Acl {
            exec: &fake,
            user: "x",
        };
        let node = Path::new("/usr/bin/node");
        install(&request(&dirs, &fake, node), &acl);
        let fake2 = Fake::new(&[]);
        let done = install(&request(&dirs, &fake2, node), &acl);
        assert_eq!(done.problem, None);
        assert_eq!(
            fake2.lines().last().unwrap(),
            "systemctl --user restart stonewave-wave-agent-demo.service"
        );
        let failing = Fake::new(&[]).with(|p, a| {
            (p == "systemctl" && a.iter().any(|x| x == "enable"))
                .then(|| fail_out("Failed to connect to bus"))
        });
        let done = install(&request(&dirs, &failing, node), &acl);
        assert!(done.problem.unwrap().contains("Failed to connect to bus"));
        assert_eq!(
            done.rec.files.len(),
            1,
            "the file that was written is recorded for disconnect"
        );
    }

    #[test]
    fn uninstall_stops_and_removes_only_the_recorded_files() {
        let t = TempDir::new("uninst");
        let mut dirs = Dirs::under(t.path());
        dirs.os = Os::Linux;
        fs::create_dir_all(&dirs.config).unwrap();
        let fake = Fake::new(&[]);
        let acl = Acl {
            exec: &fake,
            user: "x",
        };
        let done = install(&request(&dirs, &fake, Path::new("/usr/bin/node")), &acl);
        let bystander = dirs.systemd_user.join("other.service");
        fs::write(&bystander, "x").unwrap();
        let fake = Fake::new(&[]);
        let r = uninstall(&done.rec, &fake, Lang::En);
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert_eq!(r.removed.len(), 1);
        assert!(!Path::new(&done.rec.files[0]).exists());
        assert!(bystander.exists());
        assert_eq!(
            fake.lines(),
            vec![
                "systemctl --user disable --now stonewave-wave-agent-demo.service",
                "systemctl --user daemon-reload"
            ]
        );
        // a second time: nothing left, no problem
        assert!(
            uninstall(&done.rec, &Fake::new(&[]), Lang::En)
                .problems
                .is_empty()
        );
        let st = status(&done.rec, &Fake::new(&[]));
        assert!(!st.installed);
    }

    #[test]
    fn schtasks_uninstall_ends_only_recorded_processes_and_deletes_the_task() {
        let t = TempDir::new("schun");
        let wrapper = t.path().join("stonewave-wave-agent-demo.ps1");
        fs::write(&wrapper, "x").unwrap();
        let w = wrapper.to_string_lossy().into_owned();
        fs::write(
            winproc::pid_file_of(&w),
            r#"{"version":1,"wrapper":{"pid":4242,"start":100,"image":"powershell"},"child":{"pid":5252,"start":200,"image":"node"}}"#,
        )
        .unwrap();
        let rec = ServiceRec {
            kind: "schtasks".into(),
            name: "StonewaveWave-agent-demo".into(),
            files: vec![w],
        };
        let fake = Fake::new(&[]);
        let proc = |start, image: &str| crate::agent::exec::ProcInfo {
            start,
            image: image.into(),
        };
        fake.procs
            .borrow_mut()
            .push((4242, proc(100, "powershell")));
        // the recorded node id belongs to another process now: left alone
        fake.procs.borrow_mut().push((5252, proc(999, "node")));
        let r = uninstall(&rec, &fake, Lang::En);
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert_eq!(*fake.ended.borrow(), vec![4242]);
        assert_eq!(r.notes.len(), 1);
        assert!(r.notes[0].starts_with("stale pid 5252"), "{:?}", r.notes);
        // the only command run is the task's deletion: no /End, no taskkill, no pattern
        assert_eq!(
            fake.lines(),
            vec!["schtasks /Delete /TN StonewaveWave-agent-demo /F"]
        );
        // delete fails and the task is still there: a problem; task gone already: fine
        let stuck =
            Fake::new(&[]).with(|_, a| (a[0] == "/Delete").then(|| fail_out("Access is denied.")));
        assert_eq!(uninstall(&rec, &stuck, Lang::En).problems.len(), 1);
        let gone = Fake::new(&[]).with(|_, a| {
            matches!(a[0].as_str(), "/Delete" | "/Query")
                .then(|| fail_out("ERROR: The system cannot find the file specified."))
        });
        assert!(uninstall(&rec, &gone, Lang::En).problems.is_empty());
    }

    #[test]
    fn restart_of_a_task_ends_the_recorded_processes_then_runs_it() {
        let t = TempDir::new("schre");
        let wrapper = t.path().join("stonewave-wave-agent-demo.ps1");
        let w = wrapper.to_string_lossy().into_owned();
        fs::write(
            winproc::pid_file_of(&w),
            r#"{"version":1,"wrapper":{"pid":4242,"start":100,"image":"powershell"},"child":{"pid":5252,"start":200,"image":"node"}}"#,
        )
        .unwrap();
        let rec = ServiceRec {
            kind: "schtasks".into(),
            name: "StonewaveWave-agent-demo".into(),
            files: vec![w],
        };
        let fake = Fake::new(&[]);
        for (pid, start, image) in [(4242, 100, "powershell"), (5252, 200, "node")] {
            fake.procs.borrow_mut().push((
                pid,
                crate::agent::exec::ProcInfo {
                    start,
                    image: image.into(),
                },
            ));
        }
        assert_eq!(
            restart(&rec, &fake, Lang::En).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(
            *fake.ended.borrow(),
            vec![5252, 4242],
            "node first, then the wrapper"
        );
        assert_eq!(
            fake.lines(),
            vec!["schtasks /Run /TN StonewaveWave-agent-demo"]
        );
    }

    #[test]
    fn systemd_and_launchd_are_stopped_only_through_their_own_managers() {
        // every command the two managers get, on install, restart and uninstall: their own tool, our own unit or label
        let rec_sd = ServiceRec {
            kind: "systemd".into(),
            name: "stonewave-wave-agent-demo.service".into(),
            files: vec![],
        };
        let rec_ld = ServiceRec {
            kind: "launchd".into(),
            name: "tech.stonewave.wave.agent-demo".into(),
            files: vec![],
        };
        for rec in [&rec_sd, &rec_ld] {
            let fake = Fake::new(&[]);
            restart(rec, &fake, Lang::En).unwrap();
            uninstall(rec, &fake, Lang::En);
            status(rec, &fake);
            let lines = fake.lines();
            assert!(!lines.is_empty());
            for l in &lines {
                assert!(
                    l.starts_with("systemctl --user ") || l.starts_with("launchctl "),
                    "{l}"
                );
                for bad in ["kill", "pkill", "taskkill", "Stop-Process"] {
                    assert!(
                        !l.replace("launchctl kickstart -k", "").contains(bad),
                        "{l}"
                    );
                }
            }
            assert!(
                fake.ended.borrow().is_empty(),
                "no process was ended by id either"
            );
            assert!(lines.iter().any(|l| l.contains("agent-demo")));
        }
    }

    /// Against the real Task Scheduler, icacls and PowerShell of this Windows machine: `cargo test -- --ignored windows_real`.
    /// Makes a task for the current user (named for this test), lets it run, restarts it, deletes it, and compares the ids of the
    /// PowerShell and node processes before and after. Nothing is ended by name: only the ids the wrapper recorded are ended.
    #[cfg(windows)]
    #[test]
    #[ignore = "changes the Task Scheduler of this machine (and removes it again)"]
    fn windows_real_service_round_trip() {
        use super::super::exec::System;
        use std::collections::BTreeSet;
        use std::time::{Duration, Instant};

        fn ids() -> BTreeSet<u32> {
            let out = System
                .run(
                    "powershell",
                    &[
                        "-NoProfile".into(),
                        "-Command".into(),
                        "Get-Process powershell,node -ErrorAction SilentlyContinue | Where-Object { $_.Id -ne $PID } | ForEach-Object { $_.Id }".into(),
                    ],
                )
                .unwrap();
            out.stdout
                .lines()
                .filter_map(|l| l.trim().parse().ok())
                .collect()
        }
        /// The record of the wrapper, once it names a node.
        fn wait_for_child(pid_file: &str) -> winproc::PidFile {
            let end = Instant::now() + Duration::from_secs(30);
            loop {
                if let Some(f) = fs::read_to_string(pid_file)
                    .ok()
                    .and_then(|t| winproc::parse_pid_file(&t))
                    && f.child.is_some()
                {
                    return f;
                }
                assert!(Instant::now() < end, "the wrapper did not start node");
                std::thread::sleep(Duration::from_millis(250));
            }
        }
        /// Removes the task again whatever happens.
        struct Cleanup(ServiceRec);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = uninstall(&self.0, &System, Lang::En);
            }
        }

        let t = TempDir::new("winreal");
        let mut dirs = Dirs::under(t.path());
        dirs.os = Os::Windows;
        dirs.win_user = format!(
            "{}\\{}",
            std::env::var("USERDOMAIN").unwrap(),
            std::env::var("USERNAME").unwrap()
        );
        let acl = Acl {
            exec: &System,
            user: &dirs.win_user,
        };
        ensure_private_dir(&dirs.config, &acl).unwrap();
        // the agent name makes the task name unique to this test
        let agent = "agent-teststation";
        fs::write(dirs.key_file(agent), "wak_notarealkey0000").unwrap();
        let node = System.which("node").expect("node");
        let before = ids();
        let done = install(
            &Request {
                agent,
                mcp_url: "http://127.0.0.1:9/mcp",
                node: &node,
                dirs: &dirs,
                exec: &System,
                lang: Lang::En,
            },
            &acl,
        );
        let _cleanup = Cleanup(done.rec.clone());
        assert_eq!(done.problem, None);
        assert_eq!(done.rec.files.len(), 2);
        assert!(status(&done.rec, &System).installed);
        let pid_file = winproc::pid_file_of(&done.rec.files[0]);
        let first = wait_for_child(&pid_file);
        let child1 = first.child.clone().unwrap();
        println!("first run: wrapper {:?} node {:?}", first.wrapper, child1);
        let during = ids();
        assert!(during.contains(&first.wrapper.pid) && during.contains(&child1.pid));
        // the record is true: the start times are the real ones
        let start = System
            .run(
                "powershell",
                &[
                    "-NoProfile".into(),
                    "-Command".into(),
                    format!("(Get-Process -Id {}).StartTime.ToFileTimeUtc()", child1.pid),
                ],
            )
            .unwrap();
        assert_eq!(start.stdout.trim(), child1.start.to_string());
        // the node writes into the wake log
        std::thread::sleep(Duration::from_secs(2));
        let log = fs::read_to_string(dirs.wake_log(agent)).unwrap_or_default();
        println!("wake log: {log}");
        assert!(log.contains("fleet:"), "node's output reaches the wake log");

        // restart: the recorded processes are gone, a new pair runs
        let notes = restart(&done.rec, &System, Lang::En).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        std::thread::sleep(Duration::from_millis(500));
        let after_stop = ids();
        assert!(
            !after_stop.contains(&first.wrapper.pid),
            "old wrapper ended"
        );
        assert!(!after_stop.contains(&child1.pid), "old node ended");
        let second = wait_for_child(&pid_file);
        assert_ne!(second.wrapper.pid, first.wrapper.pid);
        assert_ne!(second.child.as_ref().unwrap().pid, child1.pid);

        // uninstall: exactly the recorded processes end, the task and the files are gone
        let r = uninstall(&done.rec, &System, Lang::En);
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        assert!(r.notes.is_empty(), "{:?}", r.notes);
        assert_eq!(
            r.removed
                .iter()
                .filter(|x| x.starts_with("process "))
                .count(),
            2
        );
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(
            status(&done.rec, &System).active,
            Some(false),
            "the task is gone"
        );
        assert!(done.rec.files.iter().all(|f| !Path::new(f).exists()));
        assert!(!Path::new(&pid_file).exists());
        let after = ids();
        println!("before {before:?}\nafter  {after:?}");
        // every process this test made is gone; anything else new is somebody else's (other programs start PowerShell and node too)
        let second_child = second.child.as_ref().unwrap().pid;
        for pid in [
            first.wrapper.pid,
            child1.pid,
            second.wrapper.pid,
            second_child,
        ] {
            assert!(!after.contains(&pid), "process {pid} is still there");
        }
        println!(
            "new since before (not ours): {:?}",
            after.difference(&before).collect::<Vec<_>>()
        );
    }
}

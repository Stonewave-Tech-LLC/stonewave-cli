//! The port of the agent sshd. It is [`AGENT_PORT`] unless somebody else holds that one: then `setup` takes the next free port and writes it
//! into the configuration of the agent sshd, which is where everybody else reads it from (root owns that file). Also: who holds a port.

use crate::setup::AGENT_PORT;

/// The port the configuration names, or [`AGENT_PORT`] where there is none.
pub fn in_config(config: Option<&str>) -> u16 {
    config
        .into_iter()
        .flat_map(str::lines)
        .find_map(|l| l.trim().strip_prefix("Port ")?.trim().parse().ok())
        .filter(|port| *port != 0)
        .unwrap_or(AGENT_PORT)
}

/// Whether a listener on `local` (`address:port`) keeps another one off `127.0.0.1:port`.
fn in_the_way(local: &str, port: u16) -> bool {
    local.rsplit_once(':').is_some_and(|(address, p)| {
        p.parse() == Ok(port)
            && matches!(
                address,
                "0.0.0.0" | "*" | "[::]" | "127.0.0.1" | "[::ffff:127.0.0.1]"
            )
    })
}

/// A name as this machine gave it, fit for a sentence.
fn tame(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_.@".contains(*c))
        .take(60)
        .collect();
    (!name.is_empty()).then_some(name)
}

/// What a command printed, or nothing when it could not run.
pub type Run<'a> = &'a dyn Fn(&str, &[&str]) -> Option<String>;

/// The systemd socket unit that listens on the port. Asking does not wake what is behind it.
pub fn socket_unit(run: Run<'_>, port: u16) -> Option<String> {
    let out = run("systemctl", &["list-sockets", "--no-legend", "--no-pager"])?;
    out.lines().find_map(|line| {
        let mut words = line.split_whitespace();
        let (local, unit) = (words.next()?, words.next()?);
        tame(
            unit.strip_suffix(".socket")
                .filter(|_| in_the_way(local, port))?,
        )
    })
}

/// The lines of `ss` for the listeners in the way.
fn listeners(run: Run<'_>, port: u16) -> Vec<String> {
    let filter = format!(":{port}");
    run("ss", &["-Hltnp", "sport", "=", &filter])
        .unwrap_or_default()
        .lines()
        .filter(|l| {
            l.split_whitespace()
                .nth(3)
                .is_some_and(|local| in_the_way(local, port))
        })
        .map(str::to_owned)
        .collect()
}

/// The process ids behind the listeners, as far as this caller may see them (root sees all).
pub fn pids(run: Run<'_>, port: u16) -> Vec<u32> {
    listeners(run, port)
        .iter()
        .flat_map(|l| l.split("pid=").skip(1))
        .filter_map(|rest| {
            rest.split(|c: char| !c.is_ascii_digit())
                .next()?
                .parse()
                .ok()
        })
        .collect()
}

/// Who holds the port, by name: the socket unit, else the program. `None` when this caller cannot tell.
pub fn holder(run: Run<'_>, port: u16) -> Option<String> {
    socket_unit(run, port).or_else(|| {
        listeners(run, port).iter().find_map(|l| {
            let name = l.split_once("users:((\"")?.1.split('"').next()?;
            // systemd holding it is a socket unit, which would have been named above
            tame(name).filter(|n| n != "systemd")
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_port_is_the_one_the_configuration_names() {
        assert_eq!(
            in_config(Some("# x\nPort 2230\nListenAddress 127.0.0.1\n")),
            2230
        );
        assert_eq!(in_config(Some("ListenAddress 127.0.0.1\n")), AGENT_PORT);
        assert_eq!(in_config(Some("Port 0\n")), AGENT_PORT);
        assert_eq!(in_config(None), AGENT_PORT);
    }

    fn machine(
        sockets: &'static str,
        ss: &'static str,
    ) -> impl Fn(&str, &[&str]) -> Option<String> {
        move |cmd, _| match cmd {
            "systemctl" => Some(sockets.to_owned()),
            "ss" => Some(ss.to_owned()),
            _ => None,
        }
    }

    #[test]
    fn a_socket_unit_is_named_before_the_program_behind_it() {
        let run = machine(
            "[::]:2222 git-proxy.socket git-proxy.service\n/run/x.sock x.socket x.service\n",
            "LISTEN 0 4096 *:2222 *:* users:((\"systemd\",pid=1,fd=40))\n",
        );
        assert_eq!(holder(&run, 2222).as_deref(), Some("git-proxy"));
        assert_eq!(pids(&run, 2222), [1]);
        assert_eq!(holder(&run, 2223), None);
    }

    #[test]
    fn a_program_is_named_and_one_on_another_address_is_not_in_the_way() {
        let run = machine(
            "192.0.2.7:2222 elsewhere.socket elsewhere.service\n",
            "LISTEN 0 128 192.0.2.7:2222 0.0.0.0:* users:((\"other\",pid=7,fd=3))\nLISTEN 0 128 0.0.0.0:2222 0.0.0.0:* users:((\"gitd\",pid=812,fd=3),(\"gitd\",pid=813,fd=3))\n",
        );
        assert_eq!(holder(&run, 2222).as_deref(), Some("gitd"));
        assert_eq!(pids(&run, 2222), [812, 813]);
        let nobody = machine("", "LISTEN 0 128 0.0.0.0:2222 0.0.0.0:*\n");
        assert_eq!((holder(&nobody, 2222), pids(&nobody, 2222)), (None, vec![]));
    }
}

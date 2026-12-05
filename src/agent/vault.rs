//! Where the sign-in of `stonewave login` is kept: the keychain of the system (Windows Credential Manager, macOS Keychain, the Secret
//! Service on Linux), through the `keyring` crate, and nowhere else. No file, no environment variable, no log.
//!
//! Three entries, so that a Windows entry (a few kilobytes at most) is never too small and the menu can show who is signed in
//! without reading a secret: the access token, the renewal token and the plain facts (who, which company, until when).
//!
//! Where there is no keychain (a server without a session bus, a locked or silent keychain) every call says so with
//! [`VaultError`]; the commands then do not store anything and say it. `STONEWAVE_KEYCHAIN=off` switches the keychain off on purpose.

use std::fmt;
use std::sync::mpsc;
use std::time::Duration;

/// The keychain is unavailable or did not answer. The text is a short German sentence part, safe to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VaultError(pub String);

impl VaultError {
    /// The short reason in the language of the text for people. The reasons are a fixed set of German parts; each has its English twin, and
    /// a reason that is not in the table is shown as it is.
    pub fn text(&self, lang: crate::lang::Lang) -> String {
        match lang {
            crate::lang::Lang::De => self.0.clone(),
            crate::lang::Lang::En => REASONS
                .iter()
                .find(|(de, _)| *de == self.0)
                .map_or_else(|| self.0.clone(), |(_, en)| (*en).to_owned()),
        }
    }
}

/// (German, English) of every reason this file gives.
const REASONS: [(&str, &str); 7] = [
    (
        "der Schlüsselbund ist ausgeschaltet (STONEWAVE_KEYCHAIN=off)",
        "the keychain is switched off (STONEWAVE_KEYCHAIN=off)",
    ),
    (
        "der Schlüsselbund antwortet nicht",
        "the keychain does not answer",
    ),
    (
        "der Eintrag im Schlüsselbund ist beschädigt",
        "the entry in the keychain is damaged",
    ),
    (
        "dieser Computer hat keinen Schlüsselbund",
        "this computer has no keychain",
    ),
    (
        "der Schlüsselbund ist gesperrt oder nicht erreichbar",
        "the keychain is locked or cannot be reached",
    ),
    (
        "der Eintrag ist für den Schlüsselbund zu lang",
        "the entry is too long for the keychain",
    ),
    (
        "der Schlüsselbund hat den Zugriff abgelehnt",
        "the keychain refused the access",
    ),
];

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A place for small named secrets. A missing name is `Ok(None)` / `Ok(())`, never an error.
pub trait Vault {
    fn get(&self, name: &str) -> Result<Option<String>, VaultError>;
    fn set(&self, name: &str, value: &str) -> Result<(), VaultError>;
    fn delete(&self, name: &str) -> Result<(), VaultError>;
}

/// The service name the entries are filed under.
pub const SERVICE: &str = "stonewave-cli";
/// How long the keychain may take before it counts as "not there" (a locked keychain can ask the person and wait for ever).
const TIMEOUT: Duration = Duration::from_secs(10);

/// The keychain of this system.
pub struct Keychain {
    service: String,
    off: bool,
}

impl Keychain {
    /// The system's keychain, unless `STONEWAVE_KEYCHAIN=off` says not to use any.
    pub fn system() -> Keychain {
        Keychain {
            service: SERVICE.to_owned(),
            off: std::env::var("STONEWAVE_KEYCHAIN").is_ok_and(|v| v.eq_ignore_ascii_case("off")),
        }
    }

    #[cfg(test)]
    pub fn named(service: &str) -> Keychain {
        Keychain {
            service: service.to_owned(),
            off: false,
        }
    }

    fn run<T: Send + 'static>(
        &self,
        f: impl FnOnce(&str) -> Result<T, VaultError> + Send + 'static,
    ) -> Result<T, VaultError> {
        if self.off {
            return Err(VaultError(
                "der Schlüsselbund ist ausgeschaltet (STONEWAVE_KEYCHAIN=off)".into(),
            ));
        }
        let service = self.service.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f(&service));
        });
        rx.recv_timeout(TIMEOUT)
            .unwrap_or_else(|_| Err(VaultError("der Schlüsselbund antwortet nicht".into())))
    }
}

fn why(e: &keyring::Error) -> VaultError {
    // only a short, fixed kind of text: whatever the system wrote could carry names and paths
    VaultError(
        match e {
            keyring::Error::NoDefaultStore => "dieser Computer hat keinen Schlüsselbund",
            keyring::Error::NoStorageAccess(_) => {
                "der Schlüsselbund ist gesperrt oder nicht erreichbar"
            }
            keyring::Error::TooLong(..) => "der Eintrag ist für den Schlüsselbund zu lang",
            _ => "der Schlüsselbund hat den Zugriff abgelehnt",
        }
        .to_owned(),
    )
}

impl Vault for Keychain {
    fn get(&self, name: &str) -> Result<Option<String>, VaultError> {
        let name = name.to_owned();
        self.run(move |service| {
            let entry = keyring::Entry::new(service, &name).map_err(|e| why(&e))?;
            match entry.get_secret() {
                Ok(v) => String::from_utf8(v)
                    .map(Some)
                    .map_err(|_| VaultError("der Eintrag im Schlüsselbund ist beschädigt".into())),
                Err(keyring::Error::NoEntry) => Ok(None),
                Err(e) => Err(why(&e)),
            }
        })
    }

    fn set(&self, name: &str, value: &str) -> Result<(), VaultError> {
        let (name, value) = (name.to_owned(), value.to_owned());
        self.run(move |service| {
            keyring::Entry::new(service, &name)
                .and_then(|e| e.set_secret(value.as_bytes()))
                .map_err(|e| why(&e))
        })
    }

    fn delete(&self, name: &str) -> Result<(), VaultError> {
        let name = name.to_owned();
        self.run(move |service| {
            let entry = keyring::Entry::new(service, &name).map_err(|e| why(&e))?;
            match entry.delete_credential() {
                Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                Err(e) => Err(why(&e)),
            }
        })
    }
}

/// A keychain in memory, for tests: nothing touches the real one.
#[cfg(test)]
pub struct MemVault {
    items: std::cell::RefCell<std::collections::BTreeMap<String, String>>,
    pub broken: std::cell::Cell<bool>,
}

#[cfg(test)]
impl MemVault {
    pub fn new() -> MemVault {
        MemVault {
            items: std::cell::RefCell::new(std::collections::BTreeMap::new()),
            broken: std::cell::Cell::new(false),
        }
    }

    pub fn names(&self) -> Vec<String> {
        self.items.borrow().keys().cloned().collect()
    }

    fn check(&self) -> Result<(), VaultError> {
        if self.broken.get() {
            Err(VaultError(
                "dieser Computer hat keinen Schlüsselbund".into(),
            ))
        } else {
            Ok(())
        }
    }
}

#[cfg(test)]
impl Vault for MemVault {
    fn get(&self, name: &str) -> Result<Option<String>, VaultError> {
        self.check()?;
        Ok(self.items.borrow().get(name).cloned())
    }

    fn set(&self, name: &str, value: &str) -> Result<(), VaultError> {
        self.check()?;
        self.items
            .borrow_mut()
            .insert(name.to_owned(), value.to_owned());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<(), VaultError> {
        self.check()?;
        self.items.borrow_mut().remove(name);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_has_an_english_twin() {
        use crate::lang::Lang;
        for (de, _) in REASONS {
            let e = VaultError(de.to_owned());
            assert_eq!(e.text(Lang::De), de);
            let en = e.text(Lang::En);
            assert!(en != de && !en.contains("Schlüssel"), "{de} -> {en}");
        }
        // the sentences this file really makes are all in the table
        for made in [
            "der Schlüsselbund ist ausgeschaltet (STONEWAVE_KEYCHAIN=off)",
            "der Schlüsselbund antwortet nicht",
            "der Eintrag im Schlüsselbund ist beschädigt",
            "dieser Computer hat keinen Schlüsselbund",
        ] {
            assert!(REASONS.iter().any(|(de, _)| *de == made), "{made}");
        }
        assert!(
            REASONS
                .iter()
                .any(|(de, _)| de.contains("gesperrt") || de.contains("zu lang"))
        );
    }

    #[test]
    fn the_memory_vault_behaves_like_the_contract() {
        let v = MemVault::new();
        assert_eq!(v.get("a"), Ok(None));
        v.set("a", "1").unwrap();
        assert_eq!(v.get("a"), Ok(Some("1".into())));
        v.delete("a").unwrap();
        v.delete("a").unwrap();
        assert_eq!(v.get("a"), Ok(None));
        v.broken.set(true);
        assert!(v.get("a").is_err() && v.set("a", "x").is_err());
    }

    #[test]
    fn the_keychain_can_be_switched_off() {
        let k = Keychain {
            service: "unused".into(),
            off: true,
        };
        let e = k.get("x").unwrap_err();
        assert!(e.0.contains("ausgeschaltet"));
        assert!(k.set("x", "y").is_err() && k.delete("x").is_err());
    }

    /// Talks to the REAL keychain of the person running the tests, under a service name made up for this run, and removes what it made.
    /// Not part of CI (a runner may have no keychain): `cargo test real_keychain -- --ignored`.
    #[test]
    #[ignore = "uses the real keychain of this computer"]
    fn real_keychain_round_trip_under_a_test_name() {
        let svc = format!(
            "stonewave-cli-test-{}-{}",
            std::process::id(),
            crate::agent::timefmt::now_secs()
        );
        let k = Keychain::named(&svc);
        assert_eq!(k.get("access").unwrap(), None);
        k.set("access", "fake-test-token-0123456789").unwrap();
        assert_eq!(
            k.get("access").unwrap().as_deref(),
            Some("fake-test-token-0123456789")
        );
        k.set("access", "second-fake-value-0123456789").unwrap();
        assert_eq!(
            k.get("access").unwrap().as_deref(),
            Some("second-fake-value-0123456789")
        );
        // the longest token the CLI keeps (2560 characters) fits
        let long = "a".repeat(2560);
        k.set("access", &long).unwrap();
        assert_eq!(k.get("access").unwrap().as_deref(), Some(long.as_str()));
        k.delete("access").unwrap();
        assert_eq!(k.get("access").unwrap(), None);
        k.delete("access").unwrap();
    }
}

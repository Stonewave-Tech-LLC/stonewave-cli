//! The language of everything the program says to a person: German unless `--lang en` asks for English.
//!
//! One enum for every command. The flag is global (`stonewave --lang en doctor`, `stonewave doctor --lang en`): `main` takes it out of the
//! words before any command reads them, see `take_lang` there. JSON never depends on it: machines read the same keys and values in both.

/// The language of the text for people: German like the full-screen menu unless `--lang en` says otherwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Lang {
    #[default]
    De,
    En,
}

impl Lang {
    pub fn parse(s: &str) -> Option<Lang> {
        match s {
            "de" => Some(Lang::De),
            "en" => Some(Lang::En),
            _ => None,
        }
    }

    /// The value `--lang` takes.
    pub fn code(self) -> &'static str {
        match self {
            Lang::De => "de",
            Lang::En => "en",
        }
    }

    pub fn is_de(self) -> bool {
        self == Lang::De
    }

    /// The German or the English text.
    pub fn pick<T>(self, de: T, en: T) -> T {
        match self {
            Lang::De => de,
            Lang::En => en,
        }
    }
}

/// Takes every `--lang <de|en>` and `--lang=<de|en>` out of the words, wherever it stands (but not after a bare `--`, where the words belong
/// to another program). The last one wins. `Ok(None)`: none was given, so the default (German) applies.
pub fn take(raw: Vec<String>) -> Result<(Vec<String>, Option<Lang>), String> {
    let mut rest = Vec::with_capacity(raw.len());
    let mut lang = None;
    let mut it = raw.into_iter();
    while let Some(a) = it.next() {
        if a == "--" {
            rest.push(a);
            rest.extend(it.by_ref());
            break;
        }
        let value = match a.split_once('=') {
            Some(("--lang", v)) => Some(v.to_owned()),
            _ if a == "--lang" => Some(it.next().ok_or("--lang needs a value")?),
            _ => None,
        };
        match value {
            Some(v) => lang = Some(Lang::parse(&v).ok_or("--lang: de or en")?),
            None => rest.push(a),
        }
    }
    Ok((rest, lang))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn german_is_the_default() {
        assert_eq!(Lang::default(), Lang::De);
        assert_eq!(Lang::parse("en"), Some(Lang::En));
        assert_eq!(Lang::parse("fr"), None);
        assert_eq!(Lang::En.code(), "en");
    }

    #[test]
    fn the_flag_is_taken_out_before_or_after_the_command() {
        assert_eq!(take(w(&["doctor"])), Ok((w(&["doctor"]), None)));
        assert_eq!(
            take(w(&["--lang", "en", "doctor"])),
            Ok((w(&["doctor"]), Some(Lang::En)))
        );
        assert_eq!(
            take(w(&["doctor", "--json", "--lang=en"])),
            Ok((w(&["doctor", "--json"]), Some(Lang::En)))
        );
        assert_eq!(
            take(w(&["server", "--lang", "de", "updates", "--lang=en"])),
            Ok((w(&["server", "updates"]), Some(Lang::En)))
        );
    }

    #[test]
    fn a_wrong_or_missing_language_is_refused() {
        assert_eq!(take(w(&["--lang", "fr"])), Err("--lang: de or en".into()));
        assert_eq!(
            take(w(&["doctor", "--lang"])),
            Err("--lang needs a value".into())
        );
    }

    #[test]
    fn words_after_a_bare_double_dash_are_left_alone() {
        assert_eq!(
            take(w(&["agent", "run", "--", "tool", "--lang", "xx"])),
            Ok((w(&["agent", "run", "--", "tool", "--lang", "xx"]), None))
        );
    }
}

//! The German words the full-screen menu and the plain menu (`stonewave --plain`) share, so the two cannot drift apart. The full screen
//! (`tui::view`) and the plain screen (`menu`) both take these; a test reads the main screen of each and checks that they say the same.

pub const MAIN_HEADING: &str = "Agenten auf diesem Computer";
pub const NO_AGENT: &str = "Noch kein Agent verbunden.";
pub const ADD_AGENT: &str = "Agent hinzufügen …";
pub const CONNECT_AGENT: &str = "Agent verbinden …";
pub const STATUS: &str = "Status";
pub const QUIT: &str = "Beenden";

pub const FOUND: &str = "gefunden";
pub const NOT_FOUND: &str = "nicht gefunden";

pub const KEY_FILE: &str = "Schlüsseldatei";
pub const KEY_FILE_MISSING: &str = "Schlüsseldatei FEHLT";

pub const STATION_PAUSED: &str = "pausiert";
pub const NO_STATION: &str = "keine Station";

pub const ROOT_HEADING: &str = "Du bist als root angemeldet";
pub const ROOT_AGENTS: &str = "Agenten werden unter deinem normalen Benutzer verbunden, damit ihr Schlüssel nicht root gehört. Beende das Menü und starte `stonewave` ohne sudo.";
pub const ROOT_SERVER: &str =
    "Um diesen SERVER mit Wave zu verbinden (Modul Systems), nimm: sudo stonewave connect";

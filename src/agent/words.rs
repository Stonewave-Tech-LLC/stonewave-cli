//! The German words the full-screen menu and the plain menu (`stonewave --plain`) share, so the two cannot drift apart. The full screen
//! (`tui::view`) and the plain screen (`menu`) both take these; a test reads the main screen of each and checks that they say the same.

pub const MAIN_HEADING: &str = "Agenten auf diesem Computer";
pub const NO_AGENT: &str = "Noch kein Agent verbunden.";
pub const ADD_AGENT: &str = "Agent hinzufügen …";
pub const CONNECT_AGENT: &str = "Agent verbinden (für Server, fortgeschritten) …";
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

// ------------------------------------------------------------------ the start page and its areas

pub const TAGLINE: &str = "Dein Stonewave-Werkzeug";

// The key hints at the bottom of the menu. Only keys that work on that page are named: on the start page q (and Esc) leaves the menu,
// on every page below it Esc, q and the left arrow go back one page.
pub const HINT_START: &str = "↑↓ wählen · Enter öffnen · q beenden";
pub const HINT_PICK_BACK: &str = "↑↓ wählen · Enter öffnen · Esc oder q zurück";
pub const HINT_BACK: &str = "Esc oder q zurück";
pub const HINT_SIGN_IN_BACK: &str = "Enter anmelden · Esc oder q zurück";
pub const HINT_LINK_BACK: &str = "↑↓ wählen · Enter Link zeigen · Esc oder q zurück";
pub const HINT_SCROLL_BACK: &str = "↑↓ blättern · Enter, Esc oder q zurück";
pub const HINT_RUN_BACK: &str = "↑↓ wählen · Enter ausführen · Esc oder q zurück";
pub const HINT_OPEN_BACK: &str = "Enter öffnen · Esc oder q zurück";

/// The agents page: what was found on this computer, under the sentence that nothing is connected.
pub const FOUND_HEADING: &str = "Auf diesem Computer gefunden:";
pub const START_HEADING: &str = "Was möchtest du tun?";
pub const NOT_SIGNED_IN: &str = "nicht angemeldet";

pub const AREA_AGENTS: &str = "Agenten";
pub const AREA_SERVER: &str = "Server";
pub const AREA_COMPANY: &str = "Firma";
pub const AREA_FLEET: &str = "Flotte";
pub const AREA_SIGN_IN: &str = "Anmelden";
pub const AREA_TOOL: &str = "Werkzeug";

pub const ROOT_ONLY_SERVER: &str = "Als root zeigt das Menü nur den Server-Bereich.";

/// One plain sentence per area that has nothing to press yet. No dead buttons: the page says this and offers Esc.
pub const COMPANY_SIGN_IN: &str = "Hier siehst du deine Firma in Wave: ihren Namen, die Mitglieder, die Module und die Einheiten. Dafür musst du dich einmal anmelden.";
pub const FLEET_SIGN_IN: &str = "Hier siehst du alle Agenten deiner Firma: wer gerade arbeitet, woran, und was auf eine Freigabe wartet. Dafür musst du dich einmal anmelden.";
pub const SIGN_IN_PROMPT: &str =
    "Drücke Enter: Der Browser öffnet sich, du bestätigst dort den Code, der hier stehen bleibt.";
pub const FLEET_LOADING: &str = "Die Flotte wird gelesen …";
/// Wave did not answer within the menu's time limit; the menu asks again by itself (the fleet).
pub const WAVE_SLOW: &str = "Wave antwortet gerade nicht. Das Menü versucht es gleich noch einmal.";
/// The same for a page that is not asked again by itself.
pub const WAVE_SLOW_ASK_AGAIN: &str =
    "Wave antwortet gerade nicht. Versuche es gleich noch einmal.";
/// The same inside the set-up steps (the sentence that follows says what Enter does).
pub const WAVE_SLOW_SHORT: &str = "Wave antwortet gerade nicht.";
pub const FLEET_NOT_YET: &str = "Die Flotte ist auf diesem Wave-Server noch nicht verfügbar.";
pub const FLEET_NOT_YET_SHORT: &str = "noch nicht verfügbar";
pub const FLEET_APPROVALS_IN_WAVE: &str = "Freigaben entscheidest du in Wave, nicht hier.";
pub const NO_KEYCHAIN: &str = "Dieser Computer hat keinen Schlüsselbund, deshalb merkt sich das Werkzeug keine Anmeldung. `stonewave whoami`, `stonewave company show` und `stonewave fleet` melden dich dann für den einen Aufruf an.";
pub const SIGNED_IN: &str = "angemeldet";
pub const SIGN_IN_EXPIRED: &str = "Anmeldung abgelaufen";
pub const SIGN_IN_AGAIN: &str = "Neu anmelden";
pub const SIGN_OUT: &str = "Abmelden …";

// server area
pub const SRV_CONNECT: &str = "Verbinden …";
pub const SRV_DISCONNECT: &str = "Trennen …";
pub const SRV_CHECK: &str = "Prüfen";
pub const SRV_STATE_PC: &str = "Zustand";
pub const SRV_HEALTH: &str = "Gesundheit";
pub const SRV_UPDATES: &str = "Updates";
pub const SRV_LOGS: &str = "Logs";
pub const SRV_STATUS: &str = "Zustand der Leitung";
pub const SRV_SETUP: &str = "Einrichten …";
pub const SRV_REVOKE: &str = "Zugang sperren …";
pub const NEEDS_ROOT: &str = "braucht root";

// "Agent hinzufügen"
pub const WAY_QUESTION: &str = "Welchen Agenten möchtest du hinzufügen?";
pub const WAY_BRING: &str = "Einen Agenten mitbringen, den ich schon habe";
pub const WAY_HOSTED: &str = "Einen Agenten, den Wave für mich betreibt";
pub const WAY_CREATE: &str = "Einen neuen Agenten in Wave erstellen";
pub const WAY_BRING_NOTE: &str =
    "Zum Beispiel Claude Code, Codex oder Grok Build auf diesem Computer.";
pub const WAY_HOSTED_NOTE: &str = "Zum Beispiel ein Gemini-Agent.";
pub const WAY_CREATE_NOTE: &str = "Zum Beispiel eine Assistentin, die nur in Wave lebt.";
pub const HOSTED_SOON: &str = "Kommt bald: Wave bereitet das gerade vor. Bis dahin richtet Stonewave gehostete Agenten für dich ein.";
pub const CREATE_SOON: &str = "Kommt bald: Das Anlegen in Wave wird gerade gebaut.";

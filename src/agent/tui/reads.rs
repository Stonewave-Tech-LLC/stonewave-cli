//! Reads of Wave that run beside the menu, so the keyboard and the screen never wait for the network.
//!
//! A read is a job (a closure that may block for a long time). It runs on its own thread; the loop looks at its channel every frame
//! (`poll`). Each kind has at most one running read:
//! - the fleet: while one runs, no second one is started (an idle tick does not stack reads). After the menu's time limit the person is
//!   told once and the read goes on; if it answers later, the answer is taken over;
//! - the rooms of the set-up wizard and a command that asks Wave (the company page): when the limit passes, or the person leaves the
//!   step, the answer is no longer wanted. The command is stopped through its own handle; a rooms read cannot be stopped, its answer is
//!   dropped when it comes.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use super::model::{App, Event, ReadKind, Room};
use crate::agent::signin::{AccountErr, AccountView, FleetErr, FleetView};
use crate::agent::words;

pub type FleetJob = Box<dyn FnOnce() -> Result<FleetView, FleetErr> + Send>;
pub type AccountJob = Box<dyn FnOnce() -> Result<AccountView, AccountErr> + Send>;
pub type RoomsJob = Box<dyn FnOnce() -> Result<Vec<Room>, String> + Send>;
/// A command that asks Wave. It must end soon after the flag is set (and stop its child process).
pub type CaptureJob = Box<dyn FnOnce(Arc<AtomicBool>) -> (i32, Vec<String>) + Send>;

/// What a command wrote: its exit code and its lines.
type Captured = (i32, Vec<String>);

struct Slot<T> {
    rx: Receiver<T>,
    deadline: Instant,
    /// The person has been told that Wave is slow; the read itself still runs.
    told: bool,
}

pub struct Reads {
    limit: Duration,
    fleet: Option<Slot<Result<FleetView, FleetErr>>>,
    account: Option<Slot<Result<AccountView, AccountErr>>>,
    rooms: Option<Slot<Result<Vec<Room>, String>>>,
    capture: Option<(Slot<Captured>, Arc<AtomicBool>)>,
}

fn run<T: Send + 'static>(
    limit: Duration,
    now: Instant,
    job: impl FnOnce() -> T + Send + 'static,
) -> Slot<T> {
    let (tx, rx) = mpsc::channel();
    // when the thread cannot be made, the closure (and the sender) is dropped: the receiver then says "disconnected"
    let _ = std::thread::Builder::new().spawn(move || {
        let _ = tx.send(job());
    });
    Slot {
        rx,
        deadline: now + limit,
        told: false,
    }
}

impl Reads {
    pub fn new(limit: Duration) -> Reads {
        Reads {
            limit,
            fleet: None,
            account: None,
            rooms: None,
            capture: None,
        }
    }

    /// Whether anything is running or still being waited for (the loop then looks at the channels every frame).
    pub fn pending(&self) -> bool {
        self.fleet.is_some()
            || self.account.is_some()
            || self.rooms.is_some()
            || self.capture.is_some()
    }

    /// Whether a new fleet read may start: only when none runs.
    pub fn fleet_free(&self) -> bool {
        self.fleet.is_none()
    }

    /// Whether a new account read may start: only when none runs.
    pub fn account_free(&self) -> bool {
        self.account.is_none()
    }

    pub fn start_account(&mut self, job: AccountJob, now: Instant) {
        self.account = Some(run(self.limit, now, job));
    }

    pub fn start_fleet(&mut self, job: FleetJob, now: Instant) {
        self.fleet = Some(run(self.limit, now, job));
    }

    /// A new rooms read replaces an older one (whose answer is then dropped).
    pub fn start_rooms(&mut self, job: RoomsJob, now: Instant) {
        self.rooms = Some(run(self.limit, now, job));
    }

    pub fn start_capture(&mut self, job: CaptureJob, now: Instant) {
        if let Some((_, old)) = self.capture.take() {
            old.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancel);
        self.capture = Some((run(self.limit, now, move || job(flag)), cancel));
    }

    /// What has arrived or run out of time. Answers nobody waits for any more are dropped (a command is stopped).
    pub fn poll(&mut self, app: &App, now: Instant) -> Vec<Event> {
        let mut out = Vec::new();

        if let Some(s) = &mut self.fleet {
            match s.rx.try_recv() {
                Ok(r) => {
                    self.fleet = None;
                    // a late answer is taken over (it is only a picture of Wave), but not without a sign-in
                    if app.signed_in() {
                        out.push(Event::Fleet(r));
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.fleet = None;
                    if app.signed_in() {
                        out.push(Event::FleetSlow);
                    }
                }
                Err(TryRecvError::Empty) => {
                    if !s.told && now >= s.deadline {
                        s.told = true;
                        if app.signed_in() {
                            out.push(Event::FleetSlow);
                        }
                    }
                }
            }
        }

        if let Some(s) = &mut self.account {
            match s.rx.try_recv() {
                Ok(r) => {
                    self.account = None;
                    // a late answer is taken over, but not without a sign-in
                    if app.signed_in() {
                        out.push(Event::Account(r));
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.account = None;
                    if app.signed_in() {
                        out.push(Event::Account(Err(AccountErr::Network)));
                    }
                }
                Err(TryRecvError::Empty) => {
                    if !s.told && now >= s.deadline {
                        s.told = true;
                        if app.signed_in() {
                            out.push(Event::AccountSlow);
                        }
                    }
                }
            }
        }

        if app.reading != Some(ReadKind::Rooms) {
            self.rooms = None;
        } else if let Some(s) = &self.rooms {
            match s.rx.try_recv() {
                Ok(r) => {
                    self.rooms = None;
                    out.push(Event::Rooms(r));
                }
                Err(TryRecvError::Disconnected) => {
                    self.rooms = None;
                    out.push(Event::Rooms(Err(words::WAVE_SLOW_SHORT.into())));
                }
                Err(TryRecvError::Empty) if now >= s.deadline => {
                    self.rooms = None;
                    out.push(Event::Rooms(Err(words::WAVE_SLOW_SHORT.into())));
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        if app.reading != Some(ReadKind::Company) {
            if let Some((_, cancel)) = self.capture.take() {
                cancel.store(true, Ordering::SeqCst);
            }
        } else if let Some((s, cancel)) = &self.capture {
            match s.rx.try_recv() {
                Ok((code, lines)) => {
                    self.capture = None;
                    out.push(Event::Output { code, lines });
                }
                Err(TryRecvError::Disconnected) => {
                    self.capture = None;
                    out.push(Event::CaptureSlow);
                }
                Err(TryRecvError::Empty) if now >= s.deadline => {
                    cancel.store(true, Ordering::SeqCst);
                    self.capture = None;
                    out.push(Event::CaptureSlow);
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        out
    }
}

/// How long the end of the menu waits for a running command to be stopped. The job answers only after it killed and reaped its
/// child, which takes a few tens of milliseconds; the wait is bounded so a stuck job cannot hold the terminal.
const STOP_WAIT: Duration = Duration::from_millis(500);

impl Drop for Reads {
    /// The menu ends: a command that still runs is stopped, and the menu waits (at most `STOP_WAIT`) until it is, so the command
    /// does not outlive the menu.
    fn drop(&mut self) {
        if let Some((slot, cancel)) = self.capture.take() {
            cancel.store(true, Ordering::SeqCst);
            let _ = slot.rx.recv_timeout(STOP_WAIT);
        }
    }
}

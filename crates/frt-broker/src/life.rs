//! Rules for the life of a store: when it starts, ends and starts again. And for the life of an app:
//! when it is suspended, frozen and stopped. No clock, files or processes. Events and times go in,
//! and the loop does what comes out.
//!
//! Each start of a store, and each request to an app to save, has a number of its own. Reports with
//! an old number change nothing.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct Rules {
    /// A store ends after nobody has used it for this long.
    pub idle: Duration,
    /// After this long without a failure, earlier ones no longer count.
    pub healthy: Duration,
    /// The first failure has no pause, the second this one. Then it doubles.
    pub pause: Duration,
    pub longest_pause: Duration,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            idle: Duration::from_secs(120),
            healthy: Duration::from_secs(60),
            pause: Duration::from_secs(1),
            longest_pause: Duration::from_secs(60),
        }
    }
}

impl Rules {
    #[must_use]
    pub fn pause_after(&self, failures: u32) -> Duration {
        match failures {
            0 | 1 => Duration::ZERO,
            n => (self.pause)
                .saturating_mul(1 << (n - 2).min(16))
                .min(self.longest_pause),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action<W> {
    Start(u64),
    /// Close the control channel. The store then finishes and ends by itself.
    Stop(u64),
    /// The store with this number serves the request now.
    Serve(u64, W),
    /// The start has failed, or the request has waited for too long.
    Refuse(W),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Stopped,
    Starting,
    Running,
    /// It gets no more requests, but its process may still have the files open.
    Stopping,
}

#[derive(Debug, Clone, Copy)]
enum State {
    /// Does not start before `until`.
    Stopped {
        until: Option<Instant>,
    },
    Starting,
    Running {
        since: Instant,
        unused: Option<Instant>,
    },
    Stopping {
        failed: bool,
    },
}

/// One database. `W` is a request that waits for its store.
#[derive(Debug)]
pub struct StoreLife<W> {
    rules: Rules,
    numbers: Arc<AtomicU64>,
    state: State,
    /// The last start.
    run: u64,
    failures: u32,
    /// Why the start with this number failed.
    reason: Option<(u64, String)>,
    waiting: Vec<(W, Instant)>,
}

impl<W: Copy> StoreLife<W> {
    pub fn new(rules: Rules, numbers: Arc<AtomicU64>) -> Self {
        Self {
            rules,
            numbers,
            state: State::Stopped { until: None },
            run: 0,
            failures: 0,
            reason: None,
            waiting: Vec::new(),
        }
    }

    #[must_use]
    pub fn phase(&self) -> Phase {
        match self.state {
            State::Stopped { .. } => Phase::Stopped,
            State::Starting => Phase::Starting,
            State::Running { .. } => Phase::Running,
            State::Stopping { .. } => Phase::Stopping,
        }
    }

    #[must_use]
    pub fn run(&self) -> u64 {
        self.run
    }

    /// Since the last healthy time.
    #[must_use]
    pub fn failures(&self) -> u32 {
        self.failures
    }

    #[must_use]
    pub fn last_failure(&self) -> Option<&str> {
        self.reason.as_ref().map(|(_, reason)| reason.as_str())
    }

    /// Whether the store failed and gets no more requests, although its process may still run.
    #[must_use]
    pub fn is_lost(&self) -> bool {
        matches!(self.state, State::Stopping { failed: true })
    }

    /// Why this start or the store after it failed.
    #[must_use]
    pub fn failure_of(&self, run: u64) -> Option<&str> {
        let (of, reason) = self.reason.as_ref()?;
        (*of == run).then_some(reason)
    }

    /// Somebody needs the store, and waits for it until `until`.
    pub fn request(&mut self, who: W, until: Instant, now: Instant) -> Vec<Action<W>> {
        if let State::Running { unused, .. } = &mut self.state {
            *unused = unused.map(|_| now);
            return vec![Action::Serve(self.run, who)];
        }
        self.waiting.push((who, until));
        self.tick(now)
    }

    /// Remove and return the waiting requests for which `gone` holds.
    pub fn withdraw(&mut self, gone: impl Fn(&W) -> bool) -> Vec<W> {
        let left = self.waiting.extract_if(.., |(who, _)| gone(who));
        left.map(|(who, _)| who).collect()
    }

    /// The store is open and has exactly the rights of the state.
    pub fn ready(&mut self, run: u64, now: Instant) -> Vec<Action<W>> {
        if run != self.run || !matches!(self.state, State::Starting) {
            return vec![];
        }
        self.state = State::Running {
            since: now,
            unused: Some(now),
        };
        let waiting = self.waiting.drain(..);
        waiting.map(|(who, _)| Action::Serve(run, who)).collect()
    }

    /// The start has failed. Its process may still run, so [`StoreLife::ended`] must follow.
    pub fn failed(&mut self, run: u64, reason: String) -> Vec<Action<W>> {
        if run != self.run || !matches!(self.state, State::Starting) {
            return vec![];
        }
        self.reason = Some((run, reason));
        self.state = State::Stopping { failed: true };
        let waiting = self.waiting.drain(..);
        waiting.map(|(who, _)| Action::Refuse(who)).collect()
    }

    /// The store can no longer be reached, and nobody has asked for that.
    pub fn closed(&mut self, run: u64, now: Instant) -> Vec<Action<W>> {
        match self.state {
            State::Starting => return self.failed(run, "it ended while starting".into()),
            State::Running { since, .. } if run == self.run => {
                self.was_running(since, now);
                self.state = State::Stopping { failed: true };
            }
            _ => {}
        }
        vec![]
    }

    /// Its process has ended, or there never was one.
    pub fn ended(&mut self, run: u64, reason: &str, now: Instant) -> Vec<Action<W>> {
        if run != self.run {
            return vec![];
        }
        let mut actions = self.closed(run, now);
        if let State::Stopping { failed } = self.state {
            let mut until = None;
            if failed {
                self.failures += 1;
                until = Some(now + self.rules.pause_after(self.failures));
                if self.reason.as_ref().is_none_or(|(of, _)| *of != run) {
                    self.reason = Some((run, reason.to_owned()));
                }
            }
            self.state = State::Stopped { until };
        }
        actions.extend(self.tick(now));
        actions
    }

    /// Whether the store has an open channel or an unfinished call.
    pub fn used(&mut self, run: u64, used: bool, now: Instant) {
        if run == self.run
            && let State::Running { unused, .. } = &mut self.state
        {
            *unused = (!used).then(|| unused.unwrap_or(now));
        }
    }

    /// Somebody has just used the store without a channel or a call, so its idle time begins again.
    pub fn touched(&mut self, run: u64, now: Instant) {
        if run == self.run
            && let State::Running { unused, .. } = &mut self.state
        {
            *unused = unused.map(|_| now);
        }
    }

    /// Whether anybody waits for it.
    #[must_use]
    pub fn is_awaited(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Do what is due.
    pub fn tick(&mut self, now: Instant) -> Vec<Action<W>> {
        let late = self.waiting.extract_if(.., |(_, until)| *until <= now);
        let mut actions: Vec<_> = late.map(|(who, _)| Action::Refuse(who)).collect();
        match self.state {
            State::Stopped { until }
                if !self.waiting.is_empty() && until.is_none_or(|u| u <= now) =>
            {
                self.run = self.numbers.fetch_add(1, Ordering::Relaxed) + 1;
                self.state = State::Starting;
                actions.push(Action::Start(self.run));
            }
            State::Running {
                since,
                unused: Some(unused),
            } if unused + self.rules.idle <= now => {
                self.was_running(since, now);
                self.state = State::Stopping { failed: false };
                actions.push(Action::Stop(self.run));
            }
            _ => {}
        }
        actions
    }

    /// When to call [`StoreLife::tick`] at the latest. `None` if nothing will happen by itself, so
    /// a broken database that nobody asks for wakes up nobody.
    #[must_use]
    pub fn next_due(&self) -> Option<Instant> {
        let requests = self.waiting.iter().map(|(_, until)| *until).min();
        let own = match self.state {
            State::Stopped { until } if !self.waiting.is_empty() => until,
            State::Running { unused, .. } => unused.map(|t| t + self.rules.idle),
            _ => None,
        };
        requests.into_iter().chain(own).min()
    }

    fn was_running(&mut self, since: Instant, now: Instant) {
        if now.saturating_duration_since(since) >= self.rules.healthy {
            self.failures = 0;
        }
    }
}

/// The sync service. It has the same starts, ends and pauses as a store, but one reason to run that
/// lasts: that somebody else can have something for this computer. When that is over, it runs for the
/// idle time of a store, so that others still hear of the last changes.
#[derive(Debug)]
pub struct SyncLife {
    life: StoreLife<()>,
    wanted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncAction {
    Start(u64),
    /// Close its channel. Then it says goodbye to everybody and ends by itself.
    Stop(u64),
}

impl SyncLife {
    #[must_use]
    pub fn new(rules: Rules, numbers: Arc<AtomicU64>) -> Self {
        Self {
            life: StoreLife::new(rules, numbers),
            wanted: false,
        }
    }

    /// Everything else that a store has too.
    #[must_use]
    pub fn life(&self) -> &StoreLife<()> {
        &self.life
    }

    pub fn want(&mut self, wanted: bool, now: Instant) -> Vec<SyncAction> {
        self.wanted = wanted;
        self.go_on(vec![], now)
    }

    /// It works now.
    pub fn ready(&mut self, run: u64, now: Instant) -> Vec<SyncAction> {
        let actions = self.life.ready(run, now);
        self.go_on(actions, now)
    }

    /// See [`StoreLife::failed`].
    pub fn failed(&mut self, run: u64, reason: String, now: Instant) -> Vec<SyncAction> {
        let actions = self.life.failed(run, reason);
        self.go_on(actions, now)
    }

    /// See [`StoreLife::closed`].
    pub fn closed(&mut self, run: u64, now: Instant) -> Vec<SyncAction> {
        let actions = self.life.closed(run, now);
        self.go_on(actions, now)
    }

    /// See [`StoreLife::ended`].
    pub fn ended(&mut self, run: u64, reason: &str, now: Instant) -> Vec<SyncAction> {
        let actions = self.life.ended(run, reason, now);
        self.go_on(actions, now)
    }

    pub fn tick(&mut self, now: Instant) -> Vec<SyncAction> {
        let actions = self.life.tick(now);
        self.go_on(actions, now)
    }

    #[must_use]
    pub fn next_due(&self) -> Option<Instant> {
        self.life.next_due()
    }

    fn go_on(&mut self, mut actions: Vec<Action<()>>, now: Instant) -> Vec<SyncAction> {
        const FOREVER: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
        match self.life.phase() {
            Phase::Running => self.life.used(self.life.run(), self.wanted, now),
            _ if !self.wanted => drop(self.life.withdraw(|()| true)),
            _ if !self.life.is_awaited() => {
                actions.extend(self.life.request((), now + FOREVER, now));
            }
            _ => {}
        }
        let actions = actions.into_iter().filter_map(|action| match action {
            Action::Start(run) => Some(SyncAction::Start(run)),
            Action::Stop(run) => Some(SyncAction::Stop(run)),
            Action::Serve(..) | Action::Refuse(()) => None,
        });
        actions.collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppAction {
    /// Ask the app to save. It answers with this number.
    Suspend(u64),
    Resume,
    Freeze,
    Thaw,
    /// Ask the app to save and end.
    Stop(u64),
    Kill,
    /// Give the app its share of the processor, or only the small one for the background.
    SetLow(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPhase {
    /// It has not connected to the broker yet.
    Starting,
    Running,
    /// Hidden, but it may go on.
    Background,
    /// Hidden, and still saving.
    Suspending,
    Frozen,
    /// It was asked to end, or killed.
    Stopping,
    /// The launch has no process. A hidden app may still restart when shown.
    Stopped,
}

/// Shared by all launches of one installed app. Only the two most recent
/// crashes matter until a third locks the app out.
#[derive(Debug, Default)]
pub struct Crashes {
    recent: std::collections::VecDeque<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restart {
    Now,
    WhenShown,
    StayClosed,
}

impl Crashes {
    /// Opening the app explicitly clears the lockout.
    pub fn opened(&mut self) {
        self.recent.clear();
    }

    /// The third crash in a rolling minute locks out automatic starts until opened again.
    pub fn crashed(&mut self, now: Instant, visible: bool, background: bool) -> Restart {
        if self.recent.len() < 3 {
            self.recent
                .retain(|&t| now.duration_since(t) < Duration::from_secs(60));
            self.recent.push_back(now);
        }
        if self.recent.len() == 3 {
            Restart::StayClosed
        } else if visible || background {
            Restart::Now
        } else {
            Restart::WhenShown
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum AppState {
    Starting { freeze_at: Option<Instant> },
    Running,
    Suspending { until: Instant },
    Frozen,
    Stopping { until: Option<Instant> },
}

/// One process of an app.
#[derive(Debug)]
pub struct AppLife {
    save: Duration,
    start: Duration,
    state: AppState,
    /// Events can be sent. Before that, a hidden app can only be frozen without a warning.
    connected: bool,
    /// It goes on while it is hidden.
    background: bool,
    /// `None` while it is visible.
    hidden_since: Option<Instant>,
    /// Of the last `Suspend` or `Stop`.
    number: u64,
}

impl AppLife {
    /// A visible app that has just been started. It has `save` for saving, and if it is hidden
    /// before it connects, `start` for connecting.
    #[must_use]
    pub fn new(save: Duration, start: Duration, background: bool) -> Self {
        Self {
            save,
            start,
            state: AppState::Starting { freeze_at: None },
            connected: false,
            background,
            hidden_since: None,
            number: 0,
        }
    }

    #[must_use]
    pub fn phase(&self) -> AppPhase {
        match self.state {
            AppState::Starting { .. } => AppPhase::Starting,
            AppState::Running if self.is_low() => AppPhase::Background,
            AppState::Running => AppPhase::Running,
            AppState::Suspending { .. } => AppPhase::Suspending,
            AppState::Frozen => AppPhase::Frozen,
            AppState::Stopping { .. } => AppPhase::Stopping,
        }
    }

    /// Whether the app has only the small share of the processor.
    #[must_use]
    pub fn is_low(&self) -> bool {
        self.background && self.hidden_since.is_some()
    }

    /// Since when a frozen app has been hidden.
    #[must_use]
    pub fn frozen_since(&self) -> Option<Instant> {
        let frozen = matches!(self.state, AppState::Frozen);
        self.hidden_since.filter(|_| frozen)
    }

    fn suspend(&mut self, now: Instant) -> Vec<AppAction> {
        self.number += 1;
        self.state = AppState::Suspending {
            until: now + self.save,
        };
        vec![AppAction::Suspend(self.number)]
    }

    pub fn connected(&mut self, now: Instant) -> Vec<AppAction> {
        self.connected = true;
        match self.state {
            AppState::Starting { .. } if self.background || self.hidden_since.is_none() => {
                self.state = AppState::Running
            }
            AppState::Starting { .. } => return self.suspend(now),
            _ => {}
        }
        vec![]
    }

    pub fn set_visible(&mut self, visible: bool, now: Instant) -> Vec<AppAction> {
        let was_hidden = self.hidden_since.is_some();
        self.hidden_since = (!visible).then(|| self.hidden_since.unwrap_or(now));
        if self.background {
            let changed = visible == was_hidden && !matches!(self.state, AppState::Stopping { .. });
            return changed
                .then_some(AppAction::SetLow(!visible))
                .into_iter()
                .collect();
        }
        match &mut self.state {
            AppState::Starting { freeze_at } => {
                *freeze_at = (!visible).then(|| freeze_at.unwrap_or(now + self.start));
                vec![]
            }
            AppState::Running if !visible => self.suspend(now),
            AppState::Suspending { .. } if visible => {
                self.state = AppState::Running;
                vec![AppAction::Resume]
            }
            AppState::Frozen if visible && self.connected => {
                self.state = AppState::Running;
                vec![AppAction::Thaw, AppAction::Resume]
            }
            AppState::Frozen if visible => {
                self.state = AppState::Starting { freeze_at: None };
                vec![AppAction::Thaw]
            }
            _ => vec![],
        }
    }

    /// The app has saved what the request with this number asked for.
    pub fn ready(&mut self, number: u64) -> Vec<AppAction> {
        match self.state {
            AppState::Suspending { .. } if number == self.number => {
                self.state = AppState::Frozen;
                vec![AppAction::Freeze]
            }
            AppState::Stopping { until: Some(_) } if number == self.number => {
                self.state = AppState::Stopping { until: None };
                vec![AppAction::Kill]
            }
            _ => vec![],
        }
    }

    /// End the app. A frozen one has already saved.
    pub fn stop(&mut self, now: Instant) -> Vec<AppAction> {
        match self.state {
            AppState::Stopping { .. } => vec![],
            AppState::Frozen => {
                self.state = AppState::Stopping { until: None };
                vec![AppAction::Kill]
            }
            _ => {
                self.number += 1;
                let until = Some(now + self.save);
                self.state = AppState::Stopping { until };
                vec![AppAction::Stop(self.number)]
            }
        }
    }

    /// Do what is due.
    pub fn tick(&mut self, now: Instant) -> Vec<AppAction> {
        if self.next_due().is_none_or(|due| due > now) {
            return vec![];
        }
        if matches!(self.state, AppState::Stopping { .. }) {
            self.state = AppState::Stopping { until: None };
            vec![AppAction::Kill]
        } else {
            self.state = AppState::Frozen;
            vec![AppAction::Freeze]
        }
    }

    /// When to call [`AppLife::tick`] at the latest.
    #[must_use]
    pub fn next_due(&self) -> Option<Instant> {
        match self.state {
            AppState::Starting { freeze_at: due } | AppState::Stopping { until: due } => due,
            AppState::Suspending { until } => Some(until),
            AppState::Running | AppState::Frozen => None,
        }
    }
}

/// The app to end when memory is needed: the frozen one that has been hidden longest.
pub fn longest_hidden<'a>(apps: impl Iterator<Item = (u64, &'a AppLife)>) -> Option<u64> {
    apps.filter_map(|(id, app)| Some((app.frozen_since()?, id)))
        .min()
        .map(|(_, id)| id)
}

//! The broker's side of the UI service: starts it, hands it the panes of apps, and answers it.
//!
//! All of this is on threads of its own. The loop of the broker never waits for the UI service, and
//! neither does the worker.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::net::SocketAddr;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frt_ipc::handle::{ChannelFd, Handle};
use frt_ipc::{
    ChannelId, ChannelMode, ChannelPair, Error, IncomingCall, ServiceConfig, ServiceContext,
    ServiceHandler, ServiceLoop,
};
use frt_sandbox::Limits;
use frt_sandbox::systemd::{ScopedChild, StdioMode, has_exited, spawn_in_scope, unique_unit_name};
use frt_sync::crypto::ConnectionKey;
use frt_sync::identity::Invitation;

use crate::ask::{Answered, Asks};
use crate::flow::{SpaceKey, settled};
use crate::install::{Manager, Work, limits_of, manage, revoke};
use crate::names::{app_name, fit};
use crate::page::rights_text;
use crate::process::ExitReason;
use crate::proto::broker::Event as BrokerEvent;
use crate::reader::{self, Watch};
use crate::serve::LoopControl;
use crate::sharing::{ADDRESSES, read};
use crate::shell_proto::shell::{self, Event, Server, VERSION};
use crate::shell_proto::{
    AppInfo, AppLimits, AppName, Choice, Computer, GrantInfo, MemberInfo, Nameable, Network,
    Path as FlowPath, Place, Prompt, Role as RoleInfo, ShellAgreeToPairReply, ShellAnswerReply,
    ShellInviteReply, ShellJoinReply, ShellLeaveReply, ShellLookReply, ShellNewSpaceReply,
    ShellPairWithReply, ShellPairingCodeReply, ShellPairingReply, ShellPromptReply,
    ShellRemoveComputerReply, ShellSetNameReply, ShellSetNetworkReply, ShellStartReply, SpaceInfo,
};
use crate::spaces::SpaceEvents;
use crate::status::{key, pairing_reply, reason, role_of, why_not};
use crate::ui_life::UiLife;

/// The buffers of apps count for whoever writes to them first, which is mostly the app.
const LIMITS: Limits = Limits {
    memory_max_bytes: 2 * 1024 * 1024 * 1024,
    tasks_max: 64,
    cpu_weight: 400,
};
/// While the UI service is away, apps count as visible for this long.
const STILL_VISIBLE: Duration = Duration::from_secs(5);
/// The pages hear of changes this often at most.
const TOGETHER: Duration = Duration::from_millis(200);
const A_DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Leaves room for the message itself.
const MAX_LAYOUT_BYTES: usize = 63 * 1024;

/// How the UI service is started.
#[derive(Debug, Clone)]
pub struct UiPaths {
    pub shell_bin: PathBuf,
    /// The socket of the desktop, instead of the one in the environment. Tests have their own.
    pub desktop: Option<PathBuf>,
    /// The address of the bus on which we look for screen readers, instead of the one in the environment.
    pub bus: Option<String>,
}

enum Order {
    /// An app has started, and needs its first pane.
    Open {
        launch: u64,
        app: AppName,
        shows: Shows,
    },
    /// The app has ended for good.
    Gone {
        launch: u64,
    },
    /// The user has closed a pane.
    Closed {
        pane: u64,
    },
    /// The process with this number has ended.
    Ended {
        run: u64,
    },
    /// The user wants a window, also without an app.
    Show,
    /// Another question is open now, or none.
    Asked,
    /// The bus of the screen readers, or none anymore.
    Reader(Option<String>),
    /// Something about the spaces or computers of the user is different.
    Changed,
    Stop,
}

/// Tells the thread what has happened. Never waits.
#[derive(Clone)]
pub(crate) struct Ui {
    orders: mpsc::Sender<Order>,
    /// Whoever asks waits at the other end.
    asks: Arc<Mutex<Asks<mpsc::Sender<Choice>>>>,
}

impl Ui {
    pub fn open(&self, launch: u64, id: u64, name: &str, shows: Shows) {
        let app = app_name(id, name);
        self.order(Order::Open { launch, app, shows });
    }

    pub fn show(&self) {
        self.order(Order::Show);
    }

    pub fn gone(&self, launch: u64) {
        self.order(Order::Gone { launch });
    }

    fn order(&self, order: Order) {
        _ = self.orders.send(order);
    }

    /// Ask the user. This does not wait. `None` if the prompt is too long for a message.
    pub fn ask(&self, prompt: Prompt) -> Option<Question> {
        let (who, answer) = mpsc::channel();
        let number = self.change(|asks| asks.add(prompt, who))?;
        let ui = self.clone();
        Some(Question { number, ui, answer })
    }

    /// Change the questions, and tell the UI service if another one is open afterwards.
    fn change<T>(&self, change: impl FnOnce(&mut Asks<mpsc::Sender<Choice>>) -> T) -> T {
        let mut asks = self.asks.lock().unwrap_or_else(|err| err.into_inner());
        let before = asks.open();
        let result = change(&mut asks);
        if asks.open() != before {
            self.order(Order::Asked);
        }
        result
    }
}

/// A question to the user. It disappears together with this.
pub struct Question {
    number: u64,
    ui: Ui,
    answer: mpsc::Receiver<Choice>,
}

impl Question {
    /// `None` if there is no answer within this time.
    pub fn wait(&self, timeout: Duration) -> Option<Choice> {
        self.answer.recv_timeout(timeout).ok()
    }
}

impl Drop for Question {
    fn drop(&mut self) {
        self.ui.change(|asks| asks.withdraw(self.number));
    }
}

pub(crate) struct UiThread {
    pub ui: Ui,
    /// Of the UI service, or 0.
    pid: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl UiThread {
    pub fn start(
        paths: UiPaths,
        control: LoopControl,
        worker: mpsc::Sender<Work>,
        changes: SpaceEvents,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let ui = Ui {
            orders: tx,
            asks: Arc::default(),
        };
        let pid = Arc::new(AtomicU32::new(0));
        let host = Host {
            pid: Arc::clone(&pid),
            paths,
            control,
            worker,
            ui: ui.clone(),
            life: UiLife::default(),
            running: None,
            panes: BTreeMap::new(),
            next: 1,
            hide_at: None,
            has_to_show: false,
            readers: None,
            reader: None,
        };
        let ui_of_changes = ui.clone();
        thread::Builder::new()
            .name("frt-ui-status".into())
            .spawn(move || tell_changes(&changes, &ui_of_changes))?;
        let thread = thread::Builder::new().name("frt-ui-host".into());
        Ok(Self {
            ui,
            pid,
            thread: Some(thread.spawn(move || host.work(&rx))?),
        })
    }
}

/// Ends together with the broker.
fn tell_changes(changes: &SpaceEvents, ui: &Ui) {
    while !changes.is_closed() {
        if changes.next(A_DAY).is_none() {
            continue;
        }
        // Many changes come together, and the pages read everything again.
        thread::sleep(TOGETHER);
        while changes.next(Duration::ZERO).is_some() {}
        if ui.orders.send(Order::Changed).is_err() {
            return;
        }
    }
}

impl UiThread {
    /// `None` while the UI service does not run.
    pub fn pid(&self) -> Option<u32> {
        Some(self.pid.load(Ordering::SeqCst)).filter(|&pid| pid != 0)
    }
}

impl Drop for UiThread {
    fn drop(&mut self) {
        // Nobody waits for the user while the broker ends.
        self.ui.change(Asks::clear);
        self.ui.order(Order::Stop);
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

struct Pane {
    launch: u64,
    app: AppName,
    shows: Shows,
}

/// What an app shows in a pane, and for whom.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shows {
    pub space: Option<u64>,
    pub me: u64,
}

struct Running {
    run: u64,
    process: ScopedChild,
    service: ServiceLoop,
    channel: ChannelId,
}

struct Host {
    pid: Arc<AtomicU32>,
    paths: UiPaths,
    control: LoopControl,
    worker: mpsc::Sender<Work>,
    ui: Ui,
    life: UiLife,
    running: Option<Running>,
    panes: BTreeMap<u64, Pane>,
    /// For panes and processes. Never used again.
    next: u64,
    /// When all apps count as hidden, because nobody shows them.
    hide_at: Option<Instant>,
    /// The UI service has not heard yet that the user wants a window.
    has_to_show: bool,
    /// Looks for screen readers since the UI service has started for the first time.
    readers: Option<Watch>,
    /// The bus of the screen readers, if there is one.
    reader: Option<String>,
}

impl Host {
    fn work(mut self, orders: &mpsc::Receiver<Order>) {
        loop {
            let next = [self.life.next(), self.hide_at].into_iter().flatten().min();
            let order = match next {
                None => orders.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => orders.recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            match order {
                Ok(Order::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(order) => self.on_order(order),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if self.life.tick(now) {
                self.start();
            }
            if self.hide_at.is_some_and(|at| at <= now) {
                self.hide_at = None;
                for pane in self.panes.values() {
                    _ = self.control.set_visible(pane.launch, false);
                }
            }
        }
        if let Some(mut running) = self.running.take() {
            running.service.shutdown();
            _ = running.process.stop();
        }
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    fn on_order(&mut self, order: Order) {
        match order {
            Order::Open { launch, app, shows } => {
                // After a crash, the app has nothing to do with its old channel anymore.
                self.forget(launch);
                let pane = self.number();
                self.panes.insert(pane, Pane { launch, app, shows });
                if self.life.wanted(Instant::now()) {
                    // It gets all panes there are.
                    self.start();
                } else {
                    self.hand_over(pane);
                }
            }
            Order::Gone { launch } => self.forget(launch),
            Order::Closed { pane } => {
                let Some(closed) = self.panes.remove(&pane) else {
                    return;
                };
                let launch = closed.launch;
                if !self.panes.values().any(|pane| pane.launch == launch) {
                    _ = self.control.stop_app(launch, ExitReason::Closed);
                }
            }
            Order::Ended { run } => self.ended(run),
            Order::Show => {
                self.has_to_show = true;
                if self.life.wanted(Instant::now()) {
                    self.start();
                } else {
                    self.show();
                }
            }
            Order::Asked => {
                let is_asked = self.ui.change(|asks| asks.open().is_some());
                // An app that asks is no reason to look for a desktop again.
                let can_start = is_asked && !self.life.has_no_desktop();
                if can_start && self.life.wanted(Instant::now()) {
                    self.start();
                } else {
                    self.tell(Event::PromptsChanged);
                }
            }
            Order::Reader(bus) => {
                self.reader = bus;
                match &self.reader {
                    Some(_) => self.read(),
                    None => self.tell(Event::ReaderGone),
                }
            }
            Order::Changed => self.tell(Event::StatusChanged),
            Order::Stop => {}
        }
    }

    /// Give the UI service a connection to the screen reader.
    fn read(&self) {
        let Some(address) = self.reader.as_ref().filter(|_| self.running.is_some()) else {
            return;
        };
        let bus = reader::connect(address)
            .and_then(|bus| ChannelFd::from_received(bus.into()).map_err(io::Error::other));
        match bus {
            Ok(bus) => {
                // SAFETY: it only returns a number, and never fails.
                let user = unsafe { libc::getuid() };
                self.tell(Event::ReaderHere { bus, user });
            }
            Err(err) => eprintln!("frt-broker: the screen reader cannot be reached: {err}"),
        }
    }

    /// Without a session bus, there are no screen readers.
    fn look_for_readers(&mut self) {
        if self.readers.is_some() {
            return;
        }
        let ui = self.ui.clone();
        let tell = move |bus| ui.order(Order::Reader(bus));
        match Watch::new(self.paths.bus.as_deref(), tell) {
            Ok(watch) => self.readers = Some(watch),
            Err(err) => eprintln!("frt-broker: no screen reader can be found: {err}"),
        }
    }

    /// Whether the UI service has something to show.
    fn is_needed(&self) -> bool {
        !self.panes.is_empty() || self.ui.change(|asks| asks.open().is_some())
    }

    fn forget(&mut self, launch: u64) {
        let of_launch = self.panes.extract_if(.., |_, pane| pane.launch == launch);
        let gone: Vec<_> = of_launch.map(|(id, _)| id).collect();
        for pane in gone {
            self.tell(Event::PaneGone { pane });
        }
    }

    fn show(&mut self) {
        if self.running.is_some() && std::mem::take(&mut self.has_to_show) {
            self.tell(Event::Opened);
        }
    }

    fn tell(&self, event: Event) {
        if let Some(running) = &self.running
            && let Ok((event, payload, handles)) = event.encode(VERSION)
        {
            let service = running.service.handle();
            service.send_event(running.channel, event, payload, handles, false);
        }
    }

    /// One end of a new channel for the UI service, and the other one for the app.
    fn hand_over(&self, id: u64) {
        let Some(pane) = self.panes.get(&id).filter(|_| self.running.is_some()) else {
            return;
        };
        let ends = || -> io::Result<_> {
            let (service, app) = ChannelPair::service_to_app()?;
            let channel = |end: frt_ipc::Socket| {
                ChannelFd::from_received(end.into_owned_fd()).map_err(io::Error::other)
            };
            Ok((channel(service)?, channel(app)?))
        };
        let (service, app) = match ends() {
            Ok(ends) => ends,
            Err(err) => {
                eprintln!(
                    "frt-broker: a pane of {} gets no channel: {err}",
                    pane.launch
                );
                return;
            }
        };
        self.tell(Event::PaneWanted {
            pane: id,
            launch: pane.launch,
            app: pane.app.clone(),
            // The first pane of an app has no name. Others come with `OpenPane`.
            kind: String::new(),
            channel: service,
        });
        let event = BrokerEvent::Pane {
            pane: id,
            kind: String::new(),
            space: pane.shows.space,
            me: pane.shows.me,
            channel: app,
        };
        self.control.send_to_app(pane.launch, event);
    }

    fn start(&mut self) {
        let run = self.number();
        match self.spawn(run) {
            Ok(running) => {
                self.pid.store(running.process.pid(), Ordering::SeqCst);
                self.running = Some(running);
                self.hide_at = None;
                for &pane in self.panes.keys() {
                    self.hand_over(pane);
                }
                self.show();
                self.read();
                self.look_for_readers();
            }
            Err(err) => {
                eprintln!("frt-broker: the UI service cannot start: {err}");
                let is_needed = self.is_needed();
                self.life.ended(None, is_needed, Instant::now());
            }
        }
    }

    fn spawn(&self, run: u64) -> io::Result<Running> {
        let (own, other) = ChannelPair::service_to_service()?;
        // It connects to the desktop before it locks itself, so it does not begin in a sandbox.
        let mut arguments = Vec::new();
        if let Some(desktop) = &self.paths.desktop {
            let mut variable = OsString::from("WAYLAND_DISPLAY=");
            variable.push(desktop);
            arguments.push(variable);
        }
        arguments.push(self.paths.shell_bin.clone().into());
        let process = spawn_in_scope(
            &unique_unit_name("ui"),
            LIMITS,
            Path::new("/usr/bin/env"),
            &arguments,
            &[other.as_raw_fd()],
            StdioMode::Null,
        )?;
        let watched = process.pidfd().try_clone()?;
        let ui = self.ui.clone();
        thread::Builder::new()
            .name("frt-ui-end".into())
            .spawn(move || {
                while let Ok(false) = has_exited(&watched, A_DAY) {}
                ui.order(Order::Ended { run });
            })?;
        let handler = Calls {
            control: self.control.clone(),
            worker: self.worker.clone(),
            ui: self.ui.clone(),
        };
        let service = ServiceLoop::spawn(ServiceConfig::new(VERSION), handler)?;
        let channel = service.add_channel(own, ChannelMode::ServiceToService);
        Ok(Running {
            run,
            process,
            service,
            channel,
        })
    }

    fn ended(&mut self, run: u64) {
        let Some(mut running) = self.running.take_if(|running| running.run == run) else {
            return;
        };
        self.pid.store(0, Ordering::SeqCst);
        running.service.shutdown();
        let code = running.process.wait().ok().and_then(|status| status.code());
        let now = Instant::now();
        self.ui.change(Asks::taken_back);
        let is_needed = self.is_needed();
        self.life.ended(code, is_needed, now);
        if self.life.has_no_desktop() {
            eprintln!("frt-broker: there is no Wayland desktop, so no window can be shown");
            self.has_to_show = false;
        }
        self.hide_at = Some(now + STILL_VISIBLE);
    }
}

fn limits(limits: &Limits) -> AppLimits {
    AppLimits {
        memory_bytes: limits.memory_max_bytes,
        threads: limits.tasks_max,
        cpu_weight: limits.cpu_weight,
    }
}

/// Answers the UI service.
struct Calls {
    control: LoopControl,
    worker: mpsc::Sender<Work>,
    ui: Ui,
}

impl Calls {
    fn manage<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Manager) -> io::Result<T> + Send + 'static,
    ) -> Result<T, Error> {
        manage(&self.worker, job).map_err(|_| Error::Internal)
    }

    /// For what can go wrong in a way that the user can understand.
    fn attempt<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Manager) -> io::Result<T> + Send + 'static,
    ) -> Result<T, String> {
        manage(&self.worker, job).map_err(|err| reason(&err))
    }

    /// How others reach this computer. Not on the worker, which has to start the service for that.
    fn addresses(&self) -> Result<Vec<String>, String> {
        self.control
            .addresses(ADDRESSES)
            .map_err(|err| reason(&err))
    }
}

/// Of a call that says why it has failed.
macro_rules! said {
    ($done:expr, $reply:ident) => {
        Ok(match $done {
            Ok(()) => $reply::Ok,
            Err(reason) => $reply::Failed { reason },
        })
    };
}

fn space_key(database: &[u8], space: u64) -> Result<SpaceKey, Error> {
    Ok((key(database).ok_or(Error::Invalid)?, space))
}

fn invitation(text: &str) -> Result<Invitation, String> {
    read(text).map_err(|err| reason(&err))
}

impl Server for Calls {
    fn prompt(&mut self) -> Result<ShellPromptReply, Error> {
        let now = Instant::now();
        let prompt = self.ui.change(|asks| asks.hand_out(now).cloned());
        Ok(
            prompt.map_or(ShellPromptReply::None, |prompt| ShellPromptReply::Open {
                prompt,
            }),
        )
    }

    fn answer(&mut self, number: u64, choice: Choice) -> Result<ShellAnswerReply, Error> {
        let now = Instant::now();
        match self.ui.change(|asks| asks.answer(number, choice, now)) {
            // Whoever has asked may have given up in this moment.
            Answered::Done(who, choice) => Ok(match who.send(choice) {
                Ok(()) => ShellAnswerReply::Ok,
                Err(_) => ShellAnswerReply::Gone,
            }),
            Answered::TooEarly => Ok(ShellAnswerReply::TooEarly),
            Answered::Gone => Ok(ShellAnswerReply::Gone),
            Answered::Wrong => Err(Error::Invalid),
        }
    }

    fn paths(&mut self, sink: &mut dyn FnMut(FlowPath) -> Result<(), Error>) -> Result<(), Error> {
        // The map is computed here, so neither the loop nor the worker waits for it.
        let (flows, is_complete) = settled(|| self.manage(|manager| manager.rights()))?;
        let names = self.manage(|manager| Ok(manager.names()))?;
        for way in flows.ways() {
            let mut path = names.path(&way);
            if !fit(&mut path) {
                return Err(Error::TooLarge);
            }
            sink(path)?;
        }
        if is_complete {
            Ok(())
        } else {
            Err(Error::Busy)
        }
    }

    // Refusals come with phase C of B4. Until then nothing is remembered, so nothing is there to forget.
    fn allow_again(&mut self, _: u64, _: String) -> Result<(), Error> {
        Err(Error::NotFound)
    }

    // Files that the user has picked come with phase E of B4. Until then they reach nobody.
    fn dropped(&mut self, _: u64, _: Vec<String>) -> Result<(), Error> {
        Err(Error::NotFound)
    }

    fn window_handle(&mut self, _: String) -> Result<(), Error> {
        Ok(())
    }

    fn pane_closed(&mut self, pane: u64) -> Result<(), Error> {
        self.ui.order(Order::Closed { pane });
        Ok(())
    }

    fn set_visible(&mut self, launch: u64, visible: bool) -> Result<(), Error> {
        let done = self.control.set_visible(launch, visible);
        done.map_err(|_| Error::NotFound)
    }

    fn set_focus(&mut self, _: Option<u64>) -> Result<(), Error> {
        Ok(())
    }

    fn apps(&mut self, sink: &mut dyn FnMut(AppInfo) -> Result<(), Error>) -> Result<(), Error> {
        let apps = self.manage(|manager| {
            let running = manager.running();
            let installed = manager.state.apps.iter().filter_map(|app| {
                let installed = app.installed.as_ref()?;
                Some(AppInfo {
                    app: app_name(app.id, &app.name),
                    publisher: app.publisher.to_vec(),
                    launch: running.get(&app.id).copied(),
                    limits: limits(&limits_of(app)),
                    rights: rights_text(installed.allow_jit, installed.allow_background),
                    // Nothing is remembered before phase C of B4.
                    refused: vec![],
                    version: installed.version,
                })
            });
            Ok(installed.collect::<Vec<_>>())
        })?;
        apps.into_iter().try_for_each(sink)
    }

    fn grants(
        &mut self,
        app: u64,
        sink: &mut dyn FnMut(GrantInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let grants = self.manage(move |manager| manager.grant_infos(app))?;
        for mut grant in grants {
            if !fit(&mut grant) {
                return Err(Error::TooLarge);
            }
            sink(grant)?;
        }
        Ok(())
    }

    fn revoke(&mut self, grant: u64) -> Result<(), Error> {
        let revoked = revoke(&self.control, &self.worker, grant);
        match revoked.map_err(|_| Error::Internal)? {
            outcome if outcome.is_empty() => Err(Error::NotFound),
            _ => Ok(()),
        }
    }

    fn start(&mut self, app: u64) -> Result<ShellStartReply, Error> {
        let started =
            self.manage(move |manager| Ok(manager.launch(app, vec![], StdioMode::Null)))?;
        Ok(match started {
            Ok(_) => ShellStartReply::Ok,
            Err(err) => ShellStartReply::Refused {
                reason: err.to_string(),
            },
        })
    }

    fn stop(&mut self, launch: u64) -> Result<(), Error> {
        let stopped = self.control.stop_app(launch, ExitReason::Closed);
        stopped.map(drop).map_err(|_| Error::NotFound)
    }

    fn layout(&mut self) -> Result<Vec<u8>, Error> {
        self.manage(|manager| Ok(manager.state.layout.clone()))
    }

    fn set_layout(&mut self, layout: Vec<u8>) -> Result<(), Error> {
        if layout.len() > MAX_LAYOUT_BYTES {
            return Err(Error::TooLarge);
        }
        self.manage(move |manager| manager.set_layout(layout))
    }

    fn spaces(
        &mut self,
        sink: &mut dyn FnMut(SpaceInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let spaces = self.manage(|manager| Ok(manager.space_infos()))?;
        spaces.into_iter().try_for_each(sink)
    }

    fn members(
        &mut self,
        database: Vec<u8>,
        space: u64,
        sink: &mut dyn FnMut(MemberInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let space = space_key(&database, space)?;
        let members = self.manage(move |manager| manager.member_infos(space))?;
        members.into_iter().try_for_each(sink)
    }

    fn seen(&mut self, database: Vec<u8>, space: u64) -> Result<(), Error> {
        let space = space_key(&database, space)?;
        self.manage(move |manager| manager.set_seen(space))
    }

    fn places(&mut self, sink: &mut dyn FnMut(Place) -> Result<(), Error>) -> Result<(), Error> {
        let places = self.manage(|manager| Ok(manager.places()))?;
        places.into_iter().try_for_each(sink)
    }

    fn new_space(&mut self, database: Vec<u8>, name: String) -> Result<ShellNewSpaceReply, Error> {
        let id = key(&database).ok_or(Error::Invalid)?;
        let made = self.attempt(move |manager| manager.new_space(id, &name));
        said!(made, ShellNewSpaceReply)
    }

    fn me(&mut self) -> Result<Option<String>, Error> {
        self.manage(|manager| Ok(manager.state.me.as_ref().map(|me| me.name.clone())))
    }

    fn set_name(
        &mut self,
        what: Nameable,
        name: Option<String>,
    ) -> Result<ShellSetNameReply, Error> {
        let done = self.attempt(move |manager| manager.set_name(&what, name.as_deref()));
        said!(done, ShellSetNameReply)
    }

    fn invite(
        &mut self,
        database: Vec<u8>,
        space: u64,
        role: RoleInfo,
        agreed: bool,
    ) -> Result<ShellInviteReply, Error> {
        let space = space_key(&database, space)?;
        let role = role_of(&role);
        let invited = self.addresses().and_then(|addresses| {
            self.attempt(move |manager| manager.invite_or_ask(space, role, agreed, addresses))
        });
        Ok(invited.unwrap_or_else(|reason| ShellInviteReply::Failed { reason }))
    }

    fn is_used(&mut self, text: String) -> Result<bool, Error> {
        let invitation = read(&text).map_err(|_| Error::Invalid)?;
        self.manage(move |manager| Ok(manager.is_used(&invitation)))
    }

    fn look(&mut self, text: String) -> Result<ShellLookReply, Error> {
        let looked = invitation(&text).and_then(|invitation| {
            self.attempt(move |manager| manager.look_on(text.trim(), &invitation))
        });
        Ok(looked.unwrap_or_else(|reason| ShellLookReply::Cannot { reason }))
    }

    fn stop_looking(&mut self, text: String) -> Result<(), Error> {
        let invitation = read(&text).map_err(|_| Error::Invalid)?;
        self.manage(move |manager| manager.stop_looking_at(&invitation))
    }

    fn join(&mut self, text: String) -> Result<ShellJoinReply, Error> {
        let joined = invitation(&text).and_then(|invitation| {
            let text = text.trim().to_owned();
            let joined = self.attempt(move |manager| manager.join(text, &invitation))?;
            joined.map(drop).map_err(|obstacle| obstacle.to_string())
        });
        said!(joined, ShellJoinReply)
    }

    fn leave(&mut self, database: Vec<u8>, space: u64) -> Result<ShellLeaveReply, Error> {
        let (id, space) = space_key(&database, space)?;
        let left = self
            .attempt(move |manager| manager.leave(id, space))
            .and_then(|left| left.map_err(why_not));
        said!(left, ShellLeaveReply)
    }

    fn computers(
        &mut self,
        sink: &mut dyn FnMut(Computer) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let computers = self.manage(|manager| Ok(manager.computers()))?;
        computers.into_iter().try_for_each(sink)
    }

    fn remove_computer(&mut self, connection: Vec<u8>) -> Result<ShellRemoveComputerReply, Error> {
        let connection = ConnectionKey(key(&connection).ok_or(Error::Invalid)?);
        let removed = self.attempt(move |manager| manager.remove_computer(connection));
        Ok(match removed {
            Ok((spaces, kept)) => ShellRemoveComputerReply::Removed { spaces, kept },
            Err(reason) => ShellRemoveComputerReply::Failed { reason },
        })
    }

    fn pairing_code(&mut self) -> Result<ShellPairingCodeReply, Error> {
        let shown = self.addresses().and_then(|addresses| {
            self.attempt(move |manager| manager.pairing_code(&addresses).map(drop))
        });
        said!(shown, ShellPairingCodeReply)
    }

    fn pair_with(&mut self, code: String) -> Result<ShellPairWithReply, Error> {
        let code = crate::pairing::read(&code).map_err(|err| reason(&err));
        let begun = code.and_then(|code| {
            let addresses = self.addresses()?;
            self.attempt(move |manager| manager.pair_with(code, addresses))
        });
        said!(begun, ShellPairWithReply)
    }

    fn pairing(&mut self) -> Result<ShellPairingReply, Error> {
        let state = self.manage(|manager| Ok(manager.pairing_state()))?;
        Ok(pairing_reply(state))
    }

    fn agree_to_pair(&mut self, same: bool) -> Result<ShellAgreeToPairReply, Error> {
        let agreed = self.attempt(move |manager| manager.agree_to_pair(same));
        said!(agreed, ShellAgreeToPairReply)
    }

    fn stop_pairing(&mut self) -> Result<(), Error> {
        self.manage(|manager| {
            manager.stop_pairing();
            Ok(())
        })
    }

    fn network(&mut self) -> Result<Network, Error> {
        self.manage(|manager| {
            let network = manager.state.network.clone();
            Ok(Network {
                announces: network.announce,
                address: network.entered,
            })
        })
    }

    fn set_network(&mut self, network: Network) -> Result<ShellSetNetworkReply, Error> {
        let address = network
            .address
            .map(|text| text.trim().parse::<SocketAddr>());
        let done = match address.transpose() {
            Err(_) => Err("This is not an address with a port, like 203.0.113.7:4040".into()),
            Ok(address) => {
                self.attempt(move |manager| manager.set_network(network.announces, address))
            }
        };
        said!(done, ShellSetNetworkReply)
    }
}

impl ServiceHandler for Calls {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let id = call.call_id;
        let done = shell::dispatch_call(
            self,
            VERSION,
            call.method,
            &call.payload,
            call.handles,
            &mut |item, handles| match ctx.send_stream_item(channel, id, &item, handles) {
                Ok(true) => Ok(()),
                Ok(false) => Err(Error::Busy),
                Err(err) => Err(err),
            },
        );
        match done {
            Ok(Ok((payload, handles))) => _ = ctx.reply_final(channel, id, &payload, handles),
            Ok(Err(err)) => _ = ctx.reply_error(channel, id, err),
            Err(_) => ctx.close_channel(channel),
        }
    }
}

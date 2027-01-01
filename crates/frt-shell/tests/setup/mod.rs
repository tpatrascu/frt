//! The UI service in this process, between a desktop, a broker and apps that are all ours.
#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use compositor::{Compositor, Desktop, Picture};
use frt_ipc::handle::Handle;
use frt_ipc::{
    AppChannel, AppLoop, ChannelFd, ChannelId, ChannelMode, ChannelPair, Error, IncomingCall,
    ServiceConfig, ServiceContext, ServiceHandle, ServiceHandler, ServiceLoop, WritableStaging,
};
use frt_shell::desk::Desk;
use frt_shell::fonts::Fonts;
use frt_shell::layout::{Arranged, Layout, PaneNo, Place, Rect as PlaceIn};
use frt_shell::proto::pane::{Client, Event};
use frt_shell::proto::{Content, Layer, PaneCommitReply, PaneNewBufferReply, PixelRect, Rect};
use frt_shell::service::Service;
use frt_shell::shell_proto::shell::Call;
use frt_shell::shell_proto::{
    AppInfo, AppLimits, AppName, Choice, Computer, GrantInfo, MemberInfo, Nameable, NamedBy,
    Network, Path as FlowPath, Place as SpacePlace, Prompt, Role, ShellAgreeToPairReply,
    ShellAnswerReply, ShellInviteReply, ShellJoinReply, ShellLeaveReply, ShellLookReply,
    ShellNewSpaceReply, ShellPairWithReply, ShellPairingCodeReply, ShellPairingReply,
    ShellPromptReply, ShellRemoveComputerReply, ShellSetNameReply, ShellSetNetworkReply,
    ShellStartReply, SpaceInfo, shell,
};
use wayland_client::Connection;

#[path = "../compositor/mod.rs"]
pub mod compositor;

pub const LONG: Duration = Duration::from_secs(10);

/// What the broker knows, and what the UI service has told it.
#[derive(Default)]
pub struct Known {
    pub layout: Vec<u8>,
    pub saved: u32,
    pub apps: Vec<AppName>,
    pub started: Vec<u64>,
    pub closed: Vec<u64>,
    /// Each change of what is visible.
    pub visible: Vec<(u64, bool)>,
    pub focus: Option<u64>,
    /// Files that were dropped on an app.
    pub dropped: Vec<(u64, Vec<String>)>,
    /// The question that is open.
    pub prompt: Option<Prompt>,
    /// The next answer comes too early for the broker.
    pub is_early: bool,
    pub answers: Vec<(u64, Choice)>,
    pub grants: Vec<GrantInfo>,
    pub paths: Vec<FlowPath>,
    /// What the user has refused for good, for every app.
    pub refused: Vec<String>,
    pub spaces: Vec<SpaceInfo>,
    pub members: Vec<MemberInfo>,
    pub places: Vec<SpacePlace>,
    pub computers: Vec<Computer>,
    pub me: Option<String>,
    pub network: Option<Network>,
    /// The next answers. Without them, the calls about sharing fail.
    pub invited: Option<ShellInviteReply>,
    pub looked: Option<ShellLookReply>,
    pub pairing: Option<ShellPairingReply>,
    pub removed: Option<ShellRemoveComputerReply>,
    pub is_used: bool,
    /// Everything that the user has done on the pages about sharing.
    pub done: Vec<Call>,
}

pub struct StandIn(Arc<Mutex<Known>>);

impl shell::Server for StandIn {
    fn prompt(&mut self) -> Result<ShellPromptReply, Error> {
        Ok(match &self.0.lock().unwrap().prompt {
            Some(prompt) => ShellPromptReply::Open {
                prompt: prompt.clone(),
            },
            None => ShellPromptReply::None,
        })
    }

    fn answer(&mut self, number: u64, choice: Choice) -> Result<ShellAnswerReply, Error> {
        let mut known = self.0.lock().unwrap();
        if std::mem::take(&mut known.is_early) {
            return Ok(ShellAnswerReply::TooEarly);
        }
        known.answers.push((number, choice));
        if known.prompt.as_ref().map(|prompt| prompt.number) != Some(number) {
            return Ok(ShellAnswerReply::Gone);
        }
        known.prompt = None;
        Ok(ShellAnswerReply::Ok)
    }

    fn pane_closed(&mut self, pane: u64) -> Result<(), Error> {
        self.0.lock().unwrap().closed.push(pane);
        Ok(())
    }

    fn set_visible(&mut self, launch: u64, visible: bool) -> Result<(), Error> {
        self.0.lock().unwrap().visible.push((launch, visible));
        Ok(())
    }

    fn set_focus(&mut self, launch: Option<u64>) -> Result<(), Error> {
        self.0.lock().unwrap().focus = launch;
        Ok(())
    }

    fn apps(&mut self, sink: &mut dyn FnMut(AppInfo) -> Result<(), Error>) -> Result<(), Error> {
        let known = self.0.lock().unwrap();
        let (apps, refused) = (known.apps.clone(), known.refused.clone());
        drop(known);
        let mut infos = apps.into_iter().map(|app| AppInfo {
            app,
            publisher: vec![0xab; 32],
            version: 1,
            limits: AppLimits {
                memory_bytes: 1 << 30,
                threads: 64,
                cpu_weight: 100,
            },
            rights: vec![],
            refused: refused.clone(),
            launch: None,
        });
        infos.try_for_each(sink)
    }

    fn grants(
        &mut self,
        app: u64,
        sink: &mut dyn FnMut(GrantInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let grants = self.0.lock().unwrap().grants.clone();
        let mut grants = grants.into_iter().filter(|grant| grant.app == app);
        grants.try_for_each(sink)
    }

    fn paths(&mut self, sink: &mut dyn FnMut(FlowPath) -> Result<(), Error>) -> Result<(), Error> {
        let paths = self.0.lock().unwrap().paths.clone();
        paths.into_iter().try_for_each(sink)
    }

    fn revoke(&mut self, id: u64) -> Result<(), Error> {
        self.0.lock().unwrap().grants.retain(|grant| grant.id != id);
        Ok(())
    }

    fn allow_again(&mut self, _: u64, item: String) -> Result<(), Error> {
        self.0
            .lock()
            .unwrap()
            .refused
            .retain(|other| *other != item);
        Ok(())
    }

    fn start(&mut self, app: u64) -> Result<ShellStartReply, Error> {
        self.0.lock().unwrap().started.push(app);
        Ok(match app {
            BROKEN => ShellStartReply::Refused {
                reason: "it is broken".into(),
            },
            _ => ShellStartReply::Ok,
        })
    }

    fn stop(&mut self, _: u64) -> Result<(), Error> {
        Ok(())
    }

    fn layout(&mut self) -> Result<Vec<u8>, Error> {
        Ok(self.0.lock().unwrap().layout.clone())
    }

    fn set_layout(&mut self, layout: Vec<u8>) -> Result<(), Error> {
        let mut known = self.0.lock().unwrap();
        known.layout = layout;
        known.saved += 1;
        Ok(())
    }

    fn dropped(&mut self, launch: u64, files: Vec<String>) -> Result<(), Error> {
        self.0.lock().unwrap().dropped.push((launch, files));
        Ok(())
    }

    fn window_handle(&mut self, _: String) -> Result<(), Error> {
        Ok(())
    }

    fn spaces(
        &mut self,
        sink: &mut dyn FnMut(SpaceInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let spaces = self.0.lock().unwrap().spaces.clone();
        spaces.into_iter().try_for_each(sink)
    }

    fn members(
        &mut self,
        _: Vec<u8>,
        _: u64,
        sink: &mut dyn FnMut(MemberInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let members = self.0.lock().unwrap().members.clone();
        members.into_iter().try_for_each(sink)
    }

    fn seen(&mut self, database: Vec<u8>, space: u64) -> Result<(), Error> {
        self.did(Call::Seen { database, space });
        Ok(())
    }

    fn places(
        &mut self,
        sink: &mut dyn FnMut(SpacePlace) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let places = self.0.lock().unwrap().places.clone();
        places.into_iter().try_for_each(sink)
    }

    fn new_space(&mut self, database: Vec<u8>, name: String) -> Result<ShellNewSpaceReply, Error> {
        self.did(Call::NewSpace { database, name });
        Ok(ShellNewSpaceReply::Ok)
    }

    fn me(&mut self) -> Result<Option<String>, Error> {
        Ok(self.0.lock().unwrap().me.clone())
    }

    fn set_name(
        &mut self,
        what: Nameable,
        name: Option<String>,
    ) -> Result<ShellSetNameReply, Error> {
        if what == Nameable::Me {
            self.0.lock().unwrap().me.clone_from(&name);
        }
        self.did(Call::SetName { what, name });
        Ok(ShellSetNameReply::Ok)
    }

    fn invite(
        &mut self,
        database: Vec<u8>,
        space: u64,
        role: Role,
        agreed: bool,
    ) -> Result<ShellInviteReply, Error> {
        self.did(Call::Invite {
            database,
            space,
            role,
            agreed,
        });
        let asks = self.0.lock().unwrap().invited.take_if(|_| !agreed);
        Ok(asks.unwrap_or(ShellInviteReply::Invited {
            text: INVITATION.into(),
            expires: 4_000_000_000,
        }))
    }

    fn is_used(&mut self, _: String) -> Result<bool, Error> {
        Ok(self.0.lock().unwrap().is_used)
    }

    fn look(&mut self, invitation: String) -> Result<ShellLookReply, Error> {
        self.did(Call::Look { invitation });
        let looked = self.0.lock().unwrap().looked.clone();
        Ok(looked.unwrap_or(ShellLookReply::Cannot {
            reason: "this is no invitation".into(),
        }))
    }

    fn stop_looking(&mut self, invitation: String) -> Result<(), Error> {
        self.did(Call::StopLooking { invitation });
        Ok(())
    }

    fn join(&mut self, invitation: String) -> Result<ShellJoinReply, Error> {
        self.did(Call::Join { invitation });
        Ok(ShellJoinReply::Ok)
    }

    fn leave(&mut self, database: Vec<u8>, space: u64) -> Result<ShellLeaveReply, Error> {
        self.did(Call::Leave { database, space });
        Ok(ShellLeaveReply::Failed {
            reason: "You are the only owner".into(),
        })
    }

    fn computers(
        &mut self,
        sink: &mut dyn FnMut(Computer) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let computers = self.0.lock().unwrap().computers.clone();
        computers.into_iter().try_for_each(sink)
    }

    fn remove_computer(&mut self, connection: Vec<u8>) -> Result<ShellRemoveComputerReply, Error> {
        self.did(Call::RemoveComputer { connection });
        let removed = self.0.lock().unwrap().removed.clone();
        Ok(removed.expect("nobody expected that"))
    }

    fn pairing_code(&mut self) -> Result<ShellPairingCodeReply, Error> {
        self.did(Call::PairingCode {});
        Ok(ShellPairingCodeReply::Ok)
    }

    fn pair_with(&mut self, code: String) -> Result<ShellPairWithReply, Error> {
        self.did(Call::PairWith { code });
        Ok(ShellPairWithReply::Ok)
    }

    fn pairing(&mut self) -> Result<ShellPairingReply, Error> {
        let pairing = self.0.lock().unwrap().pairing.clone();
        Ok(pairing.unwrap_or(ShellPairingReply::None))
    }

    fn agree_to_pair(&mut self, same: bool) -> Result<ShellAgreeToPairReply, Error> {
        self.did(Call::AgreeToPair { same });
        Ok(ShellAgreeToPairReply::Ok)
    }

    fn stop_pairing(&mut self) -> Result<(), Error> {
        self.did(Call::StopPairing {});
        Ok(())
    }

    fn network(&mut self) -> Result<Network, Error> {
        let network = self.0.lock().unwrap().network.clone();
        network.ok_or(Error::Internal)
    }

    fn set_network(&mut self, network: Network) -> Result<ShellSetNetworkReply, Error> {
        self.0.lock().unwrap().network = Some(network.clone());
        self.did(Call::SetNetwork { network });
        Ok(ShellSetNetworkReply::Ok)
    }
}

/// As long as a real one.
pub const INVITATION: &str = "mfrggzdfmztwq2lknnwg23tpobyxe43uov3ho6dzpiydcmrtgq2tmnzyhfqwey3eixtg\
     wq2lknnwg23tpobyxe43uov3ho6dzpiydcmrtgq2tmnzyhfqwey3emfrggzdfmztwq2lknnwg23tpobyxe43uov3ho6dz\
     piydcmrtgq2tmnzyhfqwey3emfrggzdfmztwq2lknnwg23tpobyxe43uov3ho6dzpiydcmrtgq2tmnzyhfqwey3e";

impl StandIn {
    fn did(&self, call: Call) {
        self.0.lock().unwrap().done.push(call);
    }
}

/// An app that does not start.
pub const BROKEN: u64 = 99;

impl ServiceHandler for StandIn {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let id = call.call_id;
        let (method, payload) = (call.method, &call.payload);
        let sink = &mut |item: Vec<u8>, handles| {
            let sent = ctx.send_stream_item(channel, id, &item, handles);
            sent.map(|sent| assert!(sent))
        };
        let done = shell::dispatch_call(self, 1, method, payload, call.handles, sink);
        let (payload, handles) = done.unwrap().unwrap();
        ctx.reply_final(channel, id, &payload, handles).unwrap();
    }
}

/// The UI service in this process, between a desktop and a broker that are both ours.
pub struct Setup {
    pub desktop: Compositor,
    pub broker: ServiceLoop,
    pub channel: ChannelId,
    pub known: Arc<Mutex<Known>>,
    pub apps: AppLoop,
    pub next: u64,
    pub service: ServiceHandle,
    pub thread: Option<JoinHandle<()>>,
    /// What Linux says about the thread of the UI service.
    status: PathBuf,
}

impl Setup {
    pub fn new(desktop: Desktop) -> Self {
        Self::with(desktop, Known::default(), Duration::from_secs(300))
    }

    pub fn with(desktop: Desktop, known: Known, rests_after: Duration) -> Self {
        let (desktop, client) = Compositor::start(desktop);
        let known = Arc::new(Mutex::new(known));
        let broker = StandIn(Arc::clone(&known));
        let broker = ServiceLoop::spawn(ServiceConfig::new(1), broker).unwrap();
        let (broker_end, shell_end) = ChannelPair::service_to_service().unwrap();
        let channel = broker.add_channel(broker_end, ChannelMode::ServiceToService);
        let (started, handle) = mpsc::channel();
        let (told, status) = mpsc::channel();
        let thread = thread::spawn(move || {
            let own = std::fs::read_link("/proc/thread-self").unwrap();
            told.send(Path::new("/proc").join(own).join("status"))
                .unwrap();
            serve(client, shell_end, &started, rests_after);
        });
        Self {
            desktop,
            broker,
            channel,
            known,
            apps: AppLoop::spawn(|| {}).unwrap(),
            next: 1,
            service: handle.recv().unwrap(),
            thread: Some(thread),
            status: status.recv().unwrap(),
        }
    }

    /// How often the UI service has waited for something, and was woken up.
    pub fn wakes(&self) -> u64 {
        let status = std::fs::read_to_string(&self.status).unwrap();
        let mut lines = status.lines();
        let waits = lines.find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"));
        waits.unwrap().trim().parse().unwrap()
    }

    /// The broker has a question for the user, or none anymore.
    pub fn ask(&self, prompt: Option<Prompt>) {
        self.known.lock().unwrap().prompt = prompt;
        self.tell(shell::Event::PromptsChanged);
    }

    /// The UI service does nothing for 700 ms, as if the computer was too busy.
    pub fn stall(&self) {
        extern "C" fn wait(_: libc::c_int) {
            let time = libc::timespec {
                tv_sec: 0,
                tv_nsec: 700_000_000,
            };
            // SAFETY: this may be called in a signal handler, and only reads `time`.
            unsafe { libc::nanosleep(&time, std::ptr::null_mut()) };
        }
        let thread = self.status.parent().unwrap().file_name().unwrap();
        let thread: libc::c_long = thread.to_str().unwrap().parse().unwrap();
        // SAFETY: the handler does nothing that is not allowed there, and the thread belongs to this
        // process.
        unsafe {
            libc::signal(libc::SIGUSR1, wait as *const () as libc::sighandler_t);
            let own = libc::getpid();
            assert_eq!(
                libc::syscall(libc::SYS_tgkill, own, thread, libc::SIGUSR1),
                0
            );
        }
    }

    pub fn tell(&self, event: shell::Event) {
        let (event, payload, handles) = event.encode(1).unwrap();
        let broker = self.broker.handle();
        broker.send_event(self.channel, event, payload, handles, false);
    }

    /// Each pane belongs to another app.
    pub fn pane(&mut self, name: &str) -> TestPane {
        self.pane_of(self.next, name)
    }

    pub fn pane_of(&mut self, app: u64, name: &str) -> TestPane {
        let (service_end, app_end) = ChannelPair::service_to_app().unwrap();
        let number = self.next;
        self.next += 1;
        self.tell(shell::Event::PaneWanted {
            pane: number,
            launch: number,
            app: AppName {
                id: app,
                text: name.into(),
                by: NamedBy::User,
            },
            kind: String::new(),
            channel: ChannelFd::from_received(service_end.into_owned_fd()).unwrap(),
        });
        let channel = self.apps.add_channel(app_end, 1, ChannelMode::AppToService);
        assert_eq!(channel.wait_handshake(), Ok(1));
        TestPane {
            number,
            sizes: RefCell::default(),
            client: Client::new(channel.clone()),
            channel,
        }
    }

    /// The last picture of a window is as expected.
    #[track_caller]
    pub fn until_shown(&self, window: usize, what: &str, expected: impl Fn(&Picture) -> bool) {
        self.desktop
            .until(what, |desktop| desktop.last(window).is_some_and(&expected));
    }

    #[track_caller]
    pub fn until_known(&self, what: &str, expected: impl Fn(&Known) -> bool) {
        let end = Instant::now() + LONG;
        while !expected(&self.known.lock().unwrap()) {
            assert!(Instant::now() < end, "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// The user does something with the only button.
    pub fn click(&self, window: usize, area: PlaceIn) {
        self.desktop.desktop().click(window, middle(area));
    }

    #[track_caller]
    pub fn no_mistakes(&self) {
        assert_eq!(self.desktop.desktop().mistakes, Vec::<String>::new());
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.service.stop();
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

pub fn serve(
    client: UnixStream,
    broker: frt_ipc::Socket,
    started: &mpsc::Sender<ServiceHandle>,
    rests_after: Duration,
) {
    let desk = Desk::new(Connection::from_socket(client).unwrap()).unwrap();
    let fonts = Fonts::open(Path::new("/usr/share/fonts"));
    let mut threads = None;
    let (ended, _why) = mpsc::channel();
    let run = ServiceLoop::run(ServiceConfig::new(1), |handle| {
        started.send(handle.clone()).unwrap();
        let wake = handle.clone();
        let connection = AppLoop::spawn(move || wake.wake()).unwrap();
        let broker = connection.add_channel(broker, 1, ChannelMode::AppToService);
        threads = Some(connection);
        let mut service = Service::new(desk, fonts, broker, handle, ended).unwrap();
        service.rest_after(rests_after);
        service
    });
    run.unwrap();
}

pub struct TestPane {
    pub number: u64,
    /// Sizes that came while something else was waited for.
    pub sizes: RefCell<VecDeque<(f32, f32, f32)>>,
    pub client: Client<AppChannel>,
    pub channel: AppChannel,
}

impl TestPane {
    /// Wait for an event that `find` accepts. Others are dropped, except for sizes.
    #[track_caller]
    pub fn until<T>(&self, mut find: impl FnMut(Event) -> Option<T>) -> T {
        let end = Instant::now() + LONG;
        loop {
            while let Some(event) = self.channel.try_recv_event() {
                let event = Event::decode(1, event.event_id, &event.payload, event.handles);
                let event = event.unwrap();
                if let Event::Configure {
                    width,
                    height,
                    scale,
                    ..
                } = event
                {
                    self.sizes.borrow_mut().push_back((width, height, scale));
                }
                if let Some(found) = find(event) {
                    return found;
                }
            }
            assert!(Instant::now() < end, "the UI service says nothing");
            thread::sleep(Duration::from_micros(200));
        }
    }

    #[track_caller]
    pub fn size(&self) -> (f32, f32, f32) {
        if self.sizes.borrow().is_empty() {
            self.until(|event| matches!(event, Event::Configure { .. }).then_some(()));
        }
        self.sizes.borrow_mut().pop_front().unwrap()
    }

    #[track_caller]
    pub fn frame(&self) -> u64 {
        self.client.request_frame().unwrap();
        self.until(|event| match event {
            Event::Frame { number, .. } => Some(number),
            _ => None,
        })
    }

    #[track_caller]
    pub fn commit(&self, frame: u64, changed: Vec<Layer>, removed: Vec<u32>) {
        let reply = self.client.commit(frame, changed, removed).unwrap();
        assert_eq!(reply, PaneCommitReply::Ok);
    }

    #[track_caller]
    pub fn shown(&self, frame: u64) {
        self.until(|event| match event {
            Event::Shown { number, .. } if number >= frame => Some(()),
            _ => None,
        });
    }

    /// A buffer of a single colour.
    pub fn buffer(&self, width: u32, height: u32, color: [u8; 4]) -> u32 {
        self.lines(width, height, |_| color)
    }

    /// A buffer in which each line has a colour.
    pub fn lines(&self, width: u32, height: u32, color: impl Fn(u32) -> [u8; 4]) -> u32 {
        let reply = self.client.new_buffer(width, height).unwrap();
        let PaneNewBufferReply::Buffer { id, area } = reply else {
            panic!("{reply:?}")
        };
        let bytes = u64::from(width) * u64::from(height) * 4;
        let mut pixels = WritableStaging::from_fd(area, bytes).unwrap();
        let lines = pixels.chunks_exact_mut(width as usize * 4);
        for (y, line) in lines.enumerate() {
            line.as_chunks_mut::<4>().0.fill(color(y as u32));
        }
        id
    }
}

pub fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

pub fn color(id: u32, position: Rect, rgba: u32) -> Layer {
    Layer {
        id,
        parent: None,
        order: id as i32,
        position,
        clip: None,
        scroll: None,
        content: Content::Color { rgba },
    }
}

pub fn pixels(id: u32, position: Rect, buffer: u32, source: [u32; 4]) -> Layer {
    let [x, y, width, height] = source;
    let source = PixelRect {
        x,
        y,
        width,
        height,
    };
    let content = Content::Pixels {
        buffer,
        changed: vec![source.clone()],
        source,
        opaque: true,
    };
    Layer {
        content,
        ..color(id, position, 0)
    }
}

/// What a window with a single pane has, which `layout.rs` has calculated.
pub fn places(size: (i32, i32)) -> Arranged {
    places_of(size, 1)
}

/// With so many tabs, of which the last one is active.
pub fn places_of(size: (i32, i32), tabs: u64) -> Arranged {
    let mut layout = Layout::default();
    layout.open(PaneNo(1), Place::NewWindow, size).unwrap();
    let window = layout.current().unwrap();
    for tab in 1..tabs {
        layout
            .open(PaneNo(tab + 1), Place::Tab(window, tab as usize), size)
            .unwrap();
    }
    layout.window(window).unwrap().arrange()
}

pub fn middle(area: PlaceIn) -> (f64, f64) {
    let half = |from: i32, length: i32| f64::from(from) + f64::from(length) / 2.0;
    (half(area.x, area.width), half(area.y, area.height))
}

/// Something of this colour is at this place, counted from the content of the pane.
pub fn has(picture: &Picture, content: PlaceIn, color: [u8; 4], place: [i32; 4]) -> bool {
    let [x, y, width, height] = place;
    let place = [content.x + x, content.y + y, width, height];
    let mut parts = picture.parts.iter();
    parts.any(|part| part.color == color && part.place == place)
}

pub fn count(picture: &Picture, color: [u8; 4]) -> usize {
    let parts = picture.parts.iter();
    parts.filter(|part| part.color == color).count()
}

pub const RED: [u8; 4] = [255, 0, 0, 255];
pub const BLUE: [u8; 4] = [0, 0, 255, 255];
/// Where something would go that is dragged.
pub const TARGET: [u8; 4] = [0x31, 0x50, 0x75, 0x80];
pub const GREEN: [u8; 4] = [0, 255, 0, 255];

/// Fill a pane with one colour, and wait until it is seen.
#[track_caller]
pub fn paint(pane: &TestPane, rgba: u32) {
    let frame = pane.frame();
    let all = rect(0.0, 0.0, 4_000.0, 4_000.0);
    pane.commit(frame, vec![color(1, all, rgba)], vec![]);
    pane.shown(frame);
}

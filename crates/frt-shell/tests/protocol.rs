//! The UI service against a compositor that notes every mistake in the order of the protocol.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use compositor::user::LEFT;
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
use frt_shell::shell_proto::{
    AppInfo, AppName, Choice, GrantInfo, NamedBy, Path as FlowPath, ShellAnswerReply,
    ShellPromptReply, ShellStartReply, shell,
};
use frt_shell::stored::Stored;
use wayland_client::Connection;
use wayland_protocols::wp::cursor_shape::v1::server::wp_cursor_shape_device_v1::Shape;
use wayland_protocols::xdg::shell::server::xdg_toplevel::State;

mod compositor;

const LONG: Duration = Duration::from_secs(10);

/// What the broker knows, and what the UI service has told it.
#[derive(Default)]
struct Known {
    layout: Vec<u8>,
    saved: u32,
    apps: Vec<AppName>,
    started: Vec<u64>,
    closed: Vec<u64>,
    /// Each change of what is visible.
    visible: Vec<(u64, bool)>,
    focus: Option<u64>,
}

struct StandIn(Arc<Mutex<Known>>);

impl shell::Server for StandIn {
    fn prompt(&mut self) -> Result<ShellPromptReply, Error> {
        Ok(ShellPromptReply::None)
    }

    fn answer(&mut self, _: u64, _: Choice) -> Result<ShellAnswerReply, Error> {
        Ok(ShellAnswerReply::Gone)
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
        let apps = self.0.lock().unwrap().apps.clone();
        let mut infos = apps.into_iter().map(|app| AppInfo {
            app,
            version: 1,
            launch: None,
        });
        infos.try_for_each(sink)
    }

    fn grants(
        &mut self,
        _: u64,
        _: &mut dyn FnMut(GrantInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn paths(&mut self, _: &mut dyn FnMut(FlowPath) -> Result<(), Error>) -> Result<(), Error> {
        Ok(())
    }

    fn revoke(&mut self, _: u64) -> Result<(), Error> {
        Ok(())
    }

    fn allow_again(&mut self, _: u64, _: String) -> Result<(), Error> {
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

    fn window_handle(&mut self, _: String) -> Result<(), Error> {
        Ok(())
    }
}

/// An app that does not start.
const BROKEN: u64 = 99;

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
struct Setup {
    desktop: Compositor,
    broker: ServiceLoop,
    channel: ChannelId,
    known: Arc<Mutex<Known>>,
    apps: AppLoop,
    next: u64,
    service: ServiceHandle,
    thread: Option<JoinHandle<()>>,
}

impl Setup {
    fn new(desktop: Desktop) -> Self {
        Self::with(desktop, Known::default(), Duration::from_secs(300))
    }

    fn with(desktop: Desktop, known: Known, rests_after: Duration) -> Self {
        let (desktop, client) = Compositor::start(desktop);
        let known = Arc::new(Mutex::new(known));
        let broker = StandIn(Arc::clone(&known));
        let broker = ServiceLoop::spawn(ServiceConfig::new(1), broker).unwrap();
        let (broker_end, shell_end) = ChannelPair::service_to_service().unwrap();
        let channel = broker.add_channel(broker_end, ChannelMode::ServiceToService);
        let (started, handle) = mpsc::channel();
        let thread = thread::spawn(move || serve(client, shell_end, &started, rests_after));
        Self {
            desktop,
            broker,
            channel,
            known,
            apps: AppLoop::spawn(|| {}).unwrap(),
            next: 1,
            service: handle.recv().unwrap(),
            thread: Some(thread),
        }
    }

    fn tell(&self, event: shell::Event) {
        let (event, payload, handles) = event.encode(1).unwrap();
        let broker = self.broker.handle();
        broker.send_event(self.channel, event, payload, handles, false);
    }

    /// Each pane belongs to another app.
    fn pane(&mut self, name: &str) -> TestPane {
        self.pane_of(self.next, name)
    }

    fn pane_of(&mut self, app: u64, name: &str) -> TestPane {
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
    fn until_shown(&self, window: usize, what: &str, expected: impl Fn(&Picture) -> bool) {
        self.desktop
            .until(what, |desktop| desktop.last(window).is_some_and(&expected));
    }

    #[track_caller]
    fn until_known(&self, what: &str, expected: impl Fn(&Known) -> bool) {
        let end = Instant::now() + LONG;
        while !expected(&self.known.lock().unwrap()) {
            assert!(Instant::now() < end, "{what}");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// The user does something with the only button.
    fn click(&self, window: usize, area: PlaceIn) {
        self.desktop.desktop().click(window, middle(area));
    }

    #[track_caller]
    fn no_mistakes(&self) {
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

fn serve(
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

struct TestPane {
    number: u64,
    /// Sizes that came while something else was waited for.
    sizes: RefCell<VecDeque<(f32, f32, f32)>>,
    client: Client<AppChannel>,
    channel: AppChannel,
}

impl TestPane {
    /// Wait for an event that `find` accepts. Others are dropped, except for sizes.
    #[track_caller]
    fn until<T>(&self, mut find: impl FnMut(Event) -> Option<T>) -> T {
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
    fn size(&self) -> (f32, f32, f32) {
        if self.sizes.borrow().is_empty() {
            self.until(|event| matches!(event, Event::Configure { .. }).then_some(()));
        }
        self.sizes.borrow_mut().pop_front().unwrap()
    }

    #[track_caller]
    fn frame(&self) -> u64 {
        self.client.request_frame().unwrap();
        self.until(|event| match event {
            Event::Frame { number, .. } => Some(number),
            _ => None,
        })
    }

    #[track_caller]
    fn commit(&self, frame: u64, changed: Vec<Layer>, removed: Vec<u32>) {
        let reply = self.client.commit(frame, changed, removed).unwrap();
        assert_eq!(reply, PaneCommitReply::Ok);
    }

    #[track_caller]
    fn shown(&self, frame: u64) {
        self.until(|event| match event {
            Event::Shown { number, .. } if number >= frame => Some(()),
            _ => None,
        });
    }

    /// A buffer of a single colour.
    fn buffer(&self, width: u32, height: u32, color: [u8; 4]) -> u32 {
        let reply = self.client.new_buffer(width, height).unwrap();
        let PaneNewBufferReply::Buffer { id, area } = reply else {
            panic!("{reply:?}")
        };
        let bytes = u64::from(width) * u64::from(height) * 4;
        let mut pixels = WritableStaging::from_fd(area, bytes).unwrap();
        pixels.as_chunks_mut::<4>().0.fill(color);
        id
    }
}

fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

fn color(id: u32, position: Rect, rgba: u32) -> Layer {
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

fn pixels(id: u32, position: Rect, buffer: u32, source: [u32; 4]) -> Layer {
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
fn places(size: (i32, i32)) -> Arranged {
    places_of(size, 1)
}

/// With so many tabs, of which the last one is active.
fn places_of(size: (i32, i32), tabs: u64) -> Arranged {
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

fn middle(area: PlaceIn) -> (f64, f64) {
    let half = |from: i32, length: i32| f64::from(from) + f64::from(length) / 2.0;
    (half(area.x, area.width), half(area.y, area.height))
}

/// Something of this colour is at this place, counted from the content of the pane.
fn has(picture: &Picture, content: PlaceIn, color: [u8; 4], place: [i32; 4]) -> bool {
    let [x, y, width, height] = place;
    let place = [content.x + x, content.y + y, width, height];
    let mut parts = picture.parts.iter();
    parts.any(|part| part.color == color && part.place == place)
}

fn count(picture: &Picture, color: [u8; 4]) -> usize {
    let parts = picture.parts.iter();
    parts.filter(|part| part.color == color).count()
}

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
/// Where something would go that is dragged.
const TARGET: [u8; 4] = [0x31, 0x50, 0x75, 0x80];
const GREEN: [u8; 4] = [0, 255, 0, 255];

#[test]
fn windows_open_change_and_close_without_a_mistake() {
    for keeps_buffers in [false, true] {
        let mut desktop = Desktop::with_size((500, 400));
        desktop.keeps_buffers = keeps_buffers;
        let mut setup = Setup::new(desktop);
        let pane = setup.pane("Tasks");
        let content = places((500, 400)).panes[0].content;
        // Tabs, title, frame and status take the rest.
        assert_eq!((content.x, content.y), (2, 64));
        assert_eq!(pane.size(), (496.0, 312.0, 1.0));
        assert_eq!(setup.desktop.desktop().titles(), ["Tasks"]);
        let frame = pane.frame();
        let red = pane.buffer(496, 312, RED);
        let all = [0, 0, 496, 312];
        let layer = |id, buffer| pixels(id, rect(0.0, 0.0, 496.0, 312.0), buffer, all);
        pane.commit(frame, vec![layer(1, red)], vec![]);
        pane.shown(frame);
        setup.until_shown(1, "the red layer is missing", |picture| {
            has(picture, content, RED, [0, 0, 496, 312])
        });

        // Another buffer for the same layer, and the old one is given back.
        let frame = pane.frame();
        let blue = pane.buffer(496, 312, BLUE);
        pane.commit(frame, vec![layer(1, blue)], vec![]);
        pane.client.free_buffer(red).unwrap();
        pane.shown(frame);
        setup.until_shown(1, "the blue layer is missing", |picture| {
            has(picture, content, BLUE, [0, 0, 496, 312]) && count(picture, RED) == 0
        });

        // Layers in each other, another parent, and then without the outer one.
        let frame = pane.frame();
        let mut inner = color(3, rect(5.0, 5.0, 10.0, 10.0), 0xff00_ff00);
        inner.parent = Some(2);
        let outer = color(2, rect(100.0, 100.0, 50.0, 50.0), 0xff11_1111);
        pane.commit(frame, vec![inner.clone(), outer], vec![]);
        setup.until_shown(1, "the inner layer is not in the outer one", |picture| {
            has(picture, content, GREEN, [105, 105, 10, 10])
        });
        inner.parent = Some(1);
        pane.commit(frame, vec![inner], vec![2]);
        setup.until_shown(1, "the inner layer has not moved", |picture| {
            has(picture, content, GREEN, [5, 5, 10, 10])
                && count(picture, [0x11, 0x11, 0x11, 255]) == 0
        });

        setup.desktop.desktop().resize(1, (400, 300));
        assert_eq!(pane.size(), (396.0, 212.0, 1.0));

        // The user closes it, and the broker hears of it.
        setup.desktop.desktop().close(1);
        setup.until_known("the broker knows nothing", |it| it.closed == [pane.number]);
        setup
            .desktop
            .until("the window stays", |desktop| desktop.titles().is_empty());
        assert!(pane.channel.recv_event().is_none() || pane.channel.is_closed());
        setup.no_mistakes();
    }
}

#[test]
fn an_app_that_ends_keeps_its_place() {
    let mut setup = Setup::new(Desktop::default());
    let (first, second) = (setup.pane("First"), setup.pane("Second"));
    // The desktop leaves the size to us.
    let content = places((960, 640)).panes[0].content;
    let expected = (content.width as f32, content.height as f32, 1.0);
    assert_eq!(first.size(), expected);
    second.size();
    let frame = first.frame();
    let red = first.buffer(10, 10, RED);
    let layer = pixels(1, rect(0.0, 0.0, 10.0, 10.0), red, [0, 0, 10, 10]);
    first.commit(frame, vec![layer], vec![]);
    first.channel.close();
    setup.until_shown(1, "the picture of the app stays", |picture| {
        count(picture, RED) == 0
    });
    // The other one goes on.
    let frame = second.frame();
    second.commit(
        frame,
        vec![color(1, rect(0.0, 0.0, 5.0, 5.0), 0xff00_0000)],
        vec![],
    );
    second.shown(frame);
    setup.tell(shell::Event::PaneGone {
        pane: second.number,
    });
    assert!(second.channel.recv_event().is_none() || second.channel.is_closed());
    assert_eq!(setup.desktop.desktop().titles(), ["First", "Second"]);
    // Both start again, the second one first.
    let second = setup.pane_of(second.number, "Second");
    let first = setup.pane_of(first.number, "First");
    paint(&second, 0xff00_ff00);
    paint(&first, 0xff00_00ff);
    let all = [0, 0, content.width, content.height];
    setup.until_shown(1, "the first one is elsewhere", |picture| {
        has(picture, content, RED, all)
    });
    setup.until_shown(2, "the second one is elsewhere", |picture| {
        has(picture, content, GREEN, all)
    });

    // An app that goes on after 100 mistakes is stopped, and the user reads why.
    let bad = color(1, rect(f32::NAN, 0.0, 1.0, 1.0), 0);
    let stopped = (0..200).any(|_| first.client.commit(0, vec![bad.clone()], vec![]).is_err());
    assert!(stopped, "it goes on");
    setup.until_shown(1, "the picture of the app stays", |picture| {
        count(picture, RED) == 0
    });
    assert_eq!(setup.desktop.desktop().titles(), ["First", "Second"]);
    setup.no_mistakes();
}

/// Fill the pane with one colour.
fn paint(pane: &TestPane, rgba: u32) {
    let frame = pane.frame();
    let all = rect(0.0, 0.0, 4_000.0, 4_000.0);
    pane.commit(frame, vec![color(1, all, rgba)], vec![]);
    pane.shown(frame);
}

/// The exit check of phase B, without GNOME.
#[test]
fn a_tab_moves_between_windows_and_its_app_does_not_notice() {
    let size = (800, 600);
    let mut setup = Setup::new(Desktop::with_size(size));
    let panes = [setup.pane("Red"), setup.pane("Green"), setup.pane("Blue")];
    let content = places(size).panes[0].content;
    for (pane, rgba) in panes.iter().zip([0xff00_00ff, 0xff00_ff00, 0xffff_0000]) {
        pane.size();
        paint(pane, rgba);
    }
    setup.until_known("not all are visible", |it| it.visible.len() == 3);
    let all = [0, 0, content.width, content.height];

    // The red tab goes from window to window, and always is the only one or the second one there.
    let mut from = 1;
    for step in 0..10 {
        let tabs = if step == 0 { 1 } else { 2 };
        let to = if from == 2 { 3 } else { 2 };
        let start = middle(places_of(size, tabs).tabs[tabs as usize - 1].1);
        {
            let mut desktop = setup.desktop.desktop();
            desktop.point(from, start);
            desktop.press(LEFT);
            // Far below the row of tabs, so it leaves the window.
            desktop.point(from, (start.0, 200.0));
        }
        setup
            .desktop
            .until("the tab does not hang at the pointer", |desktop| {
                let hangs = |(_, what): &(_, String)| what == "hang at the pointer";
                desktop.is_dragging()
                    && desktop.asked.iter().filter(|it| hangs(it)).count() == step + 1
            });
        // Into the row of the other window, behind its only tab.
        let end = places(size).new_tab;
        setup.desktop.desktop().point(to, middle(end));
        setup.until_shown(to, "nobody shows where it would go", |picture| {
            picture.parts.iter().any(|part| part.color == TARGET)
        });
        setup.desktop.desktop().release(LEFT);
        setup.until_shown(to, "the tab has not arrived", |picture| {
            has(picture, content, RED, all)
        });
        setup.desktop.until("a window is left over", |desktop| {
            desktop.numbers() == [2, 3] && !desktop.is_dragging()
        });
        from = to;
    }

    let known = setup.known.lock().unwrap();
    // The two others were hidden behind it, but the moved one was always visible.
    let hidden = known.visible.iter().filter(|it| **it == (1, false)).count();
    assert_eq!(hidden, 0, "{:?}", known.visible);
    assert_eq!(known.focus, Some(1));
    assert_eq!(known.closed, []);
    // All windows have the same size, so there is nothing to draw.
    while let Some(event) = panes[0].channel.try_recv_event() {
        let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
        assert!(matches!(event, Event::Shown { .. }), "{event:?}");
    }
    setup.no_mistakes();
}

#[test]
fn a_pane_is_dragged_beside_another_one_and_covers_the_screen() {
    let size = (900, 600);
    let mut setup = Setup::new(Desktop::with_size(size));
    let first = setup.pane("Red");
    let whole = first.size();
    paint(&first, 0xff00_00ff);
    let second = setup.pane("Green");
    second.size();
    paint(&second, 0xff00_ff00);
    let content = places(size).panes[0].content;

    // The green tab onto the right side of the red pane.
    {
        let mut desktop = setup.desktop.desktop();
        let start = middle(places(size).tabs[0].1);
        desktop.point(2, start);
        desktop.press(LEFT);
        desktop.point(2, (start.0, 300.0));
    }
    setup
        .desktop
        .until("the tab does not hang at the pointer", |desktop| {
            desktop.is_dragging()
        });
    let right = f64::from(content.x + content.width) - 20.0;
    setup.desktop.desktop().point(1, (right, 300.0));
    setup.until_shown(1, "nobody shows where it would go", |picture| {
        picture.parts.iter().any(|part| part.color == TARGET)
    });
    setup.desktop.desktop().release(LEFT);
    let (half, other) = (first.size(), second.size());
    assert!(
        half.0 < whole.0 / 2.0 && other.0 < whole.0 / 2.0,
        "{half:?} {other:?}"
    );
    assert_eq!((half.1, other.1), (whole.1, whole.1));
    // The next size comes when an app has done something about the last one.
    paint(&first, 0xff00_00ff);
    paint(&second, 0xff00_ff00);

    setup
        .desktop
        .until("the drag does not end", |desktop| !desktop.is_dragging());

    // The border between them.
    {
        let mut desktop = setup.desktop.desktop();
        desktop.point(1, (450.0, 300.0));
    }
    let shape = |shape| move |desktop: &Desktop| desktop.user.shape == Some(shape);
    setup
        .desktop
        .until("the pointer has no arrows", shape(Shape::ColResize));
    {
        let mut desktop = setup.desktop.desktop();
        desktop.press(LEFT);
        desktop.point(1, (600.0, 300.0));
        desktop.release(LEFT);
    }
    let (wider, narrower) = (first.size(), second.size());
    assert!(wider.0 > half.0 + 100.0 && narrower.0 < other.0 - 100.0);
    paint(&first, 0xff00_00ff);

    // A double click on the title of the red one.
    {
        let mut desktop = setup.desktop.desktop();
        for _ in 0..2 {
            desktop.point(1, (100.0, 50.0));
            desktop.press(LEFT);
            desktop.release(LEFT);
        }
    }
    setup
        .desktop
        .until("nobody asks for the whole screen", |desktop| {
            desktop.asked.last() == Some(&(1, "fullscreen".into()))
        });
    let state = vec![State::Activated, State::Fullscreen];
    setup
        .desktop
        .desktop()
        .set_state(1, state, Some((1920, 1080)));
    let mut now = (0.0, 0.0, 0.0);
    while now != (1920.0, 1080.0, 1.0) {
        now = first.size();
        paint(&first, 0xff00_00ff);
    }
    setup.until_known("the hidden one counts as visible", |it| {
        it.visible.last() == Some(&(2, false))
    });
    // Whose it is, for three seconds, and then again at the upper edge.
    let banner = |picture: &Picture| picture.parts.len() > 5;
    setup.until_shown(1, "nobody says whose this is", banner);
    setup.desktop.desktop().point(1, (900.0, 500.0));
    setup.until_shown(1, "the banner stays", |picture| !banner(picture));
    setup.desktop.desktop().point(1, (960.0, 1.0));
    setup.until_shown(1, "the banner does not come back", banner);
    setup.desktop.desktop().click(1, (960.0, 12.0));
    setup.desktop.until("there is no way out", |desktop| {
        desktop.asked.last() == Some(&(1, "leave fullscreen".into()))
    });
    setup.no_mistakes();
}

#[test]
fn an_app_starts_from_a_page_and_windows_come_back() {
    let app = |id, name: &str| AppName {
        id,
        text: name.into(),
        by: NamedBy::Itself,
    };
    let known = Known {
        apps: vec![app(1, "Tasks"), app(BROKEN, "Broken")],
        ..Known::default()
    };
    let size = (700, 500);
    let mut setup = Setup::with(Desktop::with_size(size), known, Duration::from_secs(300));
    setup.tell(shell::Event::Opened);
    setup.desktop.until("there is no page", |desktop| {
        desktop.titles() == ["New tab"]
    });
    // Its lines: "Apps", then one for each of them.
    let content = places(size).panes[0].content;
    let line = |number: i32| {
        let y = content.y + 24 + 34 * number + 17;
        (f64::from(content.x + content.width / 2), f64::from(y))
    };
    let click = |setup: &Setup, app: u64| {
        let number = if app == 1 { 1 } else { 2 };
        // The names have to be there first.
        for _ in 0..500 {
            setup.desktop.desktop().click(1, line(number));
            thread::sleep(Duration::from_millis(10));
            if setup.known.lock().unwrap().started.contains(&app) {
                return;
            }
        }
        panic!("{app} was not started");
    };
    click(&setup, BROKEN);
    // The reason is a line above the others now.
    setup.desktop.desktop().click(1, line(2));
    setup.until_known("the other one does not start", |it| {
        it.started == [BROKEN, 1]
    });
    let pane = setup.pane("Tasks");
    pane.size();
    paint(&pane, 0xff00_00ff);
    setup.until_shown(1, "it is not where it was started", |picture| {
        has(picture, content, RED, [0, 0, content.width, content.height])
    });
    assert_eq!(setup.desktop.desktop().numbers(), [1]);
    setup.until_known("the layout is not stored", |it| {
        Stored::decode(&it.layout).open.len() == 1
    });
    setup.no_mistakes();
    let layout = setup.known.lock().unwrap().layout.clone();
    drop(setup);

    // The next day.
    let known = Known {
        layout,
        apps: vec![app(1, "Tasks")],
        ..Known::default()
    };
    let mut setup = Setup::with(Desktop::default(), known, Duration::from_secs(300));
    setup.tell(shell::Event::Opened);
    setup.desktop.until("the window is not back", |desktop| {
        desktop.titles() == ["Tasks"]
    });
    // "Tasks is not running", "Start it"
    setup.until_shown(1, "there is nothing in it", |_| true);
    setup.desktop.desktop().click(1, line(1));
    setup.until_known("it does not start", |it| it.started == [1]);
    let pane = setup.pane("Tasks");
    assert_eq!(pane.size(), (696.0, 412.0, 1.0));
    assert_eq!(setup.desktop.desktop().numbers(), [1]);
    setup.no_mistakes();
}

#[test]
fn a_pane_that_nobody_sees_gives_its_memory_back() {
    let size = (500, 400);
    let rests = Duration::from_millis(50);
    let mut setup = Setup::with(Desktop::with_size(size), Known::default(), rests);
    let pane = setup.pane("Red");
    pane.size();
    let content = places(size).panes[0].content;
    let frame = pane.frame();
    let (width, height) = (content.width as u32, content.height as u32);
    let reply = pane.client.new_buffer(width, height).unwrap();
    let PaneNewBufferReply::Buffer { id, area } = reply else {
        panic!("{reply:?}")
    };
    let mut memory = WritableStaging::from_fd(area, u64::from(width * height * 4)).unwrap();
    memory.as_chunks_mut::<4>().0.fill(RED);
    let place = rect(0.0, 0.0, width as f32, height as f32);
    let layer = pixels(1, place, id, [0, 0, width, height]);
    pane.commit(frame, vec![layer.clone()], vec![]);
    pane.shown(frame);

    // A new tab in front of it.
    setup.click(1, places(size).new_tab);
    pane.until(|event| matches!(event, Event::Redraw).then_some(()));
    assert!(memory.as_slice().iter().all(|&byte| byte == 0));

    // The small picture is there at once, although the app does nothing.
    setup.click(1, places_of(size, 2).tabs[0].1);
    setup.until_shown(1, "the small picture is missing", |picture| {
        let half = (content.width / 2, content.height / 2);
        let mut parts = picture.parts.iter();
        parts.any(|part| part.color == RED && part.size == half)
    });
    let frame = pane.frame();
    memory.as_chunks_mut::<4>().0.fill(BLUE);
    pane.commit(frame, vec![layer], vec![]);
    setup.until_shown(1, "the new picture is missing", |picture| {
        let all = [0, 0, content.width, content.height];
        has(picture, content, BLUE, all) && count(picture, RED) == 0
    });
    setup.no_mistakes();
}

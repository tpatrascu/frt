//! The UI service against a compositor that notes every mistake in the order of the protocol.

use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use compositor::{Compositor, Desktop, Part};
use frt_ipc::handle::Handle;
use frt_ipc::{
    AppChannel, AppLoop, ChannelFd, ChannelId, ChannelMode, ChannelPair, HandleSet, IncomingCall,
    ServiceConfig, ServiceContext, ServiceHandle, ServiceHandler, ServiceLoop, WritableStaging,
};
use frt_shell::desk::Desk;
use frt_shell::fonts::Fonts;
use frt_shell::proto::pane::{Client, Event};
use frt_shell::proto::{Content, Layer, PaneCommitReply, PaneNewBufferReply, PixelRect, Rect};
use frt_shell::service::Service;
use frt_shell::shell_proto::{AppName, NamedBy, shell};
use wayland_client::Connection;

mod compositor;

const LONG: Duration = Duration::from_secs(10);

/// Notes what the UI service tells the broker.
struct StandIn {
    calls: mpsc::Sender<shell::Call>,
}

impl ServiceHandler for StandIn {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let known = shell::Call::decode(1, call.method, &call.payload, call.handles);
        _ = self.calls.send(known.unwrap());
        ctx.reply_final(channel, call.call_id, &[], HandleSet::new())
            .unwrap();
    }
}

/// The UI service in this process, between a desktop and a broker that are both ours.
struct Setup {
    desktop: Compositor,
    broker: ServiceLoop,
    channel: ChannelId,
    calls: mpsc::Receiver<shell::Call>,
    apps: AppLoop,
    next: u64,
    service: ServiceHandle,
    thread: Option<JoinHandle<()>>,
}

impl Setup {
    fn new(desktop: Desktop) -> Self {
        let (desktop, client) = Compositor::start(desktop);
        let (sender, calls) = mpsc::channel();
        let broker = StandIn { calls: sender };
        let broker = ServiceLoop::spawn(ServiceConfig::new(1), broker).unwrap();
        let (broker_end, shell_end) = ChannelPair::service_to_service().unwrap();
        let channel = broker.add_channel(broker_end, ChannelMode::ServiceToService);
        let (started, handle) = mpsc::channel();
        let thread = thread::spawn(move || serve(client, shell_end, &started));
        Self {
            desktop,
            broker,
            channel,
            calls,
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
        let (service_end, app_end) = ChannelPair::service_to_app().unwrap();
        let number = self.next;
        self.next += 1;
        self.tell(shell::Event::PaneWanted {
            pane: number,
            launch: number,
            app: AppName {
                id: number,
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
            client: Client::new(channel.clone()),
            channel,
        }
    }

    /// The last picture of a window has these parts, without the pixel in front.
    #[track_caller]
    fn until_shown(&self, what: &str, expected: impl Fn(&[Part]) -> bool) {
        self.desktop.until(what, |desktop| {
            let last = desktop.pictures.last();
            last.is_some_and(|it| expected(&it.parts[..it.parts.len().saturating_sub(1)]))
        });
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

fn serve(client: UnixStream, broker: frt_ipc::Socket, started: &mpsc::Sender<ServiceHandle>) {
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
        Service::new(desk, fonts, broker, handle, ended)
    });
    run.unwrap();
}

struct TestPane {
    number: u64,
    client: Client<AppChannel>,
    channel: AppChannel,
}

impl TestPane {
    /// Wait for an event that `find` accepts. Others are dropped.
    #[track_caller]
    fn until<T>(&self, mut find: impl FnMut(Event) -> Option<T>) -> T {
        let end = Instant::now() + LONG;
        loop {
            while let Some(event) = self.channel.try_recv_event() {
                let event = Event::decode(1, event.event_id, &event.payload, event.handles);
                if let Some(found) = find(event.unwrap()) {
                    return found;
                }
            }
            assert!(Instant::now() < end, "the UI service says nothing");
            thread::sleep(Duration::from_micros(200));
        }
    }

    #[track_caller]
    fn size(&self) -> (f32, f32, f32) {
        self.until(|event| match event {
            Event::Configure {
                width,
                height,
                scale,
                ..
            } => Some((width, height, scale)),
            _ => None,
        })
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

const RED: [u8; 4] = [255, 0, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];

#[test]
fn windows_open_change_and_close_without_a_mistake() {
    for keeps_buffers in [false, true] {
        let mut desktop = Desktop::with_size((500, 400));
        desktop.keeps_buffers = keeps_buffers;
        let mut setup = Setup::new(desktop);
        let pane = setup.pane("Tasks");
        assert_eq!(pane.size(), (500.0, 400.0, 1.0));
        assert_eq!(setup.desktop.desktop().titles(), ["Tasks"]);
        let frame = pane.frame();
        let red = pane.buffer(500, 400, RED);
        let all = [0, 0, 500, 400];
        let layer = |id, buffer| pixels(id, rect(0.0, 0.0, 500.0, 400.0), buffer, all);
        pane.commit(frame, vec![layer(1, red)], vec![]);
        pane.shown(frame);
        setup.until_shown("the red layer is missing", |parts| {
            parts.len() == 2 && parts[1].color == RED && parts[1].place == [0, 0, 500, 400]
        });

        // Another buffer for the same layer, and the old one is given back.
        let frame = pane.frame();
        let blue = pane.buffer(500, 400, BLUE);
        pane.commit(frame, vec![layer(1, blue)], vec![]);
        pane.client.free_buffer(red).unwrap();
        pane.shown(frame);
        setup.until_shown("the blue layer is missing", |parts| {
            parts.len() == 2 && parts[1].color == BLUE
        });

        // Layers in each other, another parent, and then without the outer one.
        let frame = pane.frame();
        let mut inner = color(3, rect(5.0, 5.0, 10.0, 10.0), 0xff00_ff00);
        inner.parent = Some(2);
        let outer = color(2, rect(100.0, 100.0, 50.0, 50.0), 0xff11_1111);
        pane.commit(frame, vec![inner.clone(), outer], vec![]);
        setup.until_shown("the inner layer is not in the outer one", |parts| {
            parts.len() == 4 && parts[3].place == [105, 105, 10, 10]
        });
        inner.parent = Some(1);
        pane.commit(frame, vec![inner], vec![2]);
        setup.until_shown("the inner layer has not moved", |parts| {
            parts.len() == 3 && parts[2].place == [5, 5, 10, 10]
        });

        setup.desktop.desktop().resize(1, (300, 200));
        assert_eq!(pane.size(), (300.0, 200.0, 1.0));

        // The user closes it, and the broker hears of it.
        setup.desktop.desktop().close(1);
        let call = setup.calls.recv_timeout(LONG).unwrap();
        assert!(matches!(call, shell::Call::PaneClosed { pane: at } if at == pane.number));
        setup
            .desktop
            .until("the window stays", |desktop| desktop.titles().is_empty());
        assert!(pane.channel.recv_event().is_none() || pane.channel.is_closed());
        setup.no_mistakes();
    }
}

#[test]
fn an_app_that_ends_takes_its_window_with_it() {
    let mut setup = Setup::new(Desktop::default());
    let (first, second) = (setup.pane("First"), setup.pane("Second"));
    // The desktop leaves the size to us.
    assert_eq!(first.size(), (960.0, 640.0, 1.0));
    second.size();
    let frame = first.frame();
    let red = first.buffer(10, 10, RED);
    let layer = pixels(1, rect(0.0, 0.0, 10.0, 10.0), red, [0, 0, 10, 10]);
    first.commit(frame, vec![layer], vec![]);
    first.channel.close();
    let only = |name: &str| {
        let name = name.to_owned();
        move |desktop: &Desktop| desktop.titles() == [name.clone()]
    };
    setup.desktop.until("the window stays", only("Second"));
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
    setup
        .desktop
        .until("the window stays", |desktop| desktop.titles().is_empty());
    setup.no_mistakes();
}

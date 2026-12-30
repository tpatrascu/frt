//! On a real desktop without a screen. `tests/desk/run.sh` starts it, and then these tests.
//!
//! They only ever connect to the desktop in `FRT_TEST_DESKTOP`, and never to the one of the user.

use std::env;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command};
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant};

use desktop::{button, colors, eval, keys, place, point, screen_colors, wakeups, windows};
use frt_ipc::handle::Handle;
use frt_ipc::{
    AppChannel, AppLoop, ChannelFd, ChannelId, ChannelMode, ChannelPair, HandleSet, IncomingCall,
    MappedRegion, RegionId, ServiceConfig, ServiceContext, ServiceHandler, ServiceLoop,
    WritableStaging,
};
use frt_shell::desk::{BufferKey, Desk, DeskEvent, Picture, SurfaceId, WindowId};
use frt_shell::layout::PaneNo;
use frt_shell::pane::Size;
use frt_shell::place::{Area, Shown};
use frt_shell::proto::{
    ComposeStep, Content, Layer, PaneCommitReply, PaneCopyReply, PaneNewBufferReply,
    PanePopupReply, PixelRect, PointerKind, Purpose, Rect, Why, pane,
};
use frt_shell::shell_proto::{AppName, NamedBy, shell};
use wayland_client::Connection;

#[path = "../../../tests/desk/desktop.rs"]
mod desktop;
mod tasks;

const LONG: Duration = Duration::from_secs(10);
const GREY: u32 = 0xff20_2020;

fn connect() -> Desk {
    let path = env::var_os("FRT_TEST_DESKTOP").expect("start this with tests/desk/run.sh");
    let stream = UnixStream::connect(Path::new(&path)).unwrap();
    Desk::new(Connection::from_socket(stream).unwrap()).unwrap()
}

/// Wait for an event that `find` accepts. Others are dropped.
fn until<T>(desk: &mut Desk, mut find: impl FnMut(DeskEvent) -> Option<T>) -> T {
    let end = Instant::now() + LONG;
    loop {
        while let Some(event) = desk.next_event() {
            if let Some(found) = find(event) {
                return found;
            }
        }
        desk.flush().unwrap();
        let left = end.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "the desktop does not answer");
        let mut wait = libc::pollfd {
            fd: desk.fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: there is one entry, and it lives until the call returns.
        unsafe { libc::poll(&mut wait, 1, left.as_millis() as i32) };
        desk.read().unwrap();
    }
}

fn show_now(desk: &mut Desk, window: WindowId) {
    let number = desk.commit(window).unwrap();
    until(desk, |event| match event {
        DeskEvent::Shown {
            window: at, commit, ..
        } if at == window && commit >= number => Some(()),
        _ => None,
    });
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn a_window_shows_a_buffer_and_a_colour_where_they_belong() {
    let mut desk = connect();
    let window = desk.open_window("Test").unwrap();
    until(&mut desk, |event| {
        matches!(event, DeskEvent::Configure { window: at, .. } if at == window).then_some(())
    });
    desk.set_window(window, (400, 300), false, GREY).unwrap();

    // The left half of the buffer is red, and the right half is blue.
    let size = Size {
        width: 100,
        height: 100,
    };
    let key = BufferKey::Own(1);
    let area = desk.add_buffer(key, size).unwrap();
    let mut pixels = WritableStaging::from_fd(area, size.bytes()).unwrap();
    for (at, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        *pixel = if at % 100 < 50 {
            [0xff, 0, 0, 0xff]
        } else {
            [0, 0, 0xff, 0xff]
        };
    }
    let (buffer, color) = (
        SurfaceId::Layer(PaneNo(1), 1),
        SurfaceId::Layer(PaneNo(1), 2),
    );
    desk.add_surface(buffer, window, None);
    desk.add_surface(color, window, None);
    desk.stack(&[buffer, color]);
    // Cut at the right, so that only half of the blue part is left.
    let shown = |x, y, width, height, pixels: (f64, f64)| {
        Some(Shown {
            place: Area {
                x,
                y,
                width,
                height,
            },
            source: Area {
                x: 0.0,
                y: 0.0,
                width: pixels.0,
                height: pixels.1,
            },
        })
    };
    let picture = Picture::Buffer { key, opaque: true };
    let half = shown(100, 100, 75, 100, (75.0, 100.0));
    desk.show(buffer, half, picture, &[]).unwrap();
    let green = shown(100, 150, 20, 20, (1.0, 1.0));
    desk.show(color, green, Picture::Color(0xff00_ff00), &[])
        .unwrap();
    show_now(&mut desk, window);

    let places = [(10, 10), (125, 125), (160, 125), (185, 125), (110, 160)];
    let seen = colors(&places);
    assert_eq!(seen, ["202020", "ff0000", "0000ff", "202020", "00ff00"]);
    desk.close_window(window);
    desk.flush().unwrap();
}

/// The broker as the UI service sees it: it hands over one pane, and answers nothing.
struct StandIn {
    app_end: Option<OwnedFd>,
}

impl ServiceHandler for StandIn {
    fn on_connected(&mut self, broker: ChannelId, _: u16, ctx: &mut ServiceContext<'_>) {
        let app = AppName {
            id: 1,
            text: "Tasks".into(),
            by: NamedBy::User,
        };
        let channel = ChannelFd::from_received(self.app_end.take().unwrap()).unwrap();
        let wanted = shell::Event::PaneWanted {
            pane: 1,
            launch: 1,
            app,
            kind: "tasks".into(),
            channel,
        };
        let (event, payload, handles) = wanted.encode(1).unwrap();
        ctx.send_event(broker, event, &payload, handles, false)
            .unwrap();
    }

    fn on_call(&mut self, broker: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        ctx.reply_final(broker, call.call_id, &[], HandleSet::new())
            .unwrap();
    }
}

/// The real program, with a stand-in for the broker.
struct Started {
    program: Child,
    _broker: ServiceLoop,
    _apps: AppLoop,
    app: AppChannel,
}

impl Started {
    fn new() -> Self {
        let (broker_end, shell_end) = ChannelPair::service_to_service().unwrap();
        let (service_end, app_end) = ChannelPair::service_to_app().unwrap();
        let mut program = Command::new(env!("CARGO_BIN_EXE_frt-shell"));
        program.env("WAYLAND_DISPLAY", env::var_os("FRT_TEST_DESKTOP").unwrap());
        let handle = shell_end.as_raw_fd();
        // SAFETY: `dup2` may be called between `fork` and `exec`, and `handle` is open until then.
        unsafe {
            program.pre_exec(move || match libc::dup2(handle, 3) {
                3 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            })
        };
        let program = program.spawn().unwrap();
        let stand_in = StandIn {
            app_end: Some(service_end.into_owned_fd()),
        };
        let broker = ServiceLoop::spawn(ServiceConfig::new(1), stand_in).unwrap();
        broker.add_channel(broker_end, ChannelMode::ServiceToService);
        let apps = AppLoop::spawn(|| {}).unwrap();
        let app = apps.add_channel(app_end, 1, ChannelMode::AppToService);
        assert_eq!(app.wait_handshake(), Ok(1));
        Self {
            program,
            _broker: broker,
            _apps: apps,
            app,
        }
    }

    fn event(&self) -> pane::Event {
        let end = Instant::now() + LONG;
        loop {
            if let Some(event) = self.app.try_recv_event() {
                return pane::Event::decode(1, event.event_id, &event.payload, event.handles)
                    .unwrap();
            }
            assert!(Instant::now() < end, "the UI service says nothing");
            thread::sleep(Duration::from_millis(1));
        }
    }
}

impl Drop for Started {
    fn drop(&mut self) {
        _ = self.program.kill();
        _ = self.program.wait();
    }
}

#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn an_app_draws_through_the_locked_service() {
    let started = Started::new();
    let client = pane::Client::new(started.app.clone());
    let (width, height) = loop {
        if let pane::Event::Configure { width, height, .. } = started.event() {
            break (width, height);
        }
    };
    client.request_frame().unwrap();
    let frame = loop {
        if let pane::Event::Frame { number, .. } = started.event() {
            break number;
        }
    };

    let reply = client.new_buffer(64, 64).unwrap();
    let PaneNewBufferReply::Buffer { id, area } = reply else {
        panic!("{reply:?}")
    };
    let mut pixels = WritableStaging::from_fd(area, 64 * 64 * 4).unwrap();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        *pixel = [0xff, 0x80, 0, 0xff];
    }
    let all = PixelRect {
        x: 0,
        y: 0,
        width: 64,
        height: 64,
    };
    let layer = |id, parent, position, content| Layer {
        id,
        parent,
        order: id as i32,
        position,
        clip: None,
        scroll: None,
        content,
    };
    let green = Content::Color { rgba: 0xff00_ff00 };
    let orange = Content::Pixels {
        buffer: id,
        source: all.clone(),
        opaque: true,
        changed: vec![all],
    };
    let layers = vec![
        layer(1, None, rect(0.0, 0.0, width.into(), height.into()), green),
        layer(2, Some(1), rect(100.0, 50.0, 64.0, 64.0), orange),
    ];
    let reply = client.commit(frame, layers, vec![]).unwrap();
    assert_eq!(reply, PaneCommitReply::Ok);
    loop {
        if let pane::Event::Shown { number, .. } = started.event()
            && number == frame
        {
            break;
        }
    }
    let seen = colors(&[(30, 92), (120, 132), (180, 132)]);
    assert_eq!(seen, ["00ff00", "ff8000", "00ff00"]);

    // Something changes, first now and then, at any moment, and then without a pause. The app hears at
    // once that it may draw.
    let now = || {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: it writes only into `now`.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
        now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
    };
    // For each change: until the app may draw, until it is seen, how much later that was promised, and
    // when it was seen.
    let change = |step: u32| {
        let start = now();
        client.request_frame().unwrap();
        let (frame, promised) = loop {
            if let pane::Event::Frame {
                number,
                shown_at_ns,
            } = started.event()
            {
                break (number, shown_at_ns);
            }
        };
        let wait = (now() - start) as f64 / 1e6;
        let color = Content::Color {
            rgba: 0xff00_0000 | step,
        };
        let dot = layer(3, Some(1), rect(0.0, 0.0, 20.0, 20.0), color);
        client.commit(frame, vec![dot], vec![]).unwrap();
        let at = loop {
            if let pane::Event::Shown { number, at_ns } = started.event()
                && number == frame
            {
                break at_ns;
            }
        };
        let delay = (at as f64 - start as f64) / 1e6;
        (wait, delay, (promised as f64 - at as f64) / 1e6, at)
    };
    let print = |what: &str, mut all: Vec<f64>| {
        all.sort_unstable_by(f64::total_cmp);
        let at = |share: usize| all[(all.len() - 1) * share / 100];
        let (low, half, high, last) = (at(0), at(50), at(95), at(100));
        println!("{what}: {low:.1}, {half:.1}, {high:.1}, {last:.1} ms");
        (half, high)
    };
    let refresh = 1e3 / 60.0;
    for (name, has_pause) in [("with pauses", true), ("without a pause", false)] {
        let all: Vec<_> = (0..200u32)
            .map(|step| {
                if has_pause {
                    let pause = 40_000 + u64::from(step) * 777 % 16_667;
                    thread::sleep(Duration::from_micros(pause));
                }
                change(step + if has_pause { 0 } else { 200 })
            })
            .collect();
        println!("{name}");
        let (_, wait) = print("  wait for a frame", all.iter().map(|at| at.0).collect());
        let (_, delay) = print("  change to screen", all.iter().map(|at| at.1).collect());
        let (error, _) = print("  promised too late", all.iter().map(|at| at.2).collect());
        // How far from a whole number of refreshes after the one before.
        let beside = |pair: &[(f64, f64, f64, u64)]| {
            let passed = (pair[1].3 - pair[0].3) as f64 / 1e6 / refresh;
            (passed - passed.round()).abs() * refresh
        };
        print("  beside the rhythm", all.windows(2).map(beside).collect());
        assert!(wait < 5.0, "an app waits for its frame");
        assert!(delay < 40.0, "a change is seen too late");
        // Without a screen, a desktop that has rested draws at once, and nobody can foresee that.
        assert!(has_pause || error.abs() < 1.0, "a wrong time was promised");
    }
    let gone = client.commit(0, vec![], vec![3]).unwrap();
    assert_eq!(gone, PaneCommitReply::Ok);

    // A mistake changes nothing, and is explained.
    let bad = layer(
        3,
        Some(9),
        rect(0.0, 0.0, 1.0, 1.0),
        Content::Color { rgba: 0 },
    );
    let reply = client.commit(frame, vec![bad], vec![]).unwrap();
    let why = Why::UnknownParent { layer: 3 };
    assert_eq!(reply, PaneCommitReply::Refused { why });

    // Nothing happens, so nobody wakes up.
    thread::sleep(Duration::from_secs(2));
    let before = wakeups(started.program.id());
    thread::sleep(Duration::from_secs(10));
    assert_eq!(
        wakeups(started.program.id()) - before,
        0,
        "it wakes up while idle"
    );
}

/// The exit check of phase D on a real desktop. Two fingers move a list of 10,000 rows, and the app is slow.
#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn a_list_moves_in_every_refresh() {
    const SECONDS: u32 = 60;
    // Windows only hear of a pointer that was there before them.
    point((960, 1_070));
    let started = Started::new();
    let is_over = &AtomicBool::new(false);
    thread::scope(|scope| {
        let over = tasks::Over(is_over);
        let app = started.app.clone();
        let app = scope.spawn(move || tasks::busy(app, 10_000, is_over));
        colors(&[(30, 92)]);
        let window = "global.display.focus_window";
        eval(&format!("{window}.maximize()"));
        thread::sleep(Duration::from_secs(2));
        // The list is 320 points wide.
        point((200, 700));
        // Every 4 ms, another step. The desktop notes when each of its pictures is seen.
        let script = format!(
            "const {{ Clutter, GLib }} = imports.gi; \
             const steps = [1, 5, -2, 25, -13, 49]; \
             globalThis.frtSeen = []; \
             const start = GLib.get_monotonic_time(); \
             const seen = global.stage.connect('after-paint', \
                 () => globalThis.frtSeen.push(GLib.get_monotonic_time() - start)); \
             GLib.timeout_add(GLib.PRIORITY_HIGH, 4, () => {{ \
                 const now = GLib.get_monotonic_time(); \
                 const step = steps[Math.floor((now - start) / 700000) % steps.length]; \
                 globalThis.frtPointer.notify_scroll_continuous(now, 0, step, \
                     Clutter.ScrollSource.FINGER, Clutter.ScrollFinishFlags.NONE); \
                 if (now - start < {SECONDS}e6) return true; \
                 global.stage.disconnect(seen); \
                 globalThis.frtSeen.isOver = true; \
                 return false; \
             }}); true"
        );
        assert!(eval(&script).contains("(true, 'true')"));
        thread::sleep(Duration::from_secs(SECONDS.into()));
        let end = Instant::now() + LONG;
        while !eval("!!globalThis.frtSeen.isOver").contains("(true, 'true')") {
            assert!(Instant::now() < end, "the desktop does not end it");
            thread::sleep(Duration::from_millis(100));
        }
        let size = eval(&format!("{window}.get_frame_rect().width"));
        let size = size
            .trim_matches(|it: char| !it.is_ascii_digit())
            .to_owned();
        let seen = eval("globalThis.frtSeen.join(' ')");
        drop(over);
        let seen: Vec<f64> = seen
            .split(|it: char| !it.is_ascii_digit())
            .filter_map(|it| it.parse().ok())
            .collect();
        // The first ones may be from before.
        let seen: Vec<_> = seen.into_iter().filter(|at| *at > 1e5).collect();
        let frames = app.join().unwrap();
        let all = (seen[seen.len() - 1] - seen[0]) * 60.0 / 1e6 + 1.0;
        let longest = seen.windows(2).map(|it| it[1] - it[0]).fold(0.0, f64::max) / 1e3;
        let used = seen.len();
        println!(
            "{used} of {all:.0} refreshes used in a window {size}, {longest:.0} ms without a new \
             picture, {frames} frames of the app"
        );
        assert!(all > f64::from(SECONDS * 59), "it moved only for a while");
        // GNOME alone, with a square of its own that moves, misses as many: 12 of 3,595.
        assert!(used as f64 > all * 0.99, "too many were not used");
    });
}

/// What the app hears of the user until one of them is `last`.
fn hears(started: &Started, last: &str) -> Vec<String> {
    let mut all = Vec::new();
    while all.last().is_none_or(|it| it != last) {
        all.extend(match started.event() {
            pane::Event::Key {
                text: Some(text),
                down: true,
                repeated: false,
                ..
            } => Some(text),
            pane::Event::Compose {
                step: ComposeStep::Commit { text },
            } => Some(format!("composed {text}")),
            pane::Event::Paste { content, .. } => {
                let size = content.size();
                let content = MappedRegion::map(RegionId(0), content, size, false).unwrap();
                let text = String::from_utf8_lossy(content.as_slice()).into_owned();
                Some(format!("pasted {text}"))
            }
            _ => None,
        });
    }
    all
}

/// The keyboard, the input method and the clipboard of GNOME.
#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn text_goes_through_the_desktop_and_back() {
    // As for the pointer: a keyboard has to be there before the window.
    keys(&[]);
    let started = Started::new();
    let client = pane::Client::new(started.app.clone());
    colors(&[(30, 92)]);
    let area = rect(20.0, 20.0, 2.0, 16.0);
    client.set_text_area(Some(area), Purpose::Text).unwrap();

    const A: u32 = 30;
    const C: u32 = 46;
    const V: u32 = 47;
    const SHIFT: u32 = 42;
    const CONTROL: u32 = 29;
    keys(&[(A, true), (A, false)]);
    keys(&[(SHIFT, true), (A, true), (A, false), (SHIFT, false)]);
    assert_eq!(hears(&started, "A"), ["a", "A"]);

    // The desktop knows only a moment later that something is written here.
    let end = Instant::now() + LONG;
    while !eval("Main.inputMethod.currentFocus !== null").contains("(true, 'true')") {
        assert!(Instant::now() < end, "nothing to write into");
        thread::sleep(Duration::from_millis(50));
    }
    eval("Main.inputMethod.commit('日本 é 👩‍🚀')");
    assert_eq!(
        hears(&started, "composed 日本 é 👩‍🚀"),
        ["composed 日本 é 👩‍🚀"]
    );

    let clipboard = "const St = imports.gi.St; const board = St.Clipboard.get_default();";
    eval(&format!(
        "{{ {clipboard} board.set_text(St.ClipboardType.CLIPBOARD, 'Grüße'); true }}"
    ));
    thread::sleep(Duration::from_millis(200));
    let paste = [(CONTROL, true), (V, true), (V, false), (CONTROL, false)];
    keys(&paste);
    assert_eq!(hears(&started, "pasted Grüße"), ["pasted Grüße"]);

    // The app copies, and the desktop reads it.
    keys(&[(CONTROL, true), (C, true), (C, false), (CONTROL, false)]);
    thread::sleep(Duration::from_millis(200));
    let text = "aus der App ✓";
    let reply = client.new_buffer(64, 1).unwrap();
    let PaneNewBufferReply::Buffer { id, area } = reply else {
        panic!("{reply:?}")
    };
    let mut memory = WritableStaging::from_fd(area, 256).unwrap();
    memory.as_mut_slice()[..text.len()].copy_from_slice(text.as_bytes());
    let copied = client.copy(vec!["text/plain".into()], id, text.len() as u32);
    assert_eq!(copied.unwrap(), PaneCopyReply::Ok);
    let end = Instant::now() + LONG;
    loop {
        eval(&format!(
            "{{ {clipboard} board.get_text(St.ClipboardType.CLIPBOARD, \
             (_, text) => {{ globalThis.frtText = text; }}); true }}"
        ));
        thread::sleep(Duration::from_millis(100));
        if eval("globalThis.frtText").contains(text) {
            break;
        }
        assert!(Instant::now() < end, "the desktop does not get it");
    }
}

/// A menu that is larger than what is left of its window.
#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn a_popup_leaves_its_window_and_closes_with_a_click_elsewhere() {
    // As for the pointer of a user, it was there before the window.
    point((5, 1_070));
    let started = Started::new();
    let client = pane::Client::new(started.app.clone());
    let until = |find: &mut dyn FnMut(pane::Event) -> bool| while !find(started.event()) {};
    let mut size = (0.0, 0.0);
    until(&mut |event| {
        let pane::Event::Configure { width, height, .. } = event else {
            return false;
        };
        size = (width, height);
        true
    });
    let fill = |id: u32, parent, rgba| {
        client.request_frame().unwrap();
        let mut frame = 0;
        until(&mut |event| {
            let pane::Event::Frame { number, .. } = event else {
                return false;
            };
            frame = number;
            true
        });
        let layer = Layer {
            id,
            parent,
            order: 0,
            position: rect(0.0, 0.0, 4_000.0, 4_000.0),
            clip: None,
            scroll: None,
            content: Content::Color { rgba },
        };
        let reply = client.commit(frame, vec![layer], vec![]).unwrap();
        assert_eq!(reply, PaneCommitReply::Ok);
        until(&mut |event| matches!(event, pane::Event::Shown { number, .. } if number >= frame));
    };
    fill(1, None, 0xffff_0000);
    colors(&[(30, 92)]);
    let (title, _) = windows().remove(0);
    place(&title, (100, 100));
    let end = Instant::now() + LONG;
    let [x, y, width, height] = loop {
        let at = windows().remove(0).1;
        if (at[0], at[1]) == (100, 100) {
            break at;
        }
        assert!(Instant::now() < end, "the window does not move: {at:?}");
        thread::sleep(Duration::from_millis(20));
    };
    thread::sleep(Duration::from_millis(500));
    let click = |at: (i32, i32)| {
        point(at);
        thread::sleep(Duration::from_millis(100));
        button(true);
        button(false);
    };
    let is_up = |event: &pane::Event| {
        matches!(
            event,
            pane::Event::Pointer {
                kind: PointerKind::Up { .. },
                ..
            }
        )
    };
    click((x + 200, y + 200));
    until(&mut |event| is_up(&event));

    // It hangs at the right end of the pane, near its lower edge.
    let anchor = rect(
        f64::from(size.0) - 40.0,
        f64::from(size.1) - 60.0,
        30.0,
        20.0,
    );
    let open = |parent, anchor: &Rect| {
        let opened = client.popup(parent, anchor.clone(), 200.0, 150.0, false);
        match opened.unwrap() {
            PanePopupReply::Opened { id, .. } => id,
            PanePopupReply::NotAllowed => panic!("it is not allowed"),
        }
    };
    let first = open(None, &anchor);
    fill(7, Some(first), 0xff00_80ff);
    thread::sleep(Duration::from_millis(300));
    let inside = ((x + width + 60) as usize, (y + height + 20) as usize);
    let seen = screen_colors(&[inside, ((x + 20) as usize, (y + 200) as usize)]);
    assert_eq!(
        seen,
        ["ff8000", "0000ff"],
        "the popup is not outside of its window"
    );

    // One in it, after a click. The app hears of the first one meanwhile.
    click((inside.0 as i32, inside.1 as i32));
    until(&mut |event| {
        is_up(&event) && matches!(event, pane::Event::Pointer { popup, .. } if popup == Some(first))
    });
    let second = open(Some(first), &rect(0.0, 0.0, 200.0, 20.0));
    fill(8, Some(second), 0xff00_ff00);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(screen_colors(&[(inside.0 + 200, inside.1)]), ["00ff00"]);

    // The user goes to the empty desktop.
    click((1_700, 900));
    let mut closed = Vec::new();
    until(&mut |event| {
        if let pane::Event::PopupClosed { id } = event {
            closed.push(id);
        }
        closed.len() == 2
    });
    assert_eq!(closed, [second, first]);
    thread::sleep(Duration::from_millis(300));
    assert_ne!(screen_colors(&[inside]), ["ff8000"]);
}

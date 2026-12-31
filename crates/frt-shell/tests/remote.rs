//! The app's side of a pane against the checks of the UI service, without a desktop. Whatever has
//! happened before, the picture is the same as if the final state had been drawn at once.

use std::collections::{BTreeMap, HashMap};
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use arrow_array::Int64Array;
use fdb_query::exec::batch::ExecBatch;
use frt_app::{Batch, Bundle, Version};
use frt_ipc::handle::{Handle, STAGING_REQUIRED_SEALS, add_seals, create_memfd};
use frt_ipc::{
    AppChannel, AppLoop, ChannelId, ChannelMode, ChannelPair, Error, IncomingCall, ServiceConfig,
    ServiceContext, ServiceHandler, ServiceLoop, StagingFd, WritableStaging,
};
use frt_shell::pane::{Outcome, Pane, Size};
use frt_shell::place::arrange;
use frt_shell::proto::pane::{self as wire, Event};
use frt_shell::proto::{Content, Layer, PaneCommitReply, PaneNewBufferReply};
use frt_ui::{
    BACKGROUND_COLOR, CoalescingFrameSource, CpuLayerRenderer, LayerBuffer, PANE_VERSION,
    PixelRect, RemotePane, rasterize_root_layer,
};
use tasks::{QUERY, Random, Task, driver, driver_at, part, rows};

mod tasks;

const LONG: Duration = Duration::from_secs(10);

/// So many pixels has this size in points.
fn pixels(size: (u32, u32), scale: f64) -> (u32, u32) {
    let pixels = |points: u32| (f64::from(points) * scale).round() as u32;
    (pixels(size.0), pixels(size.1))
}

/// What the UI service knows about the pane.
#[derive(Default)]
struct Shown {
    pane: Pane,
    buffers: HashMap<u32, (Size, WritableStaging)>,
    /// How far the content of a layer has moved.
    offsets: HashMap<u32, f64>,
    last_frame: u64,
    refused: Vec<String>,
}

impl Shown {
    /// The whole picture, as a desktop would put it together. The size is in points.
    fn picture(&self, size: (u32, u32), scale: f64) -> Vec<[u8; 4]> {
        let (width, height) = pixels(size, scale);
        let mut picture = vec![[0; 4]; (width * height) as usize];
        for (id, shown) in arrange(
            self.pane.layers(),
            None,
            |id| self.offsets[&id],
            (size.0 as i32, size.1 as i32),
        ) {
            let (layer, Some(shown)) = (&self.pane.layers()[&id], shown) else {
                continue;
            };
            let (place, source) = (shown.place, shown.source);
            // The pixels whose centres are in it, and where in the buffer these are.
            let within = |from: i32, length: i32, end: u32| {
                let pixel = |at: i32| (f64::from(at) * scale - 0.5).ceil().max(0.0) as u32;
                pixel(from)..pixel(from + length).min(end)
            };
            let find = |at: u32, from: i32, length: i32, source: (f64, f64)| {
                let inside = (f64::from(at) + 0.5) / scale - f64::from(from);
                (source.0 + inside * source.1 / f64::from(length)) as u32
            };
            for y in within(place.y, place.height, height) {
                let from = find(y, place.y, place.height, (source.y, source.height));
                for x in within(place.x, place.width, width) {
                    let color = match &layer.content {
                        Content::Color { rgba } => rgba.to_le_bytes(),
                        Content::Pixels { buffer, .. } => {
                            let (size, pixels) = &self.buffers[buffer];
                            let at = find(x, place.x, place.width, (source.x, source.width));
                            let at = from * size.width + at;
                            pixels.as_slice().as_chunks::<4>().0[at as usize]
                        }
                    };
                    picture[(y * width + x) as usize] = color;
                }
            }
        }
        picture
    }
}

struct Service {
    shown: Arc<Mutex<Shown>>,
}

struct App<'a> {
    shown: &'a mut Shown,
    /// Sent after the reply.
    events: Vec<Event>,
}

impl wire::Server for App<'_> {
    fn request_frame(&mut self) -> Result<(), Error> {
        let number = self.shown.pane.ask();
        let shown_at_ns = number * 16_000_000;
        self.events.push(Event::Frame {
            number,
            shown_at_ns,
        });
        Ok(())
    }

    fn new_buffer(&mut self, width: u32, height: u32) -> Result<PaneNewBufferReply, Error> {
        let size = Size { width, height };
        let Some(id) = self.shown.pane.add_buffer(size) else {
            return Ok(PaneNewBufferReply::TooLarge);
        };
        let file = create_memfd(c"test", size.bytes()).unwrap();
        add_seals(file.as_fd(), STAGING_REQUIRED_SEALS).unwrap();
        let own = StagingFd::from_received(file.try_clone().unwrap()).unwrap();
        let own = WritableStaging::from_fd(own, size.bytes()).unwrap();
        self.shown.buffers.insert(id, (size, own));
        let area = StagingFd::from_received(file).unwrap();
        Ok(PaneNewBufferReply::Buffer { id, area })
    }

    fn free_buffer(&mut self, id: u32) -> Result<(), Error> {
        assert!(self.shown.pane.free_buffer(id), "buffer {id} is not free");
        self.shown.buffers.remove(&id);
        Ok(())
    }

    fn commit(
        &mut self,
        frame: u64,
        changed: Vec<Layer>,
        removed: Vec<u32>,
    ) -> Result<PaneCommitReply, Error> {
        for layer in &changed {
            if let Content::Pixels { buffer, .. } = layer.content {
                self.events.push(Event::Released { buffer });
            }
        }
        for layer in &changed {
            if let Some(scroll) = &layer.scroll {
                let offset = self.shown.offsets.get(&layer.id);
                let offset = offset.map_or(scroll.offset, |at| at + scroll.moved);
                let end = (scroll.length - layer.position.height).max(0.0);
                self.shown.offsets.insert(layer.id, offset.clamp(0.0, end));
            }
        }
        self.shown.last_frame = frame;
        // As if a second had passed, so that the limits do not matter here.
        let now = Instant::now() + Duration::from_secs(frame);
        match self.shown.pane.commit(frame, changed, removed, now) {
            Outcome::Shown(_) => Ok(PaneCommitReply::Ok),
            Outcome::Refused(why) => {
                self.shown.refused.push(format!("{why:?}"));
                Ok(PaneCommitReply::Refused { why })
            }
            Outcome::Stop => Err(Error::Closed),
        }
    }

    fn set_cursor(&mut self, _: frt_shell::proto::Cursor) -> Result<(), Error> {
        Ok(())
    }

    fn set_text_area(
        &mut self,
        _: Option<frt_shell::proto::Rect>,
        _: frt_shell::proto::Purpose,
    ) -> Result<(), Error> {
        Ok(())
    }

    fn copy(
        &mut self,
        _: Vec<String>,
        _: u32,
        _: u32,
    ) -> Result<frt_shell::proto::PaneCopyReply, Error> {
        Err(Error::NotFound)
    }

    fn drag(
        &mut self,
        _: Vec<String>,
        _: u32,
        _: u32,
    ) -> Result<frt_shell::proto::PaneDragReply, Error> {
        Err(Error::NotFound)
    }

    fn popup(
        &mut self,
        _: Option<u32>,
        _: frt_shell::proto::Rect,
        _: f32,
        _: f32,
        _: bool,
    ) -> Result<frt_shell::proto::PanePopupReply, Error> {
        Err(Error::NotFound)
    }

    fn close_popup(&mut self, _: u32) -> Result<(), Error> {
        Err(Error::NotFound)
    }

    fn fonts(&mut self) -> Result<Vec<frt_shell::proto::FontInfo>, Error> {
        Ok(vec![])
    }

    fn font(&mut self, _: u32) -> Result<frt_shell::proto::PaneFontReply, Error> {
        Err(Error::NotFound)
    }

    fn access_tree(
        &mut self,
        _: u32,
        _: u32,
    ) -> Result<frt_shell::proto::PaneAccessTreeReply, Error> {
        Err(Error::NotFound)
    }
}

impl ServiceHandler for Service {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let mut app = App {
            shown: &mut self.shown.lock().unwrap(),
            events: Vec::new(),
        };
        let none = &mut |_, _| Err(Error::Internal);
        let done = wire::dispatch_call(&mut app, 1, call.method, &call.payload, call.handles, none);
        let (payload, handles) = done.unwrap().unwrap();
        ctx.reply_final(channel, call.call_id, &payload, handles)
            .unwrap();
        for event in app.events {
            let (event, payload, handles) = event.encode(1).unwrap();
            ctx.send_event(channel, event, &payload, handles, false)
                .unwrap();
        }
    }
}

struct Window {
    service: ServiceLoop,
    id: ChannelId,
    shown: Arc<Mutex<Shown>>,
    channel: AppChannel,
}

impl Window {
    fn open(apps: &AppLoop) -> Self {
        let shown = Arc::new(Mutex::new(Shown::default()));
        let handler = Service {
            shown: Arc::clone(&shown),
        };
        let service = ServiceLoop::spawn(ServiceConfig::new(1), handler).unwrap();
        let (service_end, app_end) = ChannelPair::service_to_app().unwrap();
        let id = service.add_channel(service_end, ChannelMode::ServiceToApp);
        let channel = apps.add_channel(app_end, PANE_VERSION, ChannelMode::AppToService);
        assert_eq!(channel.wait_handshake(), Ok(1));
        Self {
            service,
            id,
            shown,
            channel,
        }
    }

    fn configure(&self, (width, height): (u32, u32), scale: f64) {
        let event = Event::Configure {
            width: width as f32,
            height: height as f32,
            scale: scale as f32,
            dark: true,
        };
        let (event, payload, handles) = event.encode(1).unwrap();
        let service = self.service.handle();
        service.send_event(self.id, event, payload, handles, false);
    }

    /// The user moves the only list there is. The app hears of it, and nobody waits for the app.
    fn scroll(&self, offset: f64) {
        let mut shown = self.shown.lock().unwrap();
        let shown = &mut *shown;
        let (&layer, at) = shown.offsets.iter_mut().next().unwrap();
        *at = offset;
        let event = Event::Scrolled {
            frame: shown.last_frame,
            layer,
            offset,
            wanted_from: 0.0,
            wanted_to: 0.0,
        };
        let (event, payload, handles) = event.encode(1).unwrap();
        let service = self.service.handle();
        service.send_event(self.id, event, payload, handles, false);
    }
}

type Model = BTreeMap<i64, String>;

fn all(model: &Model) -> arrow_array::RecordBatch {
    rows(model.iter().map(|(&id, title)| (id, title.as_str())))
}

/// Draws everything that a pane shows once, without layers and pages. Returns the lines of the list.
///
/// Masonry puts everything at whole points. If the offset is something else, this draws from the last
/// one that is a whole number of points and of pixels, and leaves out the first lines.
fn simple(model: &Model, size: (u32, u32), scale: f64, offset: f64) -> Vec<Vec<[u8; 4]>> {
    const UNIT: u32 = 4;
    let above = (offset * scale).round() as u32 % (f64::from(UNIT) * scale) as u32;
    let offset = offset - f64::from(above) / scale;
    let more = if above > 0 { UNIT } else { 0 };
    let size = pixels((size.0, size.1 + more), scale);
    let mut driver = driver_at(size, scale);
    let mut source = CoalescingFrameSource::new();
    let snapshot = Bundle::snapshot(Version(1), all(model));
    source.push_commit(Version(1), part(snapshot));
    driver.notify_changed();
    driver.on_frame(1, 0, &mut source).unwrap();
    driver.scroll_list_by::<Task>(QUERY, offset.round());
    let list = driver.list::<Task>(QUERY).unwrap();
    assert!((list.scroll_y() - offset).abs() < 1e-6);
    let place = driver.host().widget_window_rect(list.widget_id()).unwrap();
    let place = place.scale_from_origin(scale);
    assert_eq!(place.y0.fract(), 0.0);
    let place = PixelRect::from_rect_clamped(place, size.0, size.1).unwrap();
    let (plan, _) = driver.host_mut().redraw();
    let mut buffer = LayerBuffer::new(size.0, size.1);
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let whole = [PixelRect {
        x0: 0,
        y0: 0,
        x1: size.0,
        y1: size.1,
    }];
    rasterize_root_layer(&mut renderer, &plan, scale, &whole, &mut buffer).unwrap();
    let lines = buffer.pixels().as_chunks::<4>().0.chunks(size.0 as usize);
    let part = place.x0 as usize..place.x1 as usize;
    let more = (f64::from(more) * scale) as u32;
    let lines = lines.map(|line| line[part.clone()].to_vec());
    let height = (place.height() - more) as usize;
    lines
        .skip((place.y0 + above) as usize)
        .take(height)
        .collect()
}

/// Draw until there is nothing left to do.
fn settle(
    pane: &mut RemotePane<()>,
    source: &mut CoalescingFrameSource,
    woken: &mpsc::Receiver<()>,
    size: (u32, u32),
) {
    let end = Instant::now() + LONG;
    loop {
        pane.turn(source).unwrap();
        let now = pane.driver().host().size();
        let is_drawn = pane.driver().compositor().is_initialized();
        if (now.width, now.height) == size && is_drawn && !pane.driver().frame_requested() {
            return;
        }
        assert!(Instant::now() < end, "the pane does not settle");
        _ = woken.recv_timeout(Duration::from_millis(100));
    }
}

/// The renderer works in tiles of 4 x 4 pixels. The same text rounds differently by 1 of 255 when it lies
/// elsewhere in its tile, which is the case for a page and the whole pane.
fn is_same(one: &[[u8; 4]], other: &[[u8; 4]]) -> bool {
    let mut both = one.as_flattened().iter().zip(other.as_flattened());
    one.len() == other.len() && both.all(|(one, other)| one.abs_diff(*other) <= 1)
}

/// Layers with a buffer.
fn pictures(shown: &Shown) -> usize {
    let layers = shown.pane.layers().values();
    layers
        .filter(|layer| matches!(layer.content, Content::Pixels { .. }))
        .count()
}

#[test]
fn a_list_looks_the_same_wherever_the_user_has_moved_it() {
    thread::scope(|scope| {
        for scale in [1.0, 1.25, 1.5] {
            scope.spawn(move || compare_moved_lists(scale));
        }
    });
}

fn compare_moved_lists(scale: f64) {
    let mut random = Random(0xf00d + (scale * 100.0) as u64);
    let (wake, woken) = mpsc::channel();
    let apps = AppLoop::spawn(move || _ = wake.send(())).unwrap();
    let size = (320, 260);
    let in_pixels = pixels(size, scale);
    // The UI service moves by whole pixels only. `simple` cannot draw the last ones before the end.
    let snap = |offset: f64, end: f64| {
        if offset > end - 4.0 {
            return end;
        }
        (offset * scale).round() / scale
    };
    let window = Window::open(&apps);
    window.configure(size, scale);
    let mut pane = RemotePane::new(driver((1, 1)), window.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let title = |id: i64, version: u64| format!("Task {id} in version {version}");
    let mut model: Model = (0..10_000).map(|id| (id, title(id, 1))).collect();
    let snapshot = Bundle::snapshot(Version(1), all(&model));
    source.push_commit(Version(1), part(snapshot));
    pane.driver_mut().notify_changed();
    settle(&mut pane, &mut source, &woken, in_pixels);

    let mut version = 1;
    let (mut moved, mut crossed) = (0, 0);
    for step in 0..140 {
        let before = {
            let shown = window.shown.lock().unwrap();
            *shown.offsets.values().next().unwrap()
        };
        let list = pane.driver().list::<Task>(QUERY).unwrap();
        let end = model.len() as f64 * list.row_height() - list.viewport_height();
        match random.below(10) {
            // Somewhere else, or only a little further.
            0..4 => window.scroll(snap(random.below(end as u64) as f64, end)),
            4..8 => {
                let way = random.below(600) as f64 - 300.0;
                window.scroll(snap((before + way).max(0.0), end));
            }
            kind => {
                // One change anywhere, or some rows are added or removed above.
                version += 1;
                let (mut changes, mut weights) = (Vec::new(), Vec::new());
                let first = *model.keys().next().unwrap();
                let first_seen = (before / list.row_height()) as usize;
                if kind == 8 {
                    let id = *model.keys().nth(first_seen + 2).unwrap();
                    let new = title(id, version);
                    changes.push((id, model.insert(id, new.clone()).unwrap()));
                    changes.push((id, new));
                    weights.extend([-1, 1]);
                } else if random.below(2) == 0 || first_seen < 10 {
                    for id in first - 3..first {
                        model.insert(id, title(id, version));
                        changes.push((id, title(id, version)));
                        weights.push(1);
                    }
                    moved += 1;
                } else {
                    for id in first..first + 2 {
                        if let Some(old) = model.remove(&id) {
                            changes.push((id, old));
                            weights.push(-1);
                        }
                    }
                    moved += 1;
                }
                let change = rows(changes.iter().map(|(id, title)| (*id, title.as_str())));
                let change = ExecBatch::with_weights(change, Int64Array::from(weights)).unwrap();
                let change = Bundle::delta(Version(version), Batch::from(change));
                source.push_commit(Version(version), part(change));
                pane.driver_mut().notify_changed();
                // The user moves the list at the same moment, and neither side knows of the other.
                for _ in 0..random.below(4) {
                    if random.below(2) == 0 {
                        pane.turn(&mut source).unwrap();
                    }
                    let now = *window
                        .shown
                        .lock()
                        .unwrap()
                        .offsets
                        .values()
                        .next()
                        .unwrap();
                    let way = random.below(200) as f64 - 100.0;
                    window.scroll(snap((now + way).clamp(0.0, end - 100.0), end));
                    crossed += 1;
                }
            }
        }
        // The event is on its way through another thread.
        let until = Instant::now() + LONG;
        let offset = loop {
            settle(&mut pane, &mut source, &woken, in_pixels);
            let offset = *window
                .shown
                .lock()
                .unwrap()
                .offsets
                .values()
                .next()
                .unwrap();
            let known = pane.driver().list::<Task>(QUERY).unwrap().scroll_y();
            if known == offset {
                break offset;
            }
            assert!(Instant::now() < until, "step {step}: {known}, not {offset}");
            _ = woken.recv_timeout(Duration::from_millis(1));
        };

        let shown = window.shown.lock().unwrap();
        assert_eq!(shown.refused, Vec::<String>::new());
        let expected = simple(&model, size, scale, offset);
        let picture = shown.picture(size, scale);
        let lines = picture.chunks(in_pixels.0 as usize);
        let first = in_pixels.1 as usize - expected.len();
        for (y, (line, expected)) in lines.skip(first).zip(&expected).enumerate() {
            assert!(
                is_same(line, expected),
                "scale {scale}, step {step}, line {y}, offset {offset}"
            );
        }
        assert_eq!(shown.buffers.len(), pictures(&shown), "step {step}");
    }
    assert!(moved > 5 && crossed > 10);
}

/// Both ways count, also if the app has not drawn its own yet when it hears of the other one.
#[test]
fn the_user_and_the_app_move_a_list_before_the_next_frame() {
    let (wake, woken) = mpsc::channel();
    let apps = AppLoop::spawn(move || _ = wake.send(())).unwrap();
    let size = (320, 260);
    let window = Window::open(&apps);
    window.configure(size, 1.0);
    let mut pane = RemotePane::new(driver((1, 1)), window.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let model: Model = (0..10_000).map(|id| (id, format!("Task {id}"))).collect();
    let snapshot = Bundle::snapshot(Version(1), all(&model));
    source.push_commit(Version(1), part(snapshot));
    pane.driver_mut().notify_changed();
    settle(&mut pane, &mut source, &woken, size);

    let place = || {
        *window
            .shown
            .lock()
            .unwrap()
            .offsets
            .values()
            .next()
            .unwrap()
    };
    let mut expected = 0.0;
    for step in 1..=20 {
        let (own, users) = (f64::from(step * 24), f64::from(step * 7));
        let driver = pane.driver_mut();
        driver.scroll_list_by::<Task>(QUERY, own);
        window.scroll(place() + users);
        expected += own + users;
        // The event is on its way through another thread. Nothing is drawn in this time.
        thread::sleep(Duration::from_millis(10));
        let end = Instant::now() + LONG;
        loop {
            settle(&mut pane, &mut source, &woken, size);
            let known = pane.driver().list::<Task>(QUERY).unwrap().scroll_y();
            if (known, place()) == (expected, expected) {
                break;
            }
            let places = (known, place());
            assert!(
                Instant::now() < end,
                "step {step}: {places:?}, not {expected}"
            );
            _ = woken.recv_timeout(Duration::from_millis(1));
        }
    }
}

#[test]
fn a_remote_pane_shows_the_same_as_one_that_is_drawn_at_once() {
    let mut random = Random(0x5eed);
    let (wake, woken) = mpsc::channel();
    let apps = AppLoop::spawn(move || _ = wake.send(())).unwrap();
    let mut size = (320, 260);
    let mut window = Window::open(&apps);
    window.configure(size, 1.0);
    let mut pane = RemotePane::new(driver((1, 1)), window.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let mut model: Model = (0..40).map(|id| (id, format!("Task {id}"))).collect();
    let mut version = 1;
    source.push_commit(
        Version(version),
        part(Bundle::snapshot(Version(version), all(&model))),
    );
    pane.driver_mut().notify_changed();

    let mut again = 0;
    for step in 0..120 {
        match random.below(10) {
            0..7 => {
                let id = random.below(40) as i64;
                version += 1;
                let title = format!("Task {id} in version {version}");
                let old = model.insert(id, title.clone()).unwrap();
                let change = rows([(id, old.as_str()), (id, title.as_str())]);
                let change = ExecBatch::with_weights(change, Int64Array::from(vec![-1, 1]));
                let change = Bundle::delta(Version(version), Batch::from(change.unwrap()));
                source.push_commit(Version(version), part(change));
                pane.driver_mut().notify_changed();
            }
            7..9 => {
                size = (
                    200 + random.below(200) as u32,
                    160 + random.below(200) as u32,
                );
                window.configure(size, 1.0);
            }
            _ => {
                // The UI service has ended and started again.
                again += 1;
                window = Window::open(&apps);
                window.configure(size, 1.0);
                pane.reconnect(window.channel.clone());
            }
        }
        settle(&mut pane, &mut source, &woken, size);

        let mut at_once = CoalescingFrameSource::new();
        let snapshot = Bundle::snapshot(Version(1), all(&model));
        at_once.push_commit(Version(1), part(snapshot));
        let expected = Window::open(&apps);
        expected.configure(size, 1.0);
        let mut other = RemotePane::new(driver(size), expected.channel.clone());
        other.driver_mut().notify_changed();
        settle(&mut other, &mut at_once, &woken, size);

        let shown = window.shown.lock().unwrap();
        assert_eq!(shown.refused, Vec::<String>::new());
        let expected = expected.shown.lock().unwrap().picture(size, 1.0);
        assert!(
            shown.picture(size, 1.0) == expected,
            "step {step}, {size:?}"
        );
        assert_eq!(
            shown.buffers.len(),
            pictures(&shown),
            "buffers are not given back"
        );
        let background = expected.iter().filter(|&&at| at == expected[0]).count();
        assert!(background < expected.len() - 500, "there is no text");
    }
    assert!(again > 3);
}

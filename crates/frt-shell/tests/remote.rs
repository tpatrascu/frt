//! The app's side of a pane against the checks of the UI service, without a desktop. Whatever has
//! happened before, the picture is the same as if the final state had been drawn at once.

use std::collections::{BTreeMap, HashMap};
use std::os::fd::AsFd;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{Field, Schema};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::DataType;
use frt_app::{Batch, Bundle, Column, ColumnMask, OrdValue, Row, Version};
use frt_ipc::handle::{Handle, STAGING_REQUIRED_SEALS, add_seals, create_memfd};
use frt_ipc::{
    AppChannel, AppLoop, ChannelId, ChannelMode, ChannelPair, Error, IncomingCall, ServiceConfig,
    ServiceContext, ServiceHandler, ServiceLoop, StagingFd, WritableStaging,
};
use frt_shell::pane::{Outcome, Pane, Size};
use frt_shell::place::cut;
use frt_shell::proto::pane::{self as wire, Event};
use frt_shell::proto::{Content, Layer, PaneCommitReply, PaneNewBufferReply, PixelRect};
use frt_ui::{
    BACKGROUND_COLOR, CoalescingFrameSource, Column as UiColumn, CpuLayerRenderer, External3D,
    FrameDriver, GroupBundlePart, HostConfig, KeyedList, KeyedListConfig, Label, LiveQueryId,
    MasonryHost, PANE_VERSION, RawWidget, RemotePane, build_ui,
};

const QUERY: LiveQueryId = LiveQueryId(1);
const LONG: Duration = Duration::from_secs(10);

enum Task {}

#[derive(Clone, Copy)]
struct TaskRow<'a> {
    title: &'a str,
}

impl Row for Task {
    type Key = i64;
    type OrderKey = OrdValue<i64>;
    type Borrowed<'a> = TaskRow<'a>;

    const COLUMNS: &'static [Column] = &[
        Column {
            name: "id",
            data_type: DataType::Int64,
            nullable: false,
        },
        Column {
            name: "title",
            data_type: DataType::VarChar,
            nullable: false,
        },
    ];

    fn borrow(batch: &RecordBatch, row: usize) -> TaskRow<'_> {
        TaskRow {
            title: batch.column(1).as_string_view().value(row),
        }
    }

    fn key_at(batch: &RecordBatch, row: usize) -> i64 {
        batch.column(0).as_primitive::<Int64Type>().value(row)
    }

    fn order_key_at(batch: &RecordBatch, row: usize) -> OrdValue<i64> {
        OrdValue(Self::key_at(batch, row))
    }
}

fn rows<'a>(rows: impl IntoIterator<Item = (i64, &'a str)>) -> RecordBatch {
    let (ids, titles): (Vec<_>, Vec<_>) = rows.into_iter().unzip();
    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Int64Array::from(ids)),
        Arc::new(titles.into_iter().map(Some).collect::<StringViewArray>()),
    ];
    let fields = Task::COLUMNS.iter();
    let fields = fields.map(|at| Field::new(at.name, at.data_type.to_arrow_type(), at.nullable));
    let schema = Schema::new(fields.collect::<Vec<_>>());
    RecordBatch::try_new(Arc::new(schema), columns).unwrap()
}

fn driver(size: (u32, u32)) -> FrameDriver<()> {
    let config = KeyedListConfig::new(24.0, 320.0, 200.0);
    let (list, widget) = KeyedList::<Task, ()>::new(QUERY, config, |row| {
        row.label(ColumnMask::of(1), |task| Arc::from(task.title));
    });
    let root = UiColumn::<()>::new()
        .gap(0.0)
        .child(Label::new("Tasks"))
        .child(External3D::new(1, 80.0, 40.0))
        .flex_child(RawWidget(widget), 1.0);
    let (root, bindings) = build_ui(root);
    let font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let fonts: Vec<Vec<u8>> = font.into_iter().collect();
    let host = MasonryHost::new(root, HostConfig::new(size.0, size.1, fonts));
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = FrameDriver::new(host, bindings, renderer);
    driver.register_list::<Task>(list);
    driver
}

fn part(bundle: Bundle) -> Vec<GroupBundlePart> {
    let query_id = QUERY;
    vec![GroupBundlePart { query_id, bundle }]
}

/// What the UI service knows about the pane.
#[derive(Default)]
struct Shown {
    pane: Pane,
    buffers: HashMap<u32, (Size, WritableStaging)>,
    refused: Vec<String>,
}

impl Shown {
    /// The whole picture, as a desktop would put it together.
    fn picture(&self, size: (u32, u32)) -> Vec<[u8; 4]> {
        let mut picture = vec![[0; 4]; (size.0 * size.1) as usize];
        let mut layers: Vec<_> = self.pane.layers().values().collect();
        layers.sort_by_key(|layer| (layer.order, layer.id));
        for layer in layers {
            let one = PixelRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            };
            let source = match &layer.content {
                Content::Pixels { source, .. } => source,
                Content::Color { .. } => &one,
            };
            let Some(shown) = cut(&layer.position, layer.clip.as_ref(), source) else {
                continue;
            };
            for y in 0..shown.place.height {
                for x in 0..shown.place.width {
                    let color = match &layer.content {
                        Content::Color { rgba } => rgba.to_le_bytes(),
                        Content::Pixels { buffer, .. } => {
                            let (size, pixels) = &self.buffers[buffer];
                            let at = (shown.source.y as u32 + y as u32) * size.width
                                + shown.source.x as u32
                                + x as u32;
                            pixels.as_slice().as_chunks::<4>().0[at as usize]
                        }
                    };
                    let (x, y) = (shown.place.x + x, shown.place.y + y);
                    if (0..size.0 as i32).contains(&x) && (0..size.1 as i32).contains(&y) {
                        picture[y as usize * size.0 as usize + x as usize] = color;
                    }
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

    fn popup(
        &mut self,
        _: frt_shell::proto::Rect,
        _: f32,
        _: f32,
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

    fn access_tree(&mut self, _: u32, _: u32) -> Result<(), Error> {
        Ok(())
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

    fn configure(&self, (width, height): (u32, u32)) {
        let event = Event::Configure {
            width: width as f32,
            height: height as f32,
            scale: 1.0,
            dark: true,
        };
        let (event, payload, handles) = event.encode(1).unwrap();
        let service = self.service.handle();
        service.send_event(self.id, event, payload, handles, false);
    }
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

/// Numbers that look random, and are the same each time.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}

#[test]
fn a_remote_pane_shows_the_same_as_one_that_is_drawn_at_once() {
    let mut random = Random(0x5eed);
    let (wake, woken) = mpsc::channel();
    let apps = AppLoop::spawn(move || _ = wake.send(())).unwrap();
    let mut size = (320, 260);
    let mut window = Window::open(&apps);
    window.configure(size);
    let mut pane = RemotePane::new(driver((1, 1)), window.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let mut model: BTreeMap<i64, String> = (0..40).map(|id| (id, format!("Task {id}"))).collect();
    let all =
        |model: &BTreeMap<i64, String>| rows(model.iter().map(|(&id, title)| (id, title.as_str())));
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
                window.configure(size);
            }
            _ => {
                // The UI service has ended and started again.
                again += 1;
                window = Window::open(&apps);
                window.configure(size);
                pane.reconnect(window.channel.clone());
            }
        }
        settle(&mut pane, &mut source, &woken, size);

        let mut at_once = CoalescingFrameSource::new();
        let snapshot = Bundle::snapshot(Version(1), all(&model));
        at_once.push_commit(Version(1), part(snapshot));
        let expected = Window::open(&apps);
        expected.configure(size);
        let mut other = RemotePane::new(driver(size), expected.channel.clone());
        other.driver_mut().notify_changed();
        settle(&mut other, &mut at_once, &woken, size);

        let shown = window.shown.lock().unwrap();
        assert_eq!(shown.refused, Vec::<String>::new());
        let expected = expected.shown.lock().unwrap().picture(size);
        assert!(shown.picture(size) == expected, "step {step}, {size:?}");
        // One buffer for the pane itself, and one for its list.
        assert_eq!(shown.buffers.len(), 2, "buffers are not given back");
        let background = expected.iter().filter(|&&at| at == expected[0]).count();
        assert!(background < expected.len() - 500, "there is no text");
    }
    assert!(again > 3);
}

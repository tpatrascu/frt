//! Phase A & F exit check: run the full headless toolkit (`MasonryHost` + `KeyedList` +
//! `FrameDriver` + `LayerCommit` + `vello_cpu` + IME) inside FRT's minimal `bwrap` sandbox
//! (no `/etc/fonts`, no `/usr/share/fonts`, no `/proc`, no `/home`, no GPU) and verify
//! bit-for-bit identical output with native execution plus zero system-font probing.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

use arrow_array::cast::AsArray;
use arrow_array::types::Int64Type;
use arrow_array::{Array, BooleanArray, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{Field, Schema};
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::DataType;
use frt_app::{Batch, Bundle, Column, ColumnMask, OrdValue, Row, Version};
use frt_ui::{
    CoalescingFrameSource, Column as UiColumn, CpuLayerRenderer, FrameDriver, GroupBundlePart,
    HostConfig, KeyedList, KeyedListConfig, Label, LayerBuffer, LayerContent, LiveQueryId,
    MasonryHost, RawWidget, TextInput, build_ui, rasterize_root_layer,
};
use masonry::theme::BACKGROUND_COLOR;
use masonry::widgets::{Label as MasonryLabel, TextArea};
use masonry_core::core::{Ime, NewWidget, TextEvent};

const CHILD_FLAG: &str = "--sandbox-child";
const TASKS_QUERY: LiveQueryId = LiveQueryId(1);

#[derive(Debug)]
enum SandboxTask {}

#[derive(Debug, Clone, Copy)]
struct SandboxRow<'a> {
    id: i64,
    done: bool,
    title: &'a str,
}

impl Row for SandboxTask {
    type Key = i64;
    type OrderKey = OrdValue<i64>;
    type Borrowed<'a> = SandboxRow<'a>;

    const COLUMNS: &'static [Column] = &[
        Column {
            name: "id",
            data_type: DataType::Int64,
            nullable: false,
        },
        Column {
            name: "done",
            data_type: DataType::Bool,
            nullable: false,
        },
        Column {
            name: "title",
            data_type: DataType::VarChar,
            nullable: false,
        },
    ];

    fn borrow(batch: &RecordBatch, row: usize) -> SandboxRow<'_> {
        SandboxRow {
            id: batch.column(0).as_primitive::<Int64Type>().value(row),
            done: batch.column(1).as_boolean().value(row),
            title: batch.column(2).as_string_view().value(row),
        }
    }

    fn key_at(batch: &RecordBatch, row: usize) -> i64 {
        batch.column(0).as_primitive::<Int64Type>().value(row)
    }

    fn order_key_at(batch: &RecordBatch, row: usize) -> Self::OrderKey {
        OrdValue(Self::key_at(batch, row))
    }
}

fn make_batch(rows: &[SandboxRow<'_>]) -> RecordBatch {
    let schema = Arc::new(Schema::new(
        SandboxTask::COLUMNS
            .iter()
            .map(|c| Field::new(c.name, c.data_type.to_arrow_type(), c.nullable))
            .collect::<Vec<_>>(),
    ));
    let columns: Vec<Arc<dyn Array>> = vec![
        Arc::new(Int64Array::from_iter_values(rows.iter().map(|r| r.id))),
        Arc::new(BooleanArray::from(
            rows.iter().map(|r| Some(r.done)).collect::<Vec<_>>(),
        )),
        Arc::new(
            rows.iter()
                .map(|r| Some(r.title))
                .collect::<StringViewArray>(),
        ),
    ];
    RecordBatch::try_new(schema, columns).expect("valid batch")
}

fn main() {
    if std::env::args().any(|arg| arg == CHILD_FLAG) {
        run_sandbox_child();
    } else {
        run_host_driver();
    }
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Verify that with zero in-memory fonts provided, `MasonryHost` NEVER falls back to host system
/// fonts (catches Planted Mistake #16 even if `use_system_fonts: true` is flipped directly).
fn verify_no_system_font_fallback() {
    let root = NewWidget::new(MasonryLabel::new("System font probe ABC 123"));
    let (w, h) = (320u32, 80u32);
    let mut host = MasonryHost::new(root, HostConfig::new(w, h, Vec::<Vec<u8>>::new()));
    assert!(
        !host.uses_system_fonts(),
        "MasonryHost must never enable system fonts"
    );
    let (plan, _) = host.redraw_if_needed().expect("draw");
    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut buf = LayerBuffer::new(w, h);
    rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut buf).expect("rasterize");

    let bg = [0x1Du8, 0x1D, 0x1D, 0xFF];
    let non_bg = buf
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| **px != bg)
        .count();
    assert_eq!(
        non_bg, 0,
        "with empty in-memory fonts, MasonryHost must draw 0 glyph pixels (found {non_bg}; system fonts leaked!)"
    );
}

fn run_workload(fonts: Vec<Vec<u8>>) -> (u64, u64, String) {
    verify_no_system_font_fallback();

    let (width, height) = (560u32, 320u32);
    let (list, list_widget) = KeyedList::<SandboxTask, ()>::new(
        TASKS_QUERY,
        KeyedListConfig::new(36.0, f64::from(width), 220.0).with_overscan_screens(0.5),
        |row| {
            row.checkbox(ColumnMask::of(1), |r| r.done, None);
            row.label(ColumnMask::of(2), |r| Arc::from(r.title));
        },
    );

    let root = UiColumn::<()>::new()
        .gap(4.0)
        .child(Label::new("FRT Sandbox UI"))
        .child(TextInput::new(""))
        .child(RawWidget(list_widget));
    let (widget_tree, bindings) = build_ui(root);
    let mut host = MasonryHost::new(widget_tree, HostConfig::new(width, height, fonts));
    assert!(
        !host.uses_system_fonts(),
        "MasonryHost must never enable system fonts"
    );

    let area_id = host.get_widget(host.content_root_id()).unwrap().children()[1]
        .downcast::<masonry::widgets::TextInput>()
        .expect("child 1 is TextInput")
        .area_pod()
        .id();

    // Run CJK + accent + emoji IME sequence.
    assert!(host.focus_on(Some(area_id)));
    host.handle_text_event(TextEvent::Ime(Ime::Enabled));
    host.handle_text_event(TextEvent::Ime(Ime::Preedit(
        "にほ".to_string(),
        Some((0, 6)),
    )));
    host.handle_text_event(TextEvent::Ime(Ime::Commit("日本 café 🎉".to_string())));

    let committed_text = host
        .get_widget(area_id)
        .expect("area exists")
        .downcast::<TextArea<true>>()
        .expect("is TextArea")
        .text()
        .to_string();
    assert_eq!(committed_text, "日本 café 🎉");

    let mut driver = FrameDriver::new(
        host,
        bindings,
        CpuLayerRenderer::new(Some(BACKGROUND_COLOR)),
    );
    driver.register_list::<SandboxTask>(list);

    let initial_rows: Vec<SandboxRow<'static>> = (0..200)
        .map(|id| SandboxRow {
            id,
            done: id % 2 == 0,
            title: "Sandbox row item",
        })
        .collect();
    let mut source = CoalescingFrameSource::new();
    source.push_commit(
        Version(1),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: Bundle::snapshot(Version(1), make_batch(&initial_rows)),
        }],
    );
    driver.notify_changed();

    let f1 = driver
        .on_frame(1, 0, &mut source)
        .expect("f1")
        .expect("initial commit");
    assert!(f1.commit.a11y.is_none());

    let list_buf_id = f1
        .commit
        .changed
        .iter()
        .find_map(|l| {
            if l.parent.is_some()
                && let LayerContent::Pixels { rgba_buffer_id, .. } = l.content
            {
                Some(rgba_buffer_id)
            } else {
                None
            }
        })
        .expect("list layer buffer id");

    let full_hash = fnv1a_64(driver.buffer().pixels())
        ^ fnv1a_64(
            driver
                .compositor()
                .buffer_by_id(list_buf_id)
                .expect("list buffer")
                .pixels(),
        );

    // The rows that nobody sees yet come with the next frames.
    let mut frames = 1;
    while driver.frame_requested() {
        driver.on_frame(1, 0, &mut source).expect("reserve");
        frames += 1;
        assert!(frames < 20, "it never ends");
    }

    // Toggle row 1's checkbox via a delta and verify dirty-rect update touches ONLY the list layer.
    let old_r = initial_rows[1];
    let new_r = SandboxRow {
        done: !old_r.done,
        ..old_r
    };
    let delta_batch =
        ExecBatch::with_weights(make_batch(&[old_r, new_r]), Int64Array::from(vec![-1, 1]))
            .expect("weighted");
    source.push_commit(
        Version(2),
        vec![GroupBundlePart {
            query_id: TASKS_QUERY,
            bundle: Bundle::delta(Version(2), Batch::from(delta_batch)),
        }],
    );
    driver.notify_changed();

    let f2 = driver
        .on_frame(2, 16_000_000, &mut source)
        .expect("f2")
        .expect("dirty row commit");
    assert_eq!(f2.commit.changed.len(), 1);
    assert!(!f2.raster.full_redraw);

    // Ensure non-background pixels were actually drawn in BOTH chrome and list buffers.
    let bg = [0x1Du8, 0x1D, 0x1D, 0xFF];
    let non_bg_chrome = driver
        .buffer()
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| **px != bg)
        .count();
    let list_pixels = driver
        .compositor()
        .buffer_by_id(list_buf_id)
        .expect("list buffer")
        .pixels();
    let non_bg_list = list_pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| **px != bg)
        .count();
    assert!(
        non_bg_chrome > 100 && non_bg_list > 100,
        "rendered buffers appear blank (chrome={non_bg_chrome}, list={non_bg_list})"
    );

    let dirty_hash = fnv1a_64(driver.buffer().pixels()) ^ fnv1a_64(list_pixels);
    (full_hash, dirty_hash, committed_text)
}

fn read_u32_le(reader: &mut impl Read) -> u32 {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf).expect("read u32");
    u32::from_le_bytes(buf)
}

fn run_sandbox_child() {
    // Verify the sandbox genuinely lacks font directories, /proc, and /home.
    assert!(
        !Path::new("/etc/fonts").exists(),
        "/etc/fonts must not exist in minimal app sandbox"
    );
    assert!(
        !Path::new("/usr/share/fonts").exists(),
        "/usr/share/fonts must not exist in minimal app sandbox"
    );
    assert!(
        !Path::new("/proc").exists(),
        "/proc must not exist in minimal app sandbox"
    );
    assert!(
        !Path::new("/home").exists(),
        "/home must not exist in minimal app sandbox"
    );

    // Read in-memory fonts supplied over stdin (modeling UI-service read-only font memory).
    let mut stdin = std::io::stdin().lock();
    let count = read_u32_le(&mut stdin) as usize;
    let mut fonts = Vec::with_capacity(count);
    for _ in 0..count {
        let len = read_u32_le(&mut stdin) as usize;
        let mut bytes = vec![0u8; len];
        stdin.read_exact(&mut bytes).expect("read font bytes");
        fonts.push(bytes);
    }

    let (full_hash, dirty_hash, committed) = run_workload(fonts);
    println!("SANDBOX_OK {full_hash:016x} {dirty_hash:016x} {committed}");
}

fn load_host_fonts() -> Vec<Vec<u8>> {
    let candidates = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/ubuntu/Ubuntu-R.ttf",
        "/usr/share/fonts/opentype/unifont/unifont.otf",
    ];
    let mut fonts = Vec::new();
    for path in candidates {
        if Path::new(path).is_file()
            && let Ok(bytes) = std::fs::read(path)
        {
            fonts.push(bytes);
        }
    }
    assert!(
        !fonts.is_empty(),
        "expected at least one font on host under /usr/share/fonts"
    );
    fonts
}

fn run_host_driver() {
    let fonts = load_host_fonts();
    let (native_full, native_dirty, native_text) = run_workload(fonts.clone());

    let exe = std::env::current_exe().expect("current_exe");
    let mut args: Vec<OsString> = vec![
        "--unshare-all".into(),
        "--unshare-user".into(),
        "--disable-userns".into(),
        "--cap-drop".into(),
        "ALL".into(),
        "--die-with-parent".into(),
        "--clearenv".into(),
        "--new-session".into(),
        "--ro-bind".into(),
        "/usr/lib".into(),
        "/usr/lib".into(),
        "--symlink".into(),
        "usr/lib".into(),
        "/lib".into(),
    ];
    if Path::new("/usr/lib64").exists() {
        args.extend([
            OsString::from("--ro-bind"),
            OsString::from("/usr/lib64"),
            OsString::from("/usr/lib64"),
            OsString::from("--symlink"),
            OsString::from("usr/lib64"),
            OsString::from("/lib64"),
        ]);
    }
    if Path::new("/etc/ld.so.cache").exists() {
        args.extend([
            OsString::from("--ro-bind"),
            OsString::from("/etc/ld.so.cache"),
            OsString::from("/etc/ld.so.cache"),
        ]);
    }
    args.extend([
        OsString::from("--dir"),
        OsString::from("/dev"),
        OsString::from("--dev-bind"),
        OsString::from("/dev/null"),
        OsString::from("/dev/null"),
        OsString::from("--dir"),
        OsString::from("/app"),
        OsString::from("--ro-bind"),
        exe.into_os_string(),
        OsString::from("/app/sandbox_test"),
        OsString::from("--remount-ro"),
        OsString::from("/"),
        OsString::from("/app/sandbox_test"),
        OsString::from(CHILD_FLAG),
    ]);

    let mut child = Command::new("/usr/bin/bwrap")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn /usr/bin/bwrap");

    {
        let mut stdin = child.stdin.take().expect("child stdin");
        stdin
            .write_all(&(fonts.len() as u32).to_le_bytes())
            .expect("write count");
        for bytes in &fonts {
            stdin
                .write_all(&(bytes.len() as u32).to_le_bytes())
                .expect("write len");
            stdin.write_all(bytes).expect("write font");
        }
    }

    let output = child.wait_with_output().expect("wait bwrap child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "bwrap sandbox child failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status
    );
    assert!(
        stderr.trim().is_empty(),
        "sandboxed toolkit produced unexpected stderr (fontconfig / ICU4X error?):\n{stderr}"
    );

    let expected = format!("SANDBOX_OK {native_full:016x} {native_dirty:016x} {native_text}");
    assert_eq!(
        stdout.trim(),
        expected,
        "sandboxed render output must match native render output bit-for-bit"
    );
    println!("sandbox test passed: {expected}");
}

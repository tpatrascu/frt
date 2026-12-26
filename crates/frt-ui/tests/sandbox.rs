//! Phase A exit check: run the headless Masonry + Vello CPU + IME toolkit inside FRT's minimal
//! `bwrap` sandbox (no `/etc/fonts`, no `/usr/share/fonts`, no `/proc`, no `/home`, no GPU) and
//! verify pixel-for-pixel identical output with native execution.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use frt_ui::{
    CpuLayerRenderer, DirtyRectTracker, HostConfig, LayerBuffer, MasonryHost, rasterize_root_layer,
};
use masonry::theme::BACKGROUND_COLOR;
use masonry::widgets::{Checkbox, Flex, Label, TextArea, TextInput};
use masonry_core::core::{Ime, NewWidget, TextEvent, Widget, WidgetTag};
use masonry_core::layout::AsUnit;
use masonry_core::properties::Padding;

const CHILD_FLAG: &str = "--sandbox-child";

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

fn run_workload(fonts: Vec<Vec<u8>>) -> (u64, u64, String) {
    let label_tag = WidgetTag::<Label>::unique();
    let checkbox_tag = WidgetTag::<Checkbox>::unique();
    let input = TextInput::new("");
    let area_id = input.area_pod().id();

    let root = Flex::column()
        .with_fixed(NewWidget::new(Label::new("FRT Sandbox UI")).with_tag(label_tag))
        .with_fixed(
            NewWidget::new(Checkbox::new(false, "Ready inside bwrap")).with_tag(checkbox_tag),
        )
        .with_fixed(NewWidget::new(input))
        .prepare()
        .with_props(Padding::all(12.px()));

    let width = 480u32;
    let height = 200u32;
    let mut host = MasonryHost::new(root, HostConfig::new(width, height, fonts));
    assert!(
        !host.uses_system_fonts(),
        "MasonryHost must never enable system fonts"
    );

    // Focus input, run CJK + accent + emoji IME sequence.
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

    let mut renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut buf = LayerBuffer::new(width, height);
    let (plan, a11y) = host.redraw_if_needed().expect("initial draw");
    assert!(a11y.is_none());
    let full_res =
        rasterize_root_layer(&mut renderer, &plan, 1.0, &[], &mut buf).expect("full draw");
    assert!(full_res.full_redraw);

    let full_hash = fnv1a_64(buf.pixels());

    // Toggle checkbox and redraw ONLY its dirty rect.
    let cb_id = host.get_widget_with_tag(checkbox_tag).expect("cb").id();
    let mut tracker = DirtyRectTracker::new();
    tracker.mark_logical_rect(
        host.widget_bounding_box(cb_id).expect("cb bbox"),
        1.0,
        width,
        height,
    );
    host.edit_widget_with_tag(checkbox_tag, |mut cb| {
        Checkbox::set_checked(&mut cb, true);
    });
    tracker.mark_logical_rect(
        host.widget_bounding_box(cb_id).expect("cb bbox after"),
        1.0,
        width,
        height,
    );
    let dirty_rects = tracker.take(width, height);
    let (plan, _) = host.redraw_if_needed().expect("dirty redraw");
    let dirty_res = rasterize_root_layer(&mut renderer, &plan, 1.0, &dirty_rects, &mut buf)
        .expect("dirty draw");
    assert!(!dirty_res.full_redraw);
    assert!(dirty_res.rasterized_pixels < u64::from(width * height) / 2);

    // Ensure non-background pixels were actually drawn (text + checkbox rendered).
    let bg = [0x1Du8, 0x1D, 0x1D, 0xFF];
    let non_bg = buf
        .pixels()
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|px| **px != bg)
        .count();
    assert!(non_bg > 100, "rendered image appears blank ({non_bg} px)");

    let dirty_hash = fnv1a_64(buf.pixels());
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

//! Looks at the desktop that `tests/desk/run.sh` has started, from the outside.
#![allow(dead_code)]

use std::env;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use std::process::{self, Command};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

static PICTURES: AtomicU32 = AtomicU32::new(0);
const LONG: Duration = Duration::from_secs(10);

/// Call the shell of the test desktop.
pub fn shell(object: &str, method: &str, arguments: &[&str]) -> String {
    let out = Command::new("gdbus")
        .args(["call", "--address", &env::var("FRT_TEST_BUS").unwrap()])
        .args(["--dest", object])
        .args(["--object-path", &format!("/{}", object.replace('.', "/"))])
        .args(["--method", &format!("{object}.{method}")])
        .args(arguments)
        .output()
        .unwrap();
    assert!(out.status.success(), "{object}.{method}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// It begins with an overview of all windows, in which none is active.
fn leave_overview() {
    let end = Instant::now() + LONG;
    // A new window is transparent and tiny at first, and grows for a moment.
    let script = "Main.overview.hide(); \
                  const actor = global.display.focus_window?.get_compositor_private(); \
                  !Main.overview.visible && !!actor && actor.mapped && actor.opacity === 255 \
                      && actor.scale_x === 1 && actor.scale_y === 1";
    while !shell("org.gnome.Shell", "Eval", &[script]).contains("true, 'true'") {
        assert!(Instant::now() < end, "no window becomes active");
        thread::sleep(Duration::from_millis(50));
    }
}

/// Colours at places of the active window, counted from its corner, as the desktop shows them.
pub fn colors(places: &[(usize, usize)]) -> Vec<String> {
    leave_overview();
    picture("ScreenshotWindow", &["false", "false", "false"], places)
}

/// The same at places of the screen, with everything that is on it.
pub fn screen_colors(places: &[(usize, usize)]) -> Vec<String> {
    picture("Screenshot", &["false", "false"], places)
}

fn picture(method: &str, how: &[&str], places: &[(usize, usize)]) -> Vec<String> {
    let folder = env::temp_dir().join(format!("frt-desk-test-{}", process::id()));
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("window.png");
    let arguments = [how, &[path.to_str().unwrap()]].concat();
    let answer = shell("org.gnome.Shell.Screenshot", method, &arguments);
    assert!(answer.contains("true"), "no picture: {answer}");
    if let Some(keep) = env::var_os("FRT_TEST_PICTURES") {
        // For whoever wants to look at them.
        let name = format!("{}.png", PICTURES.fetch_add(1, Ordering::Relaxed));
        fs::copy(&path, Path::new(&keep).join(name)).unwrap();
    }
    let picture = png::Decoder::new(BufReader::new(File::open(&path).unwrap()));
    let mut picture = picture.read_info().unwrap();
    let mut pixels = vec![0; picture.output_buffer_size().unwrap()];
    let info = picture.next_frame(&mut pixels).unwrap();
    fs::remove_dir_all(folder).unwrap();
    let step = info.color_type.samples();
    let color = |&(x, y): &(usize, usize)| {
        let at = y * info.line_size + x * step;
        let [red, green, blue] = [pixels[at], pixels[at + 1], pixels[at + 2]];
        format!("{red:02x}{green:02x}{blue:02x}")
    };
    places.iter().map(color).collect()
}

/// Run something in the shell. Returns its result as text.
pub fn eval(script: &str) -> String {
    shell("org.gnome.Shell", "Eval", &[script])
}

/// A pointer that only this desktop has.
const POINTER: &str = "const { Clutter, GLib } = imports.gi; \
     globalThis.frtPointer ??= Clutter.get_default_backend().get_default_seat() \
         .create_virtual_device(Clutter.InputDeviceType.POINTER_DEVICE); \
     const now = GLib.get_monotonic_time();";

/// Move the pointer to a place on the screen.
pub fn point((x, y): (i32, i32)) {
    let script = format!("{{ {POINTER} frtPointer.notify_absolute_motion(now, {x}, {y}); true }}");
    assert!(eval(&script).contains("(true, 'true')"));
}

pub fn button(is_down: bool) {
    let state = if is_down { "PRESSED" } else { "RELEASED" };
    let script = format!(
        "{{ {POINTER} frtPointer.notify_button(now, Clutter.BUTTON_PRIMARY, \
         Clutter.ButtonState.{state}); true }}"
    );
    assert!(eval(&script).contains("(true, 'true')"));
}

/// Press and release keys of a keyboard that only this desktop has. The numbers are those of Linux.
pub fn keys(steps: &[(u32, bool)]) {
    let steps = steps.iter().map(|(key, is_down)| {
        let state = if *is_down { "PRESSED" } else { "RELEASED" };
        format!("frtKeyboard.notify_key(now, {key}, Clutter.KeyState.{state});")
    });
    let steps: String = steps.collect();
    let script = format!(
        "{{ const {{ Clutter, GLib }} = imports.gi; \
         globalThis.frtKeyboard ??= Clutter.get_default_backend().get_default_seat() \
             .create_virtual_device(Clutter.InputDeviceType.KEYBOARD_DEVICE); \
         const now = GLib.get_monotonic_time(); {steps} true }}"
    );
    assert!(eval(&script).contains("(true, 'true')"));
}

/// The title and the place of each window: left, top, width, height.
pub fn windows() -> Vec<(String, [i32; 4])> {
    let answer = eval(
        "global.get_window_actors().map(it => { const at = it.meta_window.get_frame_rect(); \
         return [it.meta_window.title, at.x, at.y, at.width, at.height].join('|'); }).join(';')",
    );
    let text = answer.split('"').nth(1).unwrap_or_default();
    let window = |line: &str| {
        let mut parts = line.split('|');
        let title = parts.next()?.to_owned();
        let numbers: Vec<i32> = parts.filter_map(|part| part.parse().ok()).collect();
        Some((title, numbers.try_into().ok()?))
    };
    text.split(';').filter_map(window).collect()
}

/// Put the window with this title somewhere.
pub fn place(title: &str, (x, y): (i32, i32)) {
    eval(&format!(
        "global.get_window_actors().map(it => it.meta_window) \
         .find(it => it.title === '{title}').move_frame(true, {x}, {y})"
    ));
}

/// How often the threads of a process have gone to sleep, and so how often they woke up.
pub fn wakeups(pid: u32) -> u64 {
    let switches = |task: fs::DirEntry| {
        let status = fs::read_to_string(task.path().join("status")).unwrap();
        let line = status.lines().find(|line| line.starts_with("voluntary"));
        let number = line.unwrap().split_whitespace().nth(1).unwrap();
        number.parse::<u64>().unwrap()
    };
    let tasks = fs::read_dir(format!("/proc/{pid}/task")).unwrap();
    tasks.map(|task| switches(task.unwrap())).sum()
}

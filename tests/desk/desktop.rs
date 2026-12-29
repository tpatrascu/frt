//! Looks at the desktop that `tests/desk/run.sh` has started, from the outside.
#![allow(dead_code)]

use std::env;
use std::fs::{self, File};
use std::io::BufReader;
use std::process::{self, Command};
use std::thread;
use std::time::{Duration, Instant};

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
    let script = "Main.overview.hide(); \
                  !Main.overview.visible && global.display.focus_window !== null";
    while !shell("org.gnome.Shell", "Eval", &[script]).contains("true, 'true'") {
        assert!(Instant::now() < end, "no window becomes active");
        thread::sleep(Duration::from_millis(50));
    }
}

/// Colours at places of the active window, counted from its corner, as the desktop shows them.
pub fn colors(places: &[(usize, usize)]) -> Vec<String> {
    leave_overview();
    let folder = env::temp_dir().join(format!("frt-desk-test-{}", process::id()));
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("window.png");
    let arguments = ["false", "false", "false", path.to_str().unwrap()];
    let answer = shell("org.gnome.Shell.Screenshot", "ScreenshotWindow", &arguments);
    assert!(answer.contains("true"), "no picture: {answer}");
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

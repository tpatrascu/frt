//! How long hiding an app takes.
//!
//! A program of its own, because `cargo test` runs one after the other. Next to other tests, a few
//! milliseconds more would look like a mistake.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;
use common::*;
use std::{fs, thread, time::Duration};

const SAVE: Duration = Duration::from_millis(100);

#[test]
fn a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time() {
    let modes = ["at-once", "late 30", "never", "wrong", "late 300"];
    let modes = modes.map(|m| format!("saving {m}"));
    let mut commands: Vec<Vec<&str>> = modes.iter().map(|m| vec!["--script", m, "hold"]).collect();
    commands.push(vec!["--script", "saving never", "spin"]);
    let commands: Vec<_> = commands.iter().map(Vec::as_slice).collect();
    let b = fixed(&commands, 1 << 30);
    for launch in 1..=6 {
        let mut times: Vec<_> = (0..9)
            .map(|_| {
                let took = freeze(&b, launch);
                b.set_visible(launch, true).unwrap();
                took
            })
            .collect();
        times.sort_unstable();
        let (least, median) = (times[0], times[4]);
        let expected = match launch {
            1 => Duration::ZERO..SAVE / 10,
            2 => Duration::from_millis(30)..Duration::from_millis(40),
            _ => SAVE..SAVE * 11 / 10,
        };
        assert!(least >= expected.start, "{launch}: {times:?}");
        assert!(median < expected.end, "{launch}: {times:?}");
    }
    // The last one would use a whole processor.
    let stat = scope(b.app_pid(6).unwrap()).join("cpu.stat");
    let used = || {
        fs::read_to_string(&stat)
            .unwrap()
            .lines()
            .next()
            .map(str::to_owned)
    };
    freeze(&b, 6);
    let before = (used(), loop_time(&b));
    thread::sleep(Duration::from_secs(1));
    assert_eq!(used(), before.0);
    assert!(loop_time(&b) - before.1 < Duration::from_millis(5));
}

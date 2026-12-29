//! A service that waits for one more handle and for times of its own, on the thread that calls it.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::thread;
use std::time::{Duration, Instant};

use frt_ipc::{
    ChannelId, IncomingCall, ServiceConfig, ServiceContext, ServiceHandle, ServiceHandler,
    ServiceLoop, Wait,
};

struct Service {
    handle: ServiceHandle,
    desktop: UnixStream,
    read: Vec<u8>,
    alarm: Option<Instant>,
    waits: u32,
    done: std::sync::mpsc::Sender<(Vec<u8>, u32, Instant)>,
}

impl ServiceHandler for Service {
    fn on_call(&mut self, _: ChannelId, _: IncomingCall, _: &mut ServiceContext<'_>) {}

    fn watched(&self) -> Option<RawFd> {
        Some(self.desktop.as_raw_fd())
    }

    fn on_watched(&mut self, _: &mut ServiceContext<'_>) {
        let mut byte = [0];
        self.desktop.read_exact(&mut byte).unwrap();
        self.read.push(byte[0]);
        // The last byte sets a time, and nothing else happens until then.
        if byte[0] == 3 {
            self.alarm = Some(Instant::now() + Duration::from_millis(50));
        }
    }

    fn before_wait(&mut self, _: &mut ServiceContext<'_>) -> Wait {
        self.waits += 1;
        if self.alarm.is_some_and(|alarm| alarm <= Instant::now()) {
            let read = std::mem::take(&mut self.read);
            self.done.send((read, self.waits, Instant::now())).unwrap();
            self.alarm = None;
            self.handle.stop();
        }
        Wait {
            until: self.alarm,
            to_write: false,
        }
    }
}

#[test]
fn a_service_waits_for_another_handle_and_for_a_time() {
    let (mut desktop, end) = UnixStream::pair().unwrap();
    let (done, result) = std::sync::mpsc::channel();
    let writer = thread::spawn(move || {
        let mut last = Instant::now();
        for byte in 1..=3 {
            thread::sleep(Duration::from_millis(20));
            last = Instant::now();
            desktop.write_all(&[byte]).unwrap();
        }
        (desktop, last)
    });
    ServiceLoop::run(ServiceConfig::new(1), |handle| Service {
        handle,
        desktop: end,
        read: Vec::new(),
        alarm: None,
        waits: 0,
        done,
    })
    .unwrap();
    let (_desktop, last) = writer.join().unwrap();
    let (read, waits, at) = result.recv().unwrap();
    assert_eq!(read, [1, 2, 3]);
    assert!(at - last >= Duration::from_millis(50));
    // Once at the start, once for each byte, and a few times around the alarm. It never spins.
    assert!(waits <= 8, "woke up {waits} times");
}

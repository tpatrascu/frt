//! Ports for tests.

use std::net::{Ipv4Addr, UdpSocket};
use std::sync::atomic::{AtomicU32, Ordering};

/// The system gives sockets without a wish a port from 32768 on. So one from below stays free until
/// the test uses it, also if many sockets are opened meanwhile.
const FIRST: u32 = 10_000;
const COUNT: u32 = 22_000;

pub fn free_port() -> u16 {
    static USED: AtomicU32 = AtomicU32::new(0);
    // Tests of several processes run at the same time.
    let begin = std::process::id().wrapping_mul(97);
    loop {
        let number = begin.wrapping_add(USED.fetch_add(1, Ordering::Relaxed));
        let port = (FIRST + number % COUNT) as u16;
        if UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
            return port;
        }
    }
}

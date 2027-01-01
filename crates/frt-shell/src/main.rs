//! `frt-shell`: the UI service. The broker starts it with its channel as handle 3.
//!
//! It opens everything that it will ever need, then locks itself, and only then listens to anybody.

use std::os::fd::{FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::process::ExitCode;
use std::sync::mpsc;

use frt_ipc::{AppLoop, ChannelMode, ServiceConfig, ServiceLoop, Socket};
use frt_shell::desk::{Desk, DeskError};
use frt_shell::fonts::Fonts;
use frt_shell::service::{Service, VERSION};

/// Where the broker puts its channel.
const BROKER: RawFd = 3;
const FONTS: &str = "/usr/share/fonts";
/// The broker starts it again after a while.
const LOST: u8 = 1;
/// There is no desktop that it could work with, so starting it again does not help.
const NO_DESKTOP: u8 = 3;

unsafe extern "C" {
    fn tzset();
}

fn main() -> ExitCode {
    let desk = match Desk::connect() {
        Ok(desk) => desk,
        Err(why) => return failed(&why),
    };
    let fonts = Fonts::open(Path::new(FONTS));
    // SAFETY: nothing else in this process knows about it, and `from_owned_fd` checks what it is.
    let broker = unsafe { OwnedFd::from_raw_fd(BROKER) };
    let Ok(broker) = Socket::from_owned_fd(broker, false) else {
        eprintln!("frt-shell is started by the broker of FRT");
        return ExitCode::from(NO_DESKTOP);
    };
    // Later, it cannot read anymore which time it is here.
    // SAFETY: no other thread changes the environment meanwhile.
    unsafe { tzset() };
    if let Err(err) = frt_sandbox::apply_ui_sandbox() {
        eprintln!("frt-shell cannot lock itself, so it does not run: {err}");
        return ExitCode::from(NO_DESKTOP);
    }

    let (ended, why) = mpsc::channel();
    let mut broker_loop = None;
    let served = ServiceLoop::run(ServiceConfig::new(VERSION), |handle| {
        let wake = handle.clone();
        let connection = AppLoop::spawn(move || wake.wake()).expect("a thread can be started");
        let broker = connection.add_channel(broker, VERSION, ChannelMode::AppToService);
        broker_loop = Some(connection);
        Service::new(desk, fonts, broker, handle, ended).expect("a thread can be started")
    });
    if let Err(err) = served {
        eprintln!("frt-shell: {err}");
        return ExitCode::from(LOST);
    }
    match why.try_recv() {
        Ok(why) => failed(&why),
        Err(_) => ExitCode::SUCCESS,
    }
}

fn failed(why: &DeskError) -> ExitCode {
    eprintln!("frt-shell: {why}");
    ExitCode::from(match why {
        DeskError::NoDesktop(_) | DeskError::TooOld(_) => NO_DESKTOP,
        DeskError::Lost(_) => LOST,
    })
}

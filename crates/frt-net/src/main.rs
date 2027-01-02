//! The sync service, in its sandbox: `frt-net --serve <dir>`, with the channel to the broker as
//! handle 3.
//!
//! The other options are for tests, which must not send anything to others and have no time for long
//! pauses.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::HashMap;
use std::net::SocketAddr;
use std::os::fd::{FromRawFd, OwnedFd};
use std::process::exit;

use frt_ipc::Socket;
use frt_net::announce::Scope;
use frt_net::links::Rules;
use frt_net::mailbox::MailRules;
use frt_net::service::{Options, run, short_mail_pauses, short_pauses};
use frt_sync::crypto::ConnectionKey;

const USAGE: &str = "usage: frt-net --serve <dir> [--this-computer] [--short-pauses] \
     [--instead <key>=<address>]...";

fn key(hex: &str) -> Option<ConnectionKey> {
    let mut key = [0; 32];
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    for (at, byte) in key.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[2 * at..2 * at + 2], 16).ok()?;
    }
    Some(ConnectionKey(key))
}

fn options(mut args: impl Iterator<Item = String>) -> Option<Options> {
    if args.next()? != "--serve" {
        return None;
    }
    let mut options = Options {
        dir: args.next()?.into(),
        scope: Scope::LocalNetworks,
        instead: HashMap::new(),
        rules: Rules::default(),
        mail_rules: MailRules::default(),
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--this-computer" => options.scope = Scope::ThisComputer,
            "--short-pauses" => {
                options.rules = short_pauses();
                options.mail_rules = short_mail_pauses();
            }
            "--instead" => {
                let place = args.next()?;
                let (hex, address) = place.split_once('=')?;
                let address: SocketAddr = address.parse().ok()?;
                options.instead.insert(key(hex)?, address);
            }
            _ => return None,
        }
    }
    Some(options)
}

fn main() {
    let Some(options) = options(std::env::args().skip(1)) else {
        eprintln!("{USAGE}");
        exit(2);
    };
    // The broker keeps the other end. Nothing else has used this number.
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    let result = Socket::from_owned_fd(fd, false).and_then(|broker| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            // iroh asks for names there, which nobody needs here.
            .max_blocking_threads(4)
            .build()?;
        runtime.block_on(run(broker, options))
    });
    if let Err(err) = result {
        eprintln!("frt-net: {err}");
        exit(1);
    }
}

//! Sandboxed `frt-store` host binary:
//! - `--self-test <db_dir>`
//! - `--reopen-check <db_dir>`
//! - `--serve <db_dir> [--seed-demo]`

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::env;
use std::path::PathBuf;
use std::process;

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [flag, dir] if flag == "--self-test" => {
            if let Err(e) = frt_broker::store_host::run_self_test(&PathBuf::from(dir)) {
                eprintln!("frt-store-host: {e}");
                process::exit(1);
            }
        }
        [flag, dir] if flag == "--reopen-check" => {
            if let Err(e) = frt_broker::store_host::run_reopen_check(&PathBuf::from(dir)) {
                eprintln!("frt-store-host: {e}");
                process::exit(1);
            }
        }
        [flag, dir] if flag == "--serve" => {
            if let Err(e) = frt_broker::store_host::run_serve(&PathBuf::from(dir), false) {
                eprintln!("frt-store-host: {e}");
                process::exit(1);
            }
        }
        [flag, dir, opt] if flag == "--serve" && opt == "--seed-demo" => {
            if let Err(e) = frt_broker::store_host::run_serve(&PathBuf::from(dir), true) {
                eprintln!("frt-store-host: {e}");
                process::exit(1);
            }
        }
        _ => {
            eprintln!(
                "usage: frt-store-host (--self-test <dir> | --reopen-check <dir> | --serve <dir> [--seed-demo])"
            );
            process::exit(2);
        }
    }
}

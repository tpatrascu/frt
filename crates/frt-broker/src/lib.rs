//! FRT broker B1 and sandboxed `frt-store` host.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

pub mod store_host;

//! Generated test interfaces built from `crates/frt-ipc-gen/fixtures/*.frt`.

pub mod database {
    include!(concat!(env!("OUT_DIR"), "/ipc_database.rs"));
}

/// Not a fixture of the generator, but for the runs between two processes.
pub mod control {
    include!(concat!(env!("OUT_DIR"), "/ipc_control.rs"));
}

pub mod live_group {
    include!(concat!(env!("OUT_DIR"), "/ipc_live_group.rs"));
}

pub mod broker {
    include!(concat!(env!("OUT_DIR"), "/ipc_broker.rs"));
}

pub mod connector {
    include!(concat!(env!("OUT_DIR"), "/ipc_connector.rs"));
}

pub mod sample_v1 {
    include!(concat!(env!("OUT_DIR"), "/ipc_sample_v1.rs"));
}

pub mod sample_v2 {
    include!(concat!(env!("OUT_DIR"), "/ipc_sample_v2.rs"));
}

pub mod sample_v3 {
    include!(concat!(env!("OUT_DIR"), "/ipc_sample_v3.rs"));
}

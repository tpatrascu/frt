// Mirror of the Broker and Lifecycle interface from specs/frt_broker.md and specs/frt_ipc.md.

type BufferId = u64

record BufferGrant {
    id: BufferId,
    handle: handle<buffer>,
    size: u64,
}

record PeerInfo {
    app_id: u64,
    interface_hash: bytes32,
}

interface Broker @2 {
    Connect(interface_hash: bytes32) -> handle<channel>
    NewBuffer(size: u64) -> BufferGrant
    ForwardBuffer(buffer_id: BufferId, target_app: u64) -> BufferId
    OpenPickedFile(token: bytes32) -> handle<file>
    WhoAmI() -> PeerInfo @since 2

    event SealedBuffer(id: BufferId, handle: handle<buffer>, size: u64)
    event FreezeWarning() @coalesce
    event Revoked(capability_id: u64) @since 2
}

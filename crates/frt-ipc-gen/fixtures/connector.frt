// Mirror of a Connector interface to one allowed outside service.

record Header {
    name: text,
    value: text,
}

record HttpRequest {
    method: text,
    path: text,
    headers: [Header],
    body: bytes,
}

record HttpResponse {
    status: u16,
    headers: [Header],
    body: bytes,
}

interface Connector @1 {
    Request(req: HttpRequest) -> HttpResponse
    StreamDownload(path: text, headers: [Header]) -> stream bytes
}

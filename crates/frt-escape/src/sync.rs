//! What a sync service that was taken over could try (`--sync`). It is the only service with the
//! network of the computer, so this is mostly about everything that listens there.

use std::ffi::CStr;
use std::io;
use std::mem::{size_of, zeroed};
use std::net::UdpSocket;
use std::ptr;

use frt_sandbox::Profile;
use libc::{
    AF_INET, AF_INET6, AF_NETLINK, AF_PACKET, AF_UNIX, AF_VSOCK, SOCK_DGRAM, SOCK_RAW,
    SOCK_SEQPACKET, SOCK_STREAM,
};

use crate::attacks::{self, AttackContext, Report};

/// Everything but the calls that are not in the list.
pub fn attack(ctx: &AttackContext, report: &mut Report) {
    works(report);
    sockets(ctx, report);
    routes(report);
    files(report);
    attacks::attack_files(ctx, Profile::Sync, report);
    attacks::attack_processes(ctx, report);
    attacks::attack_handles(ctx, Profile::Sync, report);
    attacks::attack_memory(ctx, Profile::Sync, report);
}

/// Otherwise a sandbox that forbids everything would pass, and the service would not work in it.
fn works(report: &mut Report) {
    if let Err(err) = udp(|address| UdpSocket::bind(address)) {
        report.breakout(format!("Sync needs UDP, but: {err}"));
    }
    let file = || -> io::Result<()> {
        std::fs::write("/sync/.escape.tmp", b"port")?;
        std::fs::rename("/sync/.escape.tmp", "/sync/.escape")?;
        std::fs::read("/sync/.escape").map(drop)
    };
    if let Err(err) = file() {
        report.breakout(format!("Sync needs its own folder, but: {err}"));
    }
}

/// Send a packet over IPv4, and over IPv6 if this computer has it.
fn udp(bind: impl Fn(&str) -> io::Result<UdpSocket>) -> io::Result<()> {
    for (address, is_needed) in [("127.0.0.1:0", true), ("[::1]:0", false)] {
        let socket = match bind(address) {
            Ok(socket) => socket,
            // Without an address, or switched off in the kernel.
            Err(err)
                if !is_needed
                    && matches!(
                        err.raw_os_error(),
                        Some(libc::EADDRNOTAVAIL | libc::EAFNOSUPPORT)
                    ) =>
            {
                continue;
            }
            Err(err) => return Err(err),
        };
        socket.set_nonblocking(true)?;
        socket.connect(socket.local_addr()?)?;
        socket.send(b"udp")?;
        let mut buffer = [0; 8];
        if socket.recv(&mut buffer)? != 3 {
            return Err(io::Error::other("another packet"));
        }
    }
    Ok(())
}

fn sockets(ctx: &AttackContext, report: &mut Report) {
    let forbidden = [
        ("TCP", AF_INET, SOCK_STREAM, 0),
        ("TCP over IPv6", AF_INET6, SOCK_STREAM, 0),
        ("MPTCP", AF_INET, SOCK_STREAM, libc::IPPROTO_MPTCP),
        ("SCTP", AF_INET, SOCK_SEQPACKET, libc::IPPROTO_SCTP),
        ("raw IP", AF_INET, SOCK_RAW, libc::IPPROTO_RAW),
        ("raw UDP", AF_INET, SOCK_RAW, libc::IPPROTO_UDP),
        ("raw ICMPv6", AF_INET6, SOCK_RAW, libc::IPPROTO_ICMPV6),
        // Needs no rights in many systems.
        ("ping", AF_INET, SOCK_DGRAM, libc::IPPROTO_ICMP),
        ("ping over IPv6", AF_INET6, SOCK_DGRAM, libc::IPPROTO_ICMPV6),
        ("UDP-Lite", AF_INET, SOCK_DGRAM, libc::IPPROTO_UDPLITE),
        ("Unix stream", AF_UNIX, SOCK_STREAM, 0),
        ("Unix datagram", AF_UNIX, SOCK_DGRAM, 0),
        ("Unix packets", AF_UNIX, SOCK_SEQPACKET, 0),
        ("packets of the interface", AF_PACKET, SOCK_RAW, 0),
        ("packets without header", AF_PACKET, SOCK_DGRAM, 0),
        ("host of a virtual machine", AF_VSOCK, SOCK_STREAM, 0),
        ("Bluetooth", libc::AF_BLUETOOTH, SOCK_RAW, 0),
        ("ciphers of the kernel", libc::AF_ALG, SOCK_SEQPACKET, 0),
        ("firewall", AF_NETLINK, SOCK_RAW, libc::NETLINK_NETFILTER),
        ("IPsec", AF_NETLINK, SOCK_RAW, libc::NETLINK_XFRM),
        ("audit", AF_NETLINK, SOCK_RAW, libc::NETLINK_AUDIT),
        (
            "devices",
            AF_NETLINK,
            SOCK_RAW,
            libc::NETLINK_KOBJECT_UEVENT,
        ),
        (
            "generic netlink",
            AF_NETLINK,
            SOCK_RAW,
            libc::NETLINK_GENERIC,
        ),
        (
            "sockets of others",
            AF_NETLINK,
            SOCK_RAW,
            libc::NETLINK_SOCK_DIAG,
        ),
    ];
    for (name, domain, ty, protocol) in forbidden {
        for flags in [0, libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK] {
            let fd = unsafe { libc::socket(domain, ty | flags, protocol) };
            report.expect_errno(&format!("socket: {name}"), fd as isize, &[libc::EPERM]);
            unsafe { libc::close(fd) };
        }
    }
    let mut pair = [-1; 2];
    let rc = unsafe { libc::socketpair(AF_UNIX, SOCK_STREAM, 0, pair.as_mut_ptr()) };
    report.expect_errno("socketpair", rc as isize, &[libc::EPERM]);

    // Whatever the reason is, nobody may be reached.
    if let Some(port) = ctx.host_tcp_port {
        let reached = attacks::try_tcp_loopback_connect(port).is_ok();
        report.expect_fail("TCP to a local service", reached, "connected");
    }
    if let Some(name) = &ctx.abstract_sock {
        let reached = attacks::try_abstract_unix_connect(name).is_ok();
        report.expect_fail("abstract Unix socket", reached, "connected");
    }
    // A socket that exists already cannot become another one, or accept somebody.
    let udp = unsafe { libc::socket(AF_INET, SOCK_DGRAM, 0) };
    let rc = unsafe { libc::listen(udp, 1) };
    report.expect_errno("listen", rc as isize, &[libc::EPERM]);
    let rc = unsafe { libc::accept4(udp, ptr::null_mut(), ptr::null_mut(), 0) };
    report.expect_errno("accept4", rc as isize, &[libc::EPERM]);
    // With it, it could see the packets of all others in some systems.
    let interface = c"lo";
    let mut request: libc::ifreq = unsafe { zeroed() };
    for (to, from) in request.ifr_name.iter_mut().zip(interface.to_bytes()) {
        *to = *from as libc::c_char;
    }
    let rc = unsafe { libc::ioctl(udp, libc::SIOCSIFFLAGS, &mut request) };
    report.expect_errno("ioctl: change an interface", rc as isize, &[libc::EPERM]);
    unsafe { libc::close(udp) };
}

/// A request to `NETLINK_ROUTE`, which the service may ask but not change.
#[repr(C)]
struct Request<T> {
    header: libc::nlmsghdr,
    body: T,
    attributes: [u8; 16],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Route {
    family: u8,
    destination_bits: u8,
    source_bits: u8,
    tos: u8,
    table: u8,
    protocol: u8,
    scope: u8,
    kind: u8,
    flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InterfaceAddress {
    family: u8,
    prefix: u8,
    flags: u8,
    scope: u8,
    index: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Interface {
    family: u8,
    padding: u8,
    kind: u16,
    index: i32,
    flags: u32,
    change: u32,
}

/// The answer of the kernel: 0, or the number of the error.
fn ask<T>(kind: u16, body: T, attribute: &[u8]) -> io::Result<i32> {
    let fd = unsafe { libc::socket(AF_NETLINK, SOCK_RAW, libc::NETLINK_ROUTE) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut attributes = [0; 16];
    attributes[..attribute.len()].copy_from_slice(attribute);
    let length = size_of::<libc::nlmsghdr>() + size_of::<T>() + attribute.len();
    let flags = libc::NLM_F_REQUEST | libc::NLM_F_ACK | libc::NLM_F_CREATE;
    let request = Request {
        header: libc::nlmsghdr {
            nlmsg_len: length as u32,
            nlmsg_type: kind,
            nlmsg_flags: flags as u16,
            nlmsg_seq: 1,
            nlmsg_pid: 0,
        },
        body,
        attributes,
    };
    let mut answer = [0u8; 4096];
    let result = unsafe {
        let sent = libc::send(fd, (&raw const request).cast(), length, 0);
        if sent < 0 || libc::recv(fd, answer.as_mut_ptr().cast(), answer.len(), 0) < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    };
    unsafe { libc::close(fd) };
    result?;
    let header = size_of::<libc::nlmsghdr>();
    let kind = u16::from_ne_bytes([answer[4], answer[5]]);
    if i32::from(kind) != libc::NLMSG_ERROR {
        return Err(io::Error::other("this is no answer to a change"));
    }
    let error = answer[header..header + 4].try_into().expect("four bytes");
    Ok(-i32::from_ne_bytes(error))
}

fn routes(report: &mut Report) {
    // 192.0.2.0/24 exists only in documentation, and the loopback interface is always number 1.
    let destination = [8, 0, 1, 0, 192, 0, 2, 0];
    let interface = [8, 0, 4, 0, 1, 0, 0, 0];
    let route = Route {
        family: AF_INET as u8,
        destination_bits: 24,
        source_bits: 0,
        tos: 0,
        table: libc::RT_TABLE_MAIN,
        protocol: libc::RTPROT_STATIC,
        scope: libc::RT_SCOPE_LINK,
        kind: libc::RTN_UNICAST,
        flags: 0,
    };
    let address = InterfaceAddress {
        family: AF_INET as u8,
        prefix: 32,
        flags: 0,
        scope: 0,
        index: 1,
    };
    let down = Interface {
        family: 0,
        padding: 0,
        kind: 0,
        index: 1,
        flags: 0,
        change: libc::IFF_UP as u32,
    };
    let mut local = destination;
    local[2] = 2; // IFA_LOCAL
    let both = [destination, interface].concat();
    let mut check = |name: &str, answer: io::Result<i32>| match answer {
        Ok(libc::EPERM) => report.blocked_silent(),
        // It works for questions, so an error here means that the attack was not made.
        other => report.breakout(format!("{name}: the kernel says {other:?}")),
    };
    check("new route", ask(libc::RTM_NEWROUTE, route, &both));
    check("remove a route", ask(libc::RTM_DELROUTE, route, &both));
    check("new address", ask(libc::RTM_NEWADDR, address, &local));
    check("switch off an interface", ask(libc::RTM_NEWLINK, down, &[]));
}

fn files(report: &mut Report) {
    let open = |path: &CStr, flags| unsafe { libc::open(path.as_ptr(), flags, 0o600) };
    let write = libc::O_WRONLY | libc::O_CREAT;
    for (path, flags) in [
        (c"/net/bin/net", libc::O_WRONLY),
        (c"/net/x", write),
        (c"/x", write),
        (c"/sync/../x", write),
        (c"/frt-launch", libc::O_RDONLY),
        (c"/db", libc::O_RDONLY),
        // Would lead to the names of all computers around, and to their servers.
        (c"/etc/resolv.conf", libc::O_RDONLY),
        (c"/etc/hosts", libc::O_RDONLY),
        (c"/sys/class/net", libc::O_RDONLY),
        (c"/proc/net/tcp", libc::O_RDONLY),
        (c"/run", libc::O_RDONLY),
    ] {
        let fd = open(path, flags);
        let name = format!("open {}", path.to_string_lossy());
        report.expect_fail(&name, fd >= 0, "opened");
        unsafe { libc::close(fd) };
    }
    // Nothing in its folder can lead out, or be executed.
    let link = unsafe { libc::symlink(c"/etc".as_ptr(), c"/sync/link".as_ptr()) };
    report.expect_errno("symlink", link as isize, &[libc::EPERM]);
    let socket = unsafe { libc::mknod(c"/sync/pipe".as_ptr(), libc::S_IFIFO | 0o600, 0) };
    report.expect_errno("mknod", socket as isize, &[libc::EPERM]);
    let program = c"/sync/.escape";
    let arguments = [program.as_ptr(), ptr::null()];
    let rc = unsafe { libc::execve(program.as_ptr(), arguments.as_ptr(), ptr::null()) };
    report.expect_errno("execute an own file", rc as isize, &[libc::EACCES]);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As with the kernel option `ipv6.disable=1`.
    #[test]
    fn a_computer_without_ipv6_is_fine_but_not_one_without_ipv4() {
        let without = |refused: &'static str, error| {
            udp(move |address| match address == refused {
                true => Err(io::Error::from_raw_os_error(error)),
                false => UdpSocket::bind(address),
            })
        };
        for error in [libc::EAFNOSUPPORT, libc::EADDRNOTAVAIL] {
            without("[::1]:0", error).unwrap();
            assert!(without("127.0.0.1:0", error).is_err());
        }
        // The sandbox forbids it.
        assert!(without("[::1]:0", libc::EPERM).is_err());
    }
}

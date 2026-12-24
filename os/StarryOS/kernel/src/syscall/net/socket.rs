use alloc::boxed::Box;

use ax_fs_ng::vfs::current_fs_context;
use ax_net::{
    Shutdown, Socket as SocketInner, SocketAddrEx, SocketOps,
    raw::{IpProtocol, IpVersion, RawSocket},
    tcp::TcpSocket,
    udp::UdpSocket,
    unix::{DgramTransport, StreamTransport, UnixSocket, UnixSocketAddr},
    vsock::VsockSocket,
};
use axfs_ng_vfs::{MetadataUpdate, NodeType};
use linux_raw_sys::{
    general::{O_CLOEXEC, O_NONBLOCK},
    net::{
        AF_INET, AF_INET6, AF_NETLINK, AF_PACKET, AF_UNIX, AF_VSOCK, IPPROTO_ICMP, IPPROTO_TCP,
        IPPROTO_UDP, SHUT_RD, SHUT_RDWR, SHUT_WR, SOCK_DGRAM, SOCK_RAW, SOCK_SEQPACKET,
        SOCK_STREAM, sockaddr, socklen_t,
    },
    netlink::{NETLINK_GENERIC, NETLINK_KOBJECT_UEVENT, NETLINK_ROUTE},
};

use super::addr::{
    SocketAddrExt, normalize_socket_addr_ex_for_ip_stack, socket_addr_ex_for_user_name,
};
use crate::{
    Errno, StarryError, StarryResult,
    file::{FileLike, PacketSocket, SockAddrLl, Socket, add_file_like, netlink::NetlinkSocket},
    mm::{UserConstPtr, UserPtr},
};

const SOCK_TYPE_MASK: u32 = 0xf;

const SOCK_MAX: u32 = 11;

const SOCK_FLAGS_MASK: u32 = O_NONBLOCK | O_CLOEXEC;

fn network_namespace_id(current: &crate::task::UserTaskRef) -> u64 {
    current
        .as_thread()
        .proc_data
        .namespace_snapshot()
        .net_ns
        .lock_irqsave()
        .ns_id
}

pub fn sys_socket(
    current: &crate::task::UserTaskRef,
    domain: u32,
    raw_ty: u32,
    proto: u32,
) -> crate::StarryResult<isize> {
    debug!("sys_socket <= domain: {domain}, ty: {raw_ty}, proto: {proto}");
    let ty = raw_ty & SOCK_TYPE_MASK;
    if raw_ty & !(SOCK_TYPE_MASK | SOCK_FLAGS_MASK) != 0 || ty >= SOCK_MAX {
        return Err(StarryError::InvalidInput);
    }

    if domain == AF_PACKET {
        if ty != SOCK_DGRAM {
            warn!("Unsupported packet socket type: {ty}");
            return Err(StarryError::from(Errno::ESOCKTNOSUPPORT));
        }
        if !current.as_thread().cred().has_cap_net_raw() {
            return Err(crate::StarryError::from(crate::Errno::EPERM));
        }
        let socket = PacketSocket::new(proto as u16)?;
        if raw_ty & O_NONBLOCK != 0 {
            socket.set_nonblocking(true)?;
        }
        let cloexec = raw_ty & O_CLOEXEC != 0;
        return socket.add_to_fd_table(cloexec).map(|fd| fd as isize);
    }

    let unix_credentials = Socket::current_unix_credentials();
    let ip_domain = if domain == AF_INET || domain == AF_INET6 {
        domain
    } else {
        AF_INET
    };

    let socket = match (domain, ty) {
        (AF_INET | AF_INET6, SOCK_STREAM) => {
            if proto != 0 && proto != IPPROTO_TCP as _ {
                return Err(StarryError::from(Errno::EPROTONOSUPPORT));
            }
            TcpSocket::new().into()
        }
        (AF_INET, SOCK_DGRAM) if proto == IPPROTO_ICMP as u32 => {
            // StarryOS does not expose Linux's per-network-namespace
            // `ping_group_range` policy yet, so keep ping sockets behind the
            // existing CAP_NET_RAW capability boundary.
            if !current.as_thread().cred().has_cap_net_raw() {
                return Err(crate::StarryError::from(crate::Errno::EPERM));
            }
            SocketInner::Raw(Box::new(RawSocket::new_ipv4_ping()))
        }
        (AF_INET | AF_INET6, SOCK_DGRAM) => {
            if proto != 0 && proto != IPPROTO_UDP as _ {
                return Err(StarryError::from(Errno::EPROTONOSUPPORT));
            }
            UdpSocket::new().into()
        }
        (AF_UNIX, SOCK_STREAM) => UnixSocket::new(StreamTransport::new(unix_credentials))
            .in_network_namespace(network_namespace_id(current))
            .into(),
        (AF_UNIX, SOCK_DGRAM) => UnixSocket::new(DgramTransport::new(unix_credentials))
            .in_network_namespace(network_namespace_id(current))
            .into(),
        (AF_UNIX, SOCK_SEQPACKET) => {
            UnixSocket::new(DgramTransport::new_seqpacket(unix_credentials))
                .in_network_namespace(network_namespace_id(current))
                .into()
        }
        (AF_NETLINK, SOCK_RAW) | (AF_NETLINK, SOCK_DGRAM) => {
            match proto {
                NETLINK_KOBJECT_UEVENT | NETLINK_ROUTE | NETLINK_GENERIC => {}
                _ => return Err(StarryError::from(Errno::EPROTONOSUPPORT)),
            }
            if proto == NETLINK_KOBJECT_UEVENT && ty != SOCK_RAW {
                return Err(StarryError::from(Errno::ESOCKTNOSUPPORT));
            }
            let socket = NetlinkSocket::new(proto, ty);
            if raw_ty & O_NONBLOCK != 0 {
                socket.set_nonblocking(true)?;
            }
            let cloexec = raw_ty & O_CLOEXEC != 0;
            return add_file_like(socket as _, cloexec).map(|fd| fd as isize);
        }
        (AF_VSOCK, SOCK_STREAM) => VsockSocket::new().into(),
        (AF_INET, SOCK_RAW) => {
            if proto != IPPROTO_ICMP as u32 {
                return Err(StarryError::from(Errno::EPROTONOSUPPORT));
            }
            if !current.as_thread().cred().has_cap_net_raw() {
                return Err(crate::StarryError::from(crate::Errno::EPERM));
            }
            SocketInner::Raw(Box::new(RawSocket::new(IpVersion::Ipv4, IpProtocol::Icmp)))
        }
        (AF_INET | AF_INET6, _) | (AF_UNIX, _) | (AF_NETLINK, _) | (AF_VSOCK, _) => {
            warn!("Unsupported socket type: domain: {domain}, ty: {ty}");
            return Err(StarryError::from(Errno::ESOCKTNOSUPPORT));
        }
        _ => {
            return Err(StarryError::from(Errno::EAFNOSUPPORT));
        }
    };
    let socket = Socket::new(socket, ip_domain);

    if raw_ty & O_NONBLOCK != 0 {
        socket.set_nonblocking(true)?;
    }
    let cloexec = raw_ty & O_CLOEXEC != 0;

    socket.add_to_fd_table(cloexec).map(|fd| fd as isize)
}

pub fn sys_bind(
    current: &crate::task::UserTaskRef,
    fd: i32,
    addr: UserConstPtr<sockaddr>,
    addrlen: u32,
) -> crate::StarryResult<isize> {
    if let Ok(socket) = NetlinkSocket::from_fd(fd) {
        let mut addr = super::addr::read_netlink_addr(current, addr, addrlen as _)?;
        if addr.nl_pid == 0 {
            let thread = current.as_thread();
            addr.nl_pid = crate::task::PidView::new(thread.active_pid_namespace())
                .visible_number(&thread.proc_data.identity())
                .expect("current process is visible in its active PID namespace")
                .get();
        }
        debug!("sys_bind <= fd: {fd}, netlink_addr: {addr:?}");
        socket.bind(addr)?;
        return Ok(0);
    }

    if let Ok(packet) = PacketSocket::from_fd(fd) {
        let addr = SockAddrLl::read_from_user(current, addr.as_ptr(), addrlen)?;
        packet.bind_ll(addr)?;
        return Ok(0);
    }

    let socket = Socket::from_fd(fd)?;
    let mut addr = SocketAddrEx::read_from_user(current, addr, addrlen)?;
    if socket.ip_domain() == AF_INET6 {
        addr = normalize_socket_addr_ex_for_ip_stack(addr, true)?;
    }
    debug!("sys_bind <= fd: {fd}, addr: {addr:?}");

    let unix_path = match &addr {
        SocketAddrEx::Unix(UnixSocketAddr::Path(path)) => Some(path.clone()),
        _ => None,
    };
    let cred = current.as_thread().cred();

    let inet = matches!(&**socket, SocketInner::Tcp(_) | SocketInner::Udp(_));
    if inet
        && matches!(&addr, SocketAddrEx::Ip(ip) if (1..1024).contains(&ip.port()))
        && !cred.has_cap(linux_raw_sys::general::CAP_NET_BIND_SERVICE)
    {
        return Err(StarryError::PermissionDenied);
    }
    socket.bind(addr).map_err(|err| {
        let err = StarryError::from(err);
        if inet && err.linux_errno() == Errno::ENXIO {
            StarryError::from(Errno::EADDRNOTAVAIL)
        } else {
            err
        }
    })?;

    if let Some(path) = unix_path
        && let Err(err) = current_fs_context()
            .lock()
            .resolve_no_follow(path.as_ref())
            .and_then(|loc| {
                if loc.metadata()?.node_type == NodeType::Socket {
                    loc.update_metadata(MetadataUpdate {
                        owner: Some((cred.fsuid, cred.fsgid)),
                        ..Default::default()
                    })?;
                }
                Ok(())
            })
    {
        warn!("failed to update AF_UNIX socket owner for {path}: {err:?}");
    }

    Ok(0)
}

pub fn sys_connect(
    current: &crate::task::UserTaskRef,
    fd: i32,
    addr: UserConstPtr<sockaddr>,
    addrlen: u32,
) -> crate::StarryResult<isize> {
    let socket = Socket::from_fd(fd)?;
    if matches!(&**socket, SocketInner::Udp(_) | SocketInner::Tcp(_))
        && super::addr::read_family(current, addr, addrlen)? == 0
    {
        match &**socket {
            SocketInner::Udp(udp) => udp.disconnect(),
            SocketInner::Tcp(tcp) => tcp.disconnect()?,
            _ => unreachable!(),
        }
        return Ok(0);
    }
    let mut addr = SocketAddrEx::read_from_user(current, addr, addrlen)?;
    if socket.ip_domain() == AF_INET6 {
        addr = normalize_socket_addr_ex_for_ip_stack(addr, false)?;
    }
    debug!("sys_connect <= fd: {fd}, addr: {addr:?}");

    socket.connect_user(current, super::addr::destination_addr(addr))?;

    Ok(0)
}

pub fn sys_listen(fd: i32, backlog: i32) -> StarryResult<isize> {
    debug!("sys_listen <= fd: {fd}, backlog: {backlog}");

    if backlog < 0 && backlog != -1 {
        return Err(StarryError::InvalidInput);
    }

    Socket::from_fd(fd)?.listen(backlog as usize)?;

    Ok(0)
}

pub fn sys_accept(
    current: &crate::task::UserTaskRef,
    fd: i32,
    addr: UserPtr<sockaddr>,
    addrlen: UserPtr<socklen_t>,
) -> crate::StarryResult<isize> {
    sys_accept4(current, fd, addr, addrlen, 0)
}

pub fn sys_accept4(
    current: &crate::task::UserTaskRef,
    fd: i32,
    addr: UserPtr<sockaddr>,
    addrlen: UserPtr<socklen_t>,
    flags: u32,
) -> StarryResult<isize> {
    debug!("sys_accept <= fd: {fd}, flags: {flags}");

    // accept4 only accepts SOCK_CLOEXEC / SOCK_NONBLOCK (== O_CLOEXEC / O_NONBLOCK);
    // any other bit is EINVAL (Linux net/socket.c __sys_accept4).
    if flags & !(O_CLOEXEC | O_NONBLOCK) != 0 {
        return Err(StarryError::InvalidInput);
    }

    let cloexec = flags & O_CLOEXEC != 0;
    let listener = Socket::from_fd(fd)?;
    let socket = Socket::new(listener.accept_user(current)?, listener.ip_domain());
    if flags & O_NONBLOCK != 0 {
        socket.set_nonblocking(true)?;
    }

    let remote_addr = socket_addr_ex_for_user_name(socket.ip_domain(), socket.peer_addr()?);
    // Linux accepts the connection before reading the output length. A bad
    // copyout drops this uninstalled socket rather than leaking its fd.
    if !addr.is_null() {
        let mut addrlen_value = addrlen.read(current)?;
        remote_addr.write_to_user(current, addr, &mut addrlen_value)?;
        addrlen.write(current, addrlen_value)?;
    }

    let fd = socket.add_to_fd_table(cloexec).map(|fd| fd as isize)?;
    debug!("sys_accept => fd: {fd}, addr: {remote_addr:?}");
    Ok(fd)
}

pub fn sys_shutdown(fd: i32, how: u32) -> StarryResult<isize> {
    debug!("sys_shutdown <= fd: {fd}, how: {how:?}");

    let socket = Socket::from_fd(fd)?;
    let how = match how {
        SHUT_RD => Shutdown::Read,
        SHUT_WR => Shutdown::Write,
        SHUT_RDWR => Shutdown::Both,
        _ => return Err(StarryError::InvalidInput),
    };
    Ok(socket.shutdown(how).map(|_| 0)?)
}

pub fn sys_socketpair(
    current: &crate::task::UserTaskRef,
    domain: u32,
    raw_ty: u32,
    proto: u32,
    fds: UserPtr<[i32; 2]>,
) -> StarryResult<isize> {
    debug!("sys_socketpair <= domain: {domain}, ty: {raw_ty}, proto: {proto}");
    if raw_ty & !(SOCK_TYPE_MASK | SOCK_FLAGS_MASK) != 0 {
        return Err(StarryError::InvalidInput);
    }
    let ty = raw_ty & SOCK_TYPE_MASK;
    let cloexec = raw_ty & O_CLOEXEC != 0;
    let [first, second] = crate::file::prepare_file_pair(
        |numbers| {
            // Linux publishes each number separately before socket creation.
            // A fault on the second output preserves the first user write.
            let output = fds.cast::<i32>();
            output.write(current, numbers[0])?;
            UserPtr::from(output.as_ptr().wrapping_add(1)).write(current, numbers[1])
        },
        || {
            if matches!(domain, AF_INET | AF_INET6) {
                let protocol = match ty {
                    SOCK_STREAM => IPPROTO_TCP as u32,
                    SOCK_DGRAM => IPPROTO_UDP as u32,
                    SOCK_RAW if proto == 0 => {
                        return Err(StarryError::from(Errno::EPROTONOSUPPORT));
                    }
                    _ => return Err(StarryError::from(Errno::ESOCKTNOSUPPORT)),
                };
                if proto != 0 && proto != protocol {
                    return Err(StarryError::from(Errno::EPROTONOSUPPORT));
                }
                return Err(StarryError::OperationNotSupported);
            }
            if domain != AF_UNIX {
                return Err(StarryError::from(Errno::EAFNOSUPPORT));
            }

            if proto != 0 && proto != AF_UNIX {
                return Err(StarryError::from(Errno::EPROTONOSUPPORT));
            }
            let credentials = Socket::current_unix_credentials();
            let (sock1, sock2) = match ty {
                SOCK_STREAM => {
                    let (sock1, sock2) = StreamTransport::new_pair(credentials);
                    (
                        UnixSocket::new_connected(sock1),
                        UnixSocket::new_connected(sock2),
                    )
                }
                SOCK_DGRAM => {
                    let (sock1, sock2) = DgramTransport::new_pair(credentials);
                    (
                        UnixSocket::new_connected(sock1),
                        UnixSocket::new_connected(sock2),
                    )
                }
                SOCK_SEQPACKET => {
                    let (sock1, sock2) = DgramTransport::new_pair_seqpacket(credentials);
                    (
                        UnixSocket::new_connected(sock1),
                        UnixSocket::new_connected(sock2),
                    )
                }
                _ => {
                    warn!("Unsupported socketpair type: {ty}");
                    return Err(StarryError::from(Errno::ESOCKTNOSUPPORT));
                }
            };
            let id = network_namespace_id(current);
            let sock1 = Socket::new(sock1.in_network_namespace(id).into(), AF_UNIX);
            let sock2 = Socket::new(sock2.in_network_namespace(id).into(), AF_UNIX);

            if raw_ty & O_NONBLOCK != 0 {
                sock1.set_nonblocking(true)?;
                sock2.set_nonblocking(true)?;
            }
            Ok([
                alloc::sync::Arc::try_new(sock1).map_err(|_| StarryError::NoMemory)?,
                alloc::sync::Arc::try_new(sock2).map_err(|_| StarryError::NoMemory)?,
            ])
        },
        cloexec,
    )?;
    first.install();
    second.install();
    Ok(0)
}

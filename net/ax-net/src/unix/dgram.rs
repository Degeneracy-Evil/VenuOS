//! Unix datagram transport.
//!
//! Datagram sockets use async channels to preserve message boundaries and pass
//! ancillary data together with each packet. Bound endpoints publish a sender in
//! the Unix namespace, while connected socket pairs keep direct peer channels
//! for fast local delivery.
//!
//! # Delivery Semantics
//!
//! Each send builds one `Packet` containing payload, cmsg data, and sender
//! address. A receiver consumes exactly one packet per recv call, which keeps
//! Unix datagram behavior separate from the byte-stream logic in
//! `stream.rs`.
//!
//! # Readiness
//!
//! Bound sockets and socketpairs both carry a `PollSet`. Senders wake the
//! receiver after enqueueing a packet; poll registration never touches the
//! global smoltcp socket set.

use alloc::{boxed::Box, sync::Arc, vec::Vec};
use core::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

use async_channel::TryRecvError;
use ax_hal::time::wall_time;
use ax_io::{IoBuf, Read, Write};
use ax_sync::{RawSpinLock, RawSpinRwLock};
use axpoll::{ExclusiveRegistrationSink, IoEvents, Pollable, SharedRegistrationSink};
use axpoll_set::PollSet;

use crate::{
    CMsgData, NetError, NetResult, RecvFlags, RecvOptions, SendOptions, SocketAddrEx, SocketCmsg,
    general::GeneralOptions,
    options::{Configurable, GetSocketOption, SetSocketOption, UnixCredentials},
    unix::{Transport, TransportOps, UnixSocketAddr, with_slot},
};

// Bound both empty/tiny records (including SCM_RIGHTS) and large payloads.
// A peeked record and a send still copying its payload both occupy a slot.
const MAX_RECORDS: usize = 32;
const MAX_BYTES: usize = 212_992;

#[derive(Default)]
struct Usage {
    records: usize,
    bytes: usize,
}

#[derive(Default)]
struct Space {
    used: RawSpinLock<Usage>,
    writable: PollSet,
}

impl Space {
    fn reserve(self: &Arc<Self>, len: usize) -> NetResult<Reservation> {
        if len > MAX_BYTES {
            return Err(NetError::MessageTooLong);
        }
        let mut used = self.used.lock();
        if used.records == MAX_RECORDS || len > MAX_BYTES - used.bytes {
            return Err(NetError::WouldBlock);
        }
        used.records += 1;
        used.bytes += len;
        Ok(Reservation {
            space: self.clone(),
            len,
        })
    }

    fn writable(&self) -> bool {
        let used = self.used.lock();
        used.records < MAX_RECORDS && used.bytes < MAX_BYTES
    }
}

struct Reservation {
    space: Arc<Space>,
    len: usize,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut used = self.space.used.lock();
        used.records -= 1;
        used.bytes -= self.len;
        drop(used);
        // All releases (including failed copies) happen outside socket locks.
        unsafe { self.space.writable.wake(IoEvents::OUT) };
    }
}

struct Packet {
    _reservation: Reservation,
    /// Datagram payload.
    data: Vec<u8>,
    /// Ancillary messages carried with this datagram.
    cmsg: Vec<CMsgData>,
    /// Sender address reported by recvmsg.
    sender: UnixSocketAddr,
    /// Wall-clock time captured immediately before this packet entered the
    /// receiver queue while `SO_TIMESTAMP` was enabled.
    received_at: Option<Duration>,
}

/// The receiver owns the close transition, even for a pending accept.
struct PacketRx(async_channel::Receiver<Packet>, Arc<PollSet>, Arc<Space>);

impl Drop for PacketRx {
    fn drop(&mut self) {
        self.0.close();
        // Publish terminal state before waking writers. Release SCM_RIGHTS
        // promptly even if other sockets still hold a sender.
        unsafe { self.2.writable.wake_all(IoEvents::OUT) };
        while let Ok(packet) = self.0.try_recv() {
            drop(packet);
        }
    }
}

#[derive(Clone)]
struct Channel {
    data_tx: async_channel::Sender<Packet>,
    poll_update: Arc<PollSet>,
    space: Arc<Space>,
    receive_timestamp: Arc<AtomicBool>,
    receive_credentials: Arc<AtomicBool>,
}

impl Channel {
    fn new(
        receive_timestamp: Arc<AtomicBool>,
        receive_credentials: Arc<AtomicBool>,
    ) -> (Self, PacketRx) {
        let (data_tx, rx) = async_channel::bounded(MAX_RECORDS);
        let poll_update = Arc::new(PollSet::new());
        let space = Arc::new(Space::default());
        let receiver = PacketRx(rx, poll_update.clone(), space.clone());
        (
            Self {
                data_tx,
                poll_update,
                space,
                receive_timestamp,
                receive_credentials,
            },
            receiver,
        )
    }

    fn writable(&self) -> bool {
        self.data_tx.is_closed() || self.space.writable()
    }
}

pub struct Bind(Channel);

/// A resolved datagram destination. Keep the same queue across registration
/// and retry, even for unconnected sendto and concurrent namespace changes.
pub struct DatagramSender<'a> {
    socket: &'a DgramTransport,
    channel: Channel,
}

impl DatagramSender<'_> {
    /// Reject oversized messages before allocating a staging buffer.
    pub fn check_len(&self, len: usize) -> NetResult {
        if len > MAX_BYTES {
            Err(NetError::MessageTooLong)
        } else {
            Ok(())
        }
    }

    fn reserve(&self, len: usize) -> NetResult<Reservation> {
        if self.channel.data_tx.is_closed() {
            return Err(NetError::BrokenPipe);
        }
        self.channel.space.reserve(len)
    }

    /// Move a kernel staging buffer into the queue only after admission.
    /// WouldBlock leaves both the buffer and ancillary data ready to retry.
    pub fn try_send_staged(
        &self,
        data: &mut Vec<u8>,
        options: &mut SendOptions,
    ) -> NetResult<usize> {
        let reservation = self.reserve(data.len())?;
        self.enqueue(core::mem::take(data), options, reservation)
    }

    fn enqueue(
        &self,
        data: Vec<u8>,
        options: &mut SendOptions,
        reservation: Reservation,
    ) -> NetResult<usize> {
        let len = data.len();
        let mut cmsg = core::mem::take(&mut options.cmsg);
        if self.channel.receive_credentials.load(Ordering::Acquire)
            && let Some(credentials) = options.sender_credentials.clone()
        {
            cmsg.push(Box::new(SocketCmsg::Credentials(credentials)));
        }
        let packet = Packet {
            _reservation: reservation,
            data,
            cmsg,
            sender: self.socket.local_addr.read().clone(),
            received_at: self
                .channel
                .receive_timestamp
                .load(Ordering::Acquire)
                .then(wall_time),
        };
        // One reserved slot per queued, parked or in-flight packet guarantees
        // capacity. Only peer closure can still prevent publication.
        self.channel
            .data_tx
            .try_send(packet)
            .map_err(|_| NetError::BrokenPipe)?;
        unsafe { self.channel.poll_update.wake(IoEvents::IN) };
        Ok(len)
    }
}

impl Pollable for DatagramSender<'_> {
    fn poll(&self) -> IoEvents {
        if self.channel.writable() {
            IoEvents::OUT
        } else {
            IoEvents::empty()
        }
    }

    unsafe fn register_shared(&self, sink: &mut dyn SharedRegistrationSink, events: IoEvents) {
        if events.contains(IoEvents::OUT) {
            unsafe { sink.register_shared(&self.channel.space.writable, IoEvents::OUT) };
        }
    }

    unsafe fn register_exclusive(
        &self,
        sink: &mut dyn ExclusiveRegistrationSink,
        events: IoEvents,
    ) {
        // Writers may need different numbers of bytes. Waking just one large
        // writer could strand a smaller one indefinitely.
        unsafe { self.register_shared(sink.as_shared(), events) };
    }
}

/// Server-side halves handed to a seqpacket listener's `accept`.
struct SeqConnRequest {
    /// Receiver + poll set the accepted socket reads incoming packets from.
    data_rx: PacketRx,
    /// Channel the accepted socket sends packets to the client through.
    connected: Channel,
    /// Client address reported to `accept`.
    addr: UnixSocketAddr,
    /// Client identity used for peer credentials.
    credentials: UnixCredentials,
    /// Timestamp state owned by the accepted server socket.
    receive_timestamp: Arc<AtomicBool>,
    /// Passcred state owned by the accepted server socket.
    receive_credentials: Arc<AtomicBool>,
}

/// Seqpacket listener published in the Unix namespace.
///
/// Seqpacket is connection-oriented like stream but preserves message
/// boundaries like dgram, so `connect`/`accept` exchange packet channels
/// through this queue (mirroring `stream::Bind`), matching Linux where
/// `unix_seqpacket_ops` reuses `unix_stream_connect` / `unix_accept`.
pub struct SeqBind {
    conn_tx: async_channel::Sender<SeqConnRequest>,
    poll_new_conn: Arc<PollSet>,
    listening: Arc<AtomicBool>,
    /// Passcred state inherited by accepted transports.
    receive_credentials: Arc<AtomicBool>,
}
impl SeqBind {
    /// Establish a connection: build a packet channel pair, hand the
    /// server side to the listener, and return the client side.
    fn connect(
        &self,
        addr: UnixSocketAddr,
        credentials: UnixCredentials,
        client_receive_timestamp: Arc<AtomicBool>,
        client_receive_credentials: Arc<AtomicBool>,
    ) -> NetResult<(PacketRx, Channel, Arc<PollSet>)> {
        if !self.listening.load(Ordering::Acquire) {
            return Err(NetError::ConnectionRefused);
        }
        let (to_client, client_rx) =
            Channel::new(client_receive_timestamp, client_receive_credentials);
        let server_receive_timestamp = Arc::new(AtomicBool::new(false));
        let server_receive_credentials = Arc::new(AtomicBool::new(
            self.receive_credentials.load(Ordering::Acquire),
        ));
        let (to_server, server_rx) = Channel::new(
            server_receive_timestamp.clone(),
            server_receive_credentials.clone(),
        );
        self.conn_tx
            .try_send(SeqConnRequest {
                data_rx: server_rx,
                connected: to_client,
                addr,
                credentials,
                receive_timestamp: server_receive_timestamp.clone(),
                receive_credentials: server_receive_credentials.clone(),
            })
            .map_err(|_| NetError::ConnectionRefused)?;
        // The caller wakes accept waiters after publishing the client endpoint
        // and releasing namespace, bind-slot, and transport locks.
        Ok((client_rx, to_server, self.poll_new_conn.clone()))
    }
}

/// Datagram transport for Unix domain sockets.
pub struct DgramTransport {
    pub(super) netns: u64,
    /// Receiver installed when the socket is bound or paired.
    data_rx: RawSpinLock<Option<PacketRx>>,
    /// Direct peer channel for connected datagram sockets.
    connected: RawSpinRwLock<Option<Channel>>,
    /// Address reported as sender on outgoing datagrams.
    local_addr: RawSpinRwLock<UnixSocketAddr>,
    /// Packet held back by a `MSG_PEEK` recv, consumed by the next recv.
    ///
    /// The async channel has no peek primitive, so a peeking receiver pops one
    /// packet, copies it out, and parks it here; the next recv drains this slot
    /// before touching the channel, preserving record boundaries and order.
    peeked: RawSpinLock<Option<Packet>>,
    /// True for `SOCK_SEQPACKET`, which is connection-oriented (bind/listen/
    /// accept/connect) unlike connectionless `SOCK_DGRAM`.
    is_seqpacket: bool,
    /// Connection-request queue installed by a seqpacket listener's bind.
    conn_rx: RawSpinLock<Option<(async_channel::Receiver<SeqConnRequest>, Arc<PollSet>)>>,
    /// True after a bound seqpacket socket enters listening state.
    listening: Arc<AtomicBool>,
    /// Poll set for local state changes.
    poll_state: Arc<PollSet>,
    /// Shared socket options.
    general: GeneralOptions,
    /// Per-receiver `SO_TIMESTAMP` state shared with channels targeting this
    /// socket.
    receive_timestamp: Arc<AtomicBool>,
    /// Per-receiver `SO_PASSCRED` state shared with channels targeting this
    /// socket.
    receive_credentials: Arc<AtomicBool>,
    /// Creator identity used for SO_PEERCRED-style reporting.
    credentials: UnixCredentials,
}
impl DgramTransport {
    pub(super) fn socket_kind(&self) -> u8 {
        if self.is_seqpacket { 5 } else { 2 }
    }
    /// Create a new unconnected `SOCK_DGRAM` transport.
    pub fn new(credentials: impl Into<UnixCredentials>) -> Self {
        Self::new_typed(credentials.into(), 2) // SOCK_DGRAM
    }

    pub(super) fn wake_connected(&self) {
        // Connected peer state is published before waking local pollers.
        unsafe { self.poll_state.wake(IoEvents::IN | IoEvents::OUT) };
    }

    /// Create a new unconnected `SOCK_SEQPACKET` transport.
    ///
    /// SEQPACKET reuses the datagram delivery path (message boundaries), but
    /// reports its own `SO_TYPE` and is connection-oriented at the syscall
    /// layer, matching `net/unix/af_unix.c` `unix_seqpacket_ops`.
    pub fn new_seqpacket(credentials: impl Into<UnixCredentials>) -> Self {
        Self::new_typed(credentials.into(), 5) // SOCK_SEQPACKET
    }

    fn new_typed(credentials: UnixCredentials, socket_type: i32) -> Self {
        DgramTransport {
            data_rx: RawSpinLock::new(None),
            connected: RawSpinRwLock::new(None),
            local_addr: RawSpinRwLock::new(UnixSocketAddr::Unnamed),
            peeked: RawSpinLock::new(None),
            netns: 0,
            is_seqpacket: socket_type == 5,
            conn_rx: RawSpinLock::new(None),
            listening: Arc::new(AtomicBool::new(false)),
            poll_state: Arc::default(),
            general: GeneralOptions::new(socket_type, 1, 0),
            receive_timestamp: Arc::new(AtomicBool::new(false)),
            receive_credentials: Arc::new(AtomicBool::new(false)),
            credentials,
        }
    }

    fn new_connected(
        data_rx: PacketRx,
        connected: Channel,
        credentials: UnixCredentials,
        socket_type: i32,
        receive_timestamp: Arc<AtomicBool>,
        receive_credentials: Arc<AtomicBool>,
    ) -> Self {
        DgramTransport {
            data_rx: RawSpinLock::new(Some(data_rx)),
            connected: RawSpinRwLock::new(Some(connected)),
            local_addr: RawSpinRwLock::new(UnixSocketAddr::Unnamed),
            peeked: RawSpinLock::new(None),
            netns: 0,
            is_seqpacket: socket_type == 5,
            conn_rx: RawSpinLock::new(None),
            listening: Arc::new(AtomicBool::new(false)),
            poll_state: Arc::default(),
            general: GeneralOptions::new(socket_type, 1, 0),
            receive_timestamp,
            receive_credentials,
            credentials,
        }
    }

    /// Create a connected pair of `SOCK_DGRAM` transports.
    pub fn new_pair(credentials: impl Into<UnixCredentials>) -> (Self, Self) {
        Self::new_pair_typed(credentials.into(), 2) // SOCK_DGRAM
    }

    /// Create a connected pair of `SOCK_SEQPACKET` transports.
    pub fn new_pair_seqpacket(credentials: impl Into<UnixCredentials>) -> (Self, Self) {
        Self::new_pair_typed(credentials.into(), 5) // SOCK_SEQPACKET
    }

    fn new_pair_typed(credentials: UnixCredentials, socket_type: i32) -> (Self, Self) {
        let timestamp1 = Arc::new(AtomicBool::new(false));
        let timestamp2 = Arc::new(AtomicBool::new(false));
        let credentials1 = Arc::new(AtomicBool::new(false));
        let credentials2 = Arc::new(AtomicBool::new(false));
        let (tx1, rx1) = Channel::new(timestamp1.clone(), credentials1.clone());
        let (tx2, rx2) = Channel::new(timestamp2.clone(), credentials2.clone());
        (
            Self::new_connected(
                rx1,
                tx2,
                credentials.clone(),
                socket_type,
                timestamp1,
                credentials1,
            ),
            Self::new_connected(rx2, tx1, credentials, socket_type, timestamp2, credentials2),
        )
    }

    pub(super) fn sender(&self, options: &SendOptions) -> NetResult<DatagramSender<'_>> {
        if options.flags.contains(crate::SendFlags::OOB) {
            return Err(NetError::OperationNotSupported);
        }
        let channel = if let Some(addr) = options.to.clone() {
            let addr = addr.into_unix()?;
            with_slot((self.netns, self.socket_kind()), &addr, |slot| {
                slot.dgram
                    .lock()
                    .as_ref()
                    .map(|bind| bind.0.clone())
                    .ok_or(NetError::NotConnected)
            })?
        } else {
            self.connected
                .read()
                .clone()
                .ok_or(NetError::NotConnected)?
        };
        Ok(DatagramSender {
            socket: self,
            channel,
        })
    }
}

impl Configurable for DgramTransport {
    fn get_option_inner(&self, opt: &mut GetSocketOption) -> NetResult<bool> {
        use GetSocketOption as O;

        if self.general.get_option_inner(opt)? {
            return Ok(true);
        }

        match opt {
            O::SendBuffer(size) | O::ReceiveBuffer(size) => **size = MAX_BYTES,
            O::PassCredentials(enabled) => {
                **enabled = self.receive_credentials.load(Ordering::Acquire);
            }
            O::ReceiveTimestamp(enabled) => {
                **enabled = self.receive_timestamp.load(Ordering::Acquire);
            }
            O::PeerCredentials(cred) => {
                // Datagram sockets are stateless and do not have a peer, so we
                // return the credentials of the process that created the
                // socket.
                **cred = self.credentials.clone();
            }
            _ => return Ok(false),
        }
        Ok(true)
    }

    fn set_option_inner(&self, opt: SetSocketOption) -> NetResult<bool> {
        use SetSocketOption as O;

        if self.general.set_option_inner(opt)? {
            return Ok(true);
        }

        match opt {
            O::PassCredentials(enabled) => {
                self.receive_credentials.store(*enabled, Ordering::Release);
            }
            O::ReceiveTimestamp(enabled) => {
                self.receive_timestamp.store(*enabled, Ordering::Release);
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}
impl TransportOps for DgramTransport {
    fn bind(&self, slot: &super::BindSlot, local_addr: &UnixSocketAddr) -> NetResult {
        if self.is_seqpacket {
            // Seqpacket bind installs a connection-request queue (like stream).
            let mut slot = slot.seqpacket.lock();
            if slot.is_some() {
                return Err(NetError::AddrInUse);
            }
            let mut guard = self.conn_rx.lock();
            if guard.is_some() {
                return Err(NetError::InvalidInput);
            }
            let (tx, rx) = async_channel::unbounded();
            let poll = Arc::new(PollSet::new());
            *slot = Some(SeqBind {
                conn_tx: tx,
                poll_new_conn: poll.clone(),
                listening: self.listening.clone(),
                receive_credentials: self.receive_credentials.clone(),
            });
            *guard = Some((rx, poll));
            self.local_addr.write().clone_from(local_addr);
            drop(guard);
            drop(slot);
            unsafe { self.poll_state.wake(IoEvents::IN | IoEvents::OUT) };
            return Ok(());
        }
        let mut slot = slot.dgram.lock();
        if slot.is_some() {
            return Err(NetError::AddrInUse);
        }
        let mut guard = self.data_rx.lock();
        if guard.is_some() {
            return Err(NetError::InvalidInput);
        }
        let (tx, rx) = Channel::new(
            self.receive_timestamp.clone(),
            self.receive_credentials.clone(),
        );
        *slot = Some(Bind(tx));
        *guard = Some(rx);
        self.local_addr.write().clone_from(local_addr);
        drop(guard);
        drop(slot);
        // Datagram bind state is published before waking pollers.
        unsafe { self.poll_state.wake(IoEvents::IN | IoEvents::OUT) };
        Ok(())
    }

    fn listen(&self) -> NetResult {
        if !self.is_seqpacket {
            return Err(NetError::OperationNotSupported);
        }
        if self.conn_rx.lock().is_none() {
            return Err(NetError::InvalidInput);
        }
        self.listening.store(true, Ordering::Release);
        Ok(())
    }

    fn is_listening(&self) -> bool {
        self.is_seqpacket && self.listening.load(Ordering::Acquire)
    }

    fn connect(
        &self,
        slot: &super::BindSlot,
        _local_addr: &UnixSocketAddr,
    ) -> NetResult<Option<Arc<PollSet>>> {
        if self.is_seqpacket {
            // Seqpacket connect performs the stream-style handshake: exchange a
            // packet channel pair with the listener, keep the client half.
            if self.connected.read().is_some() {
                return Err(NetError::AlreadyConnected);
            }
            let client_addr = self.local_addr.read().clone();
            let (client_rx, client_chan, accept_poll) = {
                let slot = slot.seqpacket.lock();
                slot.as_ref().ok_or(NetError::ConnectionRefused)?.connect(
                    client_addr,
                    self.credentials.clone(),
                    self.receive_timestamp.clone(),
                    self.receive_credentials.clone(),
                )?
            };
            *self.data_rx.lock() = Some(client_rx);
            *self.connected.write() = Some(client_chan);
            return Ok(Some(accept_poll));
        }
        if self.connected.read().is_some() {
            return Err(NetError::AlreadyConnected);
        }
        let connected = {
            slot.dgram
                .lock()
                .as_ref()
                .ok_or(NetError::NotConnected)?
                .0
                .clone()
        };
        let mut guard = self.connected.write();
        if guard.is_some() {
            return Err(NetError::AlreadyConnected);
        }
        *guard = Some(connected);
        Ok(None)
    }

    fn try_accept(&self) -> NetResult<(Transport, UnixSocketAddr)> {
        if !self.is_seqpacket {
            // Connectionless SOCK_DGRAM has no accept: Linux net/unix/af_unix.c
            // `unix_dgram_ops.accept = sock_no_accept` returns -EOPNOTSUPP.
            // Must not return WouldBlock, or the accept poll loop hangs forever.
            return Err(NetError::OperationNotSupported);
        }
        if !self.is_listening() {
            return Err(NetError::InvalidInput);
        }
        let Some((rx, _)) = self.conn_rx.lock().clone() else {
            // Not a listening seqpacket socket: accept requires listen(). Linux
            // returns EINVAL for accept on a non-listening socket.
            return Err(NetError::InvalidInput);
        };
        match rx.try_recv() {
            Ok(req) => {
                let transport = DgramTransport::new_connected(
                    req.data_rx,
                    req.connected,
                    req.credentials,
                    5,
                    req.receive_timestamp,
                    req.receive_credentials,
                );
                Ok((Transport::Dgram(transport), req.addr))
            }
            Err(TryRecvError::Empty) => Err(NetError::WouldBlock),
            Err(TryRecvError::Closed) => Err(NetError::ConnectionReset),
        }
    }

    fn try_send(&self, mut src: impl Read + IoBuf, options: &mut SendOptions) -> NetResult<usize> {
        let sender = self.sender(options)?;
        let len = src.remaining();
        let reservation = sender.reserve(len)?;
        let mut message = Vec::new();
        message
            .try_reserve_exact(len)
            .map_err(|_| NetError::NoMemory)?;
        message.resize(len, 0);
        src.read_exact(&mut message)?;
        sender.enqueue(message, options, reservation)
    }

    fn try_recv(&self, mut dst: impl Write, options: &mut RecvOptions) -> NetResult<usize> {
        // Unix datagram/seqpacket sockets do not carry out-of-band data.
        // Linux `unix_dgram_recvmsg` rejects MSG_OOB with EOPNOTSUPP.
        if options.flags.contains(RecvFlags::OOB) {
            return Err(NetError::OperationNotSupported);
        }
        let peek = options.flags.contains(RecvFlags::PEEK);
        // Drain a packet parked by a previous MSG_PEEK before the channel,
        // preserving record order.
        let mut peeked = self.peeked.lock();
        let mut packet = if let Some(p) = peeked.take() {
            p
        } else {
            let mut guard = self.data_rx.lock();
            let Some(PacketRx(rx, ..)) = guard.as_mut() else {
                return Err(NetError::NotConnected);
            };
            match rx.try_recv() {
                Ok(packet) => packet,
                Err(TryRecvError::Empty) => return Err(NetError::WouldBlock),
                Err(TryRecvError::Closed) if self.is_seqpacket => return Ok(0),
                Err(TryRecvError::Closed) => return Err(NetError::WouldBlock),
            }
        };

        let count = match dst.write(&packet.data) {
            Ok(count) => count,
            Err(error) => {
                // Release the parked-packet lock before the packet is dropped:
                // its control messages may hold the last references to files
                // passed with SCM_RIGHTS, and releasing those files can block.
                drop(peeked);
                return Err(error.into());
            }
        };
        let full_len = packet.data.len();
        // Surface truncation in the returned `msg_flags` (MSG_TRUNC).
        if count < full_len
            && let Some(t) = options.truncated.as_mut()
        {
            **t = true;
        }
        if let Some(from) = options.from.as_mut() {
            **from = SocketAddrEx::Unix(packet.sender.clone());
        }
        let receive_timestamp = self.receive_timestamp.load(Ordering::Acquire);
        if receive_timestamp && packet.received_at.is_none() {
            // Linux fills the current time when SO_TIMESTAMP was enabled
            // after this datagram entered the receive queue. Persist the
            // fallback on the packet so MSG_PEEK and the consuming recv
            // observe the same timestamp.
            packet.received_at = Some(wall_time());
        }
        if peek {
            // MSG_PEEK does not consume the record: deliver a duplicate of
            // the ancillary data (SCM_RIGHTS fds are cloned via Arc, sharing
            // the open file description like Linux `unix_peek_fds` /
            // `scm_fp_dup`) and re-park the packet so the next recv delivers
            // the rights again.
            if let Some(dst) = options.cmsg.as_mut() {
                dst.extend(packet.cmsg.iter().map(|c| c.clone_box()));
                if receive_timestamp && let Some(timestamp) = packet.received_at {
                    dst.push(Box::new(SocketCmsg::Timestamp(timestamp)));
                }
            }
            *peeked = Some(packet);
        } else {
            // The record has been consumed: release the parked-packet lock
            // before any leftover control messages are dropped, since they may
            // hold the last references to files passed with SCM_RIGHTS.
            drop(peeked);
            if let Some(dst) = options.cmsg.as_mut() {
                dst.extend(packet.cmsg);
                if receive_timestamp && let Some(timestamp) = packet.received_at {
                    dst.push(Box::new(SocketCmsg::Timestamp(timestamp)));
                }
            }
        }

        Ok(if options.flags.contains(RecvFlags::TRUNCATE) {
            full_len
        } else {
            count
        })
    }
}

impl Pollable for DgramTransport {
    fn poll(&self) -> IoEvents {
        let mut events = IoEvents::empty();
        events.set(
            IoEvents::OUT,
            self.connected.read().as_ref().is_none_or(Channel::writable),
        );
        if let Some(PacketRx(rx, ..)) = self.data_rx.lock().as_ref() {
            events.set(IoEvents::IN, !rx.is_empty());
            if self.is_seqpacket && rx.is_closed() {
                events.insert(IoEvents::IN | IoEvents::RDHUP | IoEvents::HUP);
            }
        }
        // A packet parked by MSG_PEEK is immediately readable.
        if self.peeked.lock().is_some() {
            events.insert(IoEvents::IN);
        }
        // Seqpacket listener: readable when a connection is pending.
        if let Some((rx, _)) = self.conn_rx.lock().as_ref()
            && !rx.is_empty()
        {
            events.insert(IoEvents::IN);
        }
        events
    }

    unsafe fn register_shared(&self, sink: &mut dyn SharedRegistrationSink, events: IoEvents) {
        self.register_poll_sources(events, |poll, interests| unsafe {
            sink.register_shared(poll, interests)
        });
    }

    unsafe fn register_exclusive(
        &self,
        sink: &mut dyn ExclusiveRegistrationSink,
        events: IoEvents,
    ) {
        self.register_poll_sources(events, |poll, interests| unsafe {
            sink.register_exclusive(poll, interests)
        });
    }
}

impl DgramTransport {
    fn register_poll_sources(
        &self,
        events: IoEvents,
        mut register: impl FnMut(&PollSet, IoEvents),
    ) {
        if events.contains(IoEvents::OUT) {
            if let Some(peer) = self.connected.read().as_ref() {
                register(&peer.space.writable, IoEvents::OUT);
            } else {
                register(&self.poll_state, IoEvents::OUT);
            }
        }
        let receive_events = if self.is_seqpacket {
            IoEvents::IN | IoEvents::RDHUP | IoEvents::HUP
        } else {
            IoEvents::IN
        };
        let interests = events & receive_events;
        if interests.is_empty() {
            return;
        }
        if let Some(PacketRx(_, poll, _)) = self.data_rx.lock().as_ref() {
            register(poll, interests);
        }
        // Seqpacket listener waits for incoming connections.
        if events.contains(IoEvents::IN)
            && let Some((_, poll)) = self.conn_rx.lock().as_ref()
        {
            register(poll, IoEvents::IN);
        }
    }
}

impl Drop for DgramTransport {
    fn drop(&mut self) {
        // The write lock is released before `chan` is dropped below: dropping
        // the channel releases any queued datagrams, which may hold the last
        // references to files passed with SCM_RIGHTS, and releasing those files
        // can block.
        let chan = self.connected.write().take();
        if let Some(chan) = chan {
            let peer_poll = chan.poll_update.clone();

            // Publish channel closure before a woken reader can retry. On SMP,
            // waking first lets the reader observe `Empty`, park again, and
            // miss the sender's subsequent terminal drop forever.
            drop(chan);
            if self.is_seqpacket {
                // Only connection-oriented sockets publish peer shutdown.
                unsafe { peer_poll.wake_all(IoEvents::IN | IoEvents::RDHUP | IoEvents::HUP) };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::task::Wake;
    use core::{
        sync::atomic::{AtomicBool, Ordering},
        task::Waker,
    };

    use axpoll::{PollRegistrar, SharedObserver};

    use super::*;
    use crate::unix::BindSlot;

    #[derive(Default)]
    struct WriteWake(AtomicBool);

    impl Wake for WriteWake {
        fn wake(self: Arc<Self>) {
            self.0.store(true, Ordering::Release);
        }
    }

    #[test]
    fn full_queue_preserves_staging_rights_and_peek_until_consumed() {
        for (sender, receiver) in [
            DgramTransport::new_pair(1),
            DgramTransport::new_pair_seqpacket(1),
        ] {
            for _ in 0..MAX_RECORDS {
                sender
                    .try_send(&b"x"[..], &mut SendOptions::default())
                    .unwrap();
            }
            assert!(!sender.poll().contains(IoEvents::OUT));
            let mut opts = SendOptions::default();
            opts.cmsg.push(Box::new(SocketCmsg::Credentials(1.into())));
            let target = sender.sender(&opts).unwrap();
            let mut staging = b"payload".to_vec();
            let wake = Arc::new(WriteWake::default());
            let waker = Waker::from(wake.clone());
            let mut registrar = PollRegistrar::<axpoll::ExclusiveConsumer>::new(&waker);
            // SAFETY: the registrar is dropped before the target and waker.
            unsafe { target.register_exclusive(&mut registrar, IoEvents::OUT) };
            assert!(matches!(
                target.try_send_staged(&mut staging, &mut opts),
                Err(NetError::WouldBlock)
            ));
            assert_eq!(staging, b"payload");
            assert_eq!(opts.cmsg.len(), 1);
            let mut buf = [0; 7];
            receiver
                .try_recv(
                    &mut buf[..],
                    &mut RecvOptions {
                        flags: RecvFlags::PEEK,
                        ..Default::default()
                    },
                )
                .unwrap();
            assert!(!wake.0.load(Ordering::Acquire));
            assert!(!sender.poll().contains(IoEvents::OUT));
            receiver
                .try_recv(&mut buf[..], &mut RecvOptions::default())
                .unwrap();
            assert!(wake.0.load(Ordering::Acquire));
            assert!(sender.poll().contains(IoEvents::OUT));
            assert_eq!(target.try_send_staged(&mut staging, &mut opts).unwrap(), 7);
            for _ in 1..MAX_RECORDS {
                receiver
                    .try_recv(&mut buf[..], &mut RecvOptions::default())
                    .unwrap();
            }
            let mut cmsg = Vec::new();
            receiver
                .try_recv(
                    &mut buf[..],
                    &mut RecvOptions {
                        cmsg: Some(&mut cmsg),
                        ..Default::default()
                    },
                )
                .unwrap();
            assert_eq!(buf, *b"payload");
            assert_eq!(cmsg.len(), 1);
        }
    }

    #[test]
    fn bound_peers_share_byte_budget_and_close_wakes_blocked_writers() {
        let slot = BindSlot::default();
        let server = DgramTransport::new(1);
        server.bind(&slot, &UnixSocketAddr::Unnamed).unwrap();
        let a = DgramTransport::new(2);
        let b = DgramTransport::new(3);
        a.connect(&slot, &UnixSocketAddr::Unnamed).unwrap();
        b.connect(&slot, &UnixSocketAddr::Unnamed).unwrap();
        let data = alloc::vec![0u8; MAX_BYTES + 1];
        let mut opts = SendOptions::default();
        assert!(matches!(
            a.try_send(&data[..], &mut opts),
            Err(NetError::MessageTooLong)
        ));
        a.try_send(&data[..MAX_BYTES], &mut opts).unwrap();
        let mut source = &b"x"[..];
        assert!(matches!(
            b.try_send(&mut source, &mut opts),
            Err(NetError::WouldBlock)
        ));
        assert_eq!(source, b"x");
        let wake = Arc::new(WriteWake::default());
        let waker = Waker::from(wake.clone());
        let mut registrar = PollRegistrar::<SharedObserver>::new(&waker);
        // SAFETY: the observer owns its wake state and outlives registration.
        unsafe { b.register_shared(&mut registrar, IoEvents::OUT) };
        drop(server);
        assert!(wake.0.load(Ordering::Acquire));
        assert!(matches!(
            b.try_send(source, &mut opts),
            Err(NetError::BrokenPipe)
        ));
    }

    #[test]
    fn empty_datagrams_consume_slots_and_release_on_truncating_receive() {
        let (sender, receiver) = DgramTransport::new_pair(1);
        let mut opts = SendOptions::default();
        sender.try_send(&b"long"[..], &mut opts).unwrap();
        for _ in 1..MAX_RECORDS {
            sender.try_send(&b""[..], &mut opts).unwrap();
        }
        assert!(matches!(
            sender.try_send(&b""[..], &mut opts),
            Err(NetError::WouldBlock)
        ));
        receiver
            .try_recv(&mut [0u8; 1][..], &mut RecvOptions::default())
            .unwrap();
        sender.try_send(&b""[..], &mut opts).unwrap();
    }

    struct PeerCloseProbe {
        receiver: async_channel::Receiver<Packet>,
        saw_closed_channel: AtomicBool,
    }

    impl Wake for PeerCloseProbe {
        fn wake(self: Arc<Self>) {
            self.saw_closed_channel
                .store(self.receiver.is_closed(), Ordering::Release);
        }
    }

    #[test]
    fn datagram_connect_does_not_lock_a_mutex_with_preemption_disabled() {
        let slot = BindSlot::default();
        let server = DgramTransport::new(1);
        server.bind(&slot, &UnixSocketAddr::Unnamed).unwrap();

        let client = DgramTransport::new(2);
        client.connect(&slot, &UnixSocketAddr::Unnamed).unwrap();
    }

    #[test]
    fn peer_channel_is_closed_before_reader_is_notified() {
        let (closing, receiver) = DgramTransport::new_pair_seqpacket(1);
        let receiver = Arc::new(receiver);
        let channel_rx = receiver.data_rx.lock().as_ref().unwrap().0.clone();
        let probe = Arc::new(PeerCloseProbe {
            receiver: channel_rx,
            saw_closed_channel: AtomicBool::new(false),
        });
        let waker = Waker::from(probe.clone());
        let mut registrar = PollRegistrar::<SharedObserver>::new(&waker);
        // SAFETY: this task-context observer remains registered until after
        // peer close; its owned channel probe does not borrow the transport.
        unsafe { receiver.register_shared(&mut registrar, IoEvents::IN) };
        drop(closing);

        assert!(probe.saw_closed_channel.load(Ordering::Acquire));
        assert!(receiver.poll().contains(IoEvents::IN));
    }

    #[test]
    fn datagram_peer_close_is_not_readable_eof() {
        let (closing, receiver) = DgramTransport::new_pair(1);
        drop(closing);

        assert!(
            !receiver
                .poll()
                .intersects(IoEvents::IN | IoEvents::RDHUP | IoEvents::HUP)
        );
    }

    #[test]
    fn seqpacket_close_wakes_terminal_only_waiters() {
        for interest in [IoEvents::RDHUP, IoEvents::HUP] {
            let (closing, receiver) = DgramTransport::new_pair_seqpacket(1);
            let probe = Arc::new(PeerCloseProbe {
                receiver: receiver.data_rx.lock().as_ref().unwrap().0.clone(),
                saw_closed_channel: AtomicBool::new(false),
            });
            let waker = Waker::from(probe.clone());
            let mut registrar = PollRegistrar::<SharedObserver>::new(&waker);
            // SAFETY: the local registrar owns cancellation and is dropped
            // before the receiver; notification only inspects the channel.
            unsafe { receiver.register_shared(&mut registrar, interest) };
            drop(closing);

            assert!(
                probe.saw_closed_channel.load(Ordering::Acquire),
                "{interest:?}"
            );
            for _ in 0..2 {
                assert!(
                    receiver
                        .poll()
                        .contains(IoEvents::IN | IoEvents::RDHUP | IoEvents::HUP)
                );
            }
        }
    }
}

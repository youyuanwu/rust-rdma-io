//! RDMA Connection Manager (rdma_cm).
//!
//! Provides TCP-like connection semantics over RDMA. This is the primary
//! way to use iWARP (siw) and the recommended approach for RoCE.

use std::net::SocketAddr;
use std::os::fd::{AsFd, BorrowedFd, RawFd};
use std::ptr::NonNull;
use std::sync::Arc;

use rdma_io_sys::*;

use crate::Result;
use crate::cq::CompletionQueue;
use crate::device::{Context, ContextAnchor};
use crate::error::{from_ptr, from_ret_errno};
use crate::pd::ProtectionDomain;
use crate::qp::{QpHandle, QpId, QpInitAttr};

/// Port space for CM connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortSpace {
    /// Connection-oriented RDMA using the TCP port space, not a kernel TCP stream.
    Tcp,
    /// Datagram communication using the UDP port space.
    Udp,
    /// Native InfiniBand port space.
    Ib,
    /// IP over InfiniBand port space.
    Ipoib,
}

impl PortSpace {
    fn as_raw(self) -> u32 {
        match self {
            Self::Tcp => RDMA_PS_TCP,
            Self::Udp => RDMA_PS_UDP,
            Self::Ib => RDMA_PS_IB,
            Self::Ipoib => RDMA_PS_IPOIB,
        }
    }
}

/// CM event types.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmEventType {
    /// The source and destination addresses have been resolved.
    AddrResolved,
    /// The connection manager could not resolve the addresses.
    AddrError,
    /// A route to the destination is available.
    RouteResolved,
    /// Route resolution failed.
    RouteError,
    /// A listener received a new connection request.
    ConnectRequest,
    /// The peer responded to a connection request requiring local completion.
    ConnectResponse,
    /// The connection attempt failed.
    ConnectError,
    /// The remote endpoint could not be reached.
    Unreachable,
    /// The remote endpoint rejected the connection request.
    Rejected,
    /// The connection handshake completed.
    Established,
    /// The connection manager reported a disconnect.
    Disconnected,
    /// The device associated with the CM identifier is being removed.
    DeviceRemoval,
    /// The multicast group join completed.
    MulticastJoin,
    /// The multicast group operation failed.
    MulticastError,
    /// The network address associated with the bound device changed.
    AddrChange,
    /// The queue pair has left its time-wait state.
    TimewaitExit,
    /// Native event number not recognized by this crate.
    Unknown(u32),
}

impl CmEventType {
    fn from_raw(v: u32) -> Self {
        match v {
            RDMA_CM_EVENT_ADDR_RESOLVED => Self::AddrResolved,
            RDMA_CM_EVENT_ADDR_ERROR => Self::AddrError,
            RDMA_CM_EVENT_ROUTE_RESOLVED => Self::RouteResolved,
            RDMA_CM_EVENT_ROUTE_ERROR => Self::RouteError,
            RDMA_CM_EVENT_CONNECT_REQUEST => Self::ConnectRequest,
            RDMA_CM_EVENT_CONNECT_RESPONSE => Self::ConnectResponse,
            RDMA_CM_EVENT_CONNECT_ERROR => Self::ConnectError,
            RDMA_CM_EVENT_UNREACHABLE => Self::Unreachable,
            RDMA_CM_EVENT_REJECTED => Self::Rejected,
            RDMA_CM_EVENT_ESTABLISHED => Self::Established,
            RDMA_CM_EVENT_DISCONNECTED => Self::Disconnected,
            RDMA_CM_EVENT_DEVICE_REMOVAL => Self::DeviceRemoval,
            RDMA_CM_EVENT_MULTICAST_JOIN => Self::MulticastJoin,
            RDMA_CM_EVENT_MULTICAST_ERROR => Self::MulticastError,
            RDMA_CM_EVENT_ADDR_CHANGE => Self::AddrChange,
            RDMA_CM_EVENT_TIMEWAIT_EXIT => Self::TimewaitExit,
            other => Self::Unknown(other),
        }
    }
}

/// Connection parameters for `connect` / `accept`.
#[derive(Debug, Clone)]
pub struct ConnParam {
    /// Responder resources (max incoming RDMA read/atomic).
    pub responder_resources: u8,
    /// Initiator depth (max outstanding RDMA read/atomic).
    pub initiator_depth: u8,
    /// Retry count.
    pub retry_count: u8,
    /// RNR retry count (7 = infinite).
    pub rnr_retry_count: u8,
}

impl Default for ConnParam {
    fn default() -> Self {
        Self {
            responder_resources: 1,
            initiator_depth: 1,
            retry_count: 7,
            rnr_retry_count: 7,
        }
    }
}

impl ConnParam {
    fn to_raw(&self) -> rdma_conn_param {
        rdma_conn_param {
            responder_resources: self.responder_resources,
            initiator_depth: self.initiator_depth,
            retry_count: self.retry_count,
            rnr_retry_count: self.rnr_retry_count,
            ..Default::default()
        }
    }
}

/// Owned RC connection parameters. Private data is opaque and may include
/// transport padding on receipt. The transport can impose a limit below 255 bytes.
#[derive(Clone, Default)]
pub struct CmHandshake {
    /// Resource depths and retry limits carried by the RC handshake.
    pub params: ConnParam,
    /// Flow-control flag exchanged through the connection manager.
    pub flow_control: bool,
    /// Application bytes copied from or supplied to the CM event.
    pub private_data: Vec<u8>,
}

impl CmHandshake {
    /// # Safety
    /// Non-null private data must remain readable and unchanged for
    /// `raw.private_data_len` bytes until this copy completes.
    unsafe fn from_raw(raw: &rdma_conn_param) -> Result<Self> {
        let private_data = if raw.private_data_len == 0 {
            Vec::new()
        } else {
            if raw.private_data.is_null() {
                return Err(crate::Error::ConnectionFault("missing CM private data"));
            }
            // SAFETY: The caller guarantees the non-null range for this copy.
            unsafe {
                std::slice::from_raw_parts(raw.private_data.cast(), raw.private_data_len.into())
            }
            .to_vec()
        };
        Ok(Self {
            params: ConnParam {
                responder_resources: raw.responder_resources,
                initiator_depth: raw.initiator_depth,
                retry_count: raw.retry_count,
                rnr_retry_count: raw.rnr_retry_count,
            },
            flow_control: raw.flow_control != 0,
            private_data,
        })
    }

    fn to_raw(&self) -> Result<rdma_conn_param> {
        let mut raw = self.params.to_raw();
        raw.flow_control = u8::from(self.flow_control);
        raw.private_data_len = u8::try_from(self.private_data.len())
            .map_err(|_| crate::Error::InvalidArg("CM private data exceeds 255 bytes".into()))?;
        if !self.private_data.is_empty() {
            raw.private_data = self.private_data.as_ptr().cast();
        }
        Ok(raw)
    }
}

/// An rdma_cm event channel.
///
/// Used to receive CM events (address resolved, connected, etc.).
pub struct EventChannel {
    inner: *mut rdma_event_channel,
}

// Safety: The event channel fd is process-global; get_event serialized by caller.
unsafe impl Send for EventChannel {}
unsafe impl Sync for EventChannel {}

impl Drop for EventChannel {
    fn drop(&mut self) {
        unsafe { rdma_destroy_event_channel(self.inner) };
    }
}

impl AsFd for EventChannel {
    fn as_fd(&self) -> BorrowedFd<'_> {
        // SAFETY: The channel owns its descriptor until destruction.
        unsafe { BorrowedFd::borrow_raw(self.fd()) }
    }
}

impl EventChannel {
    /// Create a new event channel.
    pub fn new() -> Result<Self> {
        let ch = from_ptr(unsafe { rdma_create_event_channel() })?;
        Ok(Self { inner: ch })
    }

    /// Block until the next CM event arrives.
    pub fn get_event(&self) -> Result<CmEvent> {
        let mut event: *mut rdma_cm_event = std::ptr::null_mut();
        from_ret_errno(unsafe { rdma_get_cm_event(self.inner, &mut event) })?;
        Ok(CmEvent { inner: event })
    }

    /// Non-blocking get_event. Returns `Error::WouldBlock` if no event is pending.
    pub fn try_get_event(&self) -> Result<CmEvent> {
        let mut event: *mut rdma_cm_event = std::ptr::null_mut();
        let ret = unsafe { rdma_get_cm_event(self.inner, &mut event) };
        if ret != 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::WouldBlock {
                return Err(crate::Error::WouldBlock);
            }
            return Err(crate::Error::Verbs(e));
        }
        Ok(CmEvent { inner: event })
    }

    /// Raw file descriptor for async reactor registration.
    pub fn fd(&self) -> RawFd {
        unsafe { (*self.inner).fd }
    }

    /// Set the event channel fd to non-blocking mode.
    pub fn set_nonblocking(&self) -> Result<()> {
        let fd = self.fd();
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 {
            return Err(crate::Error::Verbs(std::io::Error::last_os_error()));
        }
        let ret = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };
        if ret < 0 {
            return Err(crate::Error::Verbs(std::io::Error::last_os_error()));
        }
        Ok(())
    }

    /// Raw pointer.
    pub fn as_raw(&self) -> *mut rdma_event_channel {
        self.inner
    }
}

/// Owned RC notification, independent of the acknowledged native event.
pub enum RcEvent {
    /// The CM identifier has resolved its local and remote addresses.
    AddrResolved,
    /// The CM identifier has resolved a path to the peer.
    RouteResolved,
    /// The acceptor owns this child ID and the peer's request data.
    ConnectRequest {
        /// New connection identifier to accept or reject independently of the listener.
        child: CmId,
        /// Parameters and private data supplied by the requesting peer.
        handshake: CmHandshake,
    },
    /// The RC connection is ready for traffic.
    Established {
        /// Connection parameters and private data from the establishment event.
        handshake: CmHandshake,
    },
    /// The connection has disconnected.
    Disconnected,
    /// The RDMA device is being removed.
    DeviceRemoval {
        /// Native status reported with the device removal event.
        status: i32,
    },
    /// An unsuccessful or unsupported event, preserving its native status.
    Failed {
        /// Original connection manager event type.
        kind: CmEventType,
        /// Unmodified status from the native event.
        status: i32,
    },
}

impl RcEvent {
    pub(crate) fn details(&self) -> (CmEventType, i32) {
        match self {
            Self::AddrResolved => (CmEventType::AddrResolved, 0),
            Self::RouteResolved => (CmEventType::RouteResolved, 0),
            Self::ConnectRequest { .. } => (CmEventType::ConnectRequest, 0),
            Self::Established { .. } => (CmEventType::Established, 0),
            Self::Disconnected => (CmEventType::Disconnected, 0),
            Self::DeviceRemoval { status } => (CmEventType::DeviceRemoval, *status),
            Self::Failed { kind, status } => (*kind, *status),
        }
    }
}

/// A CM event received from an [`EventChannel`].
///
/// **Must be acknowledged** via [`ack`](CmEvent::ack) (consumed on ack).
pub struct CmEvent {
    inner: *mut rdma_cm_event,
}

// Safety: CM events are tied to a channel; single-threaded access pattern.
unsafe impl Send for CmEvent {}

impl CmEvent {
    /// The event type.
    pub fn event_type(&self) -> CmEventType {
        CmEventType::from_raw(unsafe { (*self.inner).event })
    }

    /// Status code (0 = success for most events).
    pub fn status(&self) -> i32 {
        unsafe { (*self.inner).status }
    }

    /// For `ConnectRequest` events, the CM ID of the new incoming connection.
    ///
    /// The returned `CmId` is **not** owned — it must be accepted or rejected.
    /// The caller takes ownership after `accept`.
    pub fn cm_id_raw(&self) -> *mut rdma_cm_id {
        unsafe { (*self.inner).id }
    }

    /// The listener CM ID associated with this event, if any.
    pub fn listen_id_raw(&self) -> *mut rdma_cm_id {
        unsafe { (*self.inner).listen_id }
    }

    /// Consume an event from the owner's private RC channel. Only the
    /// exclusive channel reader may take ownership of an incoming child.
    pub(crate) fn into_rc_event(self, owner: &CmId) -> Result<RcEvent> {
        let kind = self.event_type();
        let status = self.status();
        let id = self.cm_id_raw();
        let request = kind == CmEventType::ConnectRequest;
        let matches = if request {
            self.listen_id_raw() == owner.as_raw() && !id.is_null() && id != owner.as_raw()
        } else {
            id == owner.as_raw()
        };
        if !matches {
            self.ack_checked()?;
            return Err(crate::Error::ConnectionFault(
                "unexpected ID on private CM channel",
            ));
        }
        if request {
            let handshake = (status == 0).then(|| self.rc_handshake());
            self.ack_checked()?;
            // SAFETY: This sole reader owns the distinct child after ack,
            // including when the request failed or its data was malformed.
            let child = unsafe { CmId::from_raw(id, true) };
            return match handshake {
                Some(result) => {
                    result.map(|handshake| RcEvent::ConnectRequest { child, handshake })
                }
                None => Ok(RcEvent::Failed { kind, status }),
            };
        }
        let result = match (kind, status) {
            (CmEventType::AddrResolved, 0) => Ok(RcEvent::AddrResolved),
            (CmEventType::RouteResolved, 0) => Ok(RcEvent::RouteResolved),
            (CmEventType::Established, 0) => self
                .rc_handshake()
                .map(|handshake| RcEvent::Established { handshake }),
            (CmEventType::Disconnected, 0) => Ok(RcEvent::Disconnected),
            (CmEventType::DeviceRemoval, _) => Ok(RcEvent::DeviceRemoval { status }),
            _ => Ok(RcEvent::Failed { kind, status }),
        };
        self.ack_checked()?;
        result
    }

    fn rc_handshake(&self) -> Result<CmHandshake> {
        let id = self.cm_id_raw();
        if !matches!(
            self.event_type(),
            CmEventType::ConnectRequest | CmEventType::Established
        ) || self.status() != 0
            || id.is_null()
            // SAFETY: An unacknowledged connection event keeps its ID live.
            || unsafe { (*id).qp_type } != IBV_QPT_RC
        {
            return Err(crate::Error::ConnectionFault(
                "expected an RC handshake event",
            ));
        }
        // SAFETY: These RC events use the conn arm and own the private
        // data until acknowledgement, which consumes this event.
        unsafe { CmHandshake::from_raw(&(*self.inner).param.conn) }
    }

    /// Acknowledge and consume this event, preserving acknowledgement errors.
    fn ack_checked(mut self) -> Result<()> {
        let event = std::mem::replace(&mut self.inner, std::ptr::null_mut());
        let ret = unsafe { rdma_ack_cm_event(event) };
        from_ret_errno(ret)
    }

    /// Acknowledge and consume this event. Must be called for every event.
    pub fn ack(self) {
        if let Err(error) = self.ack_checked() {
            tracing::error!("rdma_ack_cm_event failed: {error}");
        }
    }
}

impl Drop for CmEvent {
    fn drop(&mut self) {
        if self.inner.is_null() {
            return;
        }
        // If not ack'd, ack now to avoid leaking the event.
        let event = self.inner;
        let ret = unsafe { rdma_ack_cm_event(event) };
        self.inner = std::ptr::null_mut();
        if ret != 0 {
            tracing::error!(
                "rdma_ack_cm_event failed: {}",
                std::io::Error::last_os_error()
            );
        }
    }
}

/// An RDMA CM identifier — the core handle for connection management.
///
/// Wraps `rdma_cm_id*`. Use for both client (active) and server (passive) sides.
pub struct CmId {
    pub(crate) inner: *mut rdma_cm_id,
    /// Whether this CmId owns the underlying rdma_cm_id (should call rdma_destroy_id).
    owned: bool,
}

// Safety: rdma_cm_id operations are serialized by the caller.
unsafe impl Send for CmId {}
unsafe impl Sync for CmId {}

impl Drop for CmId {
    fn drop(&mut self) {
        if let Err(error) = self.destroy_once() {
            tracing::error!("rdma_destroy_id failed: {error}");
        }
    }
}

impl CmId {
    fn destroy_once(&mut self) -> Result<()> {
        if !self.owned {
            return Ok(());
        }
        let ret = unsafe { rdma_destroy_id(self.inner) };
        from_ret_errno(ret)?;
        self.owned = false;
        Ok(())
    }

    /// Create a new CM ID on the given event channel.
    pub fn new(channel: &EventChannel, port_space: PortSpace) -> Result<Self> {
        let mut id: *mut rdma_cm_id = std::ptr::null_mut();
        from_ret_errno(unsafe {
            rdma_create_id(
                channel.inner,
                &mut id,
                std::ptr::null_mut(),
                port_space.as_raw(),
            )
        })?;
        Ok(Self {
            inner: id,
            owned: true,
        })
    }

    /// Wrap a raw `rdma_cm_id` pointer (e.g. from a connect request event).
    ///
    /// # Safety
    /// The caller must ensure the pointer is valid and that ownership semantics
    /// are correctly handled.
    pub unsafe fn from_raw(id: *mut rdma_cm_id, owned: bool) -> Self {
        Self { inner: id, owned }
    }

    /// Resolve the destination address.
    pub fn resolve_addr(
        &self,
        src: Option<&SocketAddr>,
        dst: &SocketAddr,
        timeout_ms: i32,
    ) -> Result<()> {
        let (src_ptr, dst_sa) = sockaddr_args(src, dst);
        from_ret_errno(unsafe {
            rdma_resolve_addr(self.inner, src_ptr, dst_sa.as_ptr() as *mut _, timeout_ms)
        })
    }

    /// Resolve the route to the destination.
    pub fn resolve_route(&self, timeout_ms: i32) -> Result<()> {
        from_ret_errno(unsafe { rdma_resolve_route(self.inner, timeout_ms) })
    }

    /// Bind to a local address and start listening.
    pub fn listen(&self, addr: &SocketAddr, backlog: i32) -> Result<()> {
        let sa = to_sockaddr_storage(addr);
        from_ret_errno(unsafe { rdma_bind_addr(self.inner, sa.as_ptr() as *mut _) })?;
        from_ret_errno(unsafe { rdma_listen(self.inner, backlog) })
    }

    /// Create a QP on this CM ID, returning an owned [`CmQueuePair`].
    ///
    /// When send_cq/recv_cq are None, rdma_cm creates internal CQs.
    pub fn create_qp(
        &self,
        pd: &Arc<ProtectionDomain>,
        init_attr: &QpInitAttr,
    ) -> Result<CmQueuePair> {
        self.create_qp_with_cq(pd, init_attr, None, None)
    }

    /// Create a QP on this CM ID with explicit CQs, returning an owned [`CmQueuePair`].
    ///
    /// Use this when you need to control CQ creation (e.g., for completion
    /// channel notification). Pass `None` to let rdma_cm create internal CQs.
    pub fn create_qp_with_cq(
        &self,
        pd: &Arc<ProtectionDomain>,
        init_attr: &QpInitAttr,
        send_cq: Option<&Arc<CompletionQueue>>,
        recv_cq: Option<&Arc<CompletionQueue>>,
    ) -> Result<CmQueuePair> {
        pd.check_qp_creation()?;
        let mut raw_attr = init_attr.to_raw(send_cq.map(Arc::as_ref), recv_cq.map(Arc::as_ref));
        from_ret_errno(unsafe { rdma_create_qp(self.inner, pd.inner, &mut raw_attr) })?;
        Ok(CmQueuePair {
            // SAFETY: CmQueuePair retains the created QP until rdma_destroy_qp.
            qp: unsafe { QpHandle::new(self.qp_raw()) },
            cm_id_raw: Some(
                NonNull::new(self.inner).expect("rdma_create_qp requires a non-null CM ID"),
            ),
            _pd: Arc::clone(pd),
            _send_cq: send_cq.map(Arc::clone),
            _recv_cq: recv_cq.map(Arc::clone),
        })
    }

    /// Connect to a remote peer (client side).
    pub fn connect(&self, param: &ConnParam) -> Result<()> {
        self.connect_with(&CmHandshake {
            params: param.clone(),
            ..Default::default()
        })
    }

    /// Accept an incoming connection (server side).
    pub fn accept(&self, param: &ConnParam) -> Result<()> {
        self.accept_with(&CmHandshake {
            params: param.clone(),
            ..Default::default()
        })
    }

    pub(crate) fn connect_with(&self, handshake: &CmHandshake) -> Result<()> {
        let mut raw = handshake.to_raw()?;
        // SAFETY: librdmacm copies the borrowed private data during the call.
        from_ret_errno(unsafe { rdma_connect(self.inner, &mut raw) })
    }

    pub(crate) fn accept_with(&self, handshake: &CmHandshake) -> Result<()> {
        let mut raw = handshake.to_raw()?;
        // SAFETY: librdmacm copies the borrowed private data during the call.
        from_ret_errno(unsafe { rdma_accept(self.inner, &mut raw) })
    }

    /// Reject an incoming connection request with optional private data.
    pub fn reject(&self, private_data: &[u8]) -> Result<()> {
        let len = u8::try_from(private_data.len()).map_err(|_| {
            crate::Error::InvalidArg("reject private data exceeds 255 bytes".into())
        })?;
        let data = if private_data.is_empty() {
            std::ptr::null()
        } else {
            private_data.as_ptr().cast()
        };
        from_ret_errno(unsafe { rdma_reject(self.inner, data, len) })
    }

    /// Disconnect from the remote peer.
    pub fn disconnect(&self) -> Result<()> {
        from_ret_errno(unsafe { rdma_disconnect(self.inner) })
    }

    pub(crate) fn rts_read_depth(&self) -> Result<(i32, u8)> {
        let mut attr = ibv_qp_attr {
            qp_state: IBV_QPS_RTS,
            ..Default::default()
        };
        let mut mask = 0;
        // SAFETY: CM progress serializes the established ID with disconnect.
        from_ret_errno(unsafe { rdma_init_qp_attr(self.inner, &mut attr, &mut mask) })?;
        Ok((mask, attr.max_rd_atomic))
    }

    /// Get the QP number (if a QP has been created on this CM ID).
    pub fn qp_num(&self) -> Option<u32> {
        let qp = unsafe { (*self.inner).qp };
        if qp.is_null() {
            None
        } else {
            Some(unsafe { (*qp).qp_num })
        }
    }

    /// Get the raw QP pointer (if a QP has been created on this CM ID).
    pub fn qp_raw(&self) -> *mut ibv_qp {
        unsafe { (*self.inner).qp }
    }

    /// Get the ibverbs context associated with this CM ID (set after addr resolution).
    ///
    /// Returns `None` if the address hasn't been resolved yet.
    pub fn verbs_context(&self) -> Option<Arc<Context>> {
        let ctx = unsafe { (*self.inner).verbs };
        if ctx.is_null() {
            None
        } else {
            // rdma_cm owns this context — don't close on drop
            Some(Arc::new(unsafe { Context::from_raw(ctx, false) }))
        }
    }

    /// Whether this CM ID is associated with the exact supplied verbs context.
    pub fn uses_context(&self, context: &Context) -> bool {
        unsafe { (*self.inner).verbs == context.as_raw() }
    }

    /// Require exact raw-context identity before creating context-bound resources.
    pub fn require_context(&self, context: &Context) -> Result<()> {
        if self.uses_context(context) {
            Ok(())
        } else {
            Err(crate::Error::InvalidArg(format!(
                "CM route context does not match pinned context for device {}",
                context.device_name().unwrap_or("<unknown>")
            )))
        }
    }

    /// Kernel device name selected for this CM ID, if address resolution has run.
    pub fn device_name(&self) -> Option<&str> {
        let context = unsafe { (*self.inner).verbs };
        if context.is_null() {
            return None;
        }
        let device = unsafe { (*context).device };
        if device.is_null() {
            return None;
        }
        let name = unsafe { ibv_get_device_name(device) };
        if name.is_null() {
            None
        } else {
            unsafe { std::ffi::CStr::from_ptr(name.cast()) }
                .to_str()
                .ok()
        }
    }

    /// Allocate a PD from this CM ID's verbs context.
    ///
    /// Convenience for `ProtectionDomain::new(cm_id.verbs_context())`.
    pub fn alloc_pd(&self) -> Result<Arc<ProtectionDomain>> {
        let ctx = self.verbs_context().ok_or(crate::Error::InvalidArg(
            "CM ID has no verbs context (resolve_addr first)".into(),
        ))?;
        ProtectionDomain::new(ctx)
    }

    /// Raw pointer.
    pub fn as_raw(&self) -> *mut rdma_cm_id {
        self.inner
    }

    /// Migrate this CM ID to a different event channel.
    ///
    /// After migration, events for this CM ID will be reported on the new channel.
    /// This is typically used after `accept()` to give the accepted connection
    /// its own event channel, independent of the listener.
    pub fn migrate(&self, new_channel: &EventChannel) -> Result<()> {
        from_ret_errno(unsafe { rdma_migrate_id(self.inner, new_channel.as_raw()) })
    }

    /// Get the peer's socket address (remote end of the connection).
    ///
    /// Returns `None` if the address is not available (e.g., not yet connected).
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        // rdma_get_peer_addr is an inline function: &id->route.addr.dst_addr
        let sa = unsafe { &(*self.inner).route.addr.__bindgen_anon_2.dst_addr };
        unsafe { sockaddr_to_std(sa as *const _ as *const _) }
    }

    /// Get the local socket address.
    ///
    /// Returns `None` if the address is not available.
    pub fn local_addr(&self) -> Option<SocketAddr> {
        // rdma_get_local_addr is an inline function: &id->route.addr.src_addr
        let sa = unsafe { &(*self.inner).route.addr.__bindgen_anon_1.src_addr };
        unsafe { sockaddr_to_std(sa as *const _ as *const _) }
    }
}

// ---------------------------------------------------------------------------
// CmQueuePair — safe wrapper for CM-managed QPs
// ---------------------------------------------------------------------------

/// A Queue Pair created via `rdma_create_qp` on a [`CmId`].
///
/// Owns the QP lifecycle. [`Drop`] calls `rdma_destroy_qp`.
/// Captures `Arc` references to PD and CQs to prevent premature destruction
/// of resources the QP depends on.
///
/// # Teardown
///
/// Must be dropped **before** the [`CmId`] that created it (since
/// `rdma_destroy_id` requires the QP to be destroyed first). The v3 driver
/// retains the creating ID until the QP is destroyed.
pub struct CmQueuePair {
    pub(crate) qp: QpHandle,
    cm_id_raw: Option<NonNull<rdma_cm_id>>,
    pub(crate) _pd: Arc<ProtectionDomain>,
    pub(crate) _send_cq: Option<Arc<CompletionQueue>>,
    pub(crate) _recv_cq: Option<Arc<CompletionQueue>>,
}

// Safety: ibv_qp is thread-safe (protected by internal locking in libibverbs).
unsafe impl Send for CmQueuePair {}
unsafe impl Sync for CmQueuePair {}

impl Drop for CmQueuePair {
    fn drop(&mut self) {
        self.destroy_once();
    }
}

impl CmQueuePair {
    fn destroy_once(&mut self) {
        let Some(cm_id_raw) = self.cm_id_raw.take() else {
            return;
        };
        // Safety: QP was created by rdma_create_qp on this CM ID. The retained
        // PD/CQ Arcs and the caller's owning CmId remain alive for this call.
        // This is not a substitute for draining outstanding work requests.
        unsafe { rdma_destroy_qp(cm_id_raw.as_ptr()) };
    }

    /// Raw QP pointer for posting work requests.
    pub fn as_raw(&self) -> *mut ibv_qp {
        self.qp.as_raw()
    }

    /// Identify this live queue pair when matching asynchronous device events.
    pub fn id(&self) -> QpId {
        self.qp.id()
    }

    /// QP number assigned by the HCA.
    pub fn qp_num(&self) -> u32 {
        self.qp.qp_num()
    }

    /// Transition the QP to the ERROR state (`IBV_QPS_ERR`).
    ///
    /// Request flushing of outstanding work. This is not proof of completion:
    /// a removed device or an unconfirmed post may never produce a CQE.
    /// No-op if the QP is already in ERROR.
    pub fn to_error(&self) -> Result<()> {
        self.qp.to_error()
    }
}

/// Owns the complete context list returned by `rdma_get_devices`.
///
/// Contexts selected from this list are non-closing facades that retain the
/// list until every cloned child resource has been destroyed.
pub struct RdmaCmDeviceList {
    list: NonNull<*mut ibv_context>,
    count: usize,
}

// Safety: librdmacm contexts are process resources and child access is
// synchronized by libibverbs.
unsafe impl Send for RdmaCmDeviceList {}
unsafe impl Sync for RdmaCmDeviceList {}
impl ContextAnchor for RdmaCmDeviceList {}

impl RdmaCmDeviceList {
    /// Enumerate the verbs contexts owned by librdmacm.
    pub fn new() -> Result<Arc<Self>> {
        let mut count = 0i32;
        let list = unsafe { rdma_get_devices(&mut count) };
        let Some(list) = NonNull::new(list) else {
            if count == 0 {
                return Err(crate::Error::NoDevices);
            }
            return Err(crate::Error::Verbs(std::io::Error::last_os_error()));
        };
        if count <= 0 {
            unsafe { rdma_free_devices(list.as_ptr()) };
            return Err(crate::Error::NoDevices);
        }
        Ok(Arc::new(Self {
            list,
            count: count as usize,
        }))
    }

    /// Number of contexts returned by librdmacm.
    pub fn len(&self) -> usize {
        self.count
    }

    /// Whether the list contains no contexts.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Kernel names of all contexts in the list.
    pub fn device_names(&self) -> Vec<String> {
        (0..self.count)
            .filter_map(|index| self.context_name(index).map(str::to_owned))
            .collect()
    }

    /// Select an exact kernel device name and return an anchored context facade.
    pub fn context_by_name(self: &Arc<Self>, name: &str) -> Result<Arc<Context>> {
        let index = select_name_index((0..self.count).map(|index| self.context_name(index)), name)
            .ok_or_else(|| crate::Error::DeviceNotFound(name.to_owned()))?;
        self.context_at(index)
    }

    fn context_at(self: &Arc<Self>, index: usize) -> Result<Arc<Context>> {
        let raw = self.context_raw(index);
        if raw.is_null() {
            return Err(crate::Error::NoDevices);
        }
        let anchor: Arc<dyn ContextAnchor> = self.clone();
        Ok(Arc::new(unsafe { Context::from_raw_anchored(raw, anchor) }))
    }

    /// Whether `context` is one of the exact raw contexts owned by this list.
    pub fn contains_context(&self, context: &Context) -> bool {
        (0..self.count).any(|index| self.context_raw(index) == context.as_raw())
    }

    fn context_raw(&self, index: usize) -> *mut ibv_context {
        assert!(index < self.count);
        unsafe { *self.list.as_ptr().add(index) }
    }

    fn context_name(&self, index: usize) -> Option<&str> {
        let context = self.context_raw(index);
        if context.is_null() {
            return None;
        }
        let device = unsafe { (*context).device };
        if device.is_null() {
            return None;
        }
        let name = unsafe { ibv_get_device_name(device) };
        if name.is_null() {
            None
        } else {
            unsafe { std::ffi::CStr::from_ptr(name.cast()) }
                .to_str()
                .ok()
        }
    }
}

impl Drop for RdmaCmDeviceList {
    fn drop(&mut self) {
        unsafe { rdma_free_devices(self.list.as_ptr()) };
    }
}

fn select_name_index<'a>(
    names: impl IntoIterator<Item = Option<&'a str>>,
    requested: &str,
) -> Option<usize> {
    names
        .into_iter()
        .enumerate()
        .find_map(|(index, name)| (name == Some(requested)).then_some(index))
}

// --- Socket address helpers ---

const AF_INET: u16 = 2;
const AF_INET6: u16 = 10;

/// Convert a `SocketAddr` to a `sockaddr_storage`-sized buffer.
fn to_sockaddr_storage(addr: &SocketAddr) -> SockAddrBuf {
    let mut buf = SockAddrBuf(unsafe { std::mem::zeroed() });
    match addr {
        SocketAddr::V4(v4) => {
            let sa = libc::sockaddr_in {
                sin_family: AF_INET,
                sin_port: v4.port().to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(v4.ip().octets()),
                },
                sin_zero: [0; 8],
            };
            unsafe {
                std::ptr::copy_nonoverlapping(
                    &sa as *const _ as *const u8,
                    (&mut buf.0 as *mut libc::sockaddr_storage).cast(),
                    std::mem::size_of_val(&sa),
                );
            }
        }
        SocketAddr::V6(v6) => {
            let sa = libc::sockaddr_in6 {
                sin6_family: AF_INET6,
                sin6_port: v6.port().to_be(),
                sin6_flowinfo: v6.flowinfo(),
                sin6_addr: libc::in6_addr {
                    s6_addr: v6.ip().octets(),
                },
                sin6_scope_id: v6.scope_id(),
            };
            unsafe {
                std::ptr::copy_nonoverlapping(
                    &sa as *const _ as *const u8,
                    (&mut buf.0 as *mut libc::sockaddr_storage).cast(),
                    std::mem::size_of_val(&sa),
                );
            }
        }
    }
    buf
}

/// Stack-allocated sockaddr buffer.
struct SockAddrBuf(libc::sockaddr_storage);

impl SockAddrBuf {
    fn as_ptr(&self) -> *const libc::sockaddr {
        (&self.0 as *const libc::sockaddr_storage).cast()
    }
}

fn sockaddr_args(src: Option<&SocketAddr>, dst: &SocketAddr) -> (*mut libc::sockaddr, SockAddrBuf) {
    let dst_sa = to_sockaddr_storage(dst);
    let src_ptr = match src {
        // For simplicity, pass null for src (let the kernel choose).
        Some(_) => std::ptr::null_mut(),
        None => std::ptr::null_mut(),
    };
    (src_ptr, dst_sa)
}

/// Convert a raw `sockaddr*` to a `std::net::SocketAddr`.
///
/// # Safety
/// The pointer must be valid and point to a `sockaddr_in` or `sockaddr_in6`.
unsafe fn sockaddr_to_std(sa: *const libc::sockaddr) -> Option<SocketAddr> {
    unsafe {
        let family = (*sa).sa_family;
        if family == AF_INET {
            let sin = &*(sa as *const libc::sockaddr_in);
            let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
            let port = u16::from_be(sin.sin_port);
            Some(SocketAddr::V4(std::net::SocketAddrV4::new(ip, port)))
        } else if family == AF_INET6 {
            let sin6 = &*(sa as *const libc::sockaddr_in6);
            let ip = std::net::Ipv6Addr::from(sin6.sin6_addr.s6_addr);
            let port = u16::from_be(sin6.sin6_port);
            Some(SocketAddr::V6(std::net::SocketAddrV6::new(
                ip,
                port,
                sin6.sin6_flowinfo,
                sin6.sin6_scope_id,
            )))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod handshake_tests {
    use super::*;
    use std::mem::ManuallyDrop;

    fn copy_event(
        kind: rdma_cm_event_type,
        qp_type: ibv_qp_type,
        conn: rdma_conn_param,
    ) -> Result<CmHandshake> {
        let mut id = rdma_cm_id {
            qp_type,
            ..Default::default()
        };
        let mut raw = rdma_cm_event {
            id: &raw mut id,
            event: kind,
            param: rdma_cm_event__bindgen_ty_1 { conn },
            ..Default::default()
        };
        // A synthetic event must not be acknowledged through librdmacm.
        ManuallyDrop::new(CmEvent {
            inner: &raw mut raw,
        })
        .rc_handshake()
    }

    #[test]
    fn rc_event_copies_data_before_acknowledgement() {
        let mut local = CmHandshake {
            flow_control: true,
            private_data: vec![0x80, 0, 0xff],
            ..Default::default()
        };
        local.params.initiator_depth = 0;
        local.params.rnr_retry_count = 5;
        let request = copy_event(
            RDMA_CM_EVENT_CONNECT_REQUEST,
            IBV_QPT_RC,
            local.to_raw().unwrap(),
        )
        .unwrap();
        local.private_data.fill(0);
        assert_eq!(request.private_data, [0x80, 0, 0xff]);
        assert!(request.flow_control);
        assert_eq!(request.params.initiator_depth, 0);
        assert_eq!(request.params.rnr_retry_count, 5);

        let empty = CmHandshake::default().to_raw().unwrap();
        assert!(
            copy_event(RDMA_CM_EVENT_ESTABLISHED, IBV_QPT_RC, empty)
                .unwrap()
                .private_data
                .is_empty()
        );
        let missing = rdma_conn_param {
            private_data_len: 1,
            ..empty
        };
        assert!(copy_event(RDMA_CM_EVENT_ESTABLISHED, IBV_QPT_RC, missing).is_err());
        assert!(copy_event(RDMA_CM_EVENT_DISCONNECTED, IBV_QPT_RC, empty).is_err());
        assert!(copy_event(RDMA_CM_EVENT_CONNECT_REQUEST, IBV_QPT_UD, empty).is_err());
    }

    #[test]
    fn private_data_length_is_not_truncated() {
        let mut handshake = CmHandshake {
            private_data: vec![0; 255],
            ..Default::default()
        };
        assert_eq!(handshake.to_raw().unwrap().private_data_len, 255);
        handshake.private_data.push(0);
        assert!(matches!(
            handshake.to_raw(),
            Err(crate::Error::InvalidArg(_))
        ));
    }
}

#[cfg(test)]
mod sockaddr_tests {
    use super::{sockaddr_to_std, to_sockaddr_storage};
    use std::net::{Ipv6Addr, SocketAddr, SocketAddrV6};

    #[test]
    fn libc_socket_addresses_round_trip() {
        let addresses = [
            "192.0.2.17:43210".parse().unwrap(),
            SocketAddr::V6(SocketAddrV6::new(
                "fe80::1234".parse::<Ipv6Addr>().unwrap(),
                54321,
                0x12345,
                7,
            )),
        ];
        for address in addresses {
            let storage = to_sockaddr_storage(&address);
            assert!(storage.as_ptr().is_aligned());
            assert_eq!(unsafe { sockaddr_to_std(storage.as_ptr()) }, Some(address));
        }
    }
}

#[cfg(test)]
mod device_list_tests {
    use super::select_name_index;

    #[test]
    fn exact_name_selection_uses_injected_entries() {
        let names = [Some("rxe0"), Some("siw0"), None];
        assert_eq!(select_name_index(names, "siw0"), Some(1));
        assert_eq!(select_name_index(names, "rxe"), None);
        assert_eq!(select_name_index(names, "missing"), None);
    }
}

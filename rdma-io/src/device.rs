//! RDMA device enumeration and context.

use std::ffi::CStr;
use std::os::fd::BorrowedFd;
use std::sync::Arc;

use rdma_io_sys::*;

use crate::cq::CqId;
use crate::error::{from_errno_code, from_ptr, from_ret_errno};
use crate::qp::QpId;
use crate::{Error, Result};

/// A discovered RDMA device (not yet opened).
///
/// Obtained from [`devices()`]. The device list is freed when all `Device`
/// values are dropped.
#[derive(Debug)]
pub struct Device {
    list: Arc<DeviceList>,
    index: usize,
}

/// Owns the `ibv_device**` list returned by `ibv_get_device_list`.
#[derive(Debug)]
struct DeviceList {
    list: *mut *mut ibv_device,
    #[allow(dead_code)]
    count: usize,
}

// Safety: ibv_device pointers are process-wide and thread-safe.
unsafe impl Send for DeviceList {}
unsafe impl Sync for DeviceList {}

impl Drop for DeviceList {
    fn drop(&mut self) {
        unsafe { ibv_free_device_list(self.list) };
    }
}

/// Enumerate all RDMA devices on the system.
///
/// Returns an empty `Vec` if no devices are found. Use [`open_device`](Device::open)
/// to obtain a [`Context`].
pub fn devices() -> Result<Vec<Device>> {
    let mut num_devices: i32 = 0;
    let list = unsafe { ibv_get_device_list(&mut num_devices) };
    if list.is_null() {
        return Err(Error::Verbs(std::io::Error::last_os_error()));
    }
    let count = num_devices as usize;
    let shared = Arc::new(DeviceList { list, count });
    let devs = (0..count)
        .map(|i| Device {
            list: Arc::clone(&shared),
            index: i,
        })
        .collect();
    Ok(devs)
}

impl Device {
    /// The kernel name of this device (e.g. `"siw0"`, `"mlx5_0"`).
    pub fn name(&self) -> &str {
        let dev = self.as_ptr();
        let name = unsafe { ibv_get_device_name(dev) };
        if name.is_null() {
            "<unknown>"
        } else {
            unsafe { CStr::from_ptr(name.cast()) }
                .to_str()
                .unwrap_or("<invalid utf8>")
        }
    }

    /// The node GUID of this device (network byte order).
    pub fn guid(&self) -> u64 {
        unsafe { ibv_get_device_guid(self.as_ptr()) }
    }

    /// The transport type of this device.
    ///
    /// Returns `IBV_TRANSPORT_IB` for InfiniBand/RoCE (rxe, mlx5, etc.)
    /// or `IBV_TRANSPORT_IWARP` for iWARP (siw, cxgb4, etc.).
    pub fn transport_type(&self) -> ibv_transport_type {
        unsafe { (*self.as_ptr()).transport_type }
    }

    /// Returns `true` if this device uses the iWARP transport (e.g. siw).
    pub fn is_iwarp(&self) -> bool {
        self.transport_type() == IBV_TRANSPORT_IWARP
    }

    /// Open this device and return a [`Context`].
    pub fn open(&self) -> Result<Context> {
        let ctx = from_ptr(unsafe { ibv_open_device(self.as_ptr()) })?;
        Ok(Context {
            inner: ctx,
            ownership: ContextOwnership::Owned,
            provider: Default::default(),
        })
    }

    fn as_ptr(&self) -> *mut ibv_device {
        unsafe { *self.list.list.add(self.index) }
    }
}

/// Resource identities are only valid while the event is unacknowledged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AsyncEvent {
    /// A fatal error stopped the identified queue pair.
    QpFatal(QpId),
    /// The queue pair encountered an invalid request.
    QpRequestError(QpId),
    /// The queue pair encountered an access violation.
    QpAccessError(QpId),
    /// The identified completion queue failed.
    CqError(CqId),
    /// The device reported a fatal error affecting the entire context.
    DeviceFatal,
    /// Native event type without a decoded resource identity.
    Other(u32),
}

impl AsyncEvent {
    /// Native event type without any identifying resource address.
    pub fn event_type(self) -> u32 {
        match self {
            Self::QpFatal(_) => IBV_EVENT_QP_FATAL,
            Self::QpRequestError(_) => IBV_EVENT_QP_REQ_ERR,
            Self::QpAccessError(_) => IBV_EVENT_QP_ACCESS_ERR,
            Self::CqError(_) => IBV_EVENT_CQ_ERR,
            Self::DeviceFatal => IBV_EVENT_DEVICE_FATAL,
            Self::Other(kind) => kind,
        }
    }

    fn from_raw(raw: &ibv_async_event) -> Self {
        // SAFETY: Only read the union member selected by the verbs event type.
        match raw.event_type {
            IBV_EVENT_QP_FATAL => Self::QpFatal(QpId(unsafe { raw.element.qp } as usize)),
            IBV_EVENT_QP_REQ_ERR => Self::QpRequestError(QpId(unsafe { raw.element.qp } as usize)),
            IBV_EVENT_QP_ACCESS_ERR => {
                Self::QpAccessError(QpId(unsafe { raw.element.qp } as usize))
            }
            IBV_EVENT_CQ_ERR => Self::CqError(CqId(unsafe { raw.element.cq } as usize)),
            IBV_EVENT_DEVICE_FATAL => Self::DeviceFatal,
            kind => Self::Other(kind),
        }
    }
}

/// Acknowledge before waking any task that might destroy the resource.
#[must_use = "dropping the guard acknowledges the event immediately"]
pub struct AsyncEventGuard<'a> {
    _context: &'a Context,
    raw: ibv_async_event,
}

impl AsyncEventGuard<'_> {
    /// Inspect the event before acknowledging it and releasing its resource references.
    pub fn event(&self) -> AsyncEvent {
        AsyncEvent::from_raw(&self.raw)
    }

    /// Acknowledge the native event immediately rather than at the end of the scope.
    pub fn ack(self) {
        drop(self);
    }
}

impl Drop for AsyncEventGuard<'_> {
    fn drop(&mut self) {
        // SAFETY: The guard owns one successful read and retains its context.
        unsafe { ibv_ack_async_event(&mut self.raw) };
    }
}

/// An opened RDMA device context.
///
/// Wraps `ibv_context*`. Create via [`Device::open`].
/// All child resources (PD, CQ, QP, …) hold an `Arc<Context>` to keep
/// the context alive.
pub struct Context {
    pub(crate) inner: *mut ibv_context,
    ownership: ContextOwnership,
    pub(crate) provider: crate::v3::ProviderCache,
}

pub(crate) trait ContextAnchor: Send + Sync {}

enum ContextOwnership {
    Owned,
    Borrowed,
    Anchored(Arc<dyn ContextAnchor>),
}

// Safety: ibv_context is thread-safe (protected by internal locking).
unsafe impl Send for Context {}
unsafe impl Sync for Context {}

impl Drop for Context {
    fn drop(&mut self) {
        match &self.ownership {
            ContextOwnership::Owned => {
                let ret = unsafe { ibv_close_device(self.inner) };
                if let Err(error) = from_ret_errno(ret) {
                    tracing::error!(%error, "ibv_close_device failed");
                }
            }
            ContextOwnership::Borrowed => {}
            ContextOwnership::Anchored(_anchor) => {}
        }
    }
}

impl Context {
    /// Borrow the context's asynchronous event descriptor for registration.
    pub fn async_fd(&self) -> Result<BorrowedFd<'_>> {
        // SAFETY: The context owns the descriptor until close.
        let fd = unsafe { (*self.inner).async_fd };
        if fd < 0 {
            return Err(Error::ConnectionFault(
                "missing verbs async event descriptor",
            ));
        }
        Ok(unsafe { BorrowedFd::borrow_raw(fd) })
    }

    /// Read one event, blocking unless the descriptor is nonblocking.
    /// Do not compete with a v3 driver for events on the same context.
    pub fn get_async_event(&self) -> Result<AsyncEventGuard<'_>> {
        let mut raw = ibv_async_event::default();
        // SAFETY: The live context and output remain valid throughout the call.
        from_ret_errno(unsafe { ibv_get_async_event(self.inner, &mut raw) })?;
        Ok(AsyncEventGuard {
            _context: self,
            raw,
        })
    }

    /// Wrap a raw `ibv_context` pointer.
    ///
    /// # Safety
    /// The pointer must be valid. If `owned` is true, `ibv_close_device` will
    /// be called on drop. Set `owned` to false for rdma_cm-managed contexts.
    pub unsafe fn from_raw(ctx: *mut ibv_context, owned: bool) -> Self {
        Self {
            inner: ctx,
            provider: Default::default(),
            ownership: if owned {
                ContextOwnership::Owned
            } else {
                ContextOwnership::Borrowed
            },
        }
    }

    /// Wrap a non-closing raw context while retaining its external owner.
    ///
    /// # Safety
    /// `ctx` must be one of the contexts kept alive by `anchor`.
    pub(crate) unsafe fn from_raw_anchored(
        ctx: *mut ibv_context,
        anchor: Arc<dyn ContextAnchor>,
    ) -> Self {
        Self {
            inner: ctx,
            ownership: ContextOwnership::Anchored(anchor),
            provider: Default::default(),
        }
    }

    /// Query device attributes.
    pub fn query_device(&self) -> Result<ibv_device_attr> {
        let mut attr = ibv_device_attr::default();
        from_errno_code(unsafe { ibv_query_device(self.inner, &mut attr) })?;
        Ok(attr)
    }

    /// Query port attributes.
    pub fn query_port(&self, port_num: u8) -> Result<ibv_port_attr> {
        let mut attr = ibv_port_attr::default();
        from_errno_code(unsafe { rdma_wrap____ibv_query_port(self.inner, port_num, &mut attr) })?;
        Ok(attr)
    }

    /// Query a single GID entry by index.
    pub fn query_gid(&self, port_num: u8, index: i32) -> Result<ibv_gid> {
        let mut gid = ibv_gid::default();
        // The legacy GID API collapses provider failures to -1 without
        // guaranteeing that errno was set.
        if unsafe { ibv_query_gid(self.inner, port_num, index, &mut gid) } != 0 {
            return Err(std::io::Error::other(format!(
                "ibv_query_gid failed for port {port_num}, index {index}"
            ))
            .into());
        }
        Ok(gid)
    }

    /// Raw `ibv_context` pointer (for advanced/FFI use).
    pub fn as_raw(&self) -> *mut ibv_context {
        self.inner
    }

    /// Transport of this exact context, independent of other devices on the host.
    pub fn transport_type(&self) -> Option<ibv_transport_type> {
        let device = unsafe { (*self.inner).device };
        (!device.is_null()).then(|| unsafe { (*device).transport_type })
    }

    /// Kernel device name associated with this exact context.
    pub fn device_name(&self) -> Option<&str> {
        let device = unsafe { (*self.inner).device };
        if device.is_null() {
            return None;
        }
        let name = unsafe { ibv_get_device_name(device) };
        if name.is_null() {
            None
        } else {
            unsafe { CStr::from_ptr(name.cast()) }.to_str().ok()
        }
    }

    /// Whether two facades refer to the same raw verbs context.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

/// Open the first available RDMA device.
///
/// Convenience function: equivalent to `devices()?.first().open()`.
pub fn open_first_device() -> Result<Context> {
    let devs = devices()?;
    if devs.is_empty() {
        return Err(Error::NoDevices);
    }
    devs[0].open()
}

/// Returns `true` if the given protection domain's device supports Memory Window Type 2.
///
/// MW Type 2 allows per-connection scoped remote write access via
/// `IBV_WR_BIND_MW` send WRs. Checks the device capability flags
/// (`IBV_DEVICE_MEM_WINDOW_TYPE_2A` or `IBV_DEVICE_MEM_WINDOW_TYPE_2B`).
///
/// Takes a `&Arc<ProtectionDomain>` to query the correct device — the PD
/// is bound to the connection's device context via `rdma_cm` routing.
///
/// **Note:** Some providers (older rxe kernels) may report the flag but fail
/// on `ibv_alloc_mw`. Callers must still handle allocation failures.
pub fn supports_mw_type2(pd: &Arc<crate::pd::ProtectionDomain>) -> bool {
    let attr = match pd.context().query_device() {
        Ok(attr) => attr,
        Err(_) => return false,
    };
    let flags = attr.device_cap_flags;
    flags
        & (rdma_io_sys::IBV_DEVICE_MEM_WINDOW_TYPE_2A | rdma_io_sys::IBV_DEVICE_MEM_WINDOW_TYPE_2B)
        != 0
}

/// Open an RDMA device by name.
pub fn open_device_by_name(name: &str) -> Result<Context> {
    let devs = devices()?;
    for d in &devs {
        if d.name() == name {
            return d.open();
        }
    }
    Err(Error::DeviceNotFound(name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn async_event_decodes_only_the_indicated_resource() {
        let mut raw = ibv_async_event::default();
        raw.element.qp = std::ptr::without_provenance_mut(17);
        for (kind, expected) in [
            (IBV_EVENT_QP_FATAL, AsyncEvent::QpFatal(QpId(17))),
            (IBV_EVENT_QP_REQ_ERR, AsyncEvent::QpRequestError(QpId(17))),
            (IBV_EVENT_QP_ACCESS_ERR, AsyncEvent::QpAccessError(QpId(17))),
        ] {
            raw.event_type = kind;
            assert_eq!(AsyncEvent::from_raw(&raw), expected);
        }
        raw.element.cq = std::ptr::without_provenance_mut(17);
        raw.event_type = IBV_EVENT_CQ_ERR;
        assert_eq!(AsyncEvent::from_raw(&raw), AsyncEvent::CqError(CqId(17)));
        raw.event_type = IBV_EVENT_DEVICE_FATAL;
        assert_eq!(AsyncEvent::from_raw(&raw), AsyncEvent::DeviceFatal);
        raw.event_type = IBV_EVENT_PORT_ACTIVE;
        assert_eq!(
            AsyncEvent::from_raw(&raw),
            AsyncEvent::Other(IBV_EVENT_PORT_ACTIVE)
        );
    }
}

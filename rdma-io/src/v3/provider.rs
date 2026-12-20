//! Provider-specific interpretation of verbs results. Only the CM progress
//! task queries established QPs; it must issue the transition before verification.

use std::io;
use std::sync::OnceLock;

use rdma_io_sys::{
    IBV_QP_MAX_QP_RD_ATOMIC, IBV_QP_STATE, IBV_QPS_RESET, IBV_QPS_RTS, IBV_TRANSPORT_IB,
    ibv_qp_attr, ibv_qp_init_attr, ibv_qp_state, ibv_query_qp, rdma_init_qp_attr,
};

use super::cm::VerbsQp;
use crate::cm::{CmId, ConnParam};
use crate::device::Context;
use crate::wc::{WcOpcode, WorkCompletion};
use crate::{Error, Result};

pub(super) trait Provider: Send + Sync {
    fn query_read_depth(&self, qp: &VerbsQp, id: &CmId) -> Result<u8> {
        let depth = query_qp(qp, IBV_QP_MAX_QP_RD_ATOMIC as i32).map(|attr| attr.max_rd_atomic);
        read_depth(depth, || {
            if qp.pd().context().transport_type() != Some(IBV_TRANSPORT_IB) {
                return Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP).into());
            }
            // The passive ESTABLISHED event can omit the negotiated depth.
            let mut rts = ibv_qp_attr {
                qp_state: IBV_QPS_RTS,
                ..Default::default()
            };
            let mut mask = 0;
            // SAFETY: CM progress serializes the established ID with disconnect.
            crate::error::from_ret_errno(unsafe {
                rdma_init_qp_attr(id.as_raw(), &mut rts, &mut mask)
            })?;
            Ok((mask, rts.max_rd_atomic))
        })
    }

    fn verify_qp_transition(
        &self,
        expected: ibv_qp_state,
        _managed: bool,
        actual: io::Result<ibv_qp_state>,
    ) -> Result<()> {
        if actual? != expected {
            return Err(Error::ConnectionFault(
                "provider did not stop the responder",
            ));
        }
        Ok(())
    }

    fn cq_capacity(&self, reported: i32, requested: i32) -> Result<usize> {
        // Successful creation guarantees at least the requested depth.
        let capacity = if reported == 0 { requested } else { reported };
        if capacity <= 0 {
            return Err(Error::InvalidArg("invalid provider CQ capacity".into()));
        }
        Ok(capacity as usize)
    }

    fn validate_read_completion(&self, wc: WorkCompletion, expected: usize) -> Result<()> {
        if wc.opcode() != WcOpcode::RdmaRead || wc.byte_len() as usize != expected {
            tracing::error!(?wc, expected, "invalid RDMA READ completion");
            return Err(Error::ConnectionFault("invalid RDMA READ completion"));
        }
        Ok(())
    }
}

pub(super) struct DefaultProvider;
impl Provider for DefaultProvider {}

struct ManaRoce;

impl Provider for ManaRoce {
    fn verify_qp_transition(
        &self,
        expected: ibv_qp_state,
        managed: bool,
        actual: io::Result<ibv_qp_state>,
    ) -> Result<()> {
        if managed
            && expected == IBV_QPS_RESET
            && matches!(&actual, Err(e) if e.raw_os_error() == Some(libc::EOPNOTSUPP))
        {
            tracing::debug!("using acknowledged MANA RC RESET without QP state query");
            return Ok(());
        }
        DefaultProvider.verify_qp_transition(expected, managed, actual)
    }

    fn validate_read_completion(&self, wc: WorkCompletion, expected: usize) -> Result<()> {
        // A successful RC READ transfers the posted SGE. MANA only writes
        // byte_len for receives, so an omitted send count is not a short READ.
        if wc.opcode() == WcOpcode::RdmaRead && wc.byte_len() == 0 {
            return Ok(());
        }
        DefaultProvider.validate_read_completion(wc, expected)
    }
}

#[derive(Default)]
pub(crate) struct ProviderCache(OnceLock<DeviceInfo>);

struct DeviceInfo {
    kind: Kind,
    atomics: bool,
}

fn device_info(ctx: &Context) -> &DeviceInfo {
    ctx.provider.0.get_or_init(|| {
        let mut info = DeviceInfo {
            kind: Kind::Default,
            atomics: false,
        };
        if ctx.transport_type() == Some(IBV_TRANSPORT_IB) {
            match ctx.query_device() {
                Ok(attr) => {
                    info.atomics = attr.atomic_cap != rdma_io_sys::IBV_ATOMIC_NONE;
                    if cfg!(target_os = "linux") {
                        info.kind = Kind::for_device((attr.vendor_id, attr.vendor_part_id));
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "device query failed; using standard verbs checks without atomics");
                }
            }
        }
        info
    })
}

pub(super) fn supports_atomics(ctx: &Context) -> bool {
    device_info(ctx).atomics
}

pub(super) fn atomic_responder(qp: &VerbsQp) -> bool {
    if !supports_atomics(qp.pd().context()) {
        return false;
    }
    let mask = rdma_io_sys::IBV_QP_ACCESS_FLAGS | rdma_io_sys::IBV_QP_MAX_DEST_RD_ATOMIC;
    match query_qp(qp, mask as i32) {
        Ok(attr) => {
            attr.max_dest_rd_atomic != 0
                && attr.qp_access_flags & rdma_io_sys::IBV_ACCESS_REMOTE_ATOMIC != 0
        }
        Err(error) => {
            tracing::warn!(%error, "cannot determine QP responder rights; disabling atomic exports");
            false
        }
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Default,
    ManaRoce,
}

impl Kind {
    fn for_device(id: (u32, u32)) -> Self {
        match id {
            (0x1414, 3) => Self::ManaRoce,
            _ => Self::Default,
        }
    }

    fn provider(self) -> &'static dyn Provider {
        match self {
            Self::Default => &DefaultProvider,
            Self::ManaRoce => &ManaRoce,
        }
    }

    fn validate_read_completion(self, wc: WorkCompletion, expected: usize) -> Result<()> {
        // Keep the completion path statically dispatched.
        match self {
            Self::Default => DefaultProvider.validate_read_completion(wc, expected),
            Self::ManaRoce => ManaRoce.validate_read_completion(wc, expected),
        }
    }
}

pub(super) fn for_context(ctx: &Context) -> &'static dyn Provider {
    device_info(ctx).kind.provider()
}

pub(super) fn validate_read_completion(
    ctx: &Context,
    wc: WorkCompletion,
    expected: usize,
) -> Result<()> {
    device_info(ctx).kind.validate_read_completion(wc, expected)
}

fn query_qp(qp: &VerbsQp, mask: i32) -> io::Result<ibv_qp_attr> {
    let mut attr = ibv_qp_attr::default();
    let mut init = ibv_qp_init_attr::default();
    // SAFETY: the route owns the live QP and both outputs live through the call.
    let ret = unsafe { ibv_query_qp(qp.as_raw(), &mut attr, mask, &mut init) };
    if ret != 0 {
        return Err(io::Error::from_raw_os_error(ret.saturating_abs()));
    }
    Ok(attr)
}

pub(super) fn verify_transition(qp: &VerbsQp, expected: ibv_qp_state) -> Result<()> {
    let actual = query_qp(qp, IBV_QP_STATE as i32).map(|attr| attr.qp_state);
    for_context(qp.pd().context()).verify_qp_transition(
        expected,
        matches!(qp, VerbsQp::Managed { .. }),
        actual,
    )
}

fn read_depth(query: io::Result<u8>, cm_rts: impl FnOnce() -> Result<(i32, u8)>) -> Result<u8> {
    let depth = match query {
        Ok(depth) => depth,
        Err(e) if e.raw_os_error() == Some(libc::EOPNOTSUPP) => {
            let (mask, depth) = cm_rts()?;
            if mask & IBV_QP_MAX_QP_RD_ATOMIC as i32 == 0 {
                return Err(Error::ConnectionFault("CM RTS attributes lack READ depth"));
            }
            depth
        }
        Err(e) => return Err(e.into()),
    };
    Ok(depth.min(ConnParam::default().initiator_depth))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rdma_io_sys::{IBV_QPS_ERR, IBV_WC_RDMA_READ, IBV_WC_SEND};

    fn unsupported<T>() -> io::Result<T> {
        Err(io::Error::from_raw_os_error(libc::EOPNOTSUPP))
    }

    #[test]
    fn read_depth_preserves_negotiated_limits() {
        let mask = IBV_QP_MAX_QP_RD_ATOMIC as i32;
        for (negotiated, expected) in [(0, 0), (1, 1), (16, 1)] {
            assert_eq!(
                read_depth(Ok(negotiated), || unreachable!()).unwrap(),
                expected
            );
            assert_eq!(
                read_depth(unsupported(), || Ok((mask, negotiated))).unwrap(),
                expected
            );
        }
        assert!(read_depth(unsupported(), || Ok((0, 1))).is_err());
        assert!(read_depth(unsupported(), || Err(Error::NoDevices)).is_err());
        let failure = Err(io::Error::from_raw_os_error(libc::EIO));
        assert!(read_depth(failure, || unreachable!()).is_err());
    }

    #[test]
    fn only_managed_mana_reset_allows_unsupported_state_query() {
        for (id, allowed) in [((0x1414, 3), true), ((0x1414, 2), false), ((0, 3), false)] {
            let provider = Kind::for_device(id).provider();
            let verify =
                |state, managed, actual| provider.verify_qp_transition(state, managed, actual);
            assert_eq!(verify(IBV_QPS_RESET, true, unsupported()).is_ok(), allowed);
            assert!(verify(IBV_QPS_RESET, false, unsupported()).is_err());
            assert!(verify(IBV_QPS_ERR, true, unsupported()).is_err());
            assert!(verify(IBV_QPS_RESET, true, Ok(IBV_QPS_RTS)).is_err());
            let failure = Err(io::Error::from_raw_os_error(libc::EIO));
            assert!(verify(IBV_QPS_RESET, true, failure).is_err());
            verify(IBV_QPS_RESET, true, Ok(IBV_QPS_RESET)).unwrap();
            verify(IBV_QPS_ERR, true, Ok(IBV_QPS_ERR)).unwrap();
        }
    }

    #[test]
    fn only_mana_read_completions_may_omit_the_length() {
        for (id, allowed) in [((0x1414, 3), true), ((0x1414, 2), false), ((0, 3), false)] {
            let provider = Kind::for_device(id);
            let mut wc = WorkCompletion::default();
            wc.inner.opcode = IBV_WC_RDMA_READ;
            assert_eq!(provider.validate_read_completion(wc, 4).is_ok(), allowed);
            wc.inner.byte_len = 3;
            assert!(provider.validate_read_completion(wc, 4).is_err());
            wc.inner.byte_len = 4;
            provider.validate_read_completion(wc, 4).unwrap();
            wc.inner.opcode = IBV_WC_SEND;
            assert!(provider.validate_read_completion(wc, 4).is_err());
            wc.inner.byte_len = 0;
            assert!(provider.validate_read_completion(wc, 4).is_err());
        }
    }
}

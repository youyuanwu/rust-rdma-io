//! Prepost the ordered receive lane before establishment, then exchange tokens.

use std::collections::VecDeque;

use futures::future::{Either, select};

use super::{Receive, Receives};
use crate::v3::stream::{post_error, ring::TOKEN_SIZE};
use crate::v3::{
    PoolConfig, PreparedQueuePair, QueuePair, RecvEvent, RegisteredBuf, RegisteredBufPool,
    Submitted, op,
};
use crate::{Error, Result};

pub(in crate::v3::stream) fn prepost(
    prepared: &PreparedQueuePair,
    depth: usize,
) -> Result<(Submitted<Receive>, Receives)> {
    let token = RegisteredBuf::register(prepared.pd(), vec![0; TOKEN_SIZE])?;
    let token = prepared
        .try_submit(op::Recv::new(token))
        .map_err(post_error)?;
    Ok((token, prepost_notifications(prepared, depth)?))
}

pub(in crate::v3::stream) fn prepost_notifications(
    prepared: &PreparedQueuePair,
    depth: usize,
) -> Result<Receives> {
    let slots = RegisteredBufPool::new(
        prepared.pd(),
        PoolConfig {
            buffer_size: 1,
            buffer_count: depth,
        },
    )?;
    let lane = prepared.recv_lane(depth)?;
    let mut keys = VecDeque::with_capacity(depth);
    for _ in 0..depth {
        keys.push_back(
            prepared
                .prepost_lane(&lane, op::Recv::new(slots.try_acquire()?))
                .map_err(post_error)?,
        );
    }
    Ok(Receives { lane, keys })
}

pub(in crate::v3::stream) async fn exchange(
    qp: &QueuePair,
    token: Submitted<Receive>,
    bytes: [u8; TOKEN_SIZE],
) -> Result<RegisteredBuf> {
    let send = RegisteredBuf::register(qp.pd(), bytes.to_vec())?;
    let exchange = async {
        qp.send(send).await.0?;
        let (event, token) = token.await;
        if event?
            != (RecvEvent::Message {
                len: TOKEN_SIZE,
                imm: None,
            })
        {
            return Err(Error::ConnectionFault("expected plain ring token SEND"));
        }
        Ok(token)
    };
    // A quarantined WR may never return its buffer. Dropping the waiter
    // detaches it without releasing the registration still owned by the QP.
    match select(std::pin::pin!(exchange), std::pin::pin!(qp.closed())).await {
        Either::Left((result, _)) => result,
        Either::Right((_, _)) => Err(Error::ConnectionFault(
            "connection closed during ring setup",
        )),
    }
}

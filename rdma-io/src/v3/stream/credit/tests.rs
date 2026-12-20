use super::*;
use crate::v3::driver::tests::{CM_REMOVAL, cm_fixture};
use crate::v3::op::private::Direction;
use crate::v3::{CloseReason, CompletionMode, RdmaDriver, RegisteredBuf, TokioReactor};
use crate::wc::WorkCompletion;
use futures::AsyncReadExt;
use std::task::Waker;
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
enum Race {
    RejectedWrite,
    FlushedCredit,
}

async fn final_drain(race: Race) {
    let device = require_rdma_device!(rxe);
    let _guard = CM_REMOVAL.lock().await;
    let (ctx, addr) = cm_fixture(&device);
    for mode in CompletionMode::TEST_MODES {
        tokio::time::timeout(Duration::from_secs(5), async {
            let (handle, driver) = RdmaDriver::builder()
                .reactor(TokioReactor)
                .completion_mode(mode)
                .build(ctx.clone())
                .unwrap();
            let driver = tokio::spawn(driver.run());
            let listener = handle.listen(SocketAddr::new(addr.ip(), 0)).await.unwrap();
            let config = CreditRingConfig::default();
            let prepared = handle.prepare_connect(listener.local_addr(), QueueDepths::default()).await.unwrap();
            let submitter = prepared.0.submitter.upgrade().unwrap();
            let ((mut stream, mut progress), (peer, peer_progress)) = tokio::try_join!(
                CreditRingStream::establish(prepared, config, config.validate().unwrap(), StreamRole::Connector),
                CreditRingStream::accept(&listener, config),
            ).unwrap();
            let qp = &peer.shared.qp;
            let src = RegisteredBuf::register(qp.pd(), b"last".to_vec()).unwrap();
            qp.write_with_imm(src, peer.remote, 0, 4).await.0.unwrap();
            let mut first = [0];
            tokio::select! {
                result = stream.read_exact(&mut first) => { result.unwrap(); }
                result = &mut progress => panic!("early protocol exit: {result:?}"),
            }
            assert_eq!(&first, b"l");
            assert!(!stream.shared.qp.is_closing());
            match race {
                Race::RejectedWrite => {
                    // Disconnect after the writer's preflight, before admission.
                    drop(submitter);
                    qp.close().await.unwrap();
                    assert_eq!(stream.shared.qp.closed().await, CloseReason::PeerDisconnected);
                    let result = stream.post_prefix(
                        &mut Context::from_waker(Waker::noop()), &[IoSlice::new(b"x")], 1,
                    );
                    let mut next = [0];
                    stream.read_exact(&mut next).await.expect("rejected WRITE discarded final payload");
                    assert_eq!(&next, b"a");
                    assert!(matches!(result, Poll::Ready(Err(e)) if e.kind() == io::ErrorKind::BrokenPipe));
                }
                Race::FlushedCredit => {
                    // Deliver a control CQE before CM and the first RECV flush.
                    // There is no hardware WR behind this synthetic registration.
                    let posting = submitter.registry.try_register(op::Send::with_imm((), 1)).map_err(|(error, _)| error).unwrap();
                    let mut wc = WorkCompletion::default();
                    wc.inner.qp_num = submitter.registry.qp_num();
                    wc.inner.wr_id = posting.wr_id();
                    wc.inner.status = rdma_io_sys::IBV_WC_WR_FLUSH_ERR;
                    progress.credit = Some(posting.posted().unwrap());
                    submitter.dispatch(Direction::Send, wc).unwrap();
                    drop(submitter);
                }
            }
            let result = progress.await;
            match race {
                Race::RejectedWrite => assert!(result.is_err()),
                Race::FlushedCredit => assert!(matches!(result, Err(Error::WorkCompletion { .. }))),
            }
            assert!(peer_progress.await.is_err());
            let mut tail = Vec::new();
            assert!(stream.read_to_end(&mut tail).await.is_err());
            assert_eq!(tail, match race {
                Race::RejectedWrite => b"st".as_slice(),
                Race::FlushedCredit => b"ast",
            });
            handle.shutdown();
            driver.await.unwrap().unwrap();
        }).await.unwrap_or_else(|_| panic!("{mode:?} {race:?} timed out"));
    }
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn rejected_write_preserves_final_receive() {
    final_drain(Race::RejectedWrite).await;
}

#[test_log::test(tokio::test(flavor = "current_thread"))]
async fn flushed_credit_fails_progress_without_waiting_for_disconnect() {
    final_drain(Race::FlushedCredit).await;
}

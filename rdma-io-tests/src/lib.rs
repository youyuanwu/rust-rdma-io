// This crate's tests live in the `tests/` directory as integration tests.
// The build.rs generates protobuf code used by tonic_tests.rs.

/// Shared test helpers for RDMA integration tests.
pub mod test_helpers {
    use std::net::SocketAddr;

    /// Returns `true` if a software RDMA device (siw or rxe) is present.
    ///
    /// The low-level verbs smoke tests (`sys_tests`, `safe_api_tests`) open the
    /// first/software device directly (no `rdma_cm` routing). That works on the
    /// siw/rxe devices used in CI, but on real multi-device NICs (e.g. Azure
    /// MANA exposes both an `rdmaP*` and a `roceP*` device) `open_first_device`
    /// can pick a device that rejects raw PD/QP/GID operations (ENODEV/EPERM).
    /// Those tests gate on this so they run in CI and skip on such hardware.
    pub fn has_software_rdma() -> bool {
        let present = rdma_io::device::devices()
            .map(|ds| {
                ds.iter()
                    .any(|d| d.name().starts_with("siw") || d.name().starts_with("rxe"))
            })
            .unwrap_or(false);
        enforce_software_rdma_requirement(
            present,
            std::env::var_os("RDMA_REQUIRE_PROVIDER").is_some_and(|value| value == "1"),
        )
    }

    pub(crate) fn enforce_software_rdma_requirement(present: bool, required: bool) -> bool {
        assert!(
            present || !required,
            "RDMA_REQUIRE_PROVIDER=1 but no rxe/siw software RDMA device is available"
        );
        present
    }

    /// Skip test if no software RDMA device (siw/rxe) is present. See
    /// [`has_software_rdma`]. Used by the low-level verbs smoke tests that open
    /// the first/software device without `rdma_cm` routing.
    #[macro_export]
    macro_rules! require_software_rdma {
        () => {
            if !rdma_io_tests::test_helpers::has_software_rdma() {
                tracing::warn!("SKIPPED: test requires a software RDMA device (siw/rxe)");
                return;
            }
        };
    }

    /// Select the requested v3 CM device or a software provider.
    #[macro_export]
    macro_rules! require_v3_device {
        () => {{
            let requested = match std::env::var("RDMA_V3_TEST_DEVICE") {
                Ok(name) => Some(name),
                Err(std::env::VarError::NotPresent) => {
                    $crate::require_software_rdma!();
                    None
                }
                Err(error) => panic!("invalid RDMA_V3_TEST_DEVICE: {error}"),
            };
            let devices = rdma_io::cm::RdmaCmDeviceList::new().unwrap();
            let name = requested.unwrap_or_else(|| {
                devices
                    .device_names()
                    .into_iter()
                    .find(|name| name.starts_with("siw") || name.starts_with("rxe"))
                    .expect("software CM context")
            });
            devices.context_by_name(&name).expect("v3 CM device")
        }};
        (ib) => {{
            let ctx = $crate::require_v3_device!();
            if ctx.transport_type() != Some(rdma_io_sys::IBV_TRANSPORT_IB) {
                tracing::warn!("SKIPPED: test requires InfiniBand or RoCE on the selected device");
                return;
            }
            ctx
        }};
        (atomic) => {{
            let ctx = $crate::require_v3_device!(ib);
            if ctx.query_device().unwrap().atomic_cap == rdma_io_sys::IBV_ATOMIC_NONE {
                tracing::warn!("SKIPPED: test requires RDMA atomics on the selected device");
                return;
            }
            ctx
        }};
    }

    /// Discover the first non-loopback IPv4 address (for siw0 over eth0).
    ///
    /// Uses the UDP connect trick: binding to 0.0.0.0 then "connecting" to an
    /// external address causes the kernel to pick the outgoing interface IP.
    pub fn local_ip() -> String {
        use std::net::UdpSocket;
        let sock = UdpSocket::bind("0.0.0.0:0").unwrap();
        sock.connect("8.8.8.8:80").unwrap();
        sock.local_addr().unwrap().ip().to_string()
    }

    /// Return a `0.0.0.0:0` bind address for RDMA listeners.
    ///
    /// Callers should bind an RDMA listener to this address, then call
    /// `connect_addr_for()` with the listener to get the connect address
    /// with the actual assigned port.
    pub fn bind_addr() -> SocketAddr {
        "0.0.0.0:0".parse().unwrap()
    }

    /// Build a connect address from a bound listener's actual port.
    ///
    /// Combines `local_ip()` with the port assigned by RDMA CM, avoiding
    /// the TCP→RDMA port reuse race that caused EADDRINUSE flakiness.
    pub fn connect_addr_for(listener_addr: Option<SocketAddr>) -> SocketAddr {
        let port = listener_addr.expect("listener has no local address").port();
        format!("{}:{port}", local_ip()).parse().unwrap()
    }

    /// Returns `true` if the error is an `EADDRINUSE` (errno 98) from verbs.
    fn is_addr_in_use(err: &rdma_io::Error) -> bool {
        matches!(err, rdma_io::Error::Verbs(io) if io.raw_os_error() == Some(98))
    }

    /// SIW releases CM ports asynchronously on both sides of a connection.
    /// Start a fresh setup attempt each time; never retry application I/O.
    pub async fn retry_addr_in_use<T, F: Future<Output = rdma_io::Result<T>>>(
        operation: &str,
        mut setup: impl FnMut() -> F,
    ) -> rdma_io::Result<T> {
        let mut attempt = 1;
        loop {
            match setup().await {
                Err(error) if is_addr_in_use(&error) && attempt < 5 => {
                    tracing::warn!(operation, attempt, %error, "CM port in use, retrying");
                    tokio::time::sleep(std::time::Duration::from_millis(100 * attempt)).await;
                    attempt += 1;
                }
                result => return result,
            }
        }
    }

    /// Create a synchronous [`CmId`] client on `ch` and call `resolve_addr`,
    /// retrying on `EADDRINUSE`.
    ///
    /// `rdma_resolve_addr` binds the client's local ephemeral CM port and can
    /// return `EADDRINUSE` synchronously under siw. A fresh CM ID is created
    /// per attempt; the caller then drives the resulting events on `ch`.
    pub fn connect_client_cm_id_with_retry(
        ch: &rdma_io::cm::EventChannel,
        connect_addr: &SocketAddr,
    ) -> rdma_io::cm::CmId {
        use rdma_io::cm::{CmId, PortSpace};
        let mut last_err = None;
        for attempt in 0u64..5 {
            let id = CmId::new(ch, PortSpace::Tcp).unwrap();
            match id.resolve_addr(None, connect_addr, 2000) {
                Ok(()) => return id,
                Err(e) => {
                    if is_addr_in_use(&e) && attempt < 4 {
                        tracing::warn!(
                            "client resolve_addr attempt {attempt} EADDRINUSE, retrying..."
                        );
                        drop(id);
                        std::thread::sleep(std::time::Duration::from_millis(100 * (attempt + 1)));
                        last_err = Some(e);
                        continue;
                    }
                    panic!("client resolve_addr failed: {e}");
                }
            }
        }
        panic!("client resolve_addr failed after 5 attempts: {last_err:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::{enforce_software_rdma_requirement, retry_addr_in_use};

    #[tokio::test]
    async fn port_retry_restarts_setup_only_for_addr_in_use() {
        let mut attempts = 0;
        let result = retry_addr_in_use("client connect", || {
            attempts += 1;
            std::future::ready(match attempts {
                1 => Err(std::io::Error::from_raw_os_error(98).into()),
                2 => Err(std::io::Error::from_raw_os_error(22).into()),
                _ => Ok(()),
            })
        })
        .await;
        assert!(matches!(result, Err(rdma_io::Error::Verbs(e)) if e.raw_os_error() == Some(22)));
        assert_eq!(attempts, 2);
    }

    #[test]
    #[should_panic(expected = "RDMA_REQUIRE_PROVIDER=1")]
    fn required_provider_absence_is_a_hard_failure() {
        enforce_software_rdma_requirement(false, true);
    }

    #[test]
    fn optional_provider_absence_still_allows_skip_guards() {
        assert!(!enforce_software_rdma_requirement(false, false));
    }
}

/// Greeter gRPC service implementation for tonic integration tests.
///
/// Re-exports the generated proto types and provides `MyGreeter`,
/// a simple test service with unary, server-streaming, client-streaming,
/// and bidirectional-streaming RPCs.
pub mod greeter_service {
    pub mod greeter {
        tonic::include_proto!("greeter");
    }

    pub use greeter::greeter_client::GreeterClient;
    pub use greeter::greeter_server::{Greeter, GreeterServer};
    pub use greeter::{HelloReply, HelloRequest};

    use std::pin::Pin;
    use tokio_stream::{Stream, StreamExt};
    use tonic::{Request, Response, Status, Streaming};

    #[derive(Debug, Default)]
    pub struct MyGreeter;

    #[tonic::async_trait]
    impl Greeter for MyGreeter {
        async fn say_hello(
            &self,
            request: Request<HelloRequest>,
        ) -> Result<Response<HelloReply>, Status> {
            let name = request.into_inner().name;
            Ok(Response::new(HelloReply {
                message: format!("Hello {name}!"),
            }))
        }

        type ServerStreamStream =
            Pin<Box<dyn Stream<Item = Result<HelloReply, Status>> + Send + 'static>>;

        async fn server_stream(
            &self,
            request: Request<HelloRequest>,
        ) -> Result<Response<Self::ServerStreamStream>, Status> {
            let name = request.into_inner().name;
            let stream = tokio_stream::iter(0..5).map(move |i| {
                Ok(HelloReply {
                    message: format!("{name}-{i}"),
                })
            });
            Ok(Response::new(Box::pin(stream)))
        }

        async fn client_stream(
            &self,
            request: Request<Streaming<HelloRequest>>,
        ) -> Result<Response<HelloReply>, Status> {
            let mut stream = request.into_inner();
            let mut names = Vec::new();
            while let Some(req) = stream.next().await {
                names.push(req?.name);
            }
            Ok(Response::new(HelloReply {
                message: format!("Hello {}!", names.join(", ")),
            }))
        }

        type BidiStreamStream =
            Pin<Box<dyn Stream<Item = Result<HelloReply, Status>> + Send + 'static>>;

        async fn bidi_stream(
            &self,
            request: Request<Streaming<HelloRequest>>,
        ) -> Result<Response<Self::BidiStreamStream>, Status> {
            let mut stream = request.into_inner();
            let (tx, rx) = tokio::sync::mpsc::channel(16);
            tokio::spawn(async move {
                while let Some(Ok(req)) = stream.next().await {
                    let reply = HelloReply {
                        message: format!("echo: {}", req.name),
                    };
                    if tx.send(Ok(reply)).await.is_err() {
                        break;
                    }
                }
            });
            Ok(Response::new(Box::pin(
                tokio_stream::wrappers::ReceiverStream::new(rx),
            )))
        }
    }
}

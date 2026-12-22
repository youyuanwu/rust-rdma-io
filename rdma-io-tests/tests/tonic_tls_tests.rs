//! Tonic gRPC over RDMA with TLS (OpenSSL via tonic-tls) integration tests.
//!
//! Uses [`rcgen`] to generate self-signed server and client certs at test time.
//! Each side directly trusts the other's self-signed cert (no CA needed).
//! Verifies mTLS gRPC over RDMA end-to-end.
//!
//! Each test exercises unary, server-streaming, and bidi-streaming gRPC
//! against a single TLS server to avoid siw resource cleanup races.

use std::time::Duration;

use openssl::ssl::{SslAcceptor, SslConnector, SslMethod, SslVerifyMode};
use openssl::x509::X509;
use rdma_io::v3::stream::SendRecvConfig;
use rdma_io_tests::require_v3_device;
use tokio_stream::StreamExt;
use tonic::Request;
use tonic::transport::Channel;

use rdma_io_tests::greeter_service::*;
use rdma_io_tests::test_helpers::local_ip;

mod tonic_common;
use tonic_common::{Protocol, run};

// ---------------------------------------------------------------------------
// Test certificate generation (rcgen)
// ---------------------------------------------------------------------------

struct TestPki {
    server_cert_pem: Vec<u8>,
    server_key_pem: Vec<u8>,
    client_cert_pem: Vec<u8>,
    client_key_pem: Vec<u8>,
}

fn generate_test_pki() -> TestPki {
    // Self-signed server cert
    let server_key = rcgen::KeyPair::generate().unwrap();
    let mut server_params = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap();
    server_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "localhost");
    if let Ok(ip) = local_ip().parse::<std::net::IpAddr>() {
        server_params
            .subject_alt_names
            .push(rcgen::SanType::IpAddress(ip));
    }
    let server_cert = server_params.self_signed(&server_key).unwrap();
    let server_cert_pem = server_cert.pem().into_bytes();
    let server_key_pem = server_key.serialize_pem().into_bytes();

    // Self-signed client cert
    let client_key = rcgen::KeyPair::generate().unwrap();
    let mut client_params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
    client_params
        .distinguished_name
        .push(rcgen::DnType::CommonName, "test-client");
    let client_cert = client_params.self_signed(&client_key).unwrap();
    let client_cert_pem = client_cert.pem().into_bytes();
    let client_key_pem = client_key.serialize_pem().into_bytes();

    TestPki {
        server_cert_pem,
        server_key_pem,
        client_cert_pem,
        client_key_pem,
    }
}

// ---------------------------------------------------------------------------
// Server + client setup with TLS
// ---------------------------------------------------------------------------

fn tls() -> Option<(SslAcceptor, SslConnector)> {
    let pki = generate_test_pki();

    // --- Server TLS ---
    let mut acceptor_builder =
        SslAcceptor::mozilla_intermediate_v5(SslMethod::tls_server()).expect("SslAcceptor builder");
    acceptor_builder
        .set_certificate(&X509::from_pem(&pki.server_cert_pem).expect("parse server cert"))
        .expect("set server cert");
    acceptor_builder
        .set_private_key(
            &openssl::pkey::PKey::private_key_from_pem(&pki.server_key_pem)
                .expect("parse server key"),
        )
        .expect("set server key");
    // Require client certificates (mTLS)
    acceptor_builder.set_verify(SslVerifyMode::PEER | SslVerifyMode::FAIL_IF_NO_PEER_CERT);
    // Trust the client's self-signed cert directly
    acceptor_builder
        .cert_store_mut()
        .add_cert(X509::from_pem(&pki.client_cert_pem).expect("parse client cert"))
        .expect("add client cert to trust store");
    // h2 ALPN for gRPC (wire format: length-prefixed protocol name)
    const ALPN_H2_WIRE: &[u8] = b"\x02h2";
    acceptor_builder
        .set_alpn_protos(ALPN_H2_WIRE)
        .expect("set ALPN");
    let acceptor = acceptor_builder.build();

    // --- Client TLS ---
    let mut connector_builder =
        SslConnector::builder(SslMethod::tls_client()).expect("SslConnector builder");
    // Trust the server's self-signed cert directly
    connector_builder
        .cert_store_mut()
        .add_cert(X509::from_pem(&pki.server_cert_pem).expect("parse server cert"))
        .expect("add server cert to client trust store");
    // Client certificate (mTLS)
    connector_builder
        .set_certificate(&X509::from_pem(&pki.client_cert_pem).expect("parse client cert"))
        .expect("set client cert");
    connector_builder
        .set_private_key(
            &openssl::pkey::PKey::private_key_from_pem(&pki.client_key_pem)
                .expect("parse client key"),
        )
        .expect("set client key");
    // h2 ALPN
    connector_builder
        .set_alpn_protos(ALPN_H2_WIRE)
        .expect("set ALPN");
    Some((acceptor, connector_builder.build()))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

/// Generic TLS test body: unary, server-streaming, and bidi-streaming gRPC
/// over RDMA with mTLS. All RPC patterns are exercised against a single TLS
/// server to avoid siw resource cleanup races.
async fn tonic_tls_over_rdma_generic(mut client: GreeterClient<Channel>) {
    // -- Unary --
    let response = tokio::time::timeout(
        Duration::from_secs(10),
        client.say_hello(Request::new(HelloRequest {
            name: "TLS-RDMA".into(),
        })),
    )
    .await
    .expect("gRPC unary call timed out")
    .expect("gRPC unary call failed");
    assert_eq!(response.into_inner().message, "Hello TLS-RDMA!");
    tracing::info!("TLS unary call succeeded");

    // -- Server streaming --
    let response = tokio::time::timeout(
        Duration::from_secs(10),
        client.server_stream(Request::new(HelloRequest { name: "tls".into() })),
    )
    .await
    .expect("gRPC server_stream call timed out")
    .expect("gRPC server_stream call failed");
    let mut stream = response.into_inner();
    let mut messages = Vec::new();
    while let Some(reply) = stream.next().await {
        messages.push(reply.expect("stream error").message);
    }
    assert_eq!(messages, vec!["tls-0", "tls-1", "tls-2", "tls-3", "tls-4"]);
    tracing::info!("TLS server stream succeeded");

    // -- Bidi streaming --
    let request_stream = tokio_stream::iter(["alpha", "beta"].into_iter().map(|n| HelloRequest {
        name: n.to_string(),
    }));
    let response = tokio::time::timeout(
        Duration::from_secs(10),
        client.bidi_stream(Request::new(request_stream)),
    )
    .await
    .expect("gRPC bidi_stream call timed out")
    .expect("gRPC bidi_stream call failed");
    let mut stream = response.into_inner();
    let mut messages = Vec::new();
    while let Some(reply) = stream.next().await {
        messages.push(reply.expect("stream error").message);
    }
    assert_eq!(messages, vec!["echo: alpha", "echo: beta"]);
    tracing::info!("TLS bidi stream succeeded");
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn tonic_tls_over_rdma() {
    run(
        require_v3_device!(),
        Protocol::SendRecv(SendRecvConfig::default()),
        tls(),
        tonic_tls_over_rdma_generic,
    )
    .await;
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn tonic_tls_over_rdma_ring() {
    run(
        require_v3_device!(ib),
        Protocol::CreditRing,
        tls(),
        tonic_tls_over_rdma_generic,
    )
    .await;
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 2))]
async fn tonic_tls_over_rdma_read_ring() {
    run(
        require_v3_device!(ib),
        Protocol::ReadRing,
        tls(),
        tonic_tls_over_rdma_generic,
    )
    .await;
}

// ===========================================================================
// concurrent_unary_load_tls — N concurrent in-flight unary RPCs multiplexed
// over a single mTLS h2 connection, sustained over several rounds. Mirrors the
// bench tool's `rh2 --in-flight` (concurrent RPCs per connection) at unit-test
// scale, exercising the encrypted concurrent-RPC gRPC-over-RDMA path — the
// scenario the read-ring deadlock lived in
// (docs/archive/v1/bugs/read-ring-concurrent-stream-deadlock.md).
// ===========================================================================

async fn concurrent_unary_load_tls(client: GreeterClient<Channel>) {
    const IN_FLIGHT: usize = 8;
    const ROUNDS: usize = 8;
    let payload = "x".repeat(64);

    for round in 0..ROUNDS {
        let mut handles = Vec::with_capacity(IN_FLIGHT);
        for i in 0..IN_FLIGHT {
            let mut c = client.clone(); // clones share the one mTLS h2 connection
            let name = format!("{payload}-{round}-{i}");
            handles.push(tokio::spawn(async move {
                let resp = tokio::time::timeout(
                    Duration::from_secs(20),
                    c.say_hello(Request::new(HelloRequest { name: name.clone() })),
                )
                .await
                .expect("concurrent TLS gRPC call timed out")
                .expect("concurrent TLS gRPC call failed");
                assert_eq!(resp.into_inner().message, format!("Hello {name}!"));
            }));
        }
        for h in handles {
            h.await.unwrap();
        }
    }
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 4))]
async fn concurrent_unary_load_tls_default() {
    // Non-iWARP only: same reason as concurrent_unary_load_default — h2 flow
    // control does not bound transport-level Sends below the send-recv recv-pool
    // depth, so concurrent streams can overrun it, which is a fatal
    // LOC_QP_OP_ERR (BrokenPipe) on iWARP (no RNR) but RNR-retried on RoCE/IB.
    run(
        require_v3_device!(ib),
        Protocol::SendRecv(SendRecvConfig::for_depth(8).unwrap()),
        tls(),
        concurrent_unary_load_tls,
    )
    .await;
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 4))]
async fn concurrent_unary_load_tls_ring() {
    run(
        require_v3_device!(ib),
        Protocol::CreditRing,
        tls(),
        concurrent_unary_load_tls,
    )
    .await;
}

#[test_log::test(tokio::test(flavor = "multi_thread", worker_threads = 4))]
async fn concurrent_unary_load_tls_read_ring() {
    run(
        require_v3_device!(ib),
        Protocol::ReadRing,
        tls(),
        concurrent_unary_load_tls,
    )
    .await;
}

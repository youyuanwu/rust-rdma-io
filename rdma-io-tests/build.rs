fn main() {
    println!("cargo:rerun-if-changed=tests/rsocket_peer.c");
    println!("cargo:rerun-if-changed=proto/greeter.proto");
    cc::Build::new()
        .file("tests/rsocket_peer.c")
        .compile("rsocket_peer");

    tonic_prost_build::configure()
        .build_server(true)
        .build_client(true)
        .compile_protos(&["proto/greeter.proto"], &["proto"])
        .expect("Failed to compile greeter.proto");
}

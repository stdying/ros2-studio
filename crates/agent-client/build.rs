//! Generates the Rust client of the Agent protocol from `contracts/proto` (spec §6.1).
//!
//! protoc comes from `protoc-bin-vendored`, so no protoc needs to be installed. Only the
//! client is generated: Studio is the client, the Agent (C++) the server.

use std::path::PathBuf;

/// The files of the `ros2studio.agent.v1` package (imports pull in the rest).
const PROTOS: &[&str] = &["ros2studio/agent/v1/agent.proto"];

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let proto_root = manifest.join("../../contracts/proto");
    let protos: Vec<PathBuf> = PROTOS.iter().map(|p| proto_root.join(p)).collect();

    let protoc = protoc_bin_vendored::protoc_bin_path().expect("protoc-bin-vendored has no protoc for this host");
    let mut config = tonic_prost_build::Config::new();
    config.protoc_executable(protoc);

    tonic_prost_build::configure()
        .build_server(false)
        .build_transport(true)
        .compile_with_config(config, &protos, std::slice::from_ref(&proto_root))
        .unwrap_or_else(|e| panic!("cannot generate the Agent protocol code: {e}"));

    // Any change under contracts/proto regenerates (imports are not listed above).
    println!("cargo::rerun-if-changed={}", proto_root.join("ros2studio").display());
}

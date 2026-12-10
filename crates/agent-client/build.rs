//! Generates the Rust code of the Agent protocol from `contracts/proto` (spec §6.1).
//!
//! protoc comes from `protoc-bin-vendored`, so no protoc needs to be installed. Studio is the
//! client, the Agent (C++) the server: the server side is generated for this crate's tests
//! only (a mock Agent), behind `#[cfg(test)]`.

use std::path::PathBuf;

/// The files of the `ros2studio.agent.v1` package (imports pull in the rest).
const PROTOS: &[&str] = &["ros2studio/agent/v1/agent.proto"];

/// Large payloads decode as `bytes::Bytes` slices of the received buffer, not copies.
const BYTES_FIELDS: &[&str] = &[".ros2studio.agent.v1.RawMessage.cdr", ".ros2studio.agent.v1.FileChunk.data"];

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let proto_root = manifest.join("../../contracts/proto");
    let protos: Vec<PathBuf> = PROTOS.iter().map(|p| proto_root.join(p)).collect();

    let protoc = protoc_bin_vendored::protoc_bin_path().expect("protoc-bin-vendored has no protoc for this host");
    let mut config = tonic_prost_build::Config::new();
    config.protoc_executable(protoc);

    let mut builder = tonic_prost_build::configure()
        .build_client(true)
        .build_server(true)
        .server_mod_attribute(".", "#[cfg(test)]")
        .generate_default_stubs(true)
        .build_transport(true)
        // Maps (`TransformSpec.options`) as `BTreeMap`, as in the Port types.
        .btree_map(".");
    for field in BYTES_FIELDS {
        builder = builder.bytes(field);
    }
    builder
        .compile_with_config(config, &protos, std::slice::from_ref(&proto_root))
        .unwrap_or_else(|e| panic!("cannot generate the Agent protocol code: {e}"));

    // Any change under contracts/proto regenerates (imports are not listed above).
    println!("cargo::rerun-if-changed={}", proto_root.join("ros2studio").display());
}

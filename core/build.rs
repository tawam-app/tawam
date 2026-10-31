//! Compiles proto/tawam/v1/*.proto into Rust with prost. Uses protox (a pure-Rust
//! protobuf compiler), so building Tawam doesn't need `protoc` installed.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let proto_dir = "../proto";
    let files = ["tawam/v1/tawam.proto"];
    let descriptors = protox::compile(files, [proto_dir])?;
    prost_build::Config::new()
        // Much bigger than the other bodies; boxed so every Envelope isn't that size.
        .boxed(".tawam.v1.Envelope.body.notification_posted")
        .compile_fds(descriptors)?;
    for file in files {
        println!("cargo:rerun-if-changed={proto_dir}/{file}");
    }
    Ok(())
}

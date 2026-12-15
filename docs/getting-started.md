# Getting started

Install `laravel-rust-zipstream`, register `ZipStreamServiceProvider`, and stream your first ZIP archive from a Laravel for Rust route or standalone Tokio task.

## Prerequisites

- Rust 1.99 or newer (edition 2024).
- `laravel-rust` 0.3 for the Laravel adapter crate (`laravel-rust-zipstream-core` has no framework dependency).

## Installation

Add the adapter crate from Git:

```shellscript
cargo add --git https://github.com/bowerbird-si/laravel-rust-zipstream laravel-rust-zipstream
```

Or add it to `Cargo.toml`:

```toml
[dependencies]
laravel-rust-zipstream = { git = "https://github.com/bowerbird-si/laravel-rust-zipstream" }
```

To use the framework-free ZIP/ZIP64 streaming engine without Laravel for Rust, depend on `laravel-rust-zipstream-core` instead.

## Write an archive to disk

This example writes `archive.zip` from an in-memory entry, a local file, and an empty directory:

```rust
use laravel_rust_zipstream::Zip;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let files = tempfile::tempdir()?;
    let local = files.path().join("local.txt");
    std::fs::write(&local, "Read from a local file.")?;
    let bytes = Zip::create(Some("archive.zip"))
        .add_raw("Read from memory.", "hello.txt")?
        .add_local(local, None)?
        .add_directory("empty")?
        .save_to(".")
        .await?;
    println!("Wrote {bytes} bytes to archive.zip");
    Ok(())
}
```

## Stream a ZIP download from a Laravel route

Register `ZipStreamServiceProvider` on your `Application` so `Zip::create` reads `ZipStreamConfig` and the registered `ZipFactory`, then return `ZipBuilder::response().await?` from a route handler:

```rust
use laravel::{Application, http::Streamed};
use laravel_rust_zipstream::{Zip, ZipStreamServiceProvider};

async fn download() -> laravel::Result<Streamed> {
    Ok(Zip::create(Some("reports"))
        .add_raw("Quarterly report", "report.txt")?
        .response()
        .await?)
}

fn main() -> std::process::ExitCode {
    Application::configure()
        .with_providers(|providers| {
            providers.add(ZipStreamServiceProvider::new());
        })
        .with_routing(|routes, _config| {
            routes.routes(|router| {
                router.get("/reports.zip", download);
            });
        })
        .run()
}
```

When `predict_size` is enabled (the default) and every entry uses `CompressionMethod::Store` with a known size, `response()` calculates the exact ZIP64/ZIP byte count before streaming and sets the `Content-Length` header alongside `Content-Disposition` and `X-Accel-Buffering: no`.

## Next

- [Configuration](configuration.md) to tune compression, conflict resolution, limits, and local roots.
- [Cookbook](cookbook.md) for Storage disk archives, stream caching, events, and custom sources.
- [Security](security.md) before enabling remote HTTP sources or accepting user-supplied paths.

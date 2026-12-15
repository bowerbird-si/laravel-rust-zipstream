//! Write a ZIP archive from in-memory and local files.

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

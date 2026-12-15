//! Register a Laravel route that streams a ZIP archive.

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

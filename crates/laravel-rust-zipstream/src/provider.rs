use std::sync::Arc;

use laravel::{
    config::{Config, Env},
    container::{Container, Registrar},
    foundation::ServiceProvider,
};

use crate::{ZipFactory, ZipStreamConfig};

/// PHP's `STS\ZipStream\ZipStreamServiceProvider`.
///
/// ```
/// use laravel::Application;
/// use laravel_rust_zipstream::ZipStreamServiceProvider;
/// let _app = Application::configure().with_providers(|providers| {
///     providers.add(ZipStreamServiceProvider::new());
/// });
/// ```
#[derive(Default, Debug, Clone, Copy)]
#[non_exhaustive]
pub struct ZipStreamServiceProvider;

impl ZipStreamServiceProvider {
    /// Creates PHP's `ZipStreamServiceProvider`.
    pub const fn new() -> Self {
        Self
    }
}

impl ServiceProvider for ZipStreamServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
        if config.get::<Arc<ZipFactory>>().is_none() {
            config.set(Arc::new(ZipFactory::default()));
        }
    }

    fn register(&self, app: &mut Registrar) {
        app.instance_as(app.config().section::<Arc<ZipFactory>>().clone());
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.config()
            .section::<ZipStreamConfig>()
            .validate()
            .map_err(|error| laravel::abort_with(500, error.to_string()))
    }
}

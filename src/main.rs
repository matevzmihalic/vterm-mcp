mod cast;
mod error;
mod images;
mod keys;
mod registry;
mod screen;
mod server;
mod session;

use anyhow::Result;
use rmcp::{ServiceExt, transport::stdio};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();

    tracing::info!("vterm-mcp starting");
    let service = server::VtermServer::new().serve(stdio()).await?;
    service.waiting().await?;
    Ok(())
}

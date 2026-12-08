use anyhow::Result;
use timy_indexer::config::{Config, LogFormat};
use tracing_subscriber::{EnvFilter, fmt};

#[tokio::main]
async fn main() -> Result<()> {
    // `.env` is optional; real deployments use the process environment.
    let _ = dotenvy::dotenv();
    let cfg = Config::from_env()?;

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    match cfg.log_format {
        LogFormat::Json => fmt().json().with_env_filter(filter).with_current_span(true).init(),
        LogFormat::Pretty => fmt().with_env_filter(filter).init(),
    }

    timy_indexer::app::run(cfg).await
}

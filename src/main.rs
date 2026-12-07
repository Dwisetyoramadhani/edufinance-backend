mod app;
mod auth;
mod config;
mod domain;
mod error;
mod features;
mod shared;
mod state;

use sqlx::mysql::MySqlPoolOptions;
use state::AppState;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let config = config::Config::from_env()?;
    let pool = MySqlPoolOptions::new()
        .max_connections(10)
        .connect(&config.database_url)
        .await?;
    tokio::fs::create_dir_all(&config.upload_dir).await?;
    let app = app::router(AppState {
        pool,
        jwt_secret: config.jwt_secret,
        upload_dir: config.upload_dir,
    });
    let listener = tokio::net::TcpListener::bind(config.bind_addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

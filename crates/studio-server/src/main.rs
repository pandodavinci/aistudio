//! studiod: the local music server. Owns the GPU; serves REST, WebSocket events and MCP.

mod api;
mod mcp;
mod state;

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,studio=debug".into()),
        )
        .init();
    let port: u16 = std::env::var("STUDIO_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(studio_core::DEFAULT_PORT);
    let (state, queue) = state::AppState::new()?;
    tokio::spawn(state.clone().run_queue(queue));

    let app = api::routes().merge(mcp::routes(state.clone())).with_state(state.clone());
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    tracing::info!("studiod on http://127.0.0.1:{port} (data: {})", studio_core::paths::data_dir().display());
    for m in state.models() {
        tracing::info!("music model {:<20} {}", m.id, if m.available { "available" } else { "not installed" });
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    tracing::info!("shutting down: unloading models");
    state.unload().await;
    Ok(())
}

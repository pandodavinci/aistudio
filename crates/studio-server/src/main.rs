//! studiod: the local music server. Owns the GPU; serves REST, WebSocket events and MCP.

mod api;
mod mcp;
mod state;

use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    // Terminal: short. File (<data>/logs/studiod.log): everything we log, for diagnosing sessions.
    use tracing_subscriber::{EnvFilter, Layer, layer::SubscriberExt, util::SubscriberInitExt};
    let logs = studio_core::paths::logs_dir();
    std::fs::create_dir_all(&logs)?;
    let log_path = logs.join("studiod.log");
    if std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 10 << 20) {
        let _ = std::fs::rename(&log_path, logs.join("studiod.log.old"));
    }
    let file = std::fs::OpenOptions::new().create(true).append(true).open(&log_path)?;
    let filter = || EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "warn,studiod=info,studio_engine=info,tower_http=info".into());
    tracing_subscriber::registry()
        // File layer first: span fields are formatted once by the first layer, so this keeps
        // terminal colour codes out of the log file.
        .with(tracing_subscriber::fmt::layer().with_ansi(false).with_writer(std::sync::Mutex::new(file)).with_filter(filter()))
        .with(tracing_subscriber::fmt::layer().with_target(false).compact().with_filter(filter()))
        .init();
    tracing::info!("===== studiod session start (pid {}) =====", std::process::id());
    let port: u16 = std::env::var("STUDIO_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(studio_core::DEFAULT_PORT);
    let (state, queue) = state::AppState::new()?;
    tokio::spawn(state.clone().run_queue(queue));

    let trace = tower_http::trace::TraceLayer::new_for_http()
        .make_span_with(tower_http::trace::DefaultMakeSpan::new().level(tracing::Level::INFO))
        .on_request(())
        .on_response(tower_http::trace::DefaultOnResponse::new().level(tracing::Level::INFO));
    let app = api::routes().merge(mcp::routes(state.clone())).with_state(state.clone()).layer(trace);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    tracing::info!("studiod on http://127.0.0.1:{port} (data: {}, log: {})", studio_core::paths::data_dir().display(), log_path.display());
    for m in state.models() {
        tracing::info!("music model {:<20} {}", m.id, if m.available { "available" } else { "not installed" });
    }
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    tracing::info!("stopping: freeing the GPU…");
    state.unload().await;
    tracing::info!("stopped; GPU freed");
    Ok(())
}

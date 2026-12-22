//! studiod: the local music server. Owns the GPU; serves REST, WebSocket events and MCP.

mod api;
mod ears;
mod mcp;
mod state;
#[cfg(test)]
mod tests;

use anyhow::Result;
use clap::Parser;

/// Local music server: REST + WebSocket for the GUI, MCP at /mcp for agents. Runs fine alone.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Port on 127.0.0.1 (env STUDIO_PORT).
    #[arg(long, env = "STUDIO_PORT", default_value_t = studio_core::DEFAULT_PORT)]
    port: u16,
    /// Unload the music model after this many idle minutes; 0 = keep it loaded (env STUDIO_IDLE_UNLOAD).
    #[arg(long, env = "STUDIO_IDLE_UNLOAD", default_value_t = 10)]
    idle_unload: u64,
    /// Stop when the last open app closes. The app passes this when it starts the server itself.
    #[arg(long)]
    with_app: bool,
}

/// Ctrl-C, or SIGTERM on Unix (kill, systemd, closing a terminal tab).
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(windows)]
    {
        let mut close = tokio::signal::windows::ctrl_close().expect("console close handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = close.recv() => {}
        }
    }
}

/// How long requests under way may take once the server stops. The GPU is freed only after that.
const LAST_REQUESTS: std::time::Duration = std::time::Duration::from_secs(3);

/// Serve until `stopping` is cancelled, then let the requests under way end, but not for long: a client
/// that waits for a job, or never hangs up, must not keep the model on the GPU.
async fn serve(listener: tokio::net::TcpListener, app: axum::Router, stopping: studio_engine::CancellationToken) -> Result<()> {
    let too_long = async {
        stopping.cancelled().await;
        tokio::time::sleep(LAST_REQUESTS).await;
    };
    tokio::select! {
        served = axum::serve(listener, app).with_graceful_shutdown(stopping.clone().cancelled_owned()) => served?,
        _ = too_long => tracing::warn!("some requests are still open: stopping without them"),
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = Args::parse();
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
    let port = args.port;
    let (state, queue) = state::AppState::new()?;
    tokio::spawn(state.clone().run_queue(queue));
    let (first, then) = (state.clone(), state.clone());
    tokio::spawn(async move {
        first.measure_missing_beats().await;
        then.compress_library().await;
    });
    if args.idle_unload > 0 {
        tokio::spawn(state.clone().idle_unloader(std::time::Duration::from_secs(args.idle_unload * 60)));
    }

    let trace = tower_http::trace::TraceLayer::new_for_http()
        .make_span_with(tower_http::trace::DefaultMakeSpan::new().level(tracing::Level::INFO))
        .on_request(())
        .on_response(tower_http::trace::DefaultOnResponse::new().level(tracing::Level::INFO));
    let stopping = studio_engine::CancellationToken::new();
    let app = api::routes().merge(mcp::routes(state.clone(), stopping.clone())).with_state(state.clone()).layer(trace);
    let listener = match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(l) => l,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            anyhow::bail!("port {port} is in use: is studiod already running? (or pick another with --port)")
        }
        Err(e) => return Err(e.into()),
    };
    tracing::info!("studiod on http://127.0.0.1:{port} (data: {}, log: {})", studio_core::paths::data_dir().display(), log_path.display());
    for m in state.models() {
        tracing::info!("music model {:<20} {}", m.id, if m.available { "available" } else { "not installed" });
        if let (false, Some(n), true) = (m.available, &m.note, m.id == "ace-music-flash") {
            tracing::warn!("{n}");
        }
    }
    tracing::info!("MCP: claude mcp add --transport http studio http://127.0.0.1:{port}/mcp");
    if args.idle_unload > 0 {
        tracing::info!("the music model loads on the first generation and unloads after {} idle min", args.idle_unload);
    }
    let (watched, with_app) = (state.clone(), args.with_app);
    let stop = stopping.clone();
    tokio::spawn(async move {
        tokio::select! {
            _ = shutdown_signal() => {}
            _ = watched.last_app_closed(), if with_app => tracing::info!("the app was closed"),
        }
        stop.cancel();
    });
    serve(listener, app, stopping).await?;
    tracing::info!("stopping: freeing the GPU…");
    state.shutdown().await;
    tracing::info!("stopped; GPU freed");
    Ok(())
}

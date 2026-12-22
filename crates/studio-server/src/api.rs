//! REST + WebSocket routes (docs/api.md).

use axum::{
    Json, Router,
    extract::{Path, Query, State, WebSocketUpgrade, ws::Message},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch, post},
};
use serde_json::json;
use studio_core::*;

use crate::state::{Conflict, NotFound, Shared};

pub fn routes() -> Router<Shared> {
    Router::new()
        .route("/api/health", get(|| async { Json(json!({"ok": true, "soundfont": studio_engine::synth::soundfont().is_some()})) }))
        .route("/api/songs", get(songs))
        .route("/api/songs/{id}", get(song).patch(edit_song).delete(delete_song))
        .route("/api/songs/{id}/split", post(split))
        .route("/api/songs/{id}/describe", get(describe))
        .route("/api/songs/{id}/retake", post(retake))
        .route("/api/songs/{id}/transcribe", post(transcribe))
        .route("/api/songs/{id}/midi", post(add_midi))
        .route("/api/songs/{id}/midi/{track}", patch(edit_midi).delete(delete_midi))
        .route("/api/songs/{id}/export", post(export))
        .route("/api/songs/{id}/game", post(export_game))
        .route("/api/songs/{id}/arrange", post(arrange))
        .route("/api/samples", get(async || Json(studio_synth::samples::list())).post(add_sample))
        .route("/api/jobs", get(jobs))
        .route("/api/jobs/{id}", get(job))
        .route("/api/jobs/{id}/cancel", post(cancel))
        .route("/api/generate", post(generate))
        .route("/api/import", post(import))
        .route("/api/music-models", get(music_models))
        .route("/api/models", get(models))
        .route("/api/models/unload", post(unload))
        .route("/api/events", get(events))
        .route("/api/view", get(view).put(set_view))
        .route("/api/agent/undo", post(undo))
        .route("/api/agent/redo", post(redo))
}

pub struct ApiError(StatusCode, String);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

fn bad(e: anyhow::Error) -> ApiError {
    let code = if e.is::<Conflict>() {
        StatusCode::CONFLICT
    } else if e.is::<NotFound>() {
        StatusCode::NOT_FOUND
    } else {
        StatusCode::BAD_REQUEST
    };
    ApiError(code, format!("{e:#}"))
}

async fn songs(State(s): State<Shared>) -> Json<Vec<Song>> {
    Json(s.songs.read().await.clone())
}

async fn song(State(s): State<Shared>, Path(id): Path<String>) -> Result<Json<Song>, ApiError> {
    s.song(&id).await.map(Json).ok_or(ApiError(StatusCode::NOT_FOUND, "no such song".into()))
}

async fn edit_song(State(s): State<Shared>, Path(id): Path<String>, Json(edit): Json<SongEdit>) -> Result<Json<Song>, ApiError> {
    s.edit_song(&id, edit).await.map(Json).map_err(bad)
}

async fn delete_song(State(s): State<Shared>, Path(id): Path<String>) -> Result<Json<serde_json::Value>, ApiError> {
    s.delete_song(&id).await.map(|_| Json(json!({"deleted": id}))).map_err(bad)
}

#[derive(serde::Deserialize)]
struct DescribeQuery {
    /// Describe the sound of this track, or of the "mix". Without it: the song, bar by bar.
    track: Option<String>,
}

async fn describe(State(s): State<Shared>, Path(id): Path<String>, Query(q): Query<DescribeQuery>) -> Result<Json<serde_json::Value>, ApiError> {
    match q.track.as_deref() {
        None => s.describe_song(&id).await,
        Some("mix") => s.describe_sound(&id, None, None).await,
        Some(t) => s.describe_sound(&id, Some(t), None).await,
    }
    .map(Json)
    .map_err(bad)
}

async fn split(State(s): State<Shared>, Path(id): Path<String>) -> Result<Json<Job>, ApiError> {
    s.submit(JobSpec::Split { song_id: id }).await.map(Json).map_err(bad)
}

async fn transcribe(State(s): State<Shared>, Path(id): Path<String>, Json(r): Json<TranscribeRequest>) -> Result<Json<Job>, ApiError> {
    s.submit(JobSpec::Transcribe { song_id: id, track: r.track }).await.map(Json).map_err(bad)
}

async fn add_midi(State(s): State<Shared>, Path(id): Path<String>, Json(e): Json<MidiEdit>) -> Result<Json<Song>, ApiError> {
    s.write_midi(&id, None, e, None).await.map(|(song, _)| Json(song)).map_err(bad)
}

async fn edit_midi(State(s): State<Shared>, Path((id, track)): Path<(String, String)>, Json(e): Json<MidiEdit>) -> Result<Json<Song>, ApiError> {
    s.write_midi(&id, Some(&track), e, None).await.map(|(song, _)| Json(song)).map_err(bad)
}

async fn delete_midi(State(s): State<Shared>, Path((id, track)): Path<(String, String)>) -> Result<Json<Song>, ApiError> {
    s.delete_midi(&id, &track).await.map(Json).map_err(bad)
}

async fn retake(State(s): State<Shared>, Path(id): Path<String>, Json(r): Json<RetakeRequest>) -> Result<Json<Job>, ApiError> {
    s.submit(JobSpec::Retake { song_id: id, from_secs: r.from_secs, seed: r.seed }).await.map(Json).map_err(bad)
}

async fn add_sample(State(s): State<Shared>, Json(new): Json<NewSample>) -> Result<Json<serde_json::Value>, ApiError> {
    s.add_sample(new).await.map(|name| Json(json!({"name": name}))).map_err(bad)
}

async fn export_game(State(s): State<Shared>, Path(id): Path<String>, Json(req): Json<GameExport>) -> Result<Json<ExportResult>, ApiError> {
    s.export_game(&id, req).await.map(Json).map_err(bad)
}

async fn arrange(State(s): State<Shared>, Path(id): Path<String>, Json(req): Json<ArrangeRequest>) -> Result<Json<Song>, ApiError> {
    s.arrange(&id, req).await.map(Json).map_err(bad)
}

async fn export(State(s): State<Shared>, Path(id): Path<String>, Json(req): Json<ExportRequest>) -> Result<Json<ExportResult>, ApiError> {
    s.export(&id, req).await.map(Json).map_err(bad)
}

async fn jobs(State(s): State<Shared>) -> Json<Vec<Job>> {
    Json(s.jobs.read().unwrap().clone())
}

async fn job(State(s): State<Shared>, Path(id): Path<String>) -> Result<Json<Job>, ApiError> {
    s.job(&id).map(Json).ok_or(ApiError(StatusCode::NOT_FOUND, "no such job".into()))
}

async fn cancel(State(s): State<Shared>, Path(id): Path<String>) -> Result<Json<Job>, ApiError> {
    s.cancel(&id).map(Json).map_err(bad)
}

async fn generate(State(s): State<Shared>, Json(req): Json<GenerateRequest>) -> Result<Json<Job>, ApiError> {
    s.submit(JobSpec::Generate(req)).await.map(Json).map_err(bad)
}

async fn import(State(s): State<Shared>, Json(req): Json<ImportRequest>) -> Result<Json<Job>, ApiError> {
    s.submit(JobSpec::Import(req)).await.map(Json).map_err(bad)
}

async fn music_models(State(s): State<Shared>) -> Json<Vec<ModelInfo>> {
    Json(s.models())
}

async fn models(State(s): State<Shared>) -> Json<serde_json::Value> {
    Json(json!({"state": s.model_state()}))
}

async fn unload(State(s): State<Shared>) -> Result<Json<serde_json::Value>, ApiError> {
    s.unload().await.map_err(|e| bad(e.into()))?;
    Ok(Json(json!({"state": "unloaded"})))
}

async fn view(State(s): State<Shared>) -> Json<Option<View>> {
    Json(s.view())
}

async fn set_view(State(s): State<Shared>, Json(v): Json<View>) -> Json<serde_json::Value> {
    s.set_view(Some(v));
    Json(json!({"ok": true}))
}

async fn undo(State(s): State<Shared>) -> Result<Json<AgentChange>, ApiError> {
    s.undo(None, false).await.map(Json).map_err(bad)
}

async fn redo(State(s): State<Shared>) -> Result<Json<AgentChange>, ApiError> {
    s.undo(None, true).await.map(Json).map_err(bad)
}

/// Counts an open app; when the last one closes there is no view any more.
struct AppGuard(Shared);

impl AppGuard {
    fn new(s: Shared) -> Self {
        s.apps.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(s)
    }
}

impl Drop for AppGuard {
    fn drop(&mut self) {
        if self.0.apps.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            self.0.set_view(None);
        }
    }
}

#[derive(serde::Deserialize)]
struct EventsQuery {
    /// The desktop app says so: it follows `app` commands.
    #[serde(default)]
    app: Option<u8>,
}

async fn events(State(s): State<Shared>, Query(q): Query<EventsQuery>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |mut socket| async move {
        let _app = q.app.map(|_| AppGuard::new(s.clone()));
        let mut rx = s.events.subscribe();
        // Start with the current model state so clients don't need a second request.
        let hello = serde_json::to_string(&Event::Models { state: s.model_state() }).unwrap();
        if socket.send(Message::Text(hello.into())).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Ok(ev) => {
                        let text = serde_json::to_string(&ev).unwrap();
                        if socket.send(Message::Text(text.into())).await.is_err() { break; }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => break,
                },
                msg = socket.recv() => if !matches!(msg, Some(Ok(_))) { break },
            }
        }
    })
}

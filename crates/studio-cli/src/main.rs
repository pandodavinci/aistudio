//! Dev CLI: run step 1 (generate) or step 2 (import to tracks) without the server.

mod mcp;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use std::path::PathBuf;
use studio_core::GenerateRequest;
use studio_engine::{CancellationToken, backend::ProgressFn, catalog};

#[derive(Parser)]
#[command(name = "studio", about = "Studio dev CLI")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// MCP over stdio for agents: starts studiod if it is not running, then relays to it.
    /// `claude mcp add studio -- /path/to/studio mcp`
    Mcp,
    /// List music models.
    Models,
    /// Step 1: generate audio from a prompt.
    Generate {
        caption: String,
        #[arg(long)]
        lyrics_file: Option<PathBuf>,
        #[arg(long)]
        duration: Option<f64>,
        #[arg(long)]
        seed: Option<i64>,
        #[arg(long)]
        model: Option<String>,
        #[arg(long, default_value = "out.wav")]
        out: PathBuf,
    },
    /// Measure the beat grid of a 48 kHz WAV (one of a song's files).
    Beats {
        input: PathBuf,
        /// Expected tempo.
        #[arg(long)]
        bpm: Option<f64>,
    },
    /// Step 2: separate any audio file into tracks.
    Import {
        input: PathBuf,
        #[arg(long, default_value = "tracks")]
        out: PathBuf,
    },
}

fn printer() -> ProgressFn {
    let start = std::time::Instant::now();
    let mut last = String::new();
    Box::new(move |stage: &str, frac: Option<f32>| {
        let line = match frac {
            Some(f) => format!("{stage} {:>3.0}%", f * 100.0),
            None => stage.to_string(),
        };
        if line != last {
            eprintln!("[{:>6.1}s] {line}", start.elapsed().as_secs_f32());
            last = line;
        }
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .with_writer(std::io::stderr)
        .init();
    match Cli::parse().cmd {
        Cmd::Mcp => tokio::task::spawn_blocking(mcp::relay).await??,
        Cmd::Models => {
            for m in catalog() {
                let i = m.info();
                println!("{:<22} {:<24} {}", i.id, i.name, if i.available { "available" } else { "not installed" });
                if let Some(n) = i.note.as_ref().filter(|_| i.id == "ace-music-flash") {
                    println!("    {n}");
                }
            }
        }
        Cmd::Generate { caption, lyrics_file, duration, seed, model, out } => {
            let lyrics = lyrics_file.map(std::fs::read_to_string).transpose()?;
            let req = GenerateRequest { caption, lyrics, duration, seed, model: model.clone(), ..Default::default() };
            let models = catalog();
            let backend = match &model {
                Some(id) => models.iter().find(|m| m.info().id == *id).context("unknown model")?,
                None => models.iter().find(|m| m.info().available).with_context(|| {
                    let why = models.first().and_then(|m| m.info().note).unwrap_or_default();
                    format!("no music model available: {why}")
                })?,
            }
            .clone();
            let out = std::path::absolute(out)?;
            // Make sure Ctrl-C still frees the GPU.
            let cancel = CancellationToken::new();
            let (b2, c2) = (backend.clone(), cancel.clone());
            let mut task = tokio::spawn(async move { b2.generate(&req, &out, printer(), &c2).await.map(|g| (g, out)) });
            tokio::select! {
                res = &mut task => {
                    let res = res?;
                    backend.unload().await;
                    let (g, out) = res?;
                    println!("{} ({:.1}s, seed {:?})", out.display(), g.duration_secs, g.seed);
                    println!("plan: {}", g.plan);
                }
                _ = tokio::signal::ctrl_c() => {
                    eprintln!("interrupted; unloading");
                    cancel.cancel();
                    // Setup, download and load stop at once; a running generation at its next step.
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), &mut task).await;
                    backend.unload().await;
                    bail!("interrupted");
                }
            }
        }
        Cmd::Beats { input, bpm } => {
            let t = std::time::Instant::now();
            println!("{:?} in {:.2}s", studio_engine::beats::measure(&input, bpm, 4)?, t.elapsed().as_secs_f32());
        }
        Cmd::Import { input, out } => {
            let (input, out) = (std::path::absolute(input)?, std::path::absolute(out)?);
            let s = tokio::select! {
                res = studio_engine::stems::separate(&input, &out, printer()) => res?,
                // Dropping the separation kills its worker.
                _ = tokio::signal::ctrl_c() => bail!("interrupted"),
            };
            println!("{} ({:.1}s)", s.source.display(), s.duration_secs);
            for t in s.tracks {
                println!("  {:<7} peak {:.2}  {}", t.name, t.peak, t.path.display());
            }
        }
    }
    Ok(())
}

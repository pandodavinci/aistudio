//! `studio mcp`: an MCP server on stdin/stdout that relays each message to studiod's `/mcp`
//! endpoint, after starting studiod if nobody has. studiod outlives it (jobs go on, other agents
//! and the GUI share it) and frees the GPU by itself when idle.

use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::io::{BufRead, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

struct Relay {
    base: String,
    agent: ureq::Agent,
    session: Option<String>,
    /// The client's first message: opens a new session if studiod was restarted.
    hello: Option<String>,
}

pub fn relay() -> Result<()> {
    let port = std::env::var("STUDIO_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(studio_core::DEFAULT_PORT);
    let agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(900))).http_status_as_error(false).build().into();
    let mut relay = Relay { base: format!("http://127.0.0.1:{port}"), agent, session: None, hello: None };
    let mut out = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let Ok(msg) = serde_json::from_str::<Value>(&line) else { continue };
        if msg["method"] == "initialize" {
            (relay.hello, relay.session) = (Some(line.clone()), None);
        }
        let answers = relay.send(&line).unwrap_or_else(|e| {
            tracing::warn!("{e:#}");
            // A notification gets no answer, not even an error.
            let error = |id: &Value| serde_json::json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": format!("{e:#}")}});
            msg.get("id").map(|id| error(id).to_string()).into_iter().collect()
        });
        for a in answers {
            writeln!(out, "{a}")?;
        }
        out.flush()?;
    }
    Ok(())
}

impl Relay {
    /// Send one message, starting studiod or opening a new session as needed; its answers.
    fn send(&mut self, line: &str) -> Result<Vec<String>> {
        self.ensure_server()?;
        let (status, answers) = self.post(line)?;
        let lost_session = status == 404 || status == 401 || (status == 400 || status == 422) && self.session.is_none();
        if status < 300 {
            return Ok(answers);
        }
        if let (true, Some(hello)) = (lost_session, self.hello.clone()) {
            self.session = None;
            self.post(&hello)?;
            self.post(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)?;
            let (status, answers) = self.post(line)?;
            if status < 300 {
                return Ok(answers);
            }
        }
        bail!("studiod answered {status}");
    }

    fn post(&mut self, line: &str) -> Result<(u16, Vec<String>)> {
        let mut req = self.agent.post(format!("{}/mcp", self.base));
        req = req.header("content-type", "application/json").header("accept", "application/json, text/event-stream");
        if let Some(s) = &self.session {
            req = req.header("mcp-session-id", s);
        }
        let mut res = req.send(line).context("studiod does not answer")?;
        if let Some(s) = res.headers().get("mcp-session-id").and_then(|s| s.to_str().ok()) {
            self.session = Some(s.to_string());
        }
        let text = res.body_mut().read_to_string()?;
        // One JSON message, or a stream of `data: {...}` lines.
        let answers = if text.trim_start().starts_with('{') {
            vec![text.trim().replace(['\n', '\r'], " ")]
        } else {
            text.lines().filter_map(|l| l.strip_prefix("data:")).map(str::trim).filter(|d| d.starts_with('{')).map(String::from).collect()
        };
        Ok((res.status().as_u16(), answers))
    }

    fn healthy(&self) -> bool {
        let quick = self.agent.get(format!("{}/api/health", self.base)).config().timeout_global(Some(Duration::from_secs(2))).build();
        quick.call().is_ok_and(|r| r.status() == 200)
    }

    fn ensure_server(&self) -> Result<()> {
        if self.healthy() {
            return Ok(());
        }
        let name = if cfg!(windows) { "studiod.exe" } else { "studiod" };
        let beside = std::env::current_exe().ok().and_then(|e| Some(e.parent()?.join(name))).filter(|p| p.is_file());
        let program = beside.unwrap_or_else(|| name.into());
        let mut cmd = Command::new(&program);
        // On its own: a Ctrl-C meant for the agent must not stop it.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x0800_0200); // no window, new group
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let mut child = cmd.spawn().with_context(|| format!("start {}", program.display()))?;
        tracing::info!("started {} (pid {})", program.display(), child.id());
        for _ in 0..100 {
            if self.healthy() {
                return Ok(());
            }
            if let Some(status) = child.try_wait()? {
                bail!("studiod stopped at once ({status}); see {}", studio_core::paths::logs_dir().join("studiod.log").display());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        bail!("studiod did not start within 10 s")
    }
}

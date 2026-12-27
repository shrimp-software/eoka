//! Tells a page that is short of processor time from one that hangs.
//!
//! A page that answers nothing for 10s runs a script that never yields, waits
//! behind a dialog or is frozen, or its machine gives it so little processor
//! time that ordinary work takes that long. Only the last is worth waiting for.

use futures_util::future::join;

use super::*;

/// Processor seconds each renderer has used, by process id.
type RendererTimes = HashMap<u64, f64>;

impl Transport {
    /// Wait on a page that leaves its liveness probe unanswered, and return once
    /// it counts as hung: after `probe.timeout`, unless it is merely short of
    /// processor time. That takes both of these, and holds for as long as they do:
    ///
    /// - Its main thread is running a script. Chrome then answers
    ///   `Performance.getMetrics` from inside the script, for this page and no
    ///   other, so a busy tab cannot stand in for a frozen one.
    /// - No renderer has had 80% of `probe.timeout` in processor time since the
    ///   probe. With a processor to spare an endless loop has had that by the
    ///   end of the first wait.
    pub(super) async fn wait_while_starved(&self, session: &Arc<str>) {
        let patience = self.probe.timeout;
        let enough = patience.mul_f64(0.8).as_secs_f64();
        let look = join(self.renderer_times(), self.runs_script(session));
        let look = tokio::time::timeout(patience, look);
        let (look, ()) = join(look, tokio::time::sleep(patience)).await;
        self.caught_up().await;
        let Ok((Some(before), true)) = look else {
            return;
        };
        let starved = || async {
            let Some(now) = self.renderer_times().await else {
                return false;
            };
            let used = most_used(&before, &now);
            // No time at all means that this platform does not report it.
            used > 0.0 && used < enough && self.runs_script(session).await
        };
        while let Ok(true) = tokio::time::timeout(patience, starved()).await {
            tokio::time::sleep(patience / 5).await;
        }
    }

    /// Whether `session`'s main thread runs a script, or nothing at all.
    async fn runs_script(&self, session: &Arc<str>) -> bool {
        self.ask(Some(session), "Performance.getMetrics", &json!({}))
            .await
            .is_some()
    }

    /// `None` when Chrome does not tell.
    async fn renderer_times(&self) -> Option<RendererTimes> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Processes {
            process_info: Vec<Process>,
        }
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Process {
            r#type: String,
            id: u64,
            cpu_time: f64,
        }
        let reply = self
            .ask(None, "SystemInfo.getProcessInfo", &json!({}))
            .await?;
        let processes = parse_reply::<Processes>(&reply).ok()?.process_info;
        let renderers = processes.into_iter().filter(|it| it.r#type == "renderer");
        Some(renderers.map(|it| (it.id, it.cpu_time)).collect())
    }
}

/// The most processor time one renderer has used since `before`. One that is
/// not in it started later.
fn most_used(before: &RendererTimes, now: &RendererTimes) -> f64 {
    now.iter()
        .map(|(id, time)| time - before.get(id).unwrap_or(&0.0))
        .fold(0.0, f64::max)
}

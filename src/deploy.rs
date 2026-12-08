//! Starts deployments and follows them: polls Coolify, cleans the log, moves the
//! flowchart, and broadcasts each change to every open panel.

use std::{sync::Arc, time::Duration};

use dashmap::DashMap;
use serde::Serialize;
use sqlx::MySqlPool;
use tokio::sync::{broadcast, RwLock};

use crate::{
    coolify::Coolify,
    db::{self, Project},
    logs::{self, Flow, LogLine, Scrubber, Step},
};

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Event {
    /// Full state, sent first to every new viewer.
    Snapshot { status: String, steps: Vec<Step>, lines: Vec<LogLine> },
    Lines { lines: Vec<LogLine> },
    Steps { steps: Vec<Step> },
    Status { status: String },
}

pub struct Live {
    pub status: String,
    pub steps: Vec<Step>,
    pub lines: Vec<LogLine>,
    pub tx: broadcast::Sender<Event>,
}

/// Deployments currently being followed, by Cardinal deployment id.
#[derive(Default, Clone)]
pub struct Hub {
    live: Arc<DashMap<i64, Arc<RwLock<Live>>>>,
}

impl Hub {
    pub fn get(&self, id: i64) -> Option<Arc<RwLock<Live>>> {
        self.live.get(&id).map(|e| e.clone())
    }
}

const MAX_LINES: usize = 5000;

/// Queues a deployment in Coolify, records it, and starts following it.
pub async fn start(
    pool: &MySqlPool,
    coolify: &Coolify,
    hub: &Hub,
    project: &Project,
    trigger: &str,
    commit: Option<&str>,
) -> anyhow::Result<i64> {
    let deployment_uuid = coolify.deploy(&project.coolify_app_uuid, false).await?;
    let id = db::insert_deployment(pool, project.id, &deployment_uuid, trigger, commit).await?;

    let (tx, _) = broadcast::channel(256);
    let live = Arc::new(RwLock::new(Live {
        status: "queued".into(),
        steps: Flow::new().steps,
        lines: vec![],
        tx,
    }));
    hub.live.insert(id, live.clone());

    let (pool, coolify, hub, project) = (pool.clone(), coolify.clone(), hub.clone(), project.clone());
    tokio::spawn(async move {
        if let Err(e) = follow(&pool, &coolify, id, &deployment_uuid, &project, live).await {
            tracing::error!(error = ?e, deployment = id, "following deployment failed");
            let _ = db::finish_deployment(&pool, id, "failed", "[]", "").await;
        }
        // Keep the finished state around briefly for viewers who open it late.
        tokio::time::sleep(Duration::from_secs(120)).await;
        hub.live.remove(&id);
    });
    Ok(id)
}

async fn follow(
    pool: &MySqlPool,
    coolify: &Coolify,
    id: i64,
    deployment_uuid: &str,
    project: &Project,
    live: Arc<RwLock<Live>>,
) -> anyhow::Result<()> {
    let secrets = coolify
        .envs(&project.coolify_app_uuid)
        .await
        .map(|e| e.into_iter().filter_map(|v| v.value).collect())
        .unwrap_or_default();
    let scrubber = Scrubber::new(&project.coolify_app_uuid, deployment_uuid, &project.slug, secrets);
    let mut flow = Flow::new();
    let mut seen = 0usize;
    let mut errors = 0u32;
    // Builds have a hard ceiling of 20 minutes.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20 * 60);

    loop {
        tokio::time::sleep(Duration::from_millis(1000)).await;
        let d = match coolify.deployment(deployment_uuid).await {
            Ok(d) => {
                errors = 0;
                d
            }
            Err(e) => {
                errors += 1;
                tracing::warn!(error = ?e, deployment = id, "poll failed");
                if errors > 30 {
                    anyhow::bail!("lost contact with build server");
                }
                continue;
            }
        };

        let raw = logs::parse_raw(d.logs.as_deref().unwrap_or_default());
        let mut new_lines = vec![];
        let mut steps_changed = false;
        for r in raw.iter().skip(seen) {
            if let Some(line) = scrubber.clean(r) {
                steps_changed |= flow.observe(&line.text);
                new_lines.push(line);
            }
        }
        seen = raw.len();

        let terminal = logs::is_terminal(&d.status);
        if terminal {
            flow.finish(&d.status);
            steps_changed = true;
        }
        let status = logs::status_word(&d.status).to_string();

        {
            let mut l = live.write().await;
            if !new_lines.is_empty() {
                l.lines.extend(new_lines.iter().cloned());
                let overflow = l.lines.len().saturating_sub(MAX_LINES);
                l.lines.drain(..overflow);
                let _ = l.tx.send(Event::Lines { lines: new_lines });
            }
            if steps_changed {
                l.steps = flow.steps.clone();
                let _ = l.tx.send(Event::Steps { steps: l.steps.clone() });
            }
            if l.status != status {
                l.status = status.clone();
                db::set_deployment_status(pool, id, &status).await.ok();
                let _ = l.tx.send(Event::Status { status: status.clone() });
            }
        }

        if terminal || tokio::time::Instant::now() > deadline {
            let l = live.read().await;
            let final_status = if terminal { status } else { "failed".to_string() };
            let log_text = serde_json::to_string(&l.lines)?;
            let steps = serde_json::to_string(&l.steps)?;
            db::finish_deployment(pool, id, &final_status, &steps, &log_text).await?;
            return Ok(());
        }
    }
}

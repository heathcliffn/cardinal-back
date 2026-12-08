//! Turns Coolify deployment logs into Cardinal logs: hidden and helper lines
//! are dropped, every mention of Coolify and its internals is rewritten, user
//! secrets are masked, and each line moves the build flowchart forward.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

/// The fixed steps the panel draws as a flowchart, in order.
pub const STEPS: [&str; 7] = ["clone", "detect", "build", "push", "start", "health", "live"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Waiting,
    Running,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub status: StepStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub ts: Option<String>,
    pub stream: String,
    pub text: String,
}

/// One raw entry of Coolify's `logs` field (a JSON array encoded as a string).
#[derive(Debug, Deserialize)]
struct RawEntry {
    #[serde(default)]
    output: String,
    #[serde(default, rename = "type")]
    kind: Option<String>,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    timestamp: Option<String>,
}

pub struct RawLine {
    pub text: String,
    pub stream: String,
    pub ts: Option<String>,
    pub hidden: bool,
}

/// Parses Coolify's log field. Falls back to plain text if it is not JSON.
pub fn parse_raw(logs: &str) -> Vec<RawLine> {
    if logs.trim().is_empty() {
        return vec![];
    }
    match serde_json::from_str::<Vec<RawEntry>>(logs) {
        Ok(entries) => entries
            .into_iter()
            .flat_map(|e| {
                let stream = e.kind.unwrap_or_else(|| "stdout".into());
                let ts = e.timestamp;
                let hidden = e.hidden;
                e.output
                    .lines()
                    .map(|l| RawLine { text: l.to_string(), stream: stream.clone(), ts: ts.clone(), hidden })
                    .collect::<Vec<_>>()
            })
            .collect(),
        Err(_) => logs
            .lines()
            .map(|l| RawLine { text: l.to_string(), stream: "stdout".into(), ts: None, hidden: false })
            .collect(),
    }
}

static DROP: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)coolify-helper|coollabsio|helper image|preparing container with helper|^\s*$").unwrap()
});
static ARTIFACTS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/artifacts/[A-Za-z0-9_-]+").unwrap());
static BRAND: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)coolify").unwrap());
static DATA_DIR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/data/cardinal/[^\s]*").unwrap());

/// Everything the scrubber needs to know about one deployment.
pub struct Scrubber {
    replacements: Vec<(String, String)>,
    secrets: Vec<String>,
}

impl Scrubber {
    /// `app_uuid` becomes the project slug; `secrets` are env values to mask.
    pub fn new(app_uuid: &str, deployment_uuid: &str, slug: &str, secrets: Vec<String>) -> Self {
        let mut replacements = vec![
            (app_uuid.to_string(), slug.to_string()),
            (deployment_uuid.to_string(), "build".to_string()),
        ];
        replacements.retain(|(from, _)| !from.is_empty());
        // Mask longer values first so a short secret inside a long one is not half-masked.
        let mut secrets: Vec<String> = secrets.into_iter().filter(|s| s.len() >= 4).collect();
        secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
        Self { replacements, secrets }
    }

    /// Returns `None` when the line must not be shown at all.
    pub fn clean(&self, raw: &RawLine) -> Option<LogLine> {
        if raw.hidden || DROP.is_match(&raw.text) {
            return None;
        }
        let mut text = raw.text.clone();
        for (from, to) in &self.replacements {
            text = text.replace(from.as_str(), to);
        }
        for s in &self.secrets {
            text = text.replace(s.as_str(), "••••••");
        }
        text = ARTIFACTS.replace_all(&text, "/workspace").into_owned();
        text = BRAND.replace_all(&text, "cardinal").into_owned();
        // Coolify's data directory, after the brand rewrite above.
        text = DATA_DIR.replace_all(&text, "/workspace").into_owned();
        let stream = if raw.stream == "stderr" { "stderr" } else { "stdout" }.to_string();
        Some(LogLine { ts: raw.ts.clone(), stream, text })
    }
}

/// Keyword rules that tell which step a log line belongs to. Order matters only
/// within a step; steps only move forward.
const RULES: &[(&str, &[&str])] = &[
    ("clone", &["importing ", "cloning", "git clone", "checking out"]),
    ("detect", &["nixpacks", "found application type", "generating", "dockerfile found", "build pack"]),
    ("build", &["building docker image", "docker build", "build image", "[internal] load", "#1 ["]),
    ("push", &["pushing image", "docker push", "pushing to"]),
    ("start", &["starting application", "rolling update", "new container started", "starting new", "removing old container"]),
    ("health", &["healthcheck", "health check", "waiting for healthcheck"]),
    ("live", &["rolling update completed", "deployment successful", "new version is live"]),
];

#[derive(Debug, Clone)]
pub struct Flow {
    pub steps: Vec<Step>,
    current: Option<usize>,
}

impl Default for Flow {
    fn default() -> Self {
        Self::new()
    }
}

impl Flow {
    pub fn new() -> Self {
        Self {
            steps: STEPS.iter().map(|n| Step { name: n.to_string(), status: StepStatus::Waiting }).collect(),
            current: None,
        }
    }

    fn index(name: &str) -> usize {
        STEPS.iter().position(|s| *s == name).expect("known step")
    }

    fn advance_to(&mut self, idx: usize) {
        if self.current.is_some_and(|c| idx <= c) {
            return;
        }
        for (i, s) in self.steps.iter_mut().enumerate() {
            if i < idx {
                if matches!(s.status, StepStatus::Waiting | StepStatus::Running) {
                    // A step we never saw log lines for was not needed (e.g. no push on a single server).
                    s.status = if s.status == StepStatus::Running { StepStatus::Done } else { StepStatus::Skipped };
                }
            } else if i == idx {
                s.status = StepStatus::Running;
            }
        }
        self.current = Some(idx);
    }

    /// Feed one cleaned line. Returns true when the flowchart changed.
    pub fn observe(&mut self, line: &str) -> bool {
        let lower = line.to_lowercase();
        let before = self.steps.clone();
        for (step, words) in RULES {
            if words.iter().any(|w| lower.contains(w)) {
                let idx = Self::index(step);
                self.advance_to(idx);
            }
        }
        // The first line of any deployment means cloning has started.
        if self.current.is_none() {
            self.advance_to(0);
        }
        before != self.steps
    }

    /// Apply the final status Coolify reports.
    pub fn finish(&mut self, status: &str) {
        match status {
            "finished" => {
                let live = Self::index("live");
                self.advance_to(live);
                for s in &mut self.steps {
                    if s.status == StepStatus::Running || s.status == StepStatus::Waiting {
                        s.status = StepStatus::Done;
                    }
                }
            }
            _ => {
                let idx = self.current.unwrap_or(0);
                if let Some(s) = self.steps.get_mut(idx) {
                    s.status = StepStatus::Failed;
                }
            }
        }
    }
}

/// Maps Coolify statuses to the words Cardinal uses.
pub fn status_word(coolify: &str) -> &'static str {
    match coolify {
        "queued" => "queued",
        "in_progress" => "building",
        "finished" => "live",
        "failed" => "failed",
        s if s.starts_with("cancelled") => "cancelled",
        _ => "building",
    }
}

pub fn is_terminal(coolify: &str) -> bool {
    matches!(coolify, "finished" | "failed") || coolify.starts_with("cancelled")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(text: &str) -> RawLine {
        RawLine { text: text.into(), stream: "stdout".into(), ts: None, hidden: false }
    }

    #[test]
    fn parses_coolify_json_logs() {
        let logs = r#"[{"command":null,"output":"Starting deployment of acme/web:main to localhost.","type":"stdout","timestamp":"2026-12-08T03:00:00Z","hidden":false,"batch":1,"order":1},
                       {"command":"docker ps","output":"secret helper stuff","type":"stdout","hidden":true,"batch":1,"order":2},
                       {"output":"line a\nline b","type":"stderr","hidden":false}]"#;
        let lines = parse_raw(logs);
        assert_eq!(lines.len(), 4);
        assert!(lines[1].hidden);
        assert_eq!(lines[3].text, "line b");
        assert_eq!(lines[3].stream, "stderr");
    }

    #[test]
    fn plain_text_fallback() {
        assert_eq!(parse_raw("one\ntwo").len(), 2);
        assert!(parse_raw("").is_empty());
    }

    #[test]
    fn scrubs_every_mention_of_coolify() {
        let s = Scrubber::new("k8sg0wc4", "dpl123abc", "my-shop", vec!["hunter2pass".into()]);
        let cases = [
            "Pulling coollabsio/coolify-helper:1.0.8 helper image",
            "Preparing container with helper image: ghcr.io/coollabsio/coolify-helper",
        ];
        for c in cases {
            assert!(s.clean(&raw(c)).is_none(), "should drop: {c}");
        }
        let out = s.clean(&raw("Coolify: building k8sg0wc4 in /artifacts/dpl123abc with DB_PASS=hunter2pass on network coolify")).unwrap();
        assert!(!out.text.to_lowercase().contains("coolify"), "{}", out.text);
        assert!(out.text.contains("my-shop"));
        assert!(out.text.contains("/workspace"));
        assert!(!out.text.contains("hunter2pass"));
        assert!(s.clean(&RawLine { hidden: true, ..raw("anything") }).is_none());
    }

    #[test]
    fn no_output_line_ever_contains_coolify() {
        let s = Scrubber::new("abc", "def", "app", vec![]);
        for line in ["COOLIFY_URL=x", "/data/coolify/applications/abc", "coolify.yaml", "network: coolify"] {
            if let Some(out) = s.clean(&raw(line)) {
                assert!(!out.text.to_lowercase().contains("coolify"), "{line} -> {}", out.text);
            }
        }
    }

    #[test]
    fn flow_moves_forward_and_finishes() {
        let mut f = Flow::new();
        f.observe("Starting deployment of acme/web:main to localhost.");
        assert_eq!(f.steps[0].status, StepStatus::Running);
        f.observe("Importing acme/web:main (commit sha abc) to /workspace");
        f.observe("Generating nixpacks configuration");
        assert_eq!(f.steps[0].status, StepStatus::Done);
        assert_eq!(f.steps[1].status, StepStatus::Running);
        f.observe("Building docker image started.");
        f.observe("Rolling update started.");
        // push was never seen: skipped
        assert_eq!(f.steps[3].status, StepStatus::Skipped);
        assert_eq!(f.steps[4].status, StepStatus::Running);
        // an earlier keyword later on does not move it back
        f.observe("generating something");
        assert_eq!(f.steps[4].status, StepStatus::Running);
        f.finish("finished");
        assert!(f.steps.iter().all(|s| matches!(s.status, StepStatus::Done | StepStatus::Skipped)));
    }

    #[test]
    fn flow_failure_marks_current_step() {
        let mut f = Flow::new();
        f.observe("Importing acme/web:main");
        f.observe("Building docker image started.");
        f.finish("failed");
        assert_eq!(f.steps[2].status, StepStatus::Failed);
        assert_eq!(status_word("failed"), "failed");
        assert!(is_terminal("cancelled-by-user"));
    }
}

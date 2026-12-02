//! Deny collector — runs `cargo deny check`.

use super::{Collector, CollectorError, CollectorOutput};
use crate::context::Context;
use std::process::Command;

pub struct DenyCollector;

impl DenyCollector {
    pub fn new() -> Self {
        Self
    }

    fn parse_json_output(&self, stdout: &str, stderr: &str) -> Option<(u32, u32)> {
        let combined = format!("{stdout}\n{stderr}");
        parse_ndjson_summary(&combined).or_else(|| parse_legacy_json(stdout))
    }
}

fn parse_ndjson_summary(output: &str) -> Option<(u32, u32)> {
    let mut summary_counts = None;
    let mut diag_banned = 0u32;
    let mut diag_licenses = 0u32;
    let mut saw_ndjson = false;

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            continue;
        };
        let Some(kind) = json.get("type").and_then(|v| v.as_str()) else {
            continue;
        };
        saw_ndjson = true;
        if kind == "summary"
            && let Some(fields) = json.get("fields")
        {
            let banned = fields
                .get("bans")
                .and_then(|v| v.get("errors"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            let licenses = fields
                .get("licenses")
                .and_then(|v| v.get("errors"))
                .and_then(|v| v.as_u64())
                .unwrap_or(0) as u32;
            summary_counts = Some((banned, licenses));
        } else if kind == "diagnostic" {
            count_diagnostic(&json, &mut diag_banned, &mut diag_licenses);
        }
    }

    summary_counts.or_else(|| saw_ndjson.then_some((diag_banned, diag_licenses)))
}

fn count_diagnostic(json: &serde_json::Value, banned: &mut u32, licenses: &mut u32) {
    let Some(fields) = json.get("fields") else {
        return;
    };
    if fields.get("severity").and_then(|v| v.as_str()) != Some("error") {
        return;
    }
    match fields.get("code").and_then(|v| v.as_str()) {
        Some("banned" | "denied") => *banned += 1,
        Some("rejected" | "unlicensed") => *licenses += 1,
        _ => {}
    }
}

fn parse_legacy_json(stdout: &str) -> Option<(u32, u32)> {
    let json = serde_json::from_str::<serde_json::Value>(stdout).ok()?;
    let banned_count = json
        .get("ban")
        .and_then(|v| v.get("list"))
        .and_then(|v| v.as_array())
        .map_or(0, |arr| arr.len() as u32);
    let license_violations = json
        .get("license")
        .and_then(|v| v.get("violations"))
        .and_then(|v| v.as_array())
        .map_or(0, |arr| arr.len() as u32);
    Some((banned_count, license_violations))
}

impl Collector for DenyCollector {
    fn name(&self) -> &'static str {
        "deny"
    }

    fn is_available(&self) -> bool {
        Command::new("cargo")
            .args(["deny", "--version"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        let start = std::time::Instant::now();
        let output = Command::new("cargo")
            .args(["deny", "--format", "json", "check"])
            .current_dir(&ctx.workspace_root)
            .output()
            .map_err(|e| CollectorError::IoError(e.to_string()))?;

        let duration_ms = start.elapsed().as_millis() as u64;
        let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let parsed = self.parse_json_output(&raw_stdout, &stderr);
        let (banned_count, license_violations) = parsed.unwrap_or((0, 0));
        let status = if output.status.success() {
            crate::schema::CollectorStatus::Pass
        } else if parsed.is_some() {
            crate::schema::CollectorStatus::Fail
        } else {
            crate::schema::CollectorStatus::Error
        };

        let details = serde_json::json!({
            "bannedCount": banned_count,
            "licenseViolations": license_violations,
        });

        Ok(CollectorOutput {
            status,
            duration_ms,
            stdout: serde_json::to_string(&details).unwrap_or_default(),
            stderr,
        })
    }
}

impl Default for DenyCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_json_output_empty() {
        let collector = DenyCollector::new();
        let (banned, license) = collector.parse_json_output("{}", "").unwrap();
        assert_eq!(banned, 0);
        assert_eq!(license, 0);
    }

    #[test]
    fn test_parse_ndjson_summary_from_stderr() {
        let collector = DenyCollector::new();
        let stderr = concat!(
            r#"{"type":"log","fields":{"level":"WARN","message":"fallback"}}"#,
            "\n",
            r#"{"type":"summary","fields":{"advisories":{"errors":0},"bans":{"errors":2},"#,
            r#""licenses":{"errors":5},"sources":{"errors":0}}}"#,
            "\n"
        );
        let (banned, license) = collector.parse_json_output("", stderr).unwrap();
        assert_eq!(banned, 2);
        assert_eq!(license, 5);
    }
}

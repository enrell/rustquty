//! Audit collector — runs `cargo audit`.

use super::{Collector, CollectorError, CollectorOutput};
use crate::context::Context;
use std::process::Command;

pub struct AuditCollector;

impl AuditCollector {
    pub fn new() -> Self {
        Self
    }

    fn parse_json_output(&self, stdout: &str) -> Option<(u32, u32)> {
        let json = serde_json::from_str::<serde_json::Value>(stdout).ok()?;
        let vulns = json.get("vulnerabilities")?;
        let list = vulns.get("list").and_then(|v| v.as_array());

        let vulnerability_count = vulns
            .get("count")
            .and_then(|v| v.as_u64())
            .or_else(|| vulns.get("found").and_then(|v| v.as_u64()))
            .or_else(|| list.map(|arr| arr.len() as u64))
            .unwrap_or(0) as u32;

        let critical_count = list
            .map(|arr| arr.iter().filter(|item| is_critical(item)).count() as u32)
            .unwrap_or(0);

        Some((vulnerability_count, critical_count))
    }
}

fn is_critical(item: &serde_json::Value) -> bool {
    let direct = item
        .get("severity")
        .or_else(|| item.get("advisory").and_then(|a| a.get("severity")))
        .and_then(|s| s.as_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("critical"));
    if direct {
        return true;
    }
    item.get("advisory")
        .and_then(|a| a.get("cvss"))
        .and_then(|c| c.as_str())
        .is_some_and(|cvss| cvss.contains("CVSS:3") && is_critical_cvss_hint(cvss))
}

fn is_critical_cvss_hint(cvss: &str) -> bool {
    cvss.eq_ignore_ascii_case("critical")
}

impl Collector for AuditCollector {
    fn name(&self) -> &'static str {
        "audit"
    }

    fn is_available(&self) -> bool {
        Command::new("cargo")
            .args(["audit", "--version"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        let start = std::time::Instant::now();
        let output = Command::new("cargo")
            .args(["audit", "--json"])
            .current_dir(&ctx.workspace_root)
            .output()
            .map_err(|e| CollectorError::IoError(e.to_string()))?;

        let duration_ms = start.elapsed().as_millis() as u64;
        let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let (vulnerability_count, critical_count) =
            self.parse_json_output(&raw_stdout).unwrap_or((0, 0));
        let status = if vulnerability_count > 0 {
            crate::schema::CollectorStatus::Fail
        } else if output.status.success() {
            crate::schema::CollectorStatus::Pass
        } else {
            crate::schema::CollectorStatus::Error
        };

        let details = serde_json::json!({
            "vulnerabilityCount": vulnerability_count,
            "criticalCount": critical_count,
        });

        Ok(CollectorOutput {
            status,
            duration_ms,
            stdout: serde_json::to_string(&details).unwrap_or_default(),
            stderr,
        })
    }
}

impl Default for AuditCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_json_output_no_vulns() {
        let collector = AuditCollector::new();
        let json = r#"{"vulnerabilities":{"found":false,"count":0,"list":[]}}"#;
        let (vuln, critical) = collector.parse_json_output(json).unwrap();
        assert_eq!(vuln, 0);
        assert_eq!(critical, 0);
    }

    #[test]
    fn test_parse_json_output_with_bool_found_and_count() {
        let collector = AuditCollector::new();
        let json = concat!(
            r#"{"vulnerabilities":{"found":true,"count":2,"list":["#,
            r#"{"advisory":{"id":"RUSTSEC-0001","severity":"High"}},"#,
            r#"{"advisory":{"id":"RUSTSEC-0002","severity":"critical"}}"#,
            r#"]}}"#
        );
        let (vuln, critical) = collector.parse_json_output(json).unwrap();
        assert_eq!(vuln, 2);
        assert_eq!(critical, 1);
    }

    #[test]
    fn test_parse_json_output_legacy_numeric_found() {
        let collector = AuditCollector::new();
        let json = concat!(
            r#"{"vulnerabilities":{"found":2,"list":["#,
            r#"{"id":"RUSTSEC-0001","severity":"High"},"#,
            r#"{"id":"RUSTSEC-0002","severity":"critical"}"#,
            r#"]}}"#
        );
        let (vuln, critical) = collector.parse_json_output(json).unwrap();
        assert_eq!(vuln, 2);
        assert_eq!(critical, 1);
    }
}

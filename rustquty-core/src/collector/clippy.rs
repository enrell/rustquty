//! Clippy collector — runs `cargo clippy` and parses JSON output.

use super::{Collector, CollectorError, CollectorOutput};
use crate::context::Context;
use crate::schema::ClippyLint;
use std::process::Command;

pub struct ClippyCollector;

impl ClippyCollector {
    pub fn new() -> Self {
        Self
    }

    fn parse_json_output(&self, stdout: &str) -> (u32, Vec<ClippyLint>) {
        let mut warning_count = 0u32;
        let mut lints = Vec::new();

        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let Ok(root) = serde_json::from_str::<serde_json::Value>(trimmed) else {
                continue;
            };
            let Some(lint) = extract_clippy_lint(&root) else {
                continue;
            };
            warning_count += 1;
            lints.push(lint);
        }

        (warning_count, lints)
    }
}

fn extract_clippy_lint(root: &serde_json::Value) -> Option<ClippyLint> {
    let msg = match root.get("reason").and_then(|v| v.as_str()) {
        Some("compiler-message") => root.get("message")?,
        Some(_) => return None,
        None => root,
    };

    let level = msg.get("level").and_then(|v| v.as_str())?;
    if level != "warning" && level != "error" {
        return None;
    }

    let code = msg
        .get("code")
        .and_then(|v| v.get("code"))
        .and_then(|v| v.as_str())?;

    let (file, line) = extract_primary_span(msg);
    let message = msg
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();

    Some(ClippyLint {
        code: code.to_string(),
        message,
        file,
        line,
    })
}

fn extract_primary_span(msg: &serde_json::Value) -> (Option<String>, Option<u32>) {
    if let Some(spans) = msg.get("spans").and_then(|v| v.as_array()) {
        let span = spans
            .iter()
            .find(|s| s.get("is_primary").and_then(|v| v.as_bool()) == Some(true))
            .or_else(|| spans.first());
        if let Some(span) = span {
            let file = span
                .get("file_name")
                .and_then(|v| v.as_str())
                .map(String::from);
            let line = span
                .get("line_start")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            return (file, line);
        }
    }

    let file = msg.get("file").and_then(|v| v.as_str()).map(String::from);
    let line = msg.get("line").and_then(|v| v.as_u64()).map(|v| v as u32);
    (file, line)
}

impl Collector for ClippyCollector {
    fn name(&self) -> &'static str {
        "clippy"
    }

    fn is_available(&self) -> bool {
        Command::new("cargo")
            .args(["clippy", "--version"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        let start = std::time::Instant::now();
        let output = Command::new("cargo")
            .args(["clippy", "--message-format=json", "--quiet"])
            .current_dir(&ctx.workspace_root)
            .output()
            .map_err(|e| CollectorError::IoError(e.to_string()))?;

        let duration_ms = start.elapsed().as_millis() as u64;
        let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let (warning_count, lints) = self.parse_json_output(&raw_stdout);
        let status = if warning_count > 0 {
            crate::schema::CollectorStatus::Fail
        } else if output.status.success() {
            crate::schema::CollectorStatus::Pass
        } else {
            crate::schema::CollectorStatus::Error
        };

        let details = serde_json::json!({
            "warningCount": warning_count,
            "details": lints.iter().map(|l| serde_json::json!({
                "code": l.code,
                "message": l.message,
                "file": l.file,
                "line": l.line,
            })).collect::<Vec<_>>(),
        });

        Ok(CollectorOutput {
            status,
            duration_ms,
            stdout: serde_json::to_string(&details).unwrap_or_default(),
            stderr,
        })
    }
}

impl Default for ClippyCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_cargo_compiler_message_json() {
        let collector = ClippyCollector::new();
        let json_output = concat!(
            r#"{"reason":"compiler-artifact","package_id":"demo 0.1.0"}"#,
            "\n",
            r#"{"reason":"compiler-message","message":{"level":"warning","message":"unused var","#,
            r#""code":{"code":"clippy::needless_return"},"spans":[{"file_name":"src/lib.rs","#,
            r#""line_start":12,"is_primary":true}]}}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
            "\n"
        );
        let (count, lints) = collector.parse_json_output(json_output);
        assert_eq!(count, 1);
        assert_eq!(lints[0].code, "clippy::needless_return");
        assert_eq!(lints[0].file.as_deref(), Some("src/lib.rs"));
        assert_eq!(lints[0].line, Some(12));
    }

    #[test]
    fn test_parse_json_output_with_flat_warnings() {
        let collector = ClippyCollector::new();
        let json_output = concat!(
            r#"{"message":"warning: unused variable: `x`","level":"warning","#,
            r#""code":{"code":"unused_variables"},"file":"src/main.rs","line":5}"#,
            "\n",
            r#"{"message":"error: expected `,`, found `{`","level":"error","#,
            r#""code":{"code":"parse_error"},"file":"src/main.rs","line":10}"#,
            "\n"
        );
        let (count, lints) = collector.parse_json_output(json_output);
        assert_eq!(count, 2);
        assert_eq!(lints[0].code, "unused_variables");
        assert_eq!(lints[1].code, "parse_error");
    }

    #[test]
    fn test_parse_json_output_empty() {
        let collector = ClippyCollector::new();
        let (count, lints) = collector.parse_json_output("");
        assert_eq!(count, 0);
        assert!(lints.is_empty());
    }
}

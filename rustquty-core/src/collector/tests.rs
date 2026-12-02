//! Test collector — runs `cargo test` or `cargo nextest`.

use super::{Collector, CollectorError, CollectorOutput};
use crate::context::Context;
use std::process::Command;

pub struct TestCollector;

impl TestCollector {
    pub fn new() -> Self {
        Self
    }

    pub fn runner_name(&self) -> &'static str {
        if Command::new("cargo")
            .args(["nextest", "--version"])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            "nextest"
        } else {
            "test"
        }
    }

    fn parse_test_output(&self, stdout: &str, stderr: &str) -> (u32, u32, u32) {
        let combined = format!("{stdout}\n{stderr}");
        if let Some(counts) = parse_nextest_summary(&combined) {
            return counts;
        }
        parse_cargo_test_results(&combined)
    }
}

fn parse_cargo_test_results(output: &str) -> (u32, u32, u32) {
    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut ignored = 0u32;

    for line in output.lines().filter(|l| l.contains("test result:")) {
        for part in line.split(';') {
            let Some(n) = extract_number_before_label(part, "passed") else {
                if let Some(n) = extract_number_before_label(part, "failed") {
                    failed += n;
                } else if let Some(n) = extract_number_before_label(part, "ignored") {
                    ignored += n;
                }
                continue;
            };
            passed += n;
        }
    }

    (passed, failed, ignored)
}

fn parse_nextest_summary(output: &str) -> Option<(u32, u32, u32)> {
    let summary_line = output
        .lines()
        .rev()
        .find(|line| line.trim_start().starts_with("Summary [") && line.contains("tests run:"))?;

    let (_, details) = summary_line.split_once("tests run:")?;
    let mut passed = 0u32;
    let mut failed = 0u32;
    let mut skipped = 0u32;

    for segment in details.split(',') {
        if let Some(n) = extract_number_before_label(segment, "passed") {
            passed += n;
        } else if let Some(n) = extract_number_before_label(segment, "failed") {
            failed += n;
        } else if let Some(n) = extract_number_before_label(segment, "skipped") {
            skipped += n;
        }
    }

    Some((passed, failed, skipped))
}

fn extract_number_before_label(segment: &str, label: &str) -> Option<u32> {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    for pair in tokens.windows(2) {
        let word = pair[1].trim_matches(|c: char| !c.is_ascii_alphabetic());
        if word == label
            && let Ok(n) = pair[0].parse::<u32>()
        {
            return Some(n);
        }
    }
    None
}

impl Collector for TestCollector {
    fn name(&self) -> &'static str {
        "tests"
    }

    fn is_available(&self) -> bool {
        Command::new("cargo")
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }

    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        let start = std::time::Instant::now();
        let runner = self.runner_name();

        let output = if runner == "nextest" {
            Command::new("cargo")
                .args(["nextest", "run", "--no-fail-fast"])
                .current_dir(&ctx.workspace_root)
                .output()
        } else {
            Command::new("cargo")
                .args(["test", "--no-fail-fast"])
                .current_dir(&ctx.workspace_root)
                .output()
        };

        let output = output.map_err(|e| CollectorError::IoError(e.to_string()))?;
        let duration_ms = start.elapsed().as_millis() as u64;
        let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let raw_stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let (passed, failed, ignored) = self.parse_test_output(&raw_stdout, &raw_stderr);
        let status = if failed > 0 {
            crate::schema::CollectorStatus::Fail
        } else if !output.status.success() {
            crate::schema::CollectorStatus::Error
        } else {
            crate::schema::CollectorStatus::Pass
        };

        let details = serde_json::json!({
            "passed": passed,
            "failed": failed,
            "ignored": ignored,
            "runner": runner,
        });

        let stderr = if runner == "nextest" {
            format!("[runner: nextest] {raw_stderr}")
        } else {
            raw_stderr
        };

        Ok(CollectorOutput {
            status,
            duration_ms,
            stdout: serde_json::to_string(&details).unwrap_or_default(),
            stderr,
        })
    }
}

impl Default for TestCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[allow(clippy::module_inception)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_test_output() {
        let collector = TestCollector::new();
        let output = "running 10 tests\ntest result: ok. 8 passed; 1 failed; 1 ignored";
        let (passed, failed, ignored) = collector.parse_test_output(output, "");
        assert_eq!(passed, 8);
        assert_eq!(failed, 1);
        assert_eq!(ignored, 1);
    }

    #[test]
    fn test_parse_test_output_sums_multiple_binaries() {
        let collector = TestCollector::new();
        let output = concat!(
            "test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n",
            "test result: FAILED. 122 passed; 1 failed; 2 ignored; 0 measured; 0 filtered out\n",
            "test result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n"
        );
        let (passed, failed, ignored) = collector.parse_test_output(output, "");
        assert_eq!(passed, 125);
        assert_eq!(failed, 1);
        assert_eq!(ignored, 2);
    }

    #[test]
    fn test_parse_nextest_summary_pass_and_fail() {
        let collector = TestCollector::new();
        let pass = "     Summary [   0.098s] 126 tests run: 126 passed, 2 skipped\n";
        assert_eq!(collector.parse_test_output("", pass), (126, 0, 2));

        let fail = "     Summary [   0.150s] 10 tests run: 8 passed, 2 failed, 1 skipped\n";
        assert_eq!(collector.parse_test_output("", fail), (8, 2, 1));
    }
}

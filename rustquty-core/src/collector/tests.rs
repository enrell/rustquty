//! Test collector — runs `cargo test` or `cargo nextest`, optionally inside a time budget.

use super::test_timing::{over_budget, parse_timings, slowest, strip_ansi, unfinished_libtest};
use super::{Collector, CollectorError, CollectorOutput, process};
use crate::config::TestsConfig;
use crate::context::Context;
use crate::schema::CollectorStatus;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Listing already built test binaries takes moments. The limit only guards a stuck cargo.
const LIST_LIMIT: Duration = Duration::from_secs(120);

pub struct TestCollector {
    config: TestsConfig,
}

impl TestCollector {
    pub fn new() -> Self {
        Self::with_config(TestsConfig::default())
    }

    pub fn with_config(config: TestsConfig) -> Self {
        Self { config }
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
        let combined = strip_ansi(&format!("{stdout}\n{stderr}"));
        if let Some(counts) = parse_nextest_summary(&combined) {
            return counts;
        }
        parse_cargo_test_results(&combined)
    }

    fn has_budget(&self) -> bool {
        self.config.max_test_seconds.is_some() || self.config.timeout_seconds.is_some()
    }

    fn command(&self, ctx: &Context, runner: &str, args: &[&str]) -> Command {
        let mut command = Command::new("cargo");
        if runner == "nextest" {
            command.args(["nextest", "run"]);
        } else {
            command.arg("test");
        }
        // Plain output, so status lines parse the same under `CARGO_TERM_COLOR=always`.
        command
            .args(args)
            .env("CARGO_TERM_COLOR", "never")
            .current_dir(&ctx.workspace_root);
        command
    }

    /// A nextest tool config that stops any test at the per-test budget. Repository settings in
    /// `.config/nextest.toml` take precedence over it.
    fn nextest_budget_file(&self) -> Option<PathBuf> {
        let seconds = self.config.max_test_seconds?;
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let path = std::env::temp_dir().join(format!(
            "rustquty-nextest-{}-{unique}.toml",
            std::process::id()
        ));
        let config = format!(
            "[profile.default]\nslow-timeout = {{ period = \"{seconds}s\", terminate-after = 1 }}\n"
        );
        std::fs::write(&path, config).ok().map(|()| path)
    }

    fn run_tests(&self, ctx: &Context, runner: &str) -> Result<process::Finished, CollectorError> {
        let budget_file = (runner == "nextest")
            .then(|| self.nextest_budget_file())
            .flatten();
        let tool_config = budget_file
            .as_deref()
            .map(|path| format!("rustquty:{}", path.display()));
        let mut args = vec!["--no-fail-fast"];
        if let Some(tool_config) = &tool_config {
            args.extend(["--tool-config-file", tool_config]);
        }
        let limit = self.config.timeout_seconds.map(Duration::from_secs);
        let finished = process::run(self.command(ctx, runner, &args), limit);
        if let Some(path) = budget_file {
            remove_quietly(&path);
        }
        finished.map_err(|e| CollectorError::IoError(e.to_string()))
    }
}

impl TestCollector {
    /// `cargo test` names a test only when it ends. After a stopped run, list the binaries to
    /// find the tests that never did.
    fn unfinished(&self, ctx: &Context, run: &process::Finished) -> Vec<crate::schema::TestTiming> {
        let list = self.command(ctx, "test", &["--no-fail-fast", "--", "--list"]);
        match process::run(list, Some(LIST_LIMIT)) {
            Ok(listed) if listed.success => {
                unfinished_libtest(&run.stdout, &listed.stdout, run.elapsed.as_secs_f64())
            }
            _ => Vec::new(),
        }
    }
}

fn remove_quietly(path: &Path) {
    let _ = std::fs::remove_file(path);
}

fn error_output(finished: process::Finished, runner: &str) -> CollectorOutput {
    CollectorOutput {
        status: CollectorStatus::Error,
        duration_ms: finished.elapsed.as_millis() as u64,
        stdout: serde_json::json!({ "runner": runner }).to_string(),
        stderr: finished.stderr,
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
        } else if let Some(n) = extract_number_before_label(segment, "failed")
            .or_else(|| extract_number_before_label(segment, "timed"))
        {
            // nextest counts a test stopped by its timeout as `1 timed out`.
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
        let runner = self.runner_name();
        if self.has_budget() {
            // Build first: the budget is for running the tests, not for compiling them.
            let build = process::run(self.command(ctx, runner, &["--no-run"]), None)
                .map_err(|e| CollectorError::IoError(e.to_string()))?;
            if !build.success {
                return Ok(error_output(build, runner));
            }
        }

        let run = self.run_tests(ctx, runner)?;
        let (passed, failed, ignored) = self.parse_test_output(&run.stdout, &run.stderr);
        let mut timings = parse_timings(&format!("{}\n{}", run.stdout, run.stderr));
        if run.timed_out && runner == "test" {
            let known: Vec<String> = timings.iter().map(|timing| timing.name.clone()).collect();
            let unfinished = self.unfinished(ctx, &run);
            timings.extend(
                unfinished
                    .into_iter()
                    .filter(|test| !known.contains(&test.name)),
            );
        }
        let slow_tests = over_budget(&timings, self.config.max_test_seconds, run.timed_out);
        let status = if failed > 0 || run.timed_out || !slow_tests.is_empty() {
            CollectorStatus::Fail
        } else if !run.success {
            CollectorStatus::Error
        } else {
            CollectorStatus::Pass
        };

        let details = serde_json::json!({
            "passed": passed,
            "failed": failed,
            "ignored": ignored,
            "runner": runner,
            "durationMs": run.elapsed.as_millis() as u64,
            "timedOut": run.timed_out,
            "slowTests": slow_tests,
            "slowestTests": slowest(&timings),
        });

        let mut stderr = run.stderr;
        if runner == "nextest" {
            stderr = format!("[runner: nextest] {stderr}");
        } else if self.config.max_test_seconds.is_some() {
            stderr.push_str(
                "\n[rustquty] max-test-seconds needs cargo-nextest for per-test timing; \
                 cargo test only reports tests that run for over 60 seconds\n",
            );
        }

        Ok(CollectorOutput {
            status,
            duration_ms: run.elapsed.as_millis() as u64,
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

        let timeout =
            "     Summary [   2.0s] 4 tests run: 2 passed (1 slow), 1 failed, 1 timed out\n";
        assert_eq!(collector.parse_test_output("", timeout), (2, 2, 0));

        let coloured =
            "     \u{1b}[1mSummary\u{1b}[0m [   0.1s] 3 tests run: 3 passed, 0 skipped\n";
        assert_eq!(collector.parse_test_output("", coloured), (3, 0, 0));
    }
}

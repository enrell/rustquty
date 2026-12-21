//! Gate checks for the explicit controls: architecture and dependency rules, the test time
//! budget, per-file coverage, and collectors that are required to run.

use super::{GateRunner, MetricCheck};
use crate::schema::{CollectorStatus, CollectorsSummary};
use serde_json::json;
use std::collections::BTreeSet;

impl GateRunner<'_> {
    /// Failures first, then the run limit, then single tests over their budget.
    pub(super) fn tests_check(&self) -> MetricCheck<'static> {
        let tests = &self.summary.collectors.tests;
        let max_failures = self.thresholds.tests.max_failures;
        if tests.failed <= max_failures && tests.timed_out {
            return MetricCheck {
                collector: "tests",
                metric: "timed_out",
                pass: false,
                baseline_value: json!(false),
                current_value: json!(true),
                message: format!(
                    "test run was stopped at its time limit after {:.1}s{}",
                    tests.duration_ms as f64 / 1000.0,
                    names(tests.slow_tests.iter().map(|test| test.name.as_str()))
                ),
            };
        }
        if tests.failed <= max_failures && !tests.slow_tests.is_empty() {
            return MetricCheck {
                collector: "tests",
                metric: "slow_tests",
                pass: false,
                baseline_value: json!(0),
                current_value: json!(tests.slow_tests.len()),
                message: format!(
                    "{} test(s) exceeded the time budget{}",
                    tests.slow_tests.len(),
                    names(tests.slow_tests.iter().map(|test| test.name.as_str()))
                ),
            };
        }
        MetricCheck {
            collector: "tests",
            metric: "failed",
            pass: tests.failed <= max_failures,
            baseline_value: json!(max_failures),
            current_value: json!(tests.failed),
            message: format!(
                "test failures ({}) exceed max allowed ({max_failures})",
                tests.failed
            ),
        }
    }

    /// The project-wide minimum first, then the per-file minimum.
    pub(super) fn coverage_check(&self) -> MetricCheck<'static> {
        let coverage = &self.summary.collectors.coverage;
        let minimum = self
            .cfg
            .min_coverage_percent
            .unwrap_or(self.thresholds.coverage.min_line_percent);
        if coverage.line_percent >= minimum
            && let Some(worst) = coverage.files_below_minimum.first()
        {
            return MetricCheck {
                collector: "coverage",
                metric: "files_below_minimum",
                pass: false,
                baseline_value: json!(worst.threshold),
                current_value: json!(coverage.files_below_minimum.len()),
                message: format!(
                    "{} file(s) below the per-file minimum ({:.1}%); lowest is {} at {:.1}%",
                    coverage.files_below_minimum.len(),
                    worst.threshold,
                    worst.file,
                    worst.line_percent
                ),
            };
        }
        MetricCheck {
            collector: "coverage",
            metric: "line_percent",
            pass: coverage.line_percent >= minimum,
            baseline_value: json!(minimum),
            current_value: json!(coverage.line_percent),
            message: format!(
                "coverage ({:.1}%) below minimum ({minimum:.1}%)",
                coverage.line_percent
            ),
        }
    }

    /// Rules written in `rustquty.toml` are absolute: the baseline does not relax them. Debt that
    /// is accepted for now is declared next to the rules, as `max-violations`.
    pub(super) fn check_policy_collectors(&mut self) {
        let c = &self.summary.collectors;
        let checks = [
            (
                "architecture",
                &c.architecture.status,
                c.architecture.violations.len(),
                self.cfg.max_architecture_violations,
            ),
            (
                "deps",
                &c.deps.status,
                c.deps.violations.len(),
                self.cfg.max_deps_violations,
            ),
        ];
        for (collector, status, found, max) in checks {
            self.check_metric(
                status,
                MetricCheck {
                    collector,
                    metric: "violations",
                    pass: found as u64 <= u64::from(max),
                    baseline_value: json!(max),
                    current_value: json!(found),
                    message: format!("{found} {collector} violation(s) exceed max allowed ({max})"),
                },
            );
        }
    }

    /// A required collector that was skipped counts as failed instead of passing in silence.
    pub(super) fn check_required_collectors(&mut self) {
        let required: BTreeSet<&str> = self
            .cfg
            .required_collectors
            .iter()
            .map(String::as_str)
            .collect();
        for name in required {
            if collector_status(&self.summary.collectors, name) != Some(&CollectorStatus::Skipped) {
                continue;
            }
            self.skipped = self.skipped.saturating_sub(1);
            self.failed += 1;
            self.push_violation(
                name,
                "status",
                json!("required"),
                json!("skipped"),
                format!(
                    "{name} is required by [gate].require but did not run: \
                     its tool is missing, it is disabled, or it has no rules configured"
                ),
            );
        }
    }
}

fn names<'a>(tests: impl Iterator<Item = &'a str>) -> String {
    let listed: Vec<&str> = tests.take(3).collect();
    if listed.is_empty() {
        String::new()
    } else {
        format!(": {}", listed.join(", "))
    }
}

fn collector_status<'a>(c: &'a CollectorsSummary, name: &str) -> Option<&'a CollectorStatus> {
    c.statuses()
        .into_iter()
        .find(|(collector, _)| *collector == name)
        .map(|(_, status)| status)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{passing_summary, standard_baseline};
    use super::super::{Gate, GateConfig};
    use crate::schema::*;

    fn violation(rule_id: &str) -> PolicyViolation {
        PolicyViolation {
            file: "src/domain/order.rs".to_string(),
            line: 3,
            rule_id: rule_id.to_string(),
            subject: "crate::adapters::db".to_string(),
            layer: Some("domain".to_string()),
            message: "layer `domain` must not depend on layer `adapters`".to_string(),
        }
    }

    fn timing(name: &str, seconds: f64, status: &str) -> TestTiming {
        TestTiming {
            name: name.to_string(),
            seconds,
            status: status.to_string(),
        }
    }

    #[test]
    fn architecture_and_deps_violations_fail_unless_the_config_tolerates_them() {
        let mut summary = passing_summary();
        summary.collectors.architecture.status = CollectorStatus::Fail;
        summary.collectors.architecture.violations = vec![
            violation("architecture:layer-dependency"),
            violation("architecture:crate-not-allowed"),
        ];
        summary.collectors.deps.status = CollectorStatus::Fail;
        summary.collectors.deps.violations = vec![violation("deps:unused")];

        let report = Gate::run(&summary, &standard_baseline());
        assert_eq!(report.gate_result, GateResult::Fail);
        let failed: Vec<(&str, &str)> = report
            .violations
            .iter()
            .map(|v| (v.collector.as_str(), v.message.as_str()))
            .collect();
        assert_eq!(
            failed,
            [
                (
                    "architecture",
                    "2 architecture violation(s) exceed max allowed (0)"
                ),
                ("deps", "1 deps violation(s) exceed max allowed (0)"),
            ]
        );

        let tolerant = GateConfig {
            max_architecture_violations: 2,
            max_deps_violations: 1,
            ..GateConfig::default()
        };
        let report = Gate::run_with_config(&summary, &standard_baseline(), Some(&tolerant));
        assert_eq!(report.gate_result, GateResult::Pass);
    }

    #[test]
    fn slow_tests_and_a_stopped_run_fail_the_gate_with_the_test_names() {
        let mut summary = passing_summary();
        summary.collectors.tests.status = CollectorStatus::Fail;
        summary.collectors.tests.slow_tests = vec![
            timing("shop solver::explodes", 31.0, "timeout"),
            timing("shop solver::crawls", 12.5, "pass"),
        ];
        let report = Gate::run(&summary, &standard_baseline());
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].metric, "slow_tests");
        assert_eq!(
            report.violations[0].message,
            "2 test(s) exceeded the time budget: shop solver::explodes, shop solver::crawls"
        );

        summary.collectors.tests.timed_out = true;
        summary.collectors.tests.duration_ms = 600_250;
        let report = Gate::run(&summary, &standard_baseline());
        assert_eq!(report.violations[0].metric, "timed_out");
        assert!(
            report.violations[0]
                .message
                .contains("after 600.2s: shop solver::explodes")
        );

        // A plain failure is reported as such, even when the run was also slow.
        summary.collectors.tests.failed = 2;
        let report = Gate::run(&summary, &standard_baseline());
        assert_eq!(report.violations[0].metric, "failed");
    }

    #[test]
    fn files_below_the_per_file_coverage_minimum_fail_the_gate() {
        let mut summary = passing_summary();
        summary.collectors.coverage.status = CollectorStatus::Fail;
        summary.collectors.coverage.files_below_minimum = vec![FileCoverage {
            file: "src/adapters/db.rs".to_string(),
            line_percent: 12.5,
            threshold: 70.0,
        }];
        let report = Gate::run(&summary, &standard_baseline());
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].metric, "files_below_minimum");
        assert!(
            report.violations[0]
                .message
                .contains("src/adapters/db.rs at 12.5%")
        );

        // The project-wide minimum is reported first when both are broken.
        summary.collectors.coverage.line_percent = 50.0;
        let report = Gate::run(&summary, &standard_baseline());
        assert_eq!(report.violations[0].metric, "line_percent");
    }

    #[test]
    fn a_required_collector_that_was_skipped_fails_the_gate() {
        let mut summary = passing_summary();
        summary.collectors.coverage.status = CollectorStatus::Skipped;
        summary.collectors.architecture.status = CollectorStatus::Skipped;
        assert_eq!(
            Gate::run(&summary, &standard_baseline()).gate_result,
            GateResult::Pass
        );

        let config = GateConfig {
            required_collectors: ["coverage", "coverage", "tests", "architecture"]
                .map(String::from)
                .to_vec(),
            ..GateConfig::default()
        };
        let report = Gate::run_with_config(&summary, &standard_baseline(), Some(&config));
        assert_eq!(report.gate_result, GateResult::Fail);
        let failed: Vec<&str> = report
            .violations
            .iter()
            .map(|v| v.collector.as_str())
            .collect();
        assert_eq!(failed, ["architecture", "coverage"]);
        assert!(
            report.violations[1]
                .message
                .contains("required by [gate].require")
        );
        assert_eq!(report.summary.collectors_skipped, 0);
        assert_eq!(report.summary.collectors_failed, 2);
        assert_eq!(report.summary.collectors_run, 14);
    }
}

//! Gate logic — compare metrics against baseline.

use crate::schema::{
    Baseline, CollectorStatus, GateResult, MetricsSummary, QualityReport, ReportSummary,
    Thresholds, Violation,
};

/// Absolute thresholds that override baseline values when set.
/// Based on industry standards (SonarQube, ESLint, DeepSource).
#[derive(Debug, Clone, Default)]
pub struct GateConfig {
    pub max_cyclomatic_per_function: Option<u32>,
    pub max_nesting_depth: Option<u32>,
    pub max_lines_per_function: Option<u32>,
    pub max_lines_per_file: Option<u32>,
    pub max_code_lines_per_file: Option<u32>,
    pub max_parameters_per_function: Option<u32>,
    pub min_coverage_percent: Option<f64>,
    pub max_duplicate_lines: Option<u32>,
    pub max_clippy_warnings: Option<u32>,
    pub max_line_length: Option<usize>,
}

pub struct Gate;

struct GateRunner<'a> {
    summary: &'a MetricsSummary,
    thresholds: &'a Thresholds,
    cfg: &'a GateConfig,
    violations: Vec<Violation>,
    passed: u32,
    failed: u32,
    skipped: u32,
}

struct MetricCheck<'a> {
    collector: &'a str,
    metric: &'a str,
    pass: bool,
    baseline_value: serde_json::Value,
    current_value: serde_json::Value,
    message: String,
}

impl<'a> GateRunner<'a> {
    fn new(summary: &'a MetricsSummary, baseline: &'a Baseline, cfg: &'a GateConfig) -> Self {
        Self {
            summary,
            thresholds: &baseline.thresholds,
            cfg,
            violations: Vec::new(),
            passed: 0,
            failed: 0,
            skipped: 0,
        }
    }

    fn run(mut self) -> QualityReport {
        self.check_external_collectors();
        self.check_native_collectors();

        let collectors_run = self.passed + self.failed;
        let gate_result = if self.violations.is_empty() {
            GateResult::Pass
        } else {
            GateResult::Fail
        };

        QualityReport {
            schema_version: "1".to_string(),
            generated_at: crate::util::chrono_now(),
            gate_result,
            violations: self.violations,
            summary: ReportSummary {
                collectors_run,
                collectors_passed: self.passed,
                collectors_failed: self.failed,
                collectors_skipped: self.skipped,
            },
        }
    }

    fn check_status_gate(&mut self, status: &CollectorStatus, collector: &str, must_pass: bool) {
        match status {
            CollectorStatus::Pass => self.passed += 1,
            CollectorStatus::Fail => {
                self.failed += 1;
                if must_pass {
                    self.push_violation(
                        collector,
                        "status",
                        serde_json::json!(true),
                        serde_json::json!("fail"),
                        format!("{collector} check failed"),
                    );
                }
            }
            CollectorStatus::Skipped => self.skipped += 1,
            CollectorStatus::Error => {
                self.failed += 1;
                self.push_violation(
                    collector,
                    "status",
                    serde_json::json!("pass"),
                    serde_json::json!("error"),
                    format!("{collector} collector encountered an execution error"),
                );
            }
        }
    }

    fn check_metric(&mut self, status: &CollectorStatus, check: MetricCheck<'_>) {
        match status {
            CollectorStatus::Skipped => {
                self.skipped += 1;
            }
            CollectorStatus::Error => {
                self.failed += 1;
                self.push_violation(
                    check.collector,
                    "status",
                    serde_json::json!("pass"),
                    serde_json::json!("error"),
                    format!(
                        "{} collector encountered an execution error",
                        check.collector
                    ),
                );
            }
            CollectorStatus::Pass | CollectorStatus::Fail => {
                if check.pass {
                    self.passed += 1;
                } else {
                    self.failed += 1;
                    self.push_violation(
                        check.collector,
                        check.metric,
                        check.baseline_value,
                        check.current_value,
                        check.message,
                    );
                }
            }
        }
    }

    fn push_violation(
        &mut self,
        collector: &str,
        metric: &str,
        baseline_value: serde_json::Value,
        current_value: serde_json::Value,
        message: String,
    ) {
        self.violations.push(Violation {
            collector: collector.to_string(),
            metric: metric.to_string(),
            baseline_value,
            current_value,
            message,
        });
    }

    fn check_external_collectors(&mut self) {
        let c = &self.summary.collectors;
        let t = self.thresholds;

        self.check_status_gate(&c.fmt.status, "fmt", t.fmt.must_pass);

        let clippy_max = self
            .cfg
            .max_clippy_warnings
            .unwrap_or(t.clippy.max_warnings);
        self.check_metric(
            &c.clippy.status,
            MetricCheck {
                collector: "clippy",
                metric: "warning_count",
                pass: c.clippy.warning_count <= clippy_max,
                baseline_value: serde_json::json!(clippy_max),
                current_value: serde_json::json!(c.clippy.warning_count),
                message: format!(
                    "clippy warnings ({}) exceed max allowed ({clippy_max})",
                    c.clippy.warning_count
                ),
            },
        );

        self.check_metric(
            &c.tests.status,
            MetricCheck {
                collector: "tests",
                metric: "failed",
                pass: c.tests.failed <= t.tests.max_failures,
                baseline_value: serde_json::json!(t.tests.max_failures),
                current_value: serde_json::json!(c.tests.failed),
                message: format!(
                    "test failures ({}) exceed max allowed ({})",
                    c.tests.failed, t.tests.max_failures
                ),
            },
        );

        let coverage_min = self
            .cfg
            .min_coverage_percent
            .unwrap_or(t.coverage.min_line_percent);
        self.check_metric(
            &c.coverage.status,
            MetricCheck {
                collector: "coverage",
                metric: "line_percent",
                pass: c.coverage.line_percent >= coverage_min,
                baseline_value: serde_json::json!(coverage_min),
                current_value: serde_json::json!(c.coverage.line_percent),
                message: format!(
                    "coverage ({:.1}%) below minimum ({coverage_min:.1}%)",
                    c.coverage.line_percent
                ),
            },
        );

        self.check_security_and_mutation_collectors();
    }

    fn check_security_and_mutation_collectors(&mut self) {
        let c = &self.summary.collectors;
        let t = self.thresholds;

        let deny_pass = c.deny.banned_count <= t.deny.max_banned
            && c.deny.license_violations <= t.deny.max_license_violations;
        self.check_metric(
            &c.deny.status,
            MetricCheck {
                collector: "deny",
                metric: "banned_count + license_violations",
                pass: deny_pass,
                baseline_value: serde_json::json!({
                    "max_banned": t.deny.max_banned,
                    "max_license_violations": t.deny.max_license_violations
                }),
                current_value: serde_json::json!({
                    "banned_count": c.deny.banned_count,
                    "license_violations": c.deny.license_violations
                }),
                message: format!(
                    "deny check failed: {} banned, {} license violations",
                    c.deny.banned_count, c.deny.license_violations
                ),
            },
        );

        let audit_pass = c.audit.vulnerability_count <= t.audit.max_vulnerabilities
            && c.audit.critical_count <= t.audit.max_critical;
        self.check_metric(
            &c.audit.status,
            MetricCheck {
                collector: "audit",
                metric: "vulnerability_count + critical_count",
                pass: audit_pass,
                baseline_value: serde_json::json!({
                    "max_vulnerabilities": t.audit.max_vulnerabilities,
                    "max_critical": t.audit.max_critical
                }),
                current_value: serde_json::json!({
                    "vulnerability_count": c.audit.vulnerability_count,
                    "critical_count": c.audit.critical_count
                }),
                message: format!(
                    "audit found {} vulnerabilities ({} critical), exceeds baseline",
                    c.audit.vulnerability_count, c.audit.critical_count
                ),
            },
        );

        self.check_status_gate(&c.hack.status, "hack", t.hack.must_pass);

        self.check_metric(
            &c.mutants.status,
            MetricCheck {
                collector: "mutants",
                metric: "mutation_score",
                pass: c.mutants.mutation_score >= t.mutants.min_score,
                baseline_value: serde_json::json!(t.mutants.min_score),
                current_value: serde_json::json!(c.mutants.mutation_score),
                message: format!(
                    "mutation score ({:.2}) below minimum ({:.2})",
                    c.mutants.mutation_score, t.mutants.min_score
                ),
            },
        );
    }

    fn check_native_collectors(&mut self) {
        self.check_duplicates_and_loc();
        self.check_size_and_complexity();
    }

    fn check_duplicates_and_loc(&mut self) {
        let c = &self.summary.collectors;
        let t = self.thresholds;

        let dup_max = self
            .cfg
            .max_duplicate_lines
            .unwrap_or(t.duplicates.max_duplicate_lines);
        self.check_metric(
            &c.duplicates.status,
            MetricCheck {
                collector: "duplicates",
                metric: "duplicate_lines",
                pass: c.duplicates.duplicate_lines <= dup_max,
                baseline_value: serde_json::json!(dup_max),
                current_value: serde_json::json!(c.duplicates.duplicate_lines),
                message: format!(
                    "duplicate lines ({}) exceed maximum ({dup_max})",
                    c.duplicates.duplicate_lines
                ),
            },
        );

        let line_len_max = if c.loc.max_line_length_allowed > 0 {
            c.loc.max_line_length_allowed
        } else {
            let configured = self.cfg.max_line_length.unwrap_or(t.loc.max_line_length);
            if configured > 0 { configured } else { 120 }
        };
        self.check_metric(
            &c.loc.status,
            MetricCheck {
                collector: "loc",
                metric: "long_lines",
                pass: c.loc.long_lines == 0,
                baseline_value: serde_json::json!(0),
                current_value: serde_json::json!(c.loc.long_lines),
                message: format!(
                    "{} lines exceed max length ({line_len_max})",
                    c.loc.long_lines
                ),
            },
        );
    }

    fn check_size_and_complexity(&mut self) {
        let c = &self.summary.collectors;
        let t = self.thresholds;

        let size_has_thresholds = self
            .cfg
            .max_lines_per_file
            .or(t.size.max_lines_per_file)
            .is_some()
            || self
                .cfg
                .max_code_lines_per_file
                .or(t.size.max_code_lines_per_file)
                .is_some()
            || self
                .cfg
                .max_lines_per_function
                .or(t.size.max_lines_per_function)
                .is_some()
            || self
                .cfg
                .max_parameters_per_function
                .or(t.size.max_parameters_per_function)
                .is_some();
        self.check_metric(
            &c.size.status,
            MetricCheck {
                collector: "size",
                metric: "violations",
                pass: !size_has_thresholds || c.size.violations.is_empty(),
                baseline_value: serde_json::json!(0),
                current_value: serde_json::json!(c.size.violations.len()),
                message: format!("{} size violation(s) detected", c.size.violations.len()),
            },
        );

        let complexity_has_thresholds = self
            .cfg
            .max_cyclomatic_per_function
            .or(t.complexity.max_cyclomatic_per_function)
            .is_some()
            || self
                .cfg
                .max_nesting_depth
                .or(t.complexity.max_nesting_depth)
                .is_some();
        self.check_metric(
            &c.complexity.status,
            MetricCheck {
                collector: "complexity",
                metric: "violations",
                pass: !complexity_has_thresholds || c.complexity.violations.is_empty(),
                baseline_value: serde_json::json!(0),
                current_value: serde_json::json!(c.complexity.violations.len()),
                message: format!(
                    "{} complexity violation(s) detected",
                    c.complexity.violations.len()
                ),
            },
        );
    }
}

impl Gate {
    /// Compare a metrics summary against a baseline and produce a quality report.
    pub fn run(summary: &MetricsSummary, baseline: &Baseline) -> QualityReport {
        Self::run_with_config(summary, baseline, None)
    }

    /// Compare metrics against baseline with optional absolute thresholds.
    /// When `config` is provided, absolute values override baseline ratchet values.
    pub fn run_with_config(
        summary: &MetricsSummary,
        baseline: &Baseline,
        config: Option<&GateConfig>,
    ) -> QualityReport {
        let default_cfg = GateConfig::default();
        let cfg = config.unwrap_or(&default_cfg);
        GateRunner::new(summary, baseline, cfg).run()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::*;

    fn passing_summary() -> MetricsSummary {
        MetricsSummary {
            schema_version: "1".to_string(),
            generated_at: "2026-05-04T12:00:00Z".to_string(),
            rustquty_version: "0.4.3".to_string(),
            project: ProjectInfo {
                name: "test".to_string(),
                rust_edition: "2024".to_string(),
                workspace_root: "/tmp".to_string(),
            },
            collectors: passing_collectors(),
        }
    }

    fn passing_collectors() -> CollectorsSummary {
        let (duplicates, loc, size, complexity) = passing_native_collectors();
        CollectorsSummary {
            fmt: FmtResult {
                status: CollectorStatus::Pass,
                details: Default::default(),
            },
            clippy: ClippyResult {
                status: CollectorStatus::Pass,
                warning_count: 0,
                details: vec![],
            },
            tests: TestResult {
                status: CollectorStatus::Pass,
                passed: 10,
                failed: 0,
                ignored: 0,
                runner: None,
            },
            coverage: CoverageResult {
                status: CollectorStatus::Pass,
                line_percent: 90.0,
            },
            deny: DenyResult {
                status: CollectorStatus::Pass,
                banned_count: 0,
                license_violations: 0,
            },
            audit: AuditResult {
                status: CollectorStatus::Pass,
                vulnerability_count: 0,
                critical_count: 0,
            },
            hack: HackResult {
                status: CollectorStatus::Pass,
                feature_combinations_tested: 8,
            },
            mutants: MutantsResult {
                status: CollectorStatus::Pass,
                mutation_score: 0.9,
                caught: 90,
                missed: 10,
            },
            duplicates,
            loc,
            size,
            complexity,
        }
    }

    fn passing_native_collectors() -> (DuplicatesResult, LocResult, SizeResult, ComplexityResult) {
        (
            DuplicatesResult {
                status: CollectorStatus::Pass,
                total_lines: 1000,
                duplicate_lines: 0,
                files_with_duplicates: 0,
                duplicate_files: vec![],
                duplicate_blocks: vec![],
                duplicate_blocks_omitted: 0,
            },
            LocResult {
                status: CollectorStatus::Pass,
                total_lines: 1000,
                code_lines: 800,
                comment_lines: 100,
                blank_lines: 100,
                long_lines: 0,
                max_line_length_found: 100,
                max_line_length_allowed: 120,
                files: 10,
                files_with_long_lines: 0,
                long_line_files: vec![],
                long_line_details: vec![],
                long_line_details_omitted: 0,
            },
            SizeResult {
                status: CollectorStatus::Pass,
                files: 10,
                max_lines_per_file: 500,
                max_code_lines_per_file: 400,
                max_lines_per_function: 80,
                max_parameters_per_function: 5,
                violations: vec![],
            },
            ComplexityResult {
                status: CollectorStatus::Pass,
                functions: 10,
                max_cyclomatic_complexity: 5,
                max_nesting_depth: 3,
                complex_functions: 0,
                violations: vec![],
            },
        )
    }

    fn standard_baseline() -> Baseline {
        Baseline {
            schema_version: "1".to_string(),
            created_at: "2026-05-04T00:00:00Z".to_string(),
            rustquty_version: "0.4.3".to_string(),
            thresholds: Thresholds {
                fmt: FmtThreshold { must_pass: true },
                clippy: ClippyThreshold { max_warnings: 0 },
                tests: TestThreshold { max_failures: 0 },
                coverage: CoverageThreshold {
                    min_line_percent: 80.0,
                },
                deny: DenyThreshold {
                    max_banned: 0,
                    max_license_violations: 0,
                },
                audit: AuditThreshold {
                    max_vulnerabilities: 0,
                    max_critical: 0,
                },
                hack: HackThreshold { must_pass: true },
                mutants: MutantsThreshold { min_score: 0.8 },
                duplicates: DuplicatesThreshold {
                    max_duplicate_lines: 100,
                },
                loc: LocThreshold {
                    max_line_length: 120,
                },
                size: SizeThreshold::default(),
                complexity: ComplexityThreshold::default(),
            },
        }
    }

    #[test]
    fn test_gate_passes_when_all_metrics_within_baseline() {
        let report = Gate::run(&passing_summary(), &standard_baseline());
        assert!(matches!(report.gate_result, GateResult::Pass));
        assert!(report.violations.is_empty());
        assert_eq!(report.summary.collectors_passed, 12);
        assert_eq!(report.summary.collectors_failed, 0);
    }

    #[test]
    fn test_gate_fails_when_clippy_exceeds_baseline() {
        let mut summary = passing_summary();
        summary.collectors.clippy.warning_count = 5;
        summary.collectors.clippy.status = CollectorStatus::Fail;

        let report = Gate::run(&summary, &standard_baseline());
        assert!(matches!(report.gate_result, GateResult::Fail));
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].collector, "clippy");
        assert_eq!(report.summary.collectors_failed, 1);
        assert_eq!(report.summary.collectors_passed, 11);
    }

    #[test]
    fn test_equal_values_do_not_fail() {
        let mut summary = passing_summary();
        summary.collectors.clippy.warning_count = 3;
        summary.collectors.tests.failed = 1;
        summary.collectors.coverage.line_percent = 85.0;
        summary.collectors.mutants.mutation_score = 0.8;

        let mut baseline = standard_baseline();
        baseline.thresholds.clippy.max_warnings = 3;
        baseline.thresholds.tests.max_failures = 1;
        baseline.thresholds.coverage.min_line_percent = 85.0;
        baseline.thresholds.mutants.min_score = 0.8;

        let report = Gate::run(&summary, &baseline);
        assert!(matches!(report.gate_result, GateResult::Pass));
    }

    #[test]
    fn test_deny_ratchet_tolerates_violations_within_baseline() {
        let mut summary = passing_summary();
        summary.collectors.deny.status = CollectorStatus::Fail;
        summary.collectors.deny.license_violations = 2;

        let mut baseline = standard_baseline();
        baseline.thresholds.deny.max_license_violations = 2;

        let report = Gate::run(&summary, &baseline);
        assert!(matches!(report.gate_result, GateResult::Pass));

        summary.collectors.deny.license_violations = 3;
        let report = Gate::run(&summary, &baseline);
        assert!(matches!(report.gate_result, GateResult::Fail));
        assert_eq!(report.violations.len(), 1);
        assert_eq!(report.violations[0].collector, "deny");
    }

    #[test]
    fn test_gate_skips_skipped_collectors_even_with_absolute_thresholds() {
        let mut summary = passing_summary();
        summary.collectors.coverage.status = CollectorStatus::Skipped;
        summary.collectors.coverage.line_percent = 0.0;
        summary.collectors.audit.status = CollectorStatus::Skipped;

        let config = GateConfig {
            min_coverage_percent: Some(80.0),
            ..Default::default()
        };
        let report = Gate::run_with_config(&summary, &standard_baseline(), Some(&config));
        assert!(matches!(report.gate_result, GateResult::Pass));
        assert_eq!(report.summary.collectors_skipped, 2);
        assert_eq!(report.summary.collectors_run, 10);
    }

    #[test]
    fn test_gate_fails_when_collector_errors() {
        let mut summary = passing_summary();
        summary.collectors.tests.status = CollectorStatus::Error;

        let report = Gate::run(&summary, &standard_baseline());
        assert!(matches!(report.gate_result, GateResult::Fail));
        assert!(report.violations.iter().any(|v| v.collector == "tests"));
    }

    #[test]
    fn test_gate_fails_when_loc_exceeds_max_line_length() {
        let mut summary = passing_summary();
        summary.collectors.loc.long_lines = 5;
        summary.collectors.loc.status = CollectorStatus::Fail;

        let report = Gate::run(&summary, &standard_baseline());
        assert!(matches!(report.gate_result, GateResult::Fail));
        assert!(report.violations.iter().any(|v| v.collector == "loc"));
    }

    #[test]
    fn test_loc_gate_message_uses_collector_threshold() {
        let mut summary = passing_summary();
        summary.collectors.loc.long_lines = 5;
        summary.collectors.loc.max_line_length_found = 284;
        summary.collectors.loc.max_line_length_allowed = 120;
        summary.collectors.loc.status = CollectorStatus::Fail;

        let mut baseline = standard_baseline();
        baseline.thresholds.loc.max_line_length = 284;

        let report = Gate::run(&summary, &baseline);
        let violation = report
            .violations
            .iter()
            .find(|v| v.collector == "loc")
            .unwrap();
        assert!(violation.message.contains("(120)"));
        assert!(!violation.message.contains("(284)"));
    }

    #[test]
    fn test_size_gate_passes_without_size_thresholds() {
        let report = Gate::run(&passing_summary(), &standard_baseline());
        assert!(matches!(report.gate_result, GateResult::Pass));
    }

    #[test]
    fn test_size_gate_fails_with_violations_and_threshold() {
        let mut summary = passing_summary();
        summary.collectors.size.status = CollectorStatus::Fail;
        summary.collectors.size.violations.push(SizeViolation {
            rule_id: "size:max-lines-per-function".to_string(),
            file: "src/lib.rs".to_string(),
            line: 10,
            function: Some("big_fn".to_string()),
            message: "Function `big_fn` has 120 lines; maximum allowed is 80".to_string(),
            actual: 120,
            threshold: 80,
            severity: "major".to_string(),
        });

        let mut baseline = standard_baseline();
        baseline.thresholds.size.max_lines_per_function = Some(80);

        let report = Gate::run(&summary, &baseline);
        assert!(matches!(report.gate_result, GateResult::Fail));
        assert!(report.violations.iter().any(|v| v.collector == "size"));
    }

    #[test]
    fn test_gate_regression_generated_at_is_iso8601() {
        let report = Gate::run(&passing_summary(), &standard_baseline());
        assert!(report.generated_at.contains('T'));
        assert!(report.generated_at.ends_with('Z'));
        assert_eq!(report.generated_at.len(), 20);
    }

    #[test]
    fn test_gate_regression_violation_messages_not_empty() {
        let mut summary = passing_summary();
        summary.collectors.clippy.warning_count = 10;
        summary.collectors.tests.failed = 3;
        summary.collectors.coverage.line_percent = 50.0;
        summary.collectors.mutants.mutation_score = 0.5;

        let report = Gate::run(&summary, &standard_baseline());
        assert!(!report.violations.is_empty());
        for v in &report.violations {
            assert!(!v.message.is_empty());
        }
    }

    #[test]
    fn test_gate_config_overrides_and_fallback() {
        let mut summary = passing_summary();
        summary.collectors.clippy.warning_count = 5;
        summary.collectors.coverage.line_percent = 60.0;

        let mut baseline = standard_baseline();
        baseline.thresholds.clippy.max_warnings = 10;
        baseline.thresholds.coverage.min_line_percent = 50.0;

        // Without config, baseline ratchet allows both
        assert!(matches!(
            Gate::run_with_config(&summary, &baseline, None).gate_result,
            GateResult::Pass
        ));

        // With absolute overrides, both fail
        let config = GateConfig {
            max_clippy_warnings: Some(0),
            min_coverage_percent: Some(80.0),
            ..Default::default()
        };
        let report = Gate::run_with_config(&summary, &baseline, Some(&config));
        assert!(matches!(report.gate_result, GateResult::Fail));
        assert!(report.violations.iter().any(|v| v.collector == "clippy"));
        assert!(report.violations.iter().any(|v| v.collector == "coverage"));
    }
}

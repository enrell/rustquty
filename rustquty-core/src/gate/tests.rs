use super::*;
use crate::schema::*;

pub(super) fn passing_summary() -> MetricsSummary {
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
            duration_ms: 0,
            timed_out: false,
            slow_tests: vec![],
            slowest_tests: vec![],
        },
        coverage: CoverageResult {
            status: CollectorStatus::Pass,
            line_percent: 90.0,
            files_below_minimum: vec![],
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
        architecture: ArchitectureResult {
            status: CollectorStatus::Pass,
            ..ArchitectureResult::default()
        },
        deps: DepsResult {
            status: CollectorStatus::Pass,
            ..DepsResult::default()
        },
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
            max_loop_nesting: 1,
            violations: vec![],
        },
    )
}

pub(super) fn standard_baseline() -> Baseline {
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
    assert_eq!(report.summary.collectors_passed, 14);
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
    assert_eq!(report.summary.collectors_passed, 13);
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
    assert_eq!(report.summary.collectors_run, 12);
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

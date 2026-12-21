//! Human-readable summary and gate report.

use rustquty_core::schema::{
    CollectorStatus, CollectorsSummary, CoverageResult, GateResult, MetricsSummary, QualityReport,
    TestResult,
};

pub fn print_human_summary(summary: &MetricsSummary) {
    println!("rustquty {} — metrics", env!("CARGO_PKG_VERSION"));
    println!("project: {}", summary.project.name);
    println!("collectors:");
    let c = &summary.collectors;
    print_row("fmt", &c.fmt.status, "");
    print_row(
        "clippy",
        &c.clippy.status,
        &format!("({} warnings)", c.clippy.warning_count),
    );
    print_row("tests", &c.tests.status, &tests_detail(&c.tests));
    print_row(
        "coverage",
        &c.coverage.status,
        &coverage_detail(&c.coverage),
    );
    print_row(
        "deny",
        &c.deny.status,
        &format!(
            "({} banned, {} license violations)",
            c.deny.banned_count, c.deny.license_violations
        ),
    );
    print_row(
        "audit",
        &c.audit.status,
        &format!(
            "({} vulns, {} critical)",
            c.audit.vulnerability_count, c.audit.critical_count
        ),
    );
    print_row("hack", &c.hack.status, "");
    print_row(
        "mutants",
        &c.mutants.status,
        &format!(
            "({:.1}% score, {} caught, {} missed)",
            c.mutants.mutation_score * 100.0,
            c.mutants.caught,
            c.mutants.missed
        ),
    );
    print_native_rows(c);
}

fn print_native_rows(c: &CollectorsSummary) {
    print_row(
        "duplicates",
        &c.duplicates.status,
        &format!(
            "({} total, {} dup)",
            c.duplicates.total_lines, c.duplicates.duplicate_lines
        ),
    );
    print_row(
        "loc",
        &c.loc.status,
        &format!("({} lines, {} files)", c.loc.total_lines, c.loc.files),
    );
    print_row(
        "size",
        &c.size.status,
        &format!(
            "({} files, {} max lines)",
            c.size.files, c.size.max_lines_per_file
        ),
    );
    print_row(
        "complexity",
        &c.complexity.status,
        &format!(
            "({} funcs, {} max cc)",
            c.complexity.functions, c.complexity.max_cyclomatic_complexity
        ),
    );
    print_row(
        "architecture",
        &c.architecture.status,
        &policy_detail(
            &c.architecture.status,
            "[architecture]",
            format!(
                "{} files, {} violations",
                c.architecture.files,
                c.architecture.violations.len()
            ),
        ),
    );
    print_row(
        "deps",
        &c.deps.status,
        &policy_detail(
            &c.deps.status,
            "[deps]",
            format!(
                "{} dependencies, {} violations",
                c.deps.dependencies,
                c.deps.violations.len()
            ),
        ),
    );
}

fn tests_detail(tests: &TestResult) -> String {
    let mut detail = format!(
        "({} passed, {} failed, {} ignored",
        tests.passed, tests.failed, tests.ignored
    );
    if tests.timed_out {
        detail.push_str(", stopped at the time limit");
    }
    if !tests.slow_tests.is_empty() {
        detail.push_str(&format!(
            ", {} over the time budget",
            tests.slow_tests.len()
        ));
    }
    detail.push(')');
    detail
}

fn coverage_detail(coverage: &CoverageResult) -> String {
    match coverage.files_below_minimum.len() {
        0 => format!("({:.1}%)", coverage.line_percent),
        files => format!(
            "({:.1}%, {files} files below the per-file minimum)",
            coverage.line_percent
        ),
    }
}

/// A policy collector with no rules in `rustquty.toml` is skipped: say so instead of zeros.
fn policy_detail(status: &CollectorStatus, section: &str, measured: String) -> String {
    match status {
        CollectorStatus::Skipped => format!("(no {section} rules)"),
        _ => format!("({measured})"),
    }
}

fn print_row(name: &str, status: &CollectorStatus, detail: &str) {
    print!("  {name:<12} ");
    print_status(status, detail);
}

pub fn print_human_report(report: &QualityReport) {
    println!("────────────────────────────────────────────────────");
    let s = &report.summary;
    println!(
        "  collectors: {} run, {} passed, {} failed, {} skipped",
        s.collectors_run, s.collectors_passed, s.collectors_failed, s.collectors_skipped
    );

    println!("────────────────────────────────────────────────────");
    println!("  gate result: {:?}", report.gate_result);
    println!(
        "  exit code:   {}",
        if matches!(report.gate_result, GateResult::Fail) {
            1
        } else {
            0
        }
    );

    if !report.violations.is_empty() {
        println!("\nviolations:");
        for v in &report.violations {
            println!(
                "  - {}: {} (baseline: {}, current: {})",
                v.collector, v.metric, v.baseline_value, v.current_value
            );
            println!("      {}", v.message);
        }
    }
}

fn print_status(status: &CollectorStatus, detail: &str) {
    let mark = match status {
        CollectorStatus::Pass => "✓ pass",
        CollectorStatus::Fail => "✗ FAIL",
        CollectorStatus::Skipped => "○ skip",
        CollectorStatus::Error => "⚠ error",
    };
    if detail.is_empty() {
        println!("{mark}");
    } else {
        println!("{mark}      {detail}");
    }
}

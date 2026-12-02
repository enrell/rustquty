//! Baseline file management.

use crate::schema::{
    AuditThreshold, Baseline, ClippyThreshold, CollectorStatus, ComplexityThreshold,
    CoverageThreshold, DenyThreshold, DuplicatesThreshold, FmtThreshold, HackThreshold,
    LocThreshold, MetricsSummary, MutantsThreshold, SizeThreshold, TestThreshold, Thresholds,
};
use std::io::{ErrorKind, Write};
use std::path::Path;

pub struct BaselineWriter;

impl BaselineWriter {
    /// Initialize a new baseline file from a metrics summary.
    pub fn init(summary: &MetricsSummary, output_path: &Path, force: bool) -> anyhow::Result<()> {
        let baseline = Baseline {
            schema_version: "1".to_string(),
            created_at: crate::util::chrono_now(),
            rustquty_version: summary.rustquty_version.clone(),
            thresholds: thresholds_from_summary(summary),
        };
        write_baseline(&baseline, output_path, force)
    }

    /// Initialize a skeleton baseline file with default thresholds.
    pub fn init_skeleton(output_path: &Path, force: bool) -> anyhow::Result<()> {
        let baseline = Baseline {
            schema_version: "1".to_string(),
            created_at: crate::util::chrono_now(),
            rustquty_version: env!("CARGO_PKG_VERSION").to_string(),
            thresholds: default_thresholds(),
        };
        write_baseline(&baseline, output_path, force)
    }

    /// Update an existing baseline file, printing a diff of what changed.
    pub fn update(summary: &MetricsSummary, output_path: &Path) -> anyhow::Result<()> {
        let existing = if output_path.exists() {
            let contents = std::fs::read_to_string(output_path)?;
            Some(serde_json::from_str::<Baseline>(&contents)?)
        } else {
            None
        };

        let baseline = Baseline {
            schema_version: "1".to_string(),
            created_at: crate::util::chrono_now(),
            rustquty_version: summary.rustquty_version.clone(),
            thresholds: thresholds_from_summary(summary),
        };

        if let Some(ref old) = existing {
            print_threshold_diff(&old.thresholds, &baseline.thresholds);
        }

        write_baseline(&baseline, output_path, true)
    }
}

fn write_baseline(baseline: &Baseline, output_path: &Path, overwrite: bool) -> anyhow::Result<()> {
    let json = format!("{}\n", serde_json::to_string_pretty(baseline)?);
    if overwrite {
        std::fs::write(output_path, json)?;
    } else {
        let mut file = match std::fs::File::create_new(output_path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {
                anyhow::bail!("baseline file already exists; use --force to overwrite");
            }
            Err(error) => return Err(error.into()),
        };
        file.write_all(json.as_bytes())?;
    }
    Ok(())
}

fn thresholds_from_summary(summary: &MetricsSummary) -> Thresholds {
    let c = &summary.collectors;
    let max_line_length = if c.loc.max_line_length_allowed > 0 {
        c.loc.max_line_length_allowed
    } else {
        120
    };

    Thresholds {
        fmt: FmtThreshold {
            must_pass: c.fmt.status == CollectorStatus::Pass,
        },
        clippy: ClippyThreshold {
            max_warnings: c.clippy.warning_count,
        },
        tests: TestThreshold {
            max_failures: c.tests.failed,
        },
        coverage: CoverageThreshold {
            min_line_percent: c.coverage.line_percent,
        },
        deny: DenyThreshold {
            max_banned: c.deny.banned_count,
            max_license_violations: c.deny.license_violations,
        },
        audit: AuditThreshold {
            max_vulnerabilities: c.audit.vulnerability_count,
            max_critical: c.audit.critical_count,
        },
        hack: HackThreshold {
            must_pass: c.hack.status == CollectorStatus::Pass,
        },
        mutants: MutantsThreshold {
            min_score: c.mutants.mutation_score,
        },
        duplicates: DuplicatesThreshold {
            max_duplicate_lines: c.duplicates.duplicate_lines,
        },
        loc: LocThreshold { max_line_length },
        size: SizeThreshold {
            max_lines_per_file: Some(c.size.max_lines_per_file),
            max_code_lines_per_file: Some(c.size.max_code_lines_per_file),
            max_lines_per_function: Some(c.size.max_lines_per_function),
            max_parameters_per_function: Some(c.size.max_parameters_per_function),
        },
        complexity: ComplexityThreshold {
            max_cyclomatic_per_function: Some(c.complexity.max_cyclomatic_complexity),
            max_nesting_depth: Some(c.complexity.max_nesting_depth),
        },
    }
}

fn default_thresholds() -> Thresholds {
    Thresholds {
        fmt: FmtThreshold { must_pass: true },
        clippy: ClippyThreshold { max_warnings: 0 },
        tests: TestThreshold { max_failures: 0 },
        coverage: CoverageThreshold {
            min_line_percent: 0.0,
        },
        deny: DenyThreshold {
            max_banned: 0,
            max_license_violations: 0,
        },
        audit: AuditThreshold {
            max_vulnerabilities: 0,
            max_critical: 0,
        },
        hack: HackThreshold { must_pass: false },
        mutants: MutantsThreshold { min_score: 0.0 },
        duplicates: DuplicatesThreshold {
            max_duplicate_lines: 0,
        },
        loc: LocThreshold {
            max_line_length: 120,
        },
        size: SizeThreshold::default(),
        complexity: ComplexityThreshold::default(),
    }
}

fn collect_threshold_diffs(old: &Thresholds, new: &Thresholds) -> Vec<String> {
    let mut changed = Vec::new();
    diff_field(
        &mut changed,
        "fmt.must_pass",
        old.fmt.must_pass,
        new.fmt.must_pass,
    );
    diff_field(
        &mut changed,
        "clippy.max_warnings",
        old.clippy.max_warnings,
        new.clippy.max_warnings,
    );
    diff_field(
        &mut changed,
        "tests.max_failures",
        old.tests.max_failures,
        new.tests.max_failures,
    );
    diff_f64(
        &mut changed,
        "coverage.min_line_percent",
        old.coverage.min_line_percent,
        new.coverage.min_line_percent,
    );
    diff_field(
        &mut changed,
        "deny.max_banned",
        old.deny.max_banned,
        new.deny.max_banned,
    );
    diff_field(
        &mut changed,
        "deny.max_license_violations",
        old.deny.max_license_violations,
        new.deny.max_license_violations,
    );
    diff_field(
        &mut changed,
        "audit.max_vulnerabilities",
        old.audit.max_vulnerabilities,
        new.audit.max_vulnerabilities,
    );
    diff_field(
        &mut changed,
        "audit.max_critical",
        old.audit.max_critical,
        new.audit.max_critical,
    );
    diff_field(
        &mut changed,
        "hack.must_pass",
        old.hack.must_pass,
        new.hack.must_pass,
    );
    diff_f64(
        &mut changed,
        "mutants.min_score",
        old.mutants.min_score,
        new.mutants.min_score,
    );
    diff_field(
        &mut changed,
        "duplicates.max_duplicate_lines",
        old.duplicates.max_duplicate_lines,
        new.duplicates.max_duplicate_lines,
    );
    diff_field(
        &mut changed,
        "loc.max_line_length",
        old.loc.max_line_length,
        new.loc.max_line_length,
    );
    collect_native_threshold_diffs(old, new, &mut changed);
    changed
}

fn collect_native_threshold_diffs(old: &Thresholds, new: &Thresholds, changed: &mut Vec<String>) {
    diff_opt(
        changed,
        "size.max_lines_per_file",
        old.size.max_lines_per_file,
        new.size.max_lines_per_file,
    );
    diff_opt(
        changed,
        "size.max_code_lines_per_file",
        old.size.max_code_lines_per_file,
        new.size.max_code_lines_per_file,
    );
    diff_opt(
        changed,
        "size.max_lines_per_function",
        old.size.max_lines_per_function,
        new.size.max_lines_per_function,
    );
    diff_opt(
        changed,
        "size.max_parameters_per_function",
        old.size.max_parameters_per_function,
        new.size.max_parameters_per_function,
    );
    diff_opt(
        changed,
        "complexity.max_cyclomatic_per_function",
        old.complexity.max_cyclomatic_per_function,
        new.complexity.max_cyclomatic_per_function,
    );
    diff_opt(
        changed,
        "complexity.max_nesting_depth",
        old.complexity.max_nesting_depth,
        new.complexity.max_nesting_depth,
    );
}

fn diff_field<T: PartialEq + std::fmt::Display>(out: &mut Vec<String>, name: &str, old: T, new: T) {
    if old != new {
        out.push(format!("{name}: {old} -> {new}"));
    }
}

fn diff_f64(out: &mut Vec<String>, name: &str, old: f64, new: f64) {
    if (old - new).abs() > f64::EPSILON {
        out.push(format!("{name}: {old} -> {new}"));
    }
}

fn diff_opt<T: PartialEq + std::fmt::Debug>(
    out: &mut Vec<String>,
    name: &str,
    old: Option<T>,
    new: Option<T>,
) {
    if old != new {
        out.push(format!("{name}: {old:?} -> {new:?}"));
    }
}

fn print_threshold_diff(old: &Thresholds, new: &Thresholds) {
    let changed = collect_threshold_diffs(old, new);
    if changed.is_empty() {
        println!("No threshold changes detected.");
    } else {
        println!("Threshold changes:");
        for line in &changed {
            println!("  {line}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_summary() -> MetricsSummary {
        let mut summary = crate::collector::assemble_results(&[], "test", "2024", "/tmp");
        summary.rustquty_version = "0.4.3".to_string();
        let c = &mut summary.collectors;
        c.fmt.status = CollectorStatus::Pass;
        c.clippy.status = CollectorStatus::Pass;
        c.clippy.warning_count = 3;
        c.tests.status = CollectorStatus::Pass;
        c.tests.passed = 10;
        c.tests.failed = 1;
        c.coverage.status = CollectorStatus::Pass;
        c.coverage.line_percent = 85.5;
        c.deny.status = CollectorStatus::Pass;
        c.audit.status = CollectorStatus::Pass;
        c.hack.status = CollectorStatus::Pass;
        c.hack.feature_combinations_tested = 16;
        c.mutants.status = CollectorStatus::Pass;
        c.mutants.mutation_score = 0.85;
        c.mutants.caught = 85;
        c.mutants.missed = 15;
        c.duplicates.status = CollectorStatus::Pass;
        c.duplicates.total_lines = 1000;
        c.duplicates.duplicate_lines = 5;
        c.duplicates.files_with_duplicates = 2;
        c.loc.status = CollectorStatus::Pass;
        c.loc.max_line_length_found = 284;
        c.loc.max_line_length_allowed = 100;
        c.size.status = CollectorStatus::Pass;
        c.size.max_lines_per_file = 500;
        c.size.max_code_lines_per_file = 400;
        c.size.max_lines_per_function = 80;
        c.size.max_parameters_per_function = 5;
        c.complexity.status = CollectorStatus::Pass;
        c.complexity.max_cyclomatic_complexity = 5;
        c.complexity.max_nesting_depth = 3;
        summary
    }

    #[test]
    fn test_baseline_writer_init() {
        let summary = sample_summary();
        let temp_dir = tempfile::TempDir::new().unwrap();
        let baseline_path = temp_dir.path().join("baseline.json");

        BaselineWriter::init(&summary, &baseline_path, false).unwrap();

        let content = std::fs::read_to_string(&baseline_path).unwrap();
        assert!(content.ends_with('\n'));
        let baseline: Baseline = serde_json::from_str(&content).unwrap();

        assert_eq!(baseline.thresholds.clippy.max_warnings, 3);
        assert_eq!(baseline.thresholds.tests.max_failures, 1);
        assert!((baseline.thresholds.coverage.min_line_percent - 85.5).abs() < f64::EPSILON);
        assert_eq!(baseline.thresholds.loc.max_line_length, 100);
    }

    #[test]
    fn test_baseline_writer_init_skeleton() {
        let temp_dir = tempfile::TempDir::new().unwrap();
        let baseline_path = temp_dir.path().join("baseline.json");

        BaselineWriter::init_skeleton(&baseline_path, false).unwrap();

        let content = std::fs::read_to_string(&baseline_path).unwrap();
        assert!(content.ends_with('\n'));
        let baseline: Baseline = serde_json::from_str(&content).unwrap();
        assert_eq!(baseline.schema_version, "1");
        assert_eq!(baseline.thresholds.loc.max_line_length, 120);
    }

    #[test]
    fn test_baseline_regression_created_at_is_iso8601() {
        let summary = sample_summary();
        let temp_dir = tempfile::TempDir::new().unwrap();
        let baseline_path = temp_dir.path().join("baseline.json");

        BaselineWriter::init(&summary, &baseline_path, false).unwrap();
        let content = std::fs::read_to_string(&baseline_path).unwrap();
        let baseline: Baseline = serde_json::from_str(&content).unwrap();

        assert!(baseline.created_at.contains('T'));
        assert!(baseline.created_at.ends_with('Z'));
        assert_eq!(baseline.created_at.len(), 20);
    }

    #[test]
    fn test_baseline_update_and_threshold_diffs() {
        let summary = sample_summary();
        let mut updated = sample_summary();
        updated.collectors.duplicates.duplicate_lines = 0;
        updated.collectors.complexity.max_cyclomatic_complexity = 9;

        let temp_dir = tempfile::TempDir::new().unwrap();
        let baseline_path = temp_dir.path().join("baseline.json");
        BaselineWriter::init(&summary, &baseline_path, false).unwrap();
        BaselineWriter::update(&updated, &baseline_path).unwrap();

        let diffs = collect_threshold_diffs(
            &thresholds_from_summary(&summary),
            &thresholds_from_summary(&updated),
        );
        assert!(
            diffs
                .iter()
                .any(|d| d.contains("duplicates.max_duplicate_lines"))
        );
        assert!(
            diffs
                .iter()
                .any(|d| d.contains("complexity.max_cyclomatic_per_function"))
        );
    }
}

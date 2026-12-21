//! Gate logic — compare metrics against baseline.

mod policy;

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
    pub max_loop_nesting: Option<u32>,
    pub deny_branching_recursion: bool,
    /// Architecture violations tolerated, from `[architecture].max-violations`.
    pub max_architecture_violations: u32,
    /// Dependency violations tolerated, from `[deps].max-violations`.
    pub max_deps_violations: u32,
    /// Collectors that must have run: a skipped one fails the gate.
    pub required_collectors: Vec<String>,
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
        self.check_policy_collectors();
        self.check_required_collectors();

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

        self.check_metric(&c.tests.status, self.tests_check());
        self.check_metric(&c.coverage.status, self.coverage_check());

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
                .is_some()
            || self.cfg.max_loop_nesting.is_some()
            || self.cfg.deny_branching_recursion;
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
mod tests;

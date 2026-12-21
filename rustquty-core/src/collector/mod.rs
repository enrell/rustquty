//! Collector framework and trait definition.

pub mod architecture;
pub mod audit;
pub mod clippy;
pub mod complexity;
pub mod coverage;
pub mod deny;
pub mod deps;
pub mod duplicates;
pub mod fmt;
mod growth;
pub mod hack;
pub mod loc;
pub mod mutants;
mod policy;
mod process;
pub mod size;
mod test_timing;
pub mod tests;

use crate::config::ConfigScan;
use crate::context::Context;
use crate::schema::{
    AuditResult, ClippyLint, ClippyResult, CollectorStatus, CollectorsSummary, ComplexityResult,
    ComplexityViolation, CoverageResult, DenyResult, DuplicateBlock, DuplicateOccurrence,
    DuplicatesResult, FmtResult, HackResult, LocResult, LongLineDetail, MetricsSummary,
    MutantsResult, ProjectInfo, SizeResult, SizeViolation, TestResult,
};
use crate::source::discover_rust_sources;
use rayon::prelude::*;
use serde_json::Value;
use std::path::{Path, PathBuf};

pub trait Collector: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_available(&self) -> bool;
    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError>;

    /// Whether this collector needs the shared native source scope.
    fn requires_source_files(&self) -> bool {
        false
    }

    /// Collect metrics from source paths relative to `ctx.workspace_root`.
    fn collect_with_sources(
        &self,
        ctx: &Context,
        _sources: &[PathBuf],
    ) -> Result<CollectorOutput, CollectorError> {
        self.collect(ctx)
    }
}

#[derive(Debug, Clone)]
pub struct CollectorOutput {
    pub status: CollectorStatus,
    pub duration_ms: u64,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, thiserror::Error)]
pub enum CollectorError {
    #[error("collector not available: {0}")]
    NotAvailable(String),
    #[error("execution failed: {0}")]
    ExecutionFailed(String),
    #[error("parse error: {0}")]
    ParseError(String),
    #[error("I/O error: {0}")]
    IoError(String),
}

fn collect_native_source(
    collector: &impl Collector,
    ctx: &Context,
) -> Result<CollectorOutput, CollectorError> {
    let sources = analysis_sources(ctx, &ConfigScan::default()).map_err(discovery_error)?;
    collector.collect_with_sources(ctx, &sources)
}

fn discovery_error(error: anyhow::Error) -> CollectorError {
    CollectorError::IoError(format!("{error:#}"))
}

fn analysis_sources(ctx: &Context, scan: &ConfigScan) -> anyhow::Result<Vec<PathBuf>> {
    let sources = discover_rust_sources(ctx, scan)?;
    if sources.is_empty() {
        anyhow::bail!(
            "no Rust source files discovered in {}; check [scan] and ignore rules",
            ctx.workspace_root.display()
        );
    }
    Ok(sources)
}

fn read_rust_source(ctx: &Context, relative_path: &Path) -> Result<String, CollectorError> {
    let path = ctx.workspace_root.join(relative_path);
    std::fs::read_to_string(&path).map_err(|error| {
        CollectorError::IoError(format!("cannot read {}: {error}", path.display()))
    })
}

pub struct MockCollector {
    pub name_val: &'static str,
    pub available: bool,
    pub output: CollectorOutput,
}

impl Collector for MockCollector {
    fn name(&self) -> &'static str {
        self.name_val
    }

    fn is_available(&self) -> bool {
        self.available
    }

    fn collect(&self, _ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        Ok(self.output.clone())
    }
}

/// Execute collectors and return raw results.
///
/// Uses the default scan scope. Discovery failures are reported on the native collectors.
pub fn execute_collectors<'a>(
    collectors: &'a [Box<dyn Collector>],
    ctx: &Context,
    parallel: bool,
) -> Vec<(&'a str, CollectorOutput)> {
    let enabled = enabled_collectors(collectors, ctx);
    let sources = shared_sources(&enabled, ctx, &ConfigScan::default());
    run_enabled_collectors(&enabled, ctx, parallel, sources.as_deref())
}

/// Execute enabled, available collectors with one shared source discovery pass.
/// Returns an error for incomplete native source analysis, including an empty source scope.
pub fn execute_collectors_with_scan<'a>(
    collectors: &'a [Box<dyn Collector>],
    ctx: &Context,
    parallel: bool,
    scan: &ConfigScan,
) -> anyhow::Result<Vec<(&'a str, CollectorOutput)>> {
    let enabled = enabled_collectors(collectors, ctx);
    let sources = shared_sources(&enabled, ctx, scan)?;
    let results = run_enabled_collectors(&enabled, ctx, parallel, Ok(&sources));
    for (collector, (name, output)) in enabled.iter().zip(&results) {
        if collector.requires_source_files() && output.status == CollectorStatus::Error {
            anyhow::bail!("{name} collector failed: {}", output.stderr);
        }
    }
    Ok(results)
}

fn enabled_collectors<'a>(
    collectors: &'a [Box<dyn Collector>],
    ctx: &Context,
) -> Vec<&'a dyn Collector> {
    collectors
        .iter()
        .map(Box::as_ref)
        .filter(|collector| {
            let name = collector.name().to_ascii_lowercase();
            !ctx.disabled_collectors
                .iter()
                .any(|disabled| disabled.to_string() == name)
                && collector.is_available()
        })
        .collect()
}

fn shared_sources(
    collectors: &[&dyn Collector],
    ctx: &Context,
    scan: &ConfigScan,
) -> anyhow::Result<Vec<PathBuf>> {
    if collectors
        .iter()
        .any(|collector| collector.requires_source_files())
    {
        analysis_sources(ctx, scan)
    } else {
        Ok(Vec::new())
    }
}

fn run_enabled_collectors<'a>(
    collectors: &[&'a dyn Collector],
    ctx: &Context,
    parallel: bool,
    sources: Result<&[PathBuf], &anyhow::Error>,
) -> Vec<(&'a str, CollectorOutput)> {
    let run = |&collector: &&'a dyn Collector| {
        let result = if collector.requires_source_files() {
            match sources {
                Ok(sources) => collector.collect_with_sources(ctx, sources),
                Err(error) => Err(CollectorError::IoError(format!("{error:#}"))),
            }
        } else {
            collector.collect(ctx)
        };
        let output = result.unwrap_or_else(|error| CollectorOutput {
            status: CollectorStatus::Error,
            duration_ms: 0,
            stdout: String::new(),
            stderr: error.to_string(),
        });
        (collector.name(), output)
    };
    if parallel {
        collectors.par_iter().map(run).collect()
    } else {
        collectors.iter().map(run).collect()
    }
}

/// Assemble collector results into a MetricsSummary.
///
/// Parses the JSON stdout of each collector to populate detailed metrics.
pub fn assemble_results(
    results: &[(&str, CollectorOutput)],
    project_name: &str,
    rust_edition: &str,
    workspace_root: &str,
) -> MetricsSummary {
    let mut collectors = skipped_collectors_summary();

    for (name, output) in results {
        let details = serde_json::from_str::<Value>(&output.stdout).ok();
        apply_collector_output(&mut collectors, name, &output.status, details.as_ref());
    }

    MetricsSummary {
        schema_version: "1".to_string(),
        generated_at: crate::util::chrono_now(),
        rustquty_version: env!("CARGO_PKG_VERSION").to_string(),
        project: ProjectInfo {
            name: project_name.to_string(),
            rust_edition: rust_edition.to_string(),
            workspace_root: workspace_root.to_string(),
        },
        collectors,
    }
}

fn skipped_collectors_summary() -> CollectorsSummary {
    CollectorsSummary {
        fmt: FmtResult {
            status: CollectorStatus::Skipped,
            details: Default::default(),
        },
        clippy: ClippyResult {
            status: CollectorStatus::Skipped,
            warning_count: 0,
            details: vec![],
        },
        tests: TestResult {
            status: CollectorStatus::Skipped,
            passed: 0,
            failed: 0,
            ignored: 0,
            runner: None,
            duration_ms: 0,
            timed_out: false,
            slow_tests: vec![],
            slowest_tests: vec![],
        },
        coverage: CoverageResult {
            status: CollectorStatus::Skipped,
            line_percent: 0.0,
            files_below_minimum: vec![],
        },
        deny: DenyResult {
            status: CollectorStatus::Skipped,
            banned_count: 0,
            license_violations: 0,
        },
        audit: AuditResult {
            status: CollectorStatus::Skipped,
            vulnerability_count: 0,
            critical_count: 0,
        },
        hack: HackResult {
            status: CollectorStatus::Skipped,
            feature_combinations_tested: 0,
        },
        mutants: MutantsResult {
            status: CollectorStatus::Skipped,
            mutation_score: 0.0,
            caught: 0,
            missed: 0,
        },
        duplicates: skipped_duplicates(),
        loc: skipped_loc(),
        size: skipped_size(),
        complexity: skipped_complexity(),
        architecture: Default::default(),
        deps: Default::default(),
    }
}

fn skipped_duplicates() -> DuplicatesResult {
    DuplicatesResult {
        status: CollectorStatus::Skipped,
        total_lines: 0,
        duplicate_lines: 0,
        files_with_duplicates: 0,
        duplicate_files: vec![],
        duplicate_blocks: vec![],
        duplicate_blocks_omitted: 0,
    }
}

fn skipped_loc() -> LocResult {
    LocResult {
        status: CollectorStatus::Skipped,
        total_lines: 0,
        code_lines: 0,
        comment_lines: 0,
        blank_lines: 0,
        long_lines: 0,
        max_line_length_found: 0,
        max_line_length_allowed: 0,
        files: 0,
        files_with_long_lines: 0,
        long_line_files: vec![],
        long_line_details: vec![],
        long_line_details_omitted: 0,
    }
}

fn skipped_size() -> SizeResult {
    SizeResult {
        status: CollectorStatus::Skipped,
        files: 0,
        max_lines_per_file: 0,
        max_code_lines_per_file: 0,
        max_lines_per_function: 0,
        max_parameters_per_function: 0,
        violations: vec![],
    }
}

fn skipped_complexity() -> ComplexityResult {
    ComplexityResult {
        status: CollectorStatus::Skipped,
        functions: 0,
        max_cyclomatic_complexity: 0,
        max_nesting_depth: 0,
        complex_functions: 0,
        max_loop_nesting: 0,
        violations: vec![],
    }
}

fn apply_collector_output(
    c: &mut CollectorsSummary,
    name: &str,
    status: &CollectorStatus,
    details: Option<&Value>,
) {
    match name {
        "fmt" => c.fmt.status.clone_from(status),
        "clippy" => apply_clippy(&mut c.clippy, status, details),
        "tests" => apply_tests(&mut c.tests, status, details),
        "coverage" => apply_coverage(&mut c.coverage, status, details),
        "deny" => apply_deny(&mut c.deny, status, details),
        "audit" => apply_audit(&mut c.audit, status, details),
        "hack" => apply_hack(&mut c.hack, status, details),
        "mutants" => apply_mutants(&mut c.mutants, status, details),
        _ => apply_native_output(c, name, status, details),
    }
}

fn apply_native_output(
    c: &mut CollectorsSummary,
    name: &str,
    status: &CollectorStatus,
    details: Option<&Value>,
) {
    match name {
        "duplicates" => apply_duplicates(&mut c.duplicates, status, details),
        "loc" => apply_loc(&mut c.loc, status, details),
        "size" => apply_size(&mut c.size, status, details),
        "complexity" => apply_complexity(&mut c.complexity, status, details),
        "architecture" => {
            policy::apply(&mut c.architecture, details, |res| &mut res.status, status)
        }
        "deps" => policy::apply(&mut c.deps, details, |res| &mut res.status, status),
        _ => {}
    }
}

fn json_list<T: serde::de::DeserializeOwned>(val: &Value, key: &str) -> Vec<T> {
    serde_json::from_value(val[key].clone()).unwrap_or_default()
}

fn json_u32(val: &Value, key: &str) -> u32 {
    val[key].as_u64().unwrap_or(0) as u32
}

fn json_string_vec(val: &Value, key: &str) -> Vec<String> {
    val[key]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

fn apply_clippy(res: &mut ClippyResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.warning_count = json_u32(d, "warningCount");
        if let Some(arr) = d["details"].as_array() {
            res.details = arr
                .iter()
                .map(|v| ClippyLint {
                    code: v["code"].as_str().unwrap_or("").to_string(),
                    message: v["message"].as_str().unwrap_or("").to_string(),
                    file: v["file"].as_str().map(String::from),
                    line: v["line"].as_u64().map(|n| n as u32),
                })
                .collect();
        }
    }
    res.status.clone_from(status);
}

fn apply_tests(res: &mut TestResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.passed = json_u32(d, "passed");
        res.failed = json_u32(d, "failed");
        res.ignored = json_u32(d, "ignored");
        res.runner = d["runner"].as_str().map(String::from);
        res.duration_ms = d["durationMs"].as_u64().unwrap_or(0);
        res.timed_out = d["timedOut"].as_bool().unwrap_or(false);
        res.slow_tests = json_list(d, "slowTests");
        res.slowest_tests = json_list(d, "slowestTests");
    }
    res.status.clone_from(status);
}

fn apply_coverage(res: &mut CoverageResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.line_percent = d["linePercent"].as_f64().unwrap_or(0.0);
        res.files_below_minimum = json_list(d, "filesBelowMinimum");
    }
    res.status.clone_from(status);
}

fn apply_deny(res: &mut DenyResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.banned_count = json_u32(d, "bannedCount");
        res.license_violations = json_u32(d, "licenseViolations");
    }
    res.status.clone_from(status);
}

fn apply_audit(res: &mut AuditResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.vulnerability_count = json_u32(d, "vulnerabilityCount");
        res.critical_count = json_u32(d, "criticalCount");
    }
    res.status.clone_from(status);
}

fn apply_hack(res: &mut HackResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.feature_combinations_tested = json_u32(d, "featureCombinationsTested");
    }
    res.status.clone_from(status);
}

fn apply_mutants(res: &mut MutantsResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.mutation_score = d["mutationScore"].as_f64().unwrap_or(0.0);
        res.caught = json_u32(d, "caught");
        res.missed = json_u32(d, "missed");
    }
    res.status.clone_from(status);
}

fn apply_duplicates(res: &mut DuplicatesResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.total_lines = json_u32(d, "totalLines");
        res.duplicate_lines = json_u32(d, "duplicateLines");
        res.files_with_duplicates = json_u32(d, "filesWithDuplicates");
        res.duplicate_files = json_string_vec(d, "duplicateFiles");
        res.duplicate_blocks = parse_duplicate_blocks(&d["duplicateBlocks"]);
        res.duplicate_blocks_omitted = json_u32(d, "duplicateBlocksOmitted");
    }
    res.status.clone_from(status);
}

fn parse_duplicate_blocks(val: &Value) -> Vec<DuplicateBlock> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .map(|block| DuplicateBlock {
            lines: json_u32(block, "lines"),
            tokens: json_u32(block, "tokens"),
            occurrences: block["occurrences"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .map(|occ| DuplicateOccurrence {
                            file: occ["file"].as_str().unwrap_or("").to_string(),
                            start_line: json_u32(occ, "startLine"),
                            end_line: json_u32(occ, "endLine"),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect()
}

fn apply_loc(res: &mut LocResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.total_lines = json_u32(d, "totalLines");
        res.code_lines = json_u32(d, "codeLines");
        res.comment_lines = json_u32(d, "commentLines");
        res.blank_lines = json_u32(d, "blankLines");
        res.long_lines = json_u32(d, "longLines");
        res.max_line_length_found = d["maxLineLengthFound"].as_u64().unwrap_or(0) as usize;
        res.max_line_length_allowed = d["maxLineLengthAllowed"].as_u64().unwrap_or(0) as usize;
        res.files = json_u32(d, "files");
        res.files_with_long_lines = json_u32(d, "filesWithLongLines");
        res.long_line_files = json_string_vec(d, "longLineFiles");
        res.long_line_details = parse_long_line_details(&d["longLineDetails"]);
        res.long_line_details_omitted = json_u32(d, "longLineDetailsOmitted");
    }
    res.status.clone_from(status);
}

fn parse_long_line_details(val: &Value) -> Vec<LongLineDetail> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    arr.iter()
        .map(|detail| LongLineDetail {
            file: detail["file"].as_str().unwrap_or("").to_string(),
            line: json_u32(detail, "line"),
            length: detail["length"].as_u64().unwrap_or(0) as usize,
            threshold: detail["threshold"].as_u64().unwrap_or(0) as usize,
        })
        .collect()
}

fn parse_rule_violations<T>(val: &Value, build: impl Fn(&Value) -> T) -> Vec<T> {
    val.as_array()
        .map(|arr| arr.iter().map(build).collect())
        .unwrap_or_default()
}

fn apply_size(res: &mut SizeResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.files = json_u32(d, "files");
        res.max_lines_per_file = json_u32(d, "maxLinesPerFile");
        res.max_code_lines_per_file = json_u32(d, "maxCodeLinesPerFile");
        res.max_lines_per_function = json_u32(d, "maxLinesPerFunction");
        res.max_parameters_per_function = json_u32(d, "maxParametersPerFunction");
        res.violations = parse_rule_violations(&d["violations"], |v| SizeViolation {
            rule_id: v["ruleId"].as_str().unwrap_or("").to_string(),
            file: v["file"].as_str().unwrap_or("").to_string(),
            line: json_u32(v, "line"),
            function: v["function"].as_str().map(String::from),
            message: v["message"].as_str().unwrap_or("").to_string(),
            actual: json_u32(v, "actual"),
            threshold: json_u32(v, "threshold"),
            severity: v["severity"].as_str().unwrap_or("").to_string(),
        });
    }
    res.status.clone_from(status);
}

fn apply_complexity(res: &mut ComplexityResult, status: &CollectorStatus, details: Option<&Value>) {
    if let Some(d) = details {
        res.functions = json_u32(d, "functions");
        res.max_cyclomatic_complexity = json_u32(d, "maxCyclomaticComplexity");
        res.max_nesting_depth = json_u32(d, "maxNestingDepth");
        res.complex_functions = json_u32(d, "complexFunctions");
        res.max_loop_nesting = json_u32(d, "maxLoopNesting");
        res.violations = parse_rule_violations(&d["violations"], |v| ComplexityViolation {
            rule_id: v["ruleId"].as_str().unwrap_or("").to_string(),
            file: v["file"].as_str().unwrap_or("").to_string(),
            line: json_u32(v, "line"),
            function: v["function"].as_str().map(String::from),
            message: v["message"].as_str().unwrap_or("").to_string(),
            actual: json_u32(v, "actual"),
            threshold: json_u32(v, "threshold"),
            severity: v["severity"].as_str().unwrap_or("").to_string(),
        });
    }
    res.status.clone_from(status);
}

/// Execute collectors and assemble results into a MetricsSummary.
///
/// Convenience function that calls [`execute_collectors`] then [`assemble_results`].
pub fn run_collectors(
    collectors: &[Box<dyn Collector>],
    ctx: &Context,
    parallel: bool,
) -> MetricsSummary {
    let results = execute_collectors(collectors, ctx, parallel);
    let project_name = ctx
        .workspace_root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    assemble_results(
        &results,
        &project_name,
        "2021",
        &ctx.workspace_root.to_string_lossy(),
    )
}

#[cfg(test)]
mod collector_tests {
    use super::*;

    #[test]
    fn test_mock_collector() {
        let mock = MockCollector {
            name_val: "test",
            available: true,
            output: CollectorOutput {
                status: CollectorStatus::Pass,
                duration_ms: 10,
                stdout: String::new(),
                stderr: String::new(),
            },
        };
        assert_eq!(mock.name(), "test");
        assert!(mock.is_available());
    }

    #[test]
    fn test_assemble_results_preserves_loc_duplicate_and_mutants_fields() {
        let duplicates = CollectorOutput {
            status: CollectorStatus::Fail,
            duration_ms: 1,
            stdout: serde_json::json!({
                "totalLines": 20,
                "duplicateLines": 12,
                "filesWithDuplicates": 2,
                "duplicateFiles": ["src/a.rs", "src/b.rs"],
                "duplicateBlocks": [{
                    "lines": 6,
                    "tokens": 100,
                    "occurrences": [
                        { "file": "src/a.rs", "startLine": 1, "endLine": 6 },
                        { "file": "src/b.rs", "startLine": 1, "endLine": 6 }
                    ]
                }],
                "duplicateBlocksOmitted": 3
            })
            .to_string(),
            stderr: String::new(),
        };
        let loc = CollectorOutput {
            status: CollectorStatus::Fail,
            duration_ms: 1,
            stdout: serde_json::json!({
                "totalLines": 20,
                "codeLines": 18,
                "commentLines": 1,
                "blankLines": 1,
                "longLines": 2,
                "maxLineLengthFound": 140,
                "maxLineLengthAllowed": 120,
                "files": 2,
                "filesWithLongLines": 1,
                "longLineFiles": ["src/a.rs"],
                "longLineDetails": [
                    { "file": "src/a.rs", "line": 10, "length": 140, "threshold": 120 }
                ],
                "longLineDetailsOmitted": 1
            })
            .to_string(),
            stderr: String::new(),
        };
        let mutants = CollectorOutput {
            status: CollectorStatus::Pass,
            duration_ms: 1,
            stdout: serde_json::json!({
                "mutationScore": 0.85,
                "caught": 17,
                "missed": 3
            })
            .to_string(),
            stderr: String::new(),
        };

        let summary = assemble_results(
            &[
                ("duplicates", duplicates),
                ("loc", loc),
                ("mutants", mutants),
            ],
            "project",
            "2024",
            "/tmp/project",
        );

        assert_eq!(summary.collectors.duplicates.duplicate_files.len(), 2);
        assert_eq!(summary.collectors.duplicates.duplicate_blocks.len(), 1);
        assert_eq!(summary.collectors.duplicates.duplicate_blocks_omitted, 3);
        assert_eq!(summary.collectors.loc.max_line_length_allowed, 120);
        assert_eq!(summary.collectors.loc.files_with_long_lines, 1);
        assert_eq!(summary.collectors.loc.long_line_files, vec!["src/a.rs"]);
        assert_eq!(summary.collectors.loc.long_line_details.len(), 1);
        assert_eq!(summary.collectors.loc.long_line_details_omitted, 1);
        assert!((summary.collectors.mutants.mutation_score - 0.85).abs() < f64::EPSILON);
        assert_eq!(summary.collectors.mutants.caught, 17);
        assert_eq!(summary.collectors.mutants.missed, 3);
    }
}

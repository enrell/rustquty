//! rustquty CLI — local-first quality scanner for Rust projects.

mod ci;
mod collectors;
mod diagnostics;

use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand};
use rustquty_core::gate::GateConfig;
use rustquty_core::source::discover_rust_sources;
use rustquty_core::{
    BaselineWriter, Gate,
    config::{ComplexityConfig, Config, ConfigGate, ConfigScan, LocConfig, SizeConfig},
    context::{CollectorName, Context, Profile},
    schema::{Baseline, CollectorStatus, GateResult, MetricsSummary, QualityReport},
};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const DEFAULT_MAX_DIAGNOSTICS: usize = 20;

/// Detect Rust edition from Cargo.toml
fn detect_rust_edition(workspace_root: &Path) -> String {
    let cargo_toml = workspace_root.join("Cargo.toml");
    if let Ok(content) = std::fs::read_to_string(&cargo_toml)
        && let Some(edition) = parse_edition_from_content(&content)
    {
        return edition;
    }

    if let Ok(entries) = std::fs::read_dir(workspace_root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let member_cargo = path.join("Cargo.toml");
                if let Ok(content) = std::fs::read_to_string(&member_cargo)
                    && content.contains("[package]")
                    && content.contains("edition")
                    && let Some(edition) = parse_edition_from_content(&content)
                {
                    return edition;
                }
            }
        }
    }

    "2021".to_string()
}

fn parse_edition_from_content(content: &str) -> Option<String> {
    let mut in_relevant_section = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let section = &trimmed[1..trimmed.len() - 1];
            in_relevant_section = section == "package" || section == "workspace.package";
        }

        if in_relevant_section
            && trimmed.starts_with("edition")
            && let Some((_, value)) = trimmed.split_once('=')
        {
            let edition = value
                .trim()
                .trim_matches(|c| matches!(c, ',' | '"' | ' ' | '\n' | '\r'));
            if !edition.is_empty() {
                return Some(edition.to_string());
            }
        }
    }
    None
}

#[derive(Parser, Debug)]
#[command(name = "rustquty")]
#[command(version)]
#[command(about = "Local-first quality scanner for Rust projects")]
struct Cli {
    /// Working directory of the Cargo workspace (default: cwd)
    #[arg(long, global = true)]
    project_dir: Option<PathBuf>,

    /// Directory for quality JSON output (default: `<project-dir>/quality`)
    #[arg(long, global = true)]
    output_dir: Option<PathBuf>,

    /// Quality scan profile: fast (fmt+clippy), full (all except mutants), deep (all)
    #[arg(long, global = true)]
    profile: Option<String>,

    /// Output JSON to stdout instead of human-readable format
    #[arg(long, global = true)]
    json: bool,

    /// List the Rust source files in the effective native scan scope and exit
    #[arg(long, global = true)]
    list_files: bool,

    /// Show detailed violations with file:line info
    #[arg(long, short = 'v', global = true)]
    verbose: bool,

    /// Detailed human diagnostics per collector (default: 20, 0: unlimited)
    #[arg(long, global = true)]
    max_diagnostics: Option<usize>,

    /// Disable a specific collector (can be specified multiple times)
    #[arg(long, global = true, value_delimiter = ',')]
    disable_collector: Vec<String>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Create quality/ directory with empty baseline.json
    Init,

    /// Run collectors and write metricsSummary.json
    Collect,

    /// Compare metrics against baseline, write qualityReport.json, exit with code
    Gate,

    /// Run 'collect' then 'gate' (default when no subcommand given)
    Qa,

    /// Create baseline.json from current metricsSummary.json
    InitBaseline {
        /// Overwrite existing baseline without prompting
        #[arg(long)]
        force: bool,
    },

    /// Update baseline.json from current metricsSummary.json (prints diff)
    UpdateBaseline,

    /// Check which collectors are available on $PATH
    Doctor,

    /// Generate a GitHub Actions workflow running rustquty on PRs and pushes
    Ci {
        /// Overwrite an existing workflow without prompting
        #[arg(long)]
        force: bool,
    },
}

struct EffectiveConfig {
    size: Option<SizeConfig>,
    complexity: Option<ComplexityConfig>,
    loc: Option<LocConfig>,
    gate: Option<GateConfig>,
}

struct RunOptions {
    output_dir: PathBuf,
    json: bool,
    verbose: bool,
    max_diagnostics: usize,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let cwd = std::env::current_dir()?;
    let project_dir = cli
        .project_dir
        .map_or_else(|| cwd.clone(), |dir| cwd.join(dir));
    let config = load_project_config(&project_dir)?;
    let output_dir = cli.output_dir.map_or_else(
        || project_dir.join(config.output.dir.as_deref().unwrap_or("quality")),
        |dir| cwd.join(dir),
    );
    let mut ctx = Context::new(project_dir).with_output_dir(output_dir.clone());

    if cli.list_files {
        return handle_list_files(&ctx, &config.scan, cli.command.is_some(), cli.json);
    }

    ctx.profile = resolve_profile(cli.profile.as_deref(), &config.profile.default)?;
    apply_disabled_collectors(&mut ctx, &config, &cli.disable_collector);

    let effective = resolve_gate_configs(&config.gate);
    let opts = RunOptions {
        output_dir,
        json: cli.json,
        verbose: cli.verbose,
        max_diagnostics: cli
            .max_diagnostics
            .or(config.output.max_diagnostics)
            .unwrap_or(DEFAULT_MAX_DIAGNOSTICS),
    };

    dispatch_command(
        cli.command.unwrap_or(Commands::Qa),
        &ctx,
        &config.scan,
        effective,
        &opts,
    )
}

fn load_project_config(project_dir: &Path) -> Result<Config> {
    let config_path = project_dir.join("rustquty.toml");
    if config_path
        .try_exists()
        .with_context(|| format!("cannot access {}", config_path.display()))?
    {
        Config::load(&config_path)
            .with_context(|| format!("failed to load {}", config_path.display()))
    } else {
        Ok(Config::default())
    }
}

fn resolve_profile(cli_profile: Option<&str>, config_default: &str) -> Result<Profile> {
    let raw = cli_profile.unwrap_or(config_default);
    raw.parse()
        .map_err(|msg| anyhow::anyhow!("{msg} (expected: fast, full, or deep)"))
}

fn apply_disabled_collectors(ctx: &mut Context, config: &Config, cli_disabled: &[String]) {
    for name in config.collectors.disabled_collectors() {
        if !ctx.is_collector_disabled(name) {
            ctx.disable_collector(name);
        }
    }
    for name in cli_disabled {
        match name.parse::<CollectorName>() {
            Ok(cn) if !ctx.is_collector_disabled(cn) => ctx.disable_collector(cn),
            Ok(_) => {}
            Err(_) => eprintln!("warning: unknown collector '{name}', ignoring"),
        }
    }
}

fn resolve_gate_configs(gate: &ConfigGate) -> EffectiveConfig {
    let d = gate.defaults.as_ref();
    let s = gate.size.as_ref();
    let c = gate.complexity.as_ref();
    let l = gate.loc.as_ref();

    let size = SizeConfig {
        max_lines_per_file: s
            .and_then(|x| x.max_lines_per_file)
            .or_else(|| d.and_then(|x| x.max_lines_per_file)),
        max_code_lines_per_file: s
            .and_then(|x| x.max_code_lines_per_file)
            .or_else(|| d.and_then(|x| x.max_code_lines_per_file)),
        max_lines_per_function: s
            .and_then(|x| x.max_lines_per_function)
            .or_else(|| d.and_then(|x| x.max_lines_per_function)),
        max_parameters_per_function: s
            .and_then(|x| x.max_parameters_per_function)
            .or_else(|| d.and_then(|x| x.max_parameters_per_function)),
    };
    let complexity = ComplexityConfig {
        max_cyclomatic_per_function: c
            .and_then(|x| x.max_cyclomatic_per_function)
            .or_else(|| d.and_then(|x| x.max_cyclomatic_per_function)),
        max_nesting_depth: c
            .and_then(|x| x.max_nesting_depth)
            .or_else(|| d.and_then(|x| x.max_nesting_depth)),
    };
    let loc = LocConfig {
        max_line_length: l
            .and_then(|x| x.max_line_length)
            .or_else(|| d.and_then(|x| x.max_line_length)),
    };
    let min_coverage_percent = gate
        .coverage
        .as_ref()
        .and_then(|x| x.min_line_percent)
        .or_else(|| d.and_then(|x| x.min_coverage_percent));

    let gate_cfg = GateConfig {
        max_cyclomatic_per_function: complexity.max_cyclomatic_per_function,
        max_nesting_depth: complexity.max_nesting_depth,
        max_lines_per_function: size.max_lines_per_function,
        max_lines_per_file: size.max_lines_per_file,
        max_code_lines_per_file: size.max_code_lines_per_file,
        max_parameters_per_function: size.max_parameters_per_function,
        min_coverage_percent,
        max_duplicate_lines: d.and_then(|x| x.max_duplicate_lines),
        max_clippy_warnings: d.and_then(|x| x.max_clippy_warnings),
        max_line_length: loc.max_line_length,
    };

    let has_gate = gate_cfg.max_cyclomatic_per_function.is_some()
        || gate_cfg.max_nesting_depth.is_some()
        || gate_cfg.max_lines_per_function.is_some()
        || gate_cfg.max_lines_per_file.is_some()
        || gate_cfg.max_code_lines_per_file.is_some()
        || gate_cfg.max_parameters_per_function.is_some()
        || gate_cfg.min_coverage_percent.is_some()
        || gate_cfg.max_duplicate_lines.is_some()
        || gate_cfg.max_clippy_warnings.is_some()
        || gate_cfg.max_line_length.is_some();

    EffectiveConfig {
        size: (size != SizeConfig::default()).then_some(size),
        complexity: (complexity != ComplexityConfig::default()).then_some(complexity),
        loc: (loc != LocConfig::default()).then_some(loc),
        gate: has_gate.then_some(gate_cfg),
    }
}

fn handle_list_files(
    ctx: &Context,
    scan: &ConfigScan,
    has_subcommand: bool,
    as_json: bool,
) -> Result<ExitCode> {
    if has_subcommand {
        bail!("--list-files must be used without a subcommand");
    }
    let sources = discover_rust_sources(ctx, scan)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&sources)?);
    } else {
        for path in &sources {
            println!("{}", path.display());
        }
        println!("Discovered Rust source files: {}", sources.len());
    }
    Ok(ExitCode::SUCCESS)
}

fn dispatch_command(
    cmd: Commands,
    ctx: &Context,
    scan: &ConfigScan,
    effective: EffectiveConfig,
    opts: &RunOptions,
) -> Result<ExitCode> {
    match cmd {
        Commands::Init => handle_init(&opts.output_dir),
        Commands::Collect => handle_collect(ctx, scan, effective, opts),
        Commands::Gate => handle_gate(effective.gate.as_ref(), opts),
        Commands::Qa => handle_qa(ctx, scan, effective, opts),
        Commands::InitBaseline { force } => handle_init_baseline(&opts.output_dir, force),
        Commands::UpdateBaseline => handle_update_baseline(&opts.output_dir),
        Commands::Doctor => handle_doctor(),
        Commands::Ci { force } => handle_ci(ctx, force),
    }
}

fn handle_ci(ctx: &Context, force: bool) -> Result<ExitCode> {
    let path = ci::write_workflow(&ctx.workspace_root, &ctx.output_dir, ctx.profile, force)?;
    println!("Created {}", path.display());
    println!();
    println!("Next steps:");
    println!("  1. Commit the baseline file (quality/baseline.json by default) so the");
    println!("     gate can detect regressions — run `rustquty qa` locally once first.");
    println!("  2. Push and open a pull request to see the check run.");
    println!("  3. To block merges on failure, require the 'quality' status check");
    println!("     in your repository's branch protection settings.");
    Ok(ExitCode::SUCCESS)
}

fn handle_init(output_dir: &Path) -> Result<ExitCode> {
    std::fs::create_dir_all(output_dir)?;
    let baseline_path = output_dir.join("baseline.json");
    if baseline_path.exists() {
        println!(
            "baseline.json already exists at {}",
            baseline_path.display()
        );
    } else {
        BaselineWriter::init_skeleton(&baseline_path, false)?;
        println!("Created baseline at {}", baseline_path.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn handle_collect(
    ctx: &Context,
    scan: &ConfigScan,
    effective: EffectiveConfig,
    opts: &RunOptions,
) -> Result<ExitCode> {
    let summary = run_collectors(
        ctx,
        scan,
        effective.size,
        effective.complexity,
        effective.loc,
    )?;
    let json = serde_json::to_string_pretty(&summary)?;
    let path = opts.output_dir.join("metricsSummary.json");
    std::fs::create_dir_all(&opts.output_dir)?;
    std::fs::write(&path, format!("{json}\n"))?;
    if opts.json {
        println!("{json}");
    } else {
        print_human_summary(&summary);
        if opts.verbose {
            diagnostics::print(&summary, opts.max_diagnostics, &path);
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn handle_gate(gate_config: Option<&GateConfig>, opts: &RunOptions) -> Result<ExitCode> {
    let summary_path = opts.output_dir.join("metricsSummary.json");
    let baseline_path = opts.output_dir.join("baseline.json");
    let summary: MetricsSummary = serde_json::from_str(&std::fs::read_to_string(&summary_path)?)?;
    let baseline: Baseline = serde_json::from_str(&std::fs::read_to_string(&baseline_path)?)?;

    let report = Gate::run_with_config(&summary, &baseline, gate_config);
    let report_json = serde_json::to_string_pretty(&report)?;
    std::fs::write(
        opts.output_dir.join("qualityReport.json"),
        format!("{report_json}\n"),
    )?;
    emit_report(&report, &report_json, &summary, &summary_path, opts);
    Ok(gate_exit_code(&report))
}

fn handle_qa(
    ctx: &Context,
    scan: &ConfigScan,
    effective: EffectiveConfig,
    opts: &RunOptions,
) -> Result<ExitCode> {
    let summary = run_collectors(
        ctx,
        scan,
        effective.size,
        effective.complexity,
        effective.loc,
    )?;
    let json = serde_json::to_string_pretty(&summary)?;
    let summary_path = opts.output_dir.join("metricsSummary.json");
    std::fs::create_dir_all(&opts.output_dir)?;
    std::fs::write(&summary_path, format!("{json}\n"))?;

    let baseline_path = opts.output_dir.join("baseline.json");
    if !baseline_path.exists() {
        BaselineWriter::init(&summary, &baseline_path, false)?;
    }
    let baseline: Baseline = serde_json::from_str(&std::fs::read_to_string(&baseline_path)?)?;

    let report = Gate::run_with_config(&summary, &baseline, effective.gate.as_ref());
    let report_json = serde_json::to_string_pretty(&report)?;
    std::fs::write(
        opts.output_dir.join("qualityReport.json"),
        format!("{report_json}\n"),
    )?;
    emit_report(&report, &report_json, &summary, &summary_path, opts);
    Ok(gate_exit_code(&report))
}

fn handle_init_baseline(output_dir: &Path, force: bool) -> Result<ExitCode> {
    let summary_path = output_dir.join("metricsSummary.json");
    let summary: MetricsSummary = serde_json::from_str(&std::fs::read_to_string(&summary_path)?)?;
    let baseline_path = output_dir.join("baseline.json");
    BaselineWriter::init(&summary, &baseline_path, force)?;
    println!("Baseline written to {}", baseline_path.display());
    Ok(ExitCode::SUCCESS)
}

fn handle_update_baseline(output_dir: &Path) -> Result<ExitCode> {
    let summary_path = output_dir.join("metricsSummary.json");
    let summary: MetricsSummary = serde_json::from_str(&std::fs::read_to_string(&summary_path)?)?;
    let baseline_path = output_dir.join("baseline.json");
    BaselineWriter::update(&summary, &baseline_path)?;
    println!("Baseline updated at {}", baseline_path.display());
    Ok(ExitCode::SUCCESS)
}

fn handle_doctor() -> Result<ExitCode> {
    let all = collectors::all_collectors(None, None, None);
    println!(
        "rustquty {} — collector availability\n",
        env!("CARGO_PKG_VERSION")
    );
    for col in all {
        let available = col.is_available();
        let mark = if available { "✓" } else { "✗" };
        let label = if available { "available" } else { "not found" };
        println!("  {mark} {:<12} {label}", col.name());
    }
    Ok(ExitCode::SUCCESS)
}

fn emit_report(
    report: &QualityReport,
    report_json: &str,
    summary: &MetricsSummary,
    summary_path: &Path,
    opts: &RunOptions,
) {
    if opts.json {
        println!("{report_json}");
    } else {
        print_human_report(report);
        if opts.verbose {
            diagnostics::print(summary, opts.max_diagnostics, summary_path);
        }
    }
}

fn gate_exit_code(report: &QualityReport) -> ExitCode {
    if matches!(report.gate_result, GateResult::Fail) {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn run_collectors(
    ctx: &Context,
    scan: &ConfigScan,
    size_config: Option<SizeConfig>,
    complexity_config: Option<ComplexityConfig>,
    loc_config: Option<LocConfig>,
) -> Result<MetricsSummary> {
    let all = collectors::all_collectors(size_config, complexity_config, loc_config);
    let enabled: Vec<_> = all
        .into_iter()
        .filter(|col| is_collector_enabled(ctx, col.name()))
        .collect();

    let parallel = matches!(ctx.profile, Profile::Full | Profile::Deep);
    let results =
        rustquty_core::collector::execute_collectors_with_scan(&enabled, ctx, parallel, scan)?;

    let project_name = ctx
        .workspace_root
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let rust_edition = detect_rust_edition(&ctx.workspace_root);

    Ok(rustquty_core::collector::assemble_results(
        &results,
        &project_name,
        &rust_edition,
        &ctx.workspace_root.to_string_lossy(),
    ))
}

fn is_collector_enabled(ctx: &Context, name: &str) -> bool {
    if let Ok(cn) = name.parse::<CollectorName>()
        && ctx.is_collector_disabled(cn)
    {
        return false;
    }

    match ctx.profile {
        Profile::Fast => name == "fmt" || name == "clippy",
        Profile::Full => name != "mutants",
        Profile::Deep => true,
    }
}

fn print_human_summary(summary: &MetricsSummary) {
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
    print_row(
        "tests",
        &c.tests.status,
        &format!(
            "({} passed, {} failed, {} ignored)",
            c.tests.passed, c.tests.failed, c.tests.ignored
        ),
    );
    print_row(
        "coverage",
        &c.coverage.status,
        &format!("({:.1}%)", c.coverage.line_percent),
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

fn print_native_rows(c: &rustquty_core::schema::CollectorsSummary) {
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
}

fn print_row(name: &str, status: &CollectorStatus, detail: &str) {
    print!("  {name:<10} ");
    print_status(status, detail);
}

fn print_human_report(report: &QualityReport) {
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

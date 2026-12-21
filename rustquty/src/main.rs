//! rustquty CLI — local-first quality scanner for Rust projects.

mod ci;
mod collectors;
mod diagnostics;
mod effective;
mod summary;

use anyhow::{Context as _, Result, bail};
use clap::{Parser, Subcommand};
use collectors::CollectorConfigs;
use effective::{EffectiveConfig, profile_includes};
use rustquty_core::gate::GateConfig;
use rustquty_core::source::discover_rust_sources;
use rustquty_core::{
    BaselineWriter, Gate,
    config::{Config, ConfigScan},
    context::{CollectorName, Context, Profile},
    schema::{Baseline, GateResult, MetricsSummary, QualityReport},
};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use summary::{print_human_report, print_human_summary};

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

    let effective = effective::resolve(&config, ctx.profile);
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
    let summary = run_collectors(ctx, scan, effective.collectors)?;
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
    let summary = run_collectors(ctx, scan, effective.collectors)?;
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
    let all = collectors::all_collectors(CollectorConfigs::default());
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
    configs: CollectorConfigs,
) -> Result<MetricsSummary> {
    let all = collectors::all_collectors(configs);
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

    profile_includes(ctx.profile, name)
}

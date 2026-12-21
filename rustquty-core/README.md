# rustquty-core

Core library for [rustquty](https://github.com/enrell/rustquty), a local-first quality scanner for Rust projects.

## Collectors

This crate provides 14 quality collectors:

| Collector | Description | External tool |
|-----------|-------------|---------------|
| `fmt` | Code formatting | `cargo fmt` |
| `clippy` | Linting | `cargo clippy` |
| `tests` | Test execution | `cargo test` / `cargo nextest` |
| `coverage` | Code coverage | `cargo llvm-cov` |
| `deny` | Banned crates & licenses | `cargo deny` |
| `audit` | Security vulnerabilities | `cargo audit` |
| `hack` | Feature powerset testing | `cargo hack` |
| `mutants` | Mutation testing | `cargo mutants` |
| `duplicates` | Token-based duplicate block detection | built-in |
| `loc` | Lines of code + configurable line length | built-in |
| `size` | Per-file/per-function size (AST) | built-in |
| `complexity` | Cyclomatic complexity, nesting, loop nesting, branching recursion (AST) | built-in |
| `architecture` | Layer, crate, and import rules between modules (AST) | built-in |
| `deps` | Allowed, forbidden, and unused `Cargo.toml` dependencies | built-in |

## Features

- **Zero network I/O**: All collectors execute local Cargo subcommands
- **Parallel execution**: Collectors run concurrently via `rayon`
- **TOML configuration**: Gates configured via `rustquty.toml`
- **Ratchet model**: Thresholds set from current metrics; gate fails if quality degrades
- **Absolute thresholds**: Industry-standard defaults (SonarQube, ESLint, Detekt)
- **AST-based analysis**: Uses `syn` v2 for precise function-level metrics

## API

```rust
use rustquty_core::{
    Context, Profile, Gate, GateConfig,
    collector::{execute_collectors, assemble_results},
};
use std::path::PathBuf;

// Create context
let ctx = Context::new(PathBuf::from("/path/to/project"))
    .with_profile(Profile::Full);

// Build collectors
let collectors = vec![
    // ... your collectors
];

// Execute and assemble
let results = execute_collectors(&collectors, &ctx, true);
let summary = assemble_results(&results, "my-project", "2024", "/path/to/project");

// Gate with ratchet baseline
let report = Gate::run(&summary, &baseline);

// Or gate with absolute thresholds (SonarQube standards)
let config = GateConfig {
    max_cyclomatic_per_function: Some(15),
    max_nesting_depth: Some(5),
    max_lines_per_function: Some(80),
    min_coverage_percent: Some(80.0),
    ..Default::default()
};
let report = Gate::run_with_config(&summary, &baseline, Some(&config));
```

## Policy collectors

`ArchitectureCollector::with_config(config.architecture)` and `DepsCollector::with_config(config.deps)` take the `[architecture]` and `[deps]` sections of a `Config`. Both report `Skipped` when the section has no rules. `TestCollector::with_config` takes `[gate.tests]` (time budget) and `CoverageCollector::with_config` takes `[gate.coverage]` (per-file minimum).

`GateConfig` carries the matching gate settings: `required_collectors` (a skipped collector in the list fails the gate), `max_architecture_violations`, `max_deps_violations`, `max_loop_nesting`, and `deny_branching_recursion`. `Config::load` and `Config::parse` reject policy sections with unknown keys or names.

## Native source scope

`source::discover_rust_sources(&ctx, &scan)` returns sorted project-relative paths. The native source collectors share that list through `execute_collectors_with_scan`, which skips discovery when no enabled collector needs source files and returns an error if native analysis cannot complete. `execute_collectors` uses the default scan scope and reports discovery failures through the native collectors' error statuses.

`ConfigScan` defines the `[scan]` settings. A relative `Context::output_dir` resolves against the project root for discovery. Cargo tools continue to select their own source files.

## Modules

| Module | Description |
|--------|-------------|
| `collector` | Collector trait, implementations, execution, and assembly |
| `config` | `rustquty.toml` parsing |
| `context` | Runtime context (profile, paths, disabled collectors) |
| `gate` | Gate logic for comparing metrics against baselines |
| `schema` | JSON schemas for MetricsSummary, Baseline, QualityReport |
| `source` | Gitignore-aware discovery and project-relative scan globs |
| `baseline` | Baseline file creation and update |
| `util` | Shared utilities (ISO-8601 timestamps) |

## License

[MIT](https://github.com/enrell/rustquty/blob/main/LICENSE)

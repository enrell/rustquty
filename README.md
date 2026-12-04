# rustquty

Local-first quality scanner for Rust projects.

## Features

- **12 Quality Collectors**: fmt, clippy, tests, coverage, deny, audit, hack, mutants, duplicates, loc, size, complexity
- **Absolute Thresholds (SonarQube standards)**: Industry-standard defaults for complexity, size, coverage, and more via `[gate.defaults]`
- **Verbose Violation Output**: `--verbose` flag shows `file:line` details for size, complexity, duplicate block, and long-line violations
- **Line Length Enforcement**: Detects lines exceeding the configured max line length (default 120 chars) with capped file:line details
- **Code Duplication Detection**: Finds repeated Rust token blocks instead of repeated punctuation or single-line tokens
- **Per-file & Per-function Size Metrics**: Lines, code lines, function parameter counts via AST analysis
- **Profile-based Scanning**: fast (fmt+clippy), full (all except mutants), deep (all)
- **Baseline Comparison**: Compare current metrics against established baselines
- **Ratchet Model**: Thresholds auto-set from current metrics; gate fails if quality degrades
- **CI/CD Ready**: `rustquty ci` generates a GitHub Actions workflow that gates PRs and uploads quality reports as artifacts
- **Local-first**: No network I/O at runtime; all calls go to local Cargo subcommands

## Installation

### From source

```bash
cargo install rustquty
```

### Pre-built binaries

Download from [GitHub Releases](https://github.com/enrell/rustquty/releases).

## Quick Start

```bash
# Navigate to your Rust project
cd my-rust-project

# Initialize quality directory with baseline
rustquty init

# Run quality scan (collect + gate)
rustquty qa

# Or run step by step
rustquty collect
rustquty gate
```

## Exit Codes

| Code | Meaning |
|------|---------|
| 0 | All quality checks passed |
| 1 | Quality regression detected |
| 2 | Configuration or execution error |

## Usage

```
rustquty [OPTIONS] [COMMAND]

Commands:
  init             Create quality/ directory with empty baseline.json
  collect          Run collectors and write metricsSummary.json
  gate             Compare metrics against baseline, write qualityReport.json, exit with code
  qa               Run 'collect' then 'gate' (default when no subcommand given)
  init-baseline    Create baseline.json from current metricsSummary.json
  update-baseline  Update baseline.json from current metricsSummary.json (prints diff)
  doctor           Check which collectors are available on $PATH
  ci               Generate a GitHub Actions workflow running rustquty on PRs and pushes
  help             Print this message or the help of the given subcommand(s)

Options:
      --project-dir <PROJECT_DIR>
          Working directory of the Cargo workspace (default: cwd)
      --output-dir <OUTPUT_DIR>
          Directory for quality JSON output (default: <project-dir>/quality)
      --profile <PROFILE>
          Quality scan profile: fast (fmt+clippy), full (all except mutants), deep (all) [default: full]
      --json
          Output JSON to stdout instead of human-readable format
      --list-files
          List the Rust source files in the effective native scan scope and exit
  -v, --verbose
          Show detailed violations with file:line info
      --max-diagnostics <MAX_DIAGNOSTICS>
          Detailed human diagnostics per collector (default: 20, 0: unlimited)
      --disable-collector <DISABLE_COLLECTOR>
          Disable a specific collector (can be specified multiple times)
  -h, --help
          Print help
  -V, --version
          Print version
```

## Configuration

Create `rustquty.toml` in your project root:

```toml
[profile]
default = "full"

[collectors]
mutants = false

[gate.coverage]
min-line-percent = 80.0

[gate.size]
max-lines-per-file = 500
max-code-lines-per-file = 400
max-lines-per-function = 80
max-parameters-per-function = 5

[gate.complexity]
max-cyclomatic-per-function = 10
max-nesting-depth = 5

[scan]
respect-gitignore = true
include = ["**/*.rs"]
exclude = [".cache/**", "vendor/**", "generated/**", "**/generated_*.rs"]

[output]
dir = "quality"
max-diagnostics = 20
```

### Source scope

LOC, size, complexity, and duplication share one source list. Cargo controls the scope of external tools such as fmt, Clippy, and nextest.

The scan walks regular `.rs` files, including eligible untracked files and hidden directories. It skips symlinks, directories named `target`, `.git`, or `quality`, and the effective report directory when it is a subdirectory of the project. Set `[output].dir` relative to the project or pass `--output-dir` relative to the working directory. Absolute paths also work.

By default, discovery applies `.gitignore` rules, including nested rules and Git negation, plus the repository's local `.git/info/exclude`. It applies those patterns to the filesystem inventory without consulting Git's index, so force-tracked files can still match an ignore rule. It also reads `.gitignore` files in non-Git projects. Global Git ignores and `.ignore` files are disabled. Set `respect-gitignore = false` to skip Git ignore rules.

Scan globs are case-sensitive and relative to the project root. Use `/` as the separator. A single `*` stays in one path component and `**` can match across directories. For example, `vendor/**` excludes a root-level subtree and `**/generated_*.rs` matches filenames at any depth. An omitted or empty `include` accepts every eligible Rust file. A matching exclusion takes precedence over inclusion. Built-in exclusions and Git ignore rules apply even to explicitly included files. Invalid globs report the configuration key and pattern.

Inspect the sorted list without running collectors or writing reports.

```bash
rustquty --project-dir ./workspace --list-files
rustquty --json --list-files
```

An empty listing succeeds and prints a count of zero, or `[]` in JSON. An empty scope in `collect` or `qa` exits with code 2 when a native source collector is enabled. Use `collect` after changing the scope so a subsequent standalone `gate` evaluates fresh metrics.

### Diagnostic output

`--verbose` shows detailed diagnostics in human output for `collect`, `gate`, and `qa`. Each collector shows its total, displayed, and omitted counts. For duplication, each block occurrence counts toward the limit. The default is 20 per collector. `--max-diagnostics` overrides `[output].max-diagnostics`. Set either to `0` to show every available detail.

```bash
rustquty --verbose --max-diagnostics 10 qa
```

The display limit applies only to human diagnostics. `metricsSummary.json` and `collect --json` contain the full collected details. `qa --json` and `gate --json` print the quality report with every gate violation.

### Absolute Thresholds (SonarQube Standards)

Use `[gate.defaults]` for industry-standard absolute thresholds that override the ratchet model:

```toml
[gate.defaults]
max-cyclomatic-per-function = 15   # SonarQube default
max-nesting-depth = 5              # Detekt/ReSharper default
max-lines-per-function = 80        # SonarQube default
max-lines-per-file = 1000          # SonarQube default
max-parameters-per-function = 7    # SonarQube default
min-coverage-percent = 80.0        # SonarQube default
max-clippy-warnings = 0
max-line-length = 120
```

When a `[gate.defaults]` field is set, it takes precedence over the baseline ratchet value for that metric. Omit fields to use the baseline instead.

Precedence: CLI flags > rustquty.toml > built-in defaults

## Output Files

| File | Description |
|------|-------------|
| `metricsSummary.json` | Current metrics from all collectors |
| `baseline.json` | Threshold values for gate comparison |
| `qualityReport.json` | Gate result with violations if any |

### Baselines after a scope change

Baselines made with earlier versions may reflect ignored dependencies, build output, or generated sources. The baseline format stays compatible and records thresholds without a source-scope signature. After reviewing `--list-files`, run `rustquty collect` with the same profile and configuration used in CI, then use `rustquty update-baseline` to regenerate thresholds and review the changes. `qa` can initialize a missing baseline and preserves an existing baseline.

## GitHub Actions

Generate a ready-to-use workflow with:

```bash
rustquty ci
```

This writes `.github/workflows/rustquty.yml` into your project: on every pull request and push, it installs the Rust toolchain, the cargo tools your scan profile needs (via pre-built binaries), and rustquty itself, then runs `rustquty qa`. The job fails when the gate fails, and the quality JSON reports are uploaded as workflow artifacts. Use `rustquty ci --force` to overwrite an existing generated workflow.

Two things to do once:

1. **Commit `quality/baseline.json`.** Without it, each CI run bootstraps the baseline from the current scan and the gate always passes. Run `rustquty qa` locally once and commit the file so regressions are detected. The generated workflow warns in the run log while the baseline is missing.
2. **Require the check to block merges.** In your repository settings under branch protection, mark the `quality` status check as required for your default branch.

The generated workflow is a starting point — edit it freely, or write your own:

```yaml
jobs:
  quality:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - name: Install Rust
        uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy
      - name: Install rustquty
        run: cargo install rustquty --locked
      - name: Run rustquty
        run: rustquty --profile full --verbose qa
```

## Available Collectors

| Collector | Tool | Description |
|-----------|------|-------------|
| fmt | `cargo fmt --check` | Code formatting |
| clippy | `cargo clippy` | Linting |
| tests | `cargo test`/`nextest` | Test execution |
| coverage | `cargo llvm-cov` | Code coverage |
| deny | `cargo deny` | Banned crates & licenses |
| audit | `cargo audit` | Security vulnerabilities |
| hack | `cargo hack` | Feature powerset |
| mutants | `cargo mutants` | Mutation testing |
| duplicates | (built-in) | Token-based duplicate block detection |
| loc | (built-in) | Lines of code metrics + configurable line length enforcement |
| size | (built-in) | Per-file and per-function size metrics via AST |
| complexity | (built-in) | Cyclomatic complexity and nesting depth via AST |

## License

[MIT](LICENSE)

# rustquty

Local-first quality scanner for Rust projects.

## Features

- **14 Quality Collectors**: fmt, clippy, tests, coverage, deny, audit, hack, mutants, duplicates, loc, size, complexity, architecture, deps
- **Architecture Rules**: Declare layers by path and state which layers, crates, and imports each one may use; a reference across a boundary fails the gate with `file:line`
- **Dependency Policy**: Allow-list and deny-list for `Cargo.toml` dependencies, plus detection of dependencies that no source file references
- **Required Collectors**: `[gate] require` fails the gate when a listed collector did not run, so a missing tool cannot skip a check in silence
- **Test Time Budget**: Per-test and whole-run limits stop a runaway test run and name the tests that were still going
- **Growth Suspects**: Flags deeply nested loops and recursion that branches, the usual shapes of exponential code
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

LOC, size, complexity, duplication, architecture, and deps share one source list. Cargo controls the scope of external tools such as fmt, Clippy, and nextest.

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

`--verbose` shows detailed diagnostics in human output for `collect`, `gate`, and `qa`: violations with `file:line`, slow tests, files below the coverage minimum, and the observed layer and crate dependencies. Each collector shows its total, displayed, and omitted counts. For duplication, each block occurrence counts toward the limit. The default is 20 per collector. `--max-diagnostics` overrides `[output].max-diagnostics`. Set either to `0` to show every available detail.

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

### Architecture rules

The `architecture` collector parses every scanned file, resolves each `use` and path to the module file or crate it names, and checks the result against the layers you declare. It runs when `rustquty.toml` has an `[architecture]` section and is skipped otherwise.

A hexagonal layout, where the domain depends on nothing and adapters sit on the outside:

```toml
[architecture]
# Path prefixes no file may reference, whatever its layer.
forbidden-imports = ["std::process"]
# Fail when a scanned file belongs to no layer.
require-layer = true

[[architecture.layers]]
name = "domain"
paths = ["src/domain/**"]
may-use = []
allowed-crates = ["serde", "thiserror"]
forbidden-imports = ["std::fs", "std::net"]

[[architecture.layers]]
name = "application"
paths = ["src/application/**"]
may-use = ["domain"]

[[architecture.layers]]
name = "adapters"
paths = ["src/adapters/**"]
may-use = ["domain", "application"]
```

| Key | Meaning |
|-----|---------|
| `paths` | Globs relative to the project root, with the `[scan]` syntax. The first layer in the file whose paths match owns a source file. |
| `may-use` | Layers this one may reference. Omit it to leave the layer unrestricted. `[]` forbids every other layer. |
| `allowed-crates` | Dependencies this layer may reference, by package name. Omit it to leave the layer unrestricted. `std`, `core`, and `alloc` are always allowed; restrict them with `forbidden-imports`. |
| `forbidden-imports` | Path prefixes: `std::fs` matches `std::fs::read`. Set it on a layer or at the top level for every file. |
| `require-layer` | Report scanned files that match no layer. Default `false`. |
| `include-tests` | Also check `#[cfg(test)]` items, `#[test]` functions, and files under `tests/` and `benches/`. Default `false`, so tests may reach across layers. |
| `max-violations` | Violations accepted for now. The gate fails above this number. Default `0`. |

Each violation carries a rule id: `architecture:layer-dependency`, `architecture:crate-not-allowed`, `architecture:forbidden-import`, or `architecture:unassigned-file`. `--verbose` also prints what the code does today, allowed or not, which is the place to start when writing rules for an existing project:

```
Layer dependencies: 3
  adapters -> application (1 references, allowed)
  application -> domain (1 references, allowed)
  domain -> adapters (1 references, NOT ALLOWED)

Crates used by layer: 2
  adapters -> sqlx (1 references, allowed)
  domain -> serde (1 references, allowed)

Architecture violations: 1
  src/domain/mod.rs:1 architecture:layer-dependency: layer `domain` must not depend on layer `adapters` (`crate::adapters::handle` is in src/adapters/mod.rs); allowed layers: none
```

The same data is in `metricsSummary.json` under `collectors.architecture` (`layerDependencies`, `crateUsage`, `violations`).

Rules written in `rustquty.toml` are absolute. `update-baseline` does not relax them. To adopt rules in a project that already breaks them, set `max-violations` to the current count and lower it as the code is fixed.

What the check does not see: it reads syntax and follows the standard Cargo layout, without running the compiler. Macros are not expanded; paths written in a macro's arguments are read, generated code is not. `#[path]` attributes are not followed. A name that reaches a file through a `pub use` re-export counts as a reference to the re-exporting file. A value whose type comes from another layer but is never named in the file, such as the result of a method call, is not a reference.

### Dependency policy

The `deps` collector checks the `Cargo.toml` of every package that owns a scanned source file: `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]`, and their `[target.*]` forms. It runs when `rustquty.toml` has a `[deps]` section with at least one rule.

```toml
[deps]
# Every dependency must be listed here, by package name.
allowed = ["anyhow", "serde", "serde_json", "tokio"]
# Never accepted, even when also listed in `allowed`.
forbidden = ["openssl"]
# Report a dependency that no source file of its package references.
deny-unused = true
# Packages exempt from the unused rule.
ignore-unused = ["openssl-sys"]
```

A new dependency then needs an edit to `allowed`, which is one line to review instead of a manifest change buried in a large diff. Path dependencies on packages of the same workspace need no entry. Rule ids are `deps:not-allowed`, `deps:forbidden`, and `deps:unused`, each reported at the line of the manifest that declares the dependency. `max-violations` works as in `[architecture]`.

`deny-unused` looks for the dependency's crate name (`tokio-postgres` is `tokio_postgres`, a renamed dependency is its key) as the first segment of a path anywhere in the package's sources, tests and build script included. A crate that is linked without being named, or whose library name differs from its package name, needs an `ignore-unused` entry. Dependencies declared only in `[workspace.dependencies]` are checked where a package inherits them.

`deps` is about what your manifests declare. Licenses, advisories, and sources of the full dependency tree stay with the `deny` and `audit` collectors.

### Required collectors

A collector whose tool is not installed is skipped, and a skipped collector does not fail the gate. That keeps a first run friendly, and it also means a coverage minimum is never checked on a machine without `cargo-llvm-cov`. List the collectors that must run:

```toml
[gate]
require = ["tests", "coverage", "architecture", "deps"]
```

A listed collector that did not run fails the gate, whether its tool is missing, it was disabled, or it has no rules configured. Only collectors that the active profile runs are required, so `--profile fast` is not failed for skipping coverage.

### Coverage minimums

```toml
[gate.coverage]
# Line coverage of the whole project.
min-line-percent = 90.0
# Line coverage of each file, so a well-tested core cannot hide an untested module.
min-file-line-percent = 70.0
```

Files below the per-file minimum are listed with `--verbose` and in `metricsSummary.json` under `collectors.coverage.filesBelowMinimum`. Add `coverage` to `[gate] require` to make sure the check runs.

### Test time budget

```toml
[gate.tests]
# No single test may run longer than this.
max-test-seconds = 60
# The whole test run is stopped after this long. Compilation is not counted.
timeout-seconds = 900
```

With `timeout-seconds`, rustquty builds the tests first, then runs them with the limit. When the limit passes it stops the runner and every test process it started, fails the gate, and names the tests that had not finished.

`max-test-seconds` needs `cargo-nextest`, which reports the time of every test. rustquty passes the budget to nextest as a `slow-timeout` that terminates the test, so one stuck test costs its budget and not the whole run; a `slow-timeout` in your own `.config/nextest.toml` takes precedence. With plain `cargo test` there is no per-test timing on stable Rust: only the 60-second "has been running for over" notice is read, so use `timeout-seconds` there.

`--verbose` prints the tests over budget and the ten slowest tests of the run.

### Growth suspects

A test that runs for hours is often an exponential algorithm fed a slightly larger input. Two static rules point at the usual shapes before the run:

```toml
[gate.complexity]
# Deepest nesting of for, while and loop in one function.
max-loop-nesting = 3
# Report recursion that branches.
deny-branching-recursion = true
# Functions reviewed and accepted, by name or as "path/to/file.rs::name".
allow-branching-recursion = ["src/tree.rs::walk"]
```

`complexity:branching-recursion` reports a function that can call itself more than once along one path, with an argument that steps by a fixed amount (`n - 1`, `i + 1`, `&items[1..]`), as in a naive Fibonacci or subset search: the call tree doubles with every step. Calls in exclusive branches count once. A function that writes to a cache (`insert`, `entry`, `or_insert_with`) is taken as memoized and skipped. Recursion that halves its input, such as a merge sort, is not reported.

These are heuristics over the syntax tree. They do not measure running time and they do not prove a bound: mutual recursion, recursion through closures or trait methods, iterator chains that nest without a loop keyword, and loops whose bounds grow with each other all pass unseen. A reported function may be fine, as a tree walk over a small fixed depth is; list it in `allow-branching-recursion`. The time budget above is the check that catches what these rules miss.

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
| tests | `cargo test`/`nextest` | Test execution, with an optional time budget |
| coverage | `cargo llvm-cov` | Code coverage, project-wide and per file |
| deny | `cargo deny` | Banned crates & licenses |
| audit | `cargo audit` | Security vulnerabilities |
| hack | `cargo hack` | Feature powerset |
| mutants | `cargo mutants` | Mutation testing |
| duplicates | (built-in) | Token-based duplicate block detection |
| loc | (built-in) | Lines of code metrics + configurable line length enforcement |
| size | (built-in) | Per-file and per-function size metrics via AST |
| complexity | (built-in) | Cyclomatic complexity, nesting depth, loop nesting, and branching recursion via AST |
| architecture | (built-in) | Layer, crate, and import rules from `[architecture]`; skipped without rules |
| deps | (built-in) | Allowed, forbidden, and unused dependencies from `[deps]`; skipped without rules |

## License

[MIT](LICENSE)

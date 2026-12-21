use rustquty_core::schema::{MetricsSummary, PolicyViolation, TestTiming};
use std::path::Path;

pub fn print(metrics: &MetricsSummary, limit: usize, report_path: &Path) {
    print_clippy(metrics, limit);
    print_tests_and_coverage(metrics, limit);
    print_size_and_complexity(metrics, limit);
    print_loc(metrics, limit);
    print_duplicates(metrics, limit);
    print_architecture(metrics, limit);
    print_policy(
        "Dependency violations",
        &metrics.collectors.deps.violations,
        limit,
    );
    println!("\nFull metrics report: {}", report_path.display());
}

fn print_tests_and_coverage(metrics: &MetricsSummary, limit: usize) {
    let tests = &metrics.collectors.tests;
    let timing =
        |item: &TestTiming| println!("  {:>9.3}s {:<8} {}", item.seconds, item.status, item.name);
    print_bounded(
        "Tests over the time budget",
        tests.slow_tests.len(),
        limit,
        tests.slow_tests.iter(),
        timing,
    );
    print_bounded(
        "Slowest tests",
        tests.slowest_tests.len(),
        limit,
        tests.slowest_tests.iter(),
        timing,
    );

    let below = &metrics.collectors.coverage.files_below_minimum;
    print_bounded(
        "Files below the per-file coverage minimum",
        below.len(),
        limit,
        below.iter(),
        |item| {
            println!(
                "  {} {:.1}% (minimum {:.1}%)",
                item.file, item.line_percent, item.threshold
            )
        },
    );
}

/// Who uses what: every dependency seen between layers and every crate seen in a layer.
fn print_architecture(metrics: &MetricsSummary, limit: usize) {
    let architecture = &metrics.collectors.architecture;
    let verdict = |allowed: bool| if allowed { "allowed" } else { "NOT ALLOWED" };
    print_bounded(
        "Layer dependencies",
        architecture.layer_dependencies.len(),
        limit,
        architecture.layer_dependencies.iter(),
        |edge| {
            println!(
                "  {} -> {} ({} references, {})",
                edge.from,
                edge.to,
                edge.references,
                verdict(edge.allowed)
            )
        },
    );
    print_bounded(
        "Crates used by layer",
        architecture.crate_usage.len(),
        limit,
        architecture.crate_usage.iter(),
        |usage| {
            println!(
                "  {} -> {} ({} references, {})",
                usage.layer,
                usage.krate,
                usage.references,
                verdict(usage.allowed)
            )
        },
    );
    print_bounded(
        "Unparsed files (not checked)",
        architecture.unparsed_files.len(),
        limit,
        architecture.unparsed_files.iter(),
        |file| println!("  {file}"),
    );
    print_policy("Architecture violations", &architecture.violations, limit);
}

fn print_policy(label: &str, violations: &[PolicyViolation], limit: usize) {
    print_bounded(label, violations.len(), limit, violations.iter(), |item| {
        println!(
            "  {}:{} {}: {}",
            item.file, item.line, item.rule_id, item.message
        )
    });
}

fn print_clippy(metrics: &MetricsSummary, limit: usize) {
    let clippy = &metrics.collectors.clippy;
    print_bounded(
        "Clippy diagnostics",
        clippy.warning_count as usize,
        limit,
        sorted_by(&clippy.details, |item| {
            (&item.file, item.line, &item.code, &item.message)
        }),
        |item| {
            let message = item.message.lines().next().unwrap_or_default();
            match (&item.file, item.line) {
                (Some(file), Some(line)) => println!("  {file}:{line} {}: {message}", item.code),
                (Some(file), None) => println!("  {file} {}: {message}", item.code),
                (None, _) => println!("  {}: {message}", item.code),
            }
        },
    );
}

fn print_size_and_complexity(metrics: &MetricsSummary, limit: usize) {
    let size = &metrics.collectors.size.violations;
    print_bounded(
        "Size violations",
        size.len(),
        limit,
        sorted_by(size, |item| (&item.file, item.line, &item.rule_id)),
        |item| {
            println!(
                "  {}:{} {}: {}",
                item.file, item.line, item.rule_id, item.message
            )
        },
    );

    let complexity = &metrics.collectors.complexity.violations;
    print_bounded(
        "Complexity violations",
        complexity.len(),
        limit,
        sorted_by(complexity, |item| (&item.file, item.line, &item.rule_id)),
        |item| {
            println!(
                "  {}:{} {}: {}",
                item.file, item.line, item.rule_id, item.message
            )
        },
    );
}

fn print_loc(metrics: &MetricsSummary, limit: usize) {
    let loc = &metrics.collectors.loc;
    print_bounded(
        "Long lines",
        loc.long_lines as usize,
        limit,
        sorted_by(&loc.long_line_details, |item| (&item.file, item.line)),
        |item| {
            println!(
                "  {}:{} length {} (limit {})",
                item.file, item.line, item.length, item.threshold
            )
        },
    );
}

fn print_duplicates(metrics: &MetricsSummary, limit: usize) {
    let duplicates = &metrics.collectors.duplicates;
    if duplicates.duplicate_lines == 0 {
        return;
    }
    println!(
        "\nDuplicates: {} lines across {} files",
        duplicates.duplicate_lines, duplicates.files_with_duplicates
    );
    let blocks = &duplicates.duplicate_blocks;
    let occurrences = blocks.iter().flat_map(|block| {
        block
            .occurrences
            .iter()
            .map(move |occurrence| (block, occurrence))
    });
    print_bounded(
        "Duplicate block occurrences",
        blocks.iter().map(|block| block.occurrences.len()).sum(),
        limit,
        occurrences,
        |(block, item)| {
            println!(
                "  {}:{}-{} (block: {} lines, {} tokens, {} occurrences)",
                item.file,
                item.start_line,
                item.end_line,
                block.lines,
                block.tokens,
                block.occurrences.len()
            )
        },
    );
    if duplicates.duplicate_blocks_omitted > 0 {
        println!(
            "  {} more blocks lack details in this metrics report",
            duplicates.duplicate_blocks_omitted
        );
    }
}

fn sorted_by<'a, T, K: Ord>(
    details: &'a [T],
    mut key: impl FnMut(&'a T) -> K,
) -> impl Iterator<Item = &'a T> {
    let mut details: Vec<_> = details.iter().collect();
    details.sort_by_key(|item| key(item));
    details.into_iter()
}

fn print_bounded<T>(
    label: &str,
    total: usize,
    limit: usize,
    details: impl Iterator<Item = T>,
    mut print_detail: impl FnMut(T),
) {
    if total == 0 {
        return;
    }
    println!("\n{label}: {total}");
    let limit = if limit == 0 { usize::MAX } else { limit };
    let mut displayed = 0;
    for item in details.take(limit) {
        print_detail(item);
        displayed += 1;
    }
    println!(
        "  Displayed: {displayed}, omitted: {}",
        total.saturating_sub(displayed)
    );
}

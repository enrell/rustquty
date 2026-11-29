use rustquty_core::schema::MetricsSummary;
use std::path::Path;

pub fn print(metrics: &MetricsSummary, limit: usize, report_path: &Path) {
    let collectors = &metrics.collectors;
    let clippy = &collectors.clippy;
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

    let size = &collectors.size.violations;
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
    let complexity = &collectors.complexity.violations;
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
    let loc = &collectors.loc;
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

    let duplicates = &collectors.duplicates;
    if duplicates.duplicate_lines > 0 {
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
    println!("\nFull metrics report: {}", report_path.display());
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

//! LOC collector — measures lines of code metrics.

use super::{Collector, CollectorError, CollectorOutput, collect_native_source, read_rust_source};
use crate::config::LocConfig;
use crate::context::Context;
use crate::schema::LongLineDetail;
use std::path::PathBuf;

pub struct LocCollector {
    max_line_length: usize,
}

const DEFAULT_MAX_LINE_LENGTH: usize = 120;

impl LocCollector {
    pub fn new() -> Self {
        Self {
            max_line_length: DEFAULT_MAX_LINE_LENGTH,
        }
    }

    pub fn with_config(config: LocConfig) -> Self {
        Self {
            max_line_length: config.max_line_length.unwrap_or(DEFAULT_MAX_LINE_LENGTH),
        }
    }
}

#[derive(Default)]
struct LocTotals {
    total_lines: u32,
    code_lines: u32,
    comment_lines: u32,
    blank_lines: u32,
    long_lines: u32,
    files: u32,
    max_line_len_found: usize,
    files_with_long_lines: u32,
    long_line_files: Vec<String>,
    long_line_details: Vec<LongLineDetail>,
}

impl LocTotals {
    fn scan_file(&mut self, file_name: String, content: &str, max_line_length: usize) {
        self.files += 1;
        let mut file_has_long_line = false;
        let mut in_block_comment = false;

        for (line_idx, line) in content.lines().enumerate() {
            self.total_lines += 1;
            let line_len = line.chars().count();
            self.max_line_len_found = self.max_line_len_found.max(line_len);

            if line_len > max_line_length {
                self.long_lines += 1;
                file_has_long_line = true;
                self.long_line_details.push(LongLineDetail {
                    file: file_name.clone(),
                    line: line_idx as u32 + 1,
                    length: line_len,
                    threshold: max_line_length,
                });
            }

            self.classify_line(line.trim(), &mut in_block_comment);
        }

        if file_has_long_line {
            self.files_with_long_lines += 1;
            self.long_line_files.push(file_name);
        }
    }

    fn classify_line(&mut self, trimmed: &str, in_block_comment: &mut bool) {
        if trimmed.is_empty() {
            self.blank_lines += 1;
        } else if *in_block_comment {
            self.comment_lines += 1;
            if trimmed.ends_with("*/") {
                *in_block_comment = false;
            }
        } else if trimmed.starts_with("//") {
            self.comment_lines += 1;
        } else if trimmed.starts_with("/*") {
            self.comment_lines += 1;
            if !trimmed.ends_with("*/") {
                *in_block_comment = true;
            }
        } else {
            self.code_lines += 1;
        }
    }
}

impl Collector for LocCollector {
    fn name(&self) -> &'static str {
        "loc"
    }

    fn is_available(&self) -> bool {
        true
    }

    fn collect(&self, ctx: &Context) -> Result<CollectorOutput, CollectorError> {
        collect_native_source(self, ctx)
    }

    fn requires_source_files(&self) -> bool {
        true
    }

    fn collect_with_sources(
        &self,
        ctx: &Context,
        sources: &[PathBuf],
    ) -> Result<CollectorOutput, CollectorError> {
        let start = std::time::Instant::now();
        let mut totals = LocTotals::default();

        for path in sources {
            let content = read_rust_source(ctx, path)?;
            let file_name = path.to_string_lossy().into_owned();
            totals.scan_file(file_name, &content, self.max_line_length);
        }

        let status = if totals.long_lines == 0 {
            crate::schema::CollectorStatus::Pass
        } else {
            crate::schema::CollectorStatus::Fail
        };

        let details = serde_json::json!({
            "totalLines": totals.total_lines,
            "codeLines": totals.code_lines,
            "commentLines": totals.comment_lines,
            "blankLines": totals.blank_lines,
            "longLines": totals.long_lines,
            "maxLineLengthFound": totals.max_line_len_found,
            "maxLineLengthAllowed": self.max_line_length,
            "files": totals.files,
            "filesWithLongLines": totals.files_with_long_lines,
            "longLineFiles": totals.long_line_files,
            "longLineDetails": totals.long_line_details,
            "longLineDetailsOmitted": 0,
        });

        Ok(CollectorOutput {
            status,
            duration_ms: start.elapsed().as_millis() as u64,
            stdout: serde_json::to_string(&details).unwrap_or_default(),
            stderr: String::new(),
        })
    }
}

impl Default for LocCollector {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::Context;

    fn temp_file(content: &str) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        let file_path = dir.path().join("test.rs");
        std::fs::write(&file_path, content).unwrap();
        dir
    }

    fn run_on_content(content: &str) -> CollectorOutput {
        let dir = temp_file(content);
        let ctx = Context::new(dir.path().to_path_buf());
        let collector = LocCollector::new();
        collector.collect(&ctx).unwrap()
    }

    fn run_on_content_with_threshold(content: &str, max_line_length: usize) -> CollectorOutput {
        let dir = temp_file(content);
        let ctx = Context::new(dir.path().to_path_buf());
        let collector = LocCollector::with_config(LocConfig {
            max_line_length: Some(max_line_length),
        });
        collector.collect(&ctx).unwrap()
    }

    fn parse_details(output: &CollectorOutput) -> serde_json::Value {
        serde_json::from_str(&output.stdout).unwrap()
    }

    #[test]
    fn test_loc_collector_name() {
        let collector = LocCollector::new();
        assert_eq!(collector.name(), "loc");
    }

    #[test]
    fn test_loc_collector_available() {
        let collector = LocCollector::new();
        assert!(collector.is_available());
    }

    #[test]
    fn test_block_comment_lines_counted_as_code() {
        let content = "/* block start\n   inside block\n   still inside\n*/\nfn main() {}";
        let output = run_on_content(content);
        let details = parse_details(&output);

        let comment_lines = details["commentLines"].as_u64().unwrap();
        let code_lines = details["codeLines"].as_u64().unwrap();

        assert_eq!(
            comment_lines, 4,
            "Block comment interior lines should be counted as comments"
        );
        assert_eq!(
            code_lines, 1,
            "Only 'fn main() {{}}' should be code, not block comment lines"
        );
    }

    #[test]
    fn test_single_line_block_comment() {
        // Single-line /* ... */ should work correctly
        let content = "/* single line comment */\nfn main() {}";
        let output = run_on_content(content);
        let details = parse_details(&output);

        let comment_lines = details["commentLines"].as_u64().unwrap();
        let code_lines = details["codeLines"].as_u64().unwrap();

        assert_eq!(comment_lines, 1);
        assert_eq!(code_lines, 1);
    }

    #[test]
    fn test_mixed_comments() {
        let content = "// line comment\nfn main() {}\n/* block\n   interior\n*/";
        let output = run_on_content(content);
        let details = parse_details(&output);

        let comment_lines = details["commentLines"].as_u64().unwrap();
        let code_lines = details["codeLines"].as_u64().unwrap();

        assert_eq!(
            comment_lines, 4,
            "Block comment interior should be counted as comments"
        );
        assert_eq!(code_lines, 1);
    }

    // --- Regression tests ---

    #[test]
    fn test_loc_regression_block_comment_at_eof() {
        // Block comment that ends at EOF without trailing newline
        let content = "fn main() {}\n/* comment\n   interior */";
        let output = run_on_content(content);
        let details = parse_details(&output);
        assert_eq!(details["commentLines"].as_u64().unwrap(), 2);
        assert_eq!(details["codeLines"].as_u64().unwrap(), 1);
    }

    #[test]
    fn test_loc_regression_code_before_and_after_block() {
        let content = "fn first() {}\n/* block\n   inside\n*/\nfn second() {}";
        let output = run_on_content(content);
        let details = parse_details(&output);
        assert_eq!(details["commentLines"].as_u64().unwrap(), 3);
        assert_eq!(details["codeLines"].as_u64().unwrap(), 2);
    }

    #[test]
    fn test_loc_regression_empty_block_comment() {
        let content = "/**/\nfn main() {}";
        let output = run_on_content(content);
        let details = parse_details(&output);
        assert_eq!(details["commentLines"].as_u64().unwrap(), 1);
        assert_eq!(details["codeLines"].as_u64().unwrap(), 1);
    }

    #[test]
    fn test_loc_regression_single_line_block_with_code() {
        let content = "let x = 1; /* inline */ let y = 2;";
        let output = run_on_content(content);
        let details = parse_details(&output);
        // The line starts with code, so it's counted as code (inline comment not stripped)
        assert_eq!(details["codeLines"].as_u64().unwrap(), 1);
    }

    #[test]
    fn test_loc_regression_multiple_block_comments() {
        let content = "/* first\n   inside\n*/\nfn main() {}\n/* second\n   inside\n*/";
        let output = run_on_content(content);
        let details = parse_details(&output);
        assert_eq!(details["commentLines"].as_u64().unwrap(), 6);
        assert_eq!(details["codeLines"].as_u64().unwrap(), 1);
    }

    #[test]
    fn test_loc_regression_blank_lines_not_miscounted() {
        let content = "/* start\n\n   after blank\n*/\nfn main() {}";
        let output = run_on_content(content);
        let details = parse_details(&output);
        assert_eq!(details["blankLines"].as_u64().unwrap(), 1);
        assert_eq!(details["commentLines"].as_u64().unwrap(), 3);
        assert_eq!(details["codeLines"].as_u64().unwrap(), 1);
    }

    #[test]
    fn test_loc_regression_doc_comments_counted() {
        let content = "/// doc\n//! inner\nfn main() {}";
        let output = run_on_content(content);
        let details = parse_details(&output);
        assert_eq!(details["commentLines"].as_u64().unwrap(), 2);
        assert_eq!(details["codeLines"].as_u64().unwrap(), 1);
    }

    #[test]
    fn test_loc_configured_max_line_length_and_details() {
        let content = "fn main() {}\nlet very_long_value = \"abcdef\";\n";
        let output = run_on_content_with_threshold(content, 20);
        let details = parse_details(&output);

        assert_eq!(details["longLines"].as_u64().unwrap(), 1);
        assert_eq!(details["maxLineLengthAllowed"].as_u64().unwrap(), 20);
        assert_eq!(details["filesWithLongLines"].as_u64().unwrap(), 1);
        assert_eq!(details["longLineFiles"].as_array().unwrap().len(), 1);
        let first = &details["longLineDetails"].as_array().unwrap()[0];
        assert_eq!(first["file"].as_str().unwrap(), "test.rs");
        assert_eq!(first["line"].as_u64().unwrap(), 2);
        assert!(first["length"].as_u64().unwrap() > 20);
        assert_eq!(first["threshold"].as_u64().unwrap(), 20);
    }

    #[test]
    fn test_loc_counts_unicode_characters_not_bytes() {
        // 52 box-drawing chars (3 bytes each in UTF-8) + wrapper = 69 chars, 173 bytes.
        let line = format!("println!(\"{}\");", "─".repeat(52));
        assert_eq!(line.chars().count(), 65);
        assert!(line.len() > 120);

        let output = run_on_content(&line);
        let details = parse_details(&output);
        assert_eq!(details["longLines"].as_u64().unwrap(), 0);
        assert_eq!(details["maxLineLengthFound"].as_u64().unwrap(), 65);
        assert_eq!(output.status, crate::schema::CollectorStatus::Pass);
    }
}

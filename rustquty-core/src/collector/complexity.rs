//! Complexity collector — measures cyclomatic complexity and nesting depth per function.

use super::growth::{branching_recursion, max_loop_nesting};
use super::{Collector, CollectorError, CollectorOutput, collect_native_source, read_rust_source};
use crate::config::ComplexityConfig;
use crate::context::Context;
use std::path::{Path, PathBuf};
use syn::visit::Visit;

/// A detected function with complexity metrics.
#[derive(Debug, Clone)]
struct FunctionComplexity {
    name: String,
    file: String,
    start_line: u32,
    cyclomatic_complexity: u32,
    nesting_depth: u32,
    loop_nesting: u32,
    /// Self-calls on the worst path when the recursion branches on a shrinking counter.
    branching_calls: Option<u32>,
}

/// A violation detected by the complexity collector.
#[derive(Debug, Clone, serde::Serialize)]
struct ComplexityViolation {
    #[serde(rename = "ruleId")]
    rule_id: String,
    file: String,
    line: u32,
    function: Option<String>,
    message: String,
    actual: u32,
    threshold: u32,
    severity: String,
}

/// Extracts complexity metrics from a Rust function body using syn's Visit trait.
struct ComplexityWalker {
    cyclomatic_complexity: u32,
    nesting_depth: u32,
    max_nesting_depth: u32,
}

impl ComplexityWalker {
    fn new() -> Self {
        Self {
            cyclomatic_complexity: 1,
            nesting_depth: 0,
            max_nesting_depth: 0,
        }
    }

    fn enter_nesting(&mut self) {
        self.nesting_depth += 1;
        if self.nesting_depth > self.max_nesting_depth {
            self.max_nesting_depth = self.nesting_depth;
        }
    }

    fn exit_nesting(&mut self) {
        self.nesting_depth = self.nesting_depth.saturating_sub(1);
    }
}

impl<'ast> Visit<'ast> for ComplexityWalker {
    fn visit_expr_if(&mut self, e: &'ast syn::ExprIf) {
        self.cyclomatic_complexity += 1;
        self.enter_nesting();
        // Visit the condition
        self.visit_expr(&e.cond);
        // Visit the then branch
        self.visit_block(&e.then_branch);
        // Visit else branch
        if let Some((_, else_expr)) = &e.else_branch {
            self.visit_expr(else_expr);
        }
        self.exit_nesting();
    }

    fn visit_expr_match(&mut self, e: &'ast syn::ExprMatch) {
        self.cyclomatic_complexity += 1; // 1 for the match itself
        self.enter_nesting();
        self.visit_expr(&e.expr);
        // Each arm adds +1 complexity; guards add decision complexity via visit_expr
        for arm in &e.arms {
            self.cyclomatic_complexity += 1;
            if let Some((_, guard)) = &arm.guard {
                self.cyclomatic_complexity += 1;
                self.visit_expr(guard);
            }
            self.visit_expr(&arm.body);
        }
        self.exit_nesting();
    }

    fn visit_expr_for_loop(&mut self, e: &'ast syn::ExprForLoop) {
        self.cyclomatic_complexity += 1;
        self.enter_nesting();
        self.visit_expr(&e.expr);
        self.visit_block(&e.body);
        self.exit_nesting();
    }

    fn visit_expr_while(&mut self, e: &'ast syn::ExprWhile) {
        self.cyclomatic_complexity += 1;
        self.enter_nesting();
        self.visit_expr(&e.cond);
        self.visit_block(&e.body);
        self.exit_nesting();
    }

    fn visit_expr_loop(&mut self, e: &'ast syn::ExprLoop) {
        self.cyclomatic_complexity += 1;
        self.enter_nesting();
        self.visit_block(&e.body);
        self.exit_nesting();
    }

    fn visit_expr_try(&mut self, e: &'ast syn::ExprTry) {
        self.cyclomatic_complexity += 1;
        self.visit_expr(&e.expr);
    }

    fn visit_expr(&mut self, e: &'ast syn::Expr) {
        match e {
            syn::Expr::Binary(bin) => {
                // Visit children
                self.visit_expr(&bin.left);
                self.visit_expr(&bin.right);
                // && and || add +1 each
                if matches!(bin.op, syn::BinOp::And(_) | syn::BinOp::Or(_)) {
                    self.cyclomatic_complexity += 1;
                }
            }
            syn::Expr::If(e) => self.visit_expr_if(e),
            syn::Expr::Match(e) => self.visit_expr_match(e),
            syn::Expr::ForLoop(e) => self.visit_expr_for_loop(e),
            syn::Expr::While(e) => self.visit_expr_while(e),
            syn::Expr::Loop(e) => self.visit_expr_loop(e),
            syn::Expr::Try(e) => self.visit_expr_try(e),
            _ => syn::visit::visit_expr(self, e),
        }
    }

    fn visit_item_fn(&mut self, _item: &'ast syn::ItemFn) {}
    fn visit_impl_item_fn(&mut self, _item: &'ast syn::ImplItemFn) {}
}

/// Parse a Rust source file and extract complexity metrics per function.
fn extract_complexity(content: &str, file_path: &Path) -> Vec<FunctionComplexity> {
    let mut functions = Vec::new();
    let file_stem = file_path.to_string_lossy().into_owned();

    let Ok(syn_file) = syn::parse_file(content) else {
        return functions;
    };

    collect_items_complexity(&syn_file.items, &file_stem, &mut functions);
    functions
}

fn collect_items_complexity(
    items: &[syn::Item],
    file_stem: &str,
    out: &mut Vec<FunctionComplexity>,
) {
    use syn::spanned::Spanned;

    for item in items {
        match item {
            syn::Item::Fn(item_fn) => {
                out.push(analyze_fn_block(
                    item_fn.sig.ident.to_string(),
                    file_stem,
                    item_fn.span().start().line as u32,
                    &item_fn.block,
                ));
            }
            syn::Item::Impl(item_impl) => {
                for impl_item in &item_impl.items {
                    if let syn::ImplItem::Fn(item_fn) = impl_item {
                        out.push(analyze_fn_block(
                            item_fn.sig.ident.to_string(),
                            file_stem,
                            item_fn.span().start().line as u32,
                            &item_fn.block,
                        ));
                    }
                }
            }
            syn::Item::Trait(item_trait) => {
                for trait_item in &item_trait.items {
                    if let syn::TraitItem::Fn(item_fn) = trait_item
                        && let Some(block) = &item_fn.default
                    {
                        out.push(analyze_fn_block(
                            item_fn.sig.ident.to_string(),
                            file_stem,
                            item_fn.span().start().line as u32,
                            block,
                        ));
                    }
                }
            }
            syn::Item::Mod(item_mod) => {
                if let Some((_, sub_items)) = &item_mod.content {
                    collect_items_complexity(sub_items, file_stem, out);
                }
            }
            _ => {}
        }
    }
}

fn analyze_fn_block(
    name: String,
    file_stem: &str,
    start_line: u32,
    block: &syn::Block,
) -> FunctionComplexity {
    let mut walker = ComplexityWalker::new();
    for stmt in &block.stmts {
        walker.visit_stmt(stmt);
    }
    FunctionComplexity {
        loop_nesting: max_loop_nesting(block),
        branching_calls: branching_recursion(&name, block),
        name,
        file: file_stem.to_string(),
        start_line,
        cyclomatic_complexity: walker.cyclomatic_complexity,
        nesting_depth: walker.max_nesting_depth,
    }
}

// ---------------------------------------------------------------------------
// Collector
// ---------------------------------------------------------------------------

pub struct ComplexityCollector {
    config: ComplexityConfig,
}

impl ComplexityCollector {
    pub fn new() -> Self {
        Self {
            config: ComplexityConfig::default(),
        }
    }

    pub fn with_config(config: ComplexityConfig) -> Self {
        Self { config }
    }

    fn collect_impl(
        &self,
        ctx: &Context,
        sources: &[PathBuf],
    ) -> Result<CollectorOutput, CollectorError> {
        let start = std::time::Instant::now();
        let mut all_functions = Vec::new();
        let mut violations = Vec::new();
        let mut max_cyclomatic = 0u32;
        let mut max_nesting = 0u32;
        let mut max_loop_nesting = 0u32;

        for path in sources {
            let content = read_rust_source(ctx, path)?;
            for func in extract_complexity(&content, path) {
                max_cyclomatic = max_cyclomatic.max(func.cyclomatic_complexity);
                max_nesting = max_nesting.max(func.nesting_depth);
                max_loop_nesting = max_loop_nesting.max(func.loop_nesting);
                self.check_violations(&func, &mut violations);
                self.check_growth(&func, &mut violations);
                all_functions.push(func);
            }
        }

        let complex_functions = all_functions
            .iter()
            .filter(|f| {
                self.config
                    .max_cyclomatic_per_function
                    .is_some_and(|max| f.cyclomatic_complexity > max)
            })
            .count() as u32;

        let status = if violations.is_empty() {
            crate::schema::CollectorStatus::Pass
        } else {
            crate::schema::CollectorStatus::Fail
        };

        let details = serde_json::json!({
            "functions": all_functions.len() as u32,
            "maxCyclomaticComplexity": max_cyclomatic,
            "maxNestingDepth": max_nesting,
            "maxLoopNesting": max_loop_nesting,
            "complexFunctions": complex_functions,
            "violations": violations,
        });

        Ok(CollectorOutput {
            status,
            duration_ms: start.elapsed().as_millis() as u64,
            stdout: serde_json::to_string(&details).unwrap_or_default(),
            stderr: String::new(),
        })
    }

    fn check_violations(
        &self,
        func: &FunctionComplexity,
        violations: &mut Vec<ComplexityViolation>,
    ) {
        if let Some(max) = self.config.max_cyclomatic_per_function
            && func.cyclomatic_complexity > max
        {
            violations.push(ComplexityViolation {
                rule_id: "complexity:max-cyclomatic-per-function".to_string(),
                file: func.file.clone(),
                line: func.start_line,
                function: Some(func.name.clone()),
                message: format!(
                    "Function `{}` has cyclomatic complexity {}; maximum allowed is {}",
                    func.name, func.cyclomatic_complexity, max
                ),
                actual: func.cyclomatic_complexity,
                threshold: max,
                severity: "major".to_string(),
            });
        }
        if let Some(max) = self.config.max_nesting_depth
            && func.nesting_depth > max
        {
            violations.push(ComplexityViolation {
                rule_id: "complexity:max-nesting-depth".to_string(),
                file: func.file.clone(),
                line: func.start_line,
                function: Some(func.name.clone()),
                message: format!(
                    "Function `{}` has nesting depth {}; maximum allowed is {}",
                    func.name, func.nesting_depth, max
                ),
                actual: func.nesting_depth,
                threshold: max,
                severity: "major".to_string(),
            });
        }
    }
}

impl ComplexityCollector {
    /// Rules about how the running time grows with the input: nested loops and recursion that
    /// branches on a shrinking counter.
    fn check_growth(&self, func: &FunctionComplexity, violations: &mut Vec<ComplexityViolation>) {
        if let Some(max) = self.config.max_loop_nesting
            && func.loop_nesting > max
        {
            violations.push(ComplexityViolation {
                rule_id: "complexity:max-loop-nesting".to_string(),
                file: func.file.clone(),
                line: func.start_line,
                function: Some(func.name.clone()),
                message: format!(
                    "Function `{}` nests loops {} deep; maximum allowed is {}",
                    func.name, func.loop_nesting, max
                ),
                actual: func.loop_nesting,
                threshold: max,
                severity: "major".to_string(),
            });
        }
        let qualified = format!("{}::{}", func.file.replace('\\', "/"), func.name);
        let exempt = self
            .config
            .allow_branching_recursion
            .iter()
            .any(|entry| *entry == func.name || *entry == qualified);
        if self.config.deny_branching_recursion == Some(true)
            && !exempt
            && let Some(calls) = func.branching_calls
        {
            violations.push(ComplexityViolation {
                rule_id: "complexity:branching-recursion".to_string(),
                file: func.file.clone(),
                line: func.start_line,
                function: Some(func.name.clone()),
                message: format!(
                    "Function `{}` can call itself {} times per call on a counter that shrinks by a \
                     constant, which grows exponentially; memoize it, make it iterative, or list it in \
                     allow-branching-recursion",
                    func.name, calls
                ),
                actual: calls,
                threshold: 1,
                severity: "critical".to_string(),
            });
        }
    }
}

impl Collector for ComplexityCollector {
    fn name(&self) -> &'static str {
        "complexity"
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
        self.collect_impl(ctx, sources)
    }
}

impl Default for ComplexityCollector {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(content: &str) -> tempfile::TempDir {
        let dir = tempfile::TempDir::new().unwrap();
        let file_path = dir.path().join("test.rs");
        std::fs::write(&file_path, content).unwrap();
        dir
    }

    fn run_on_content(content: &str) -> CollectorOutput {
        let dir = temp_file(content);
        let ctx = Context::new(dir.path().to_path_buf());
        ComplexityCollector::new().collect(&ctx).unwrap()
    }

    #[test]
    fn test_empty_function_has_complexity_one() {
        let content = "fn empty() {}";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs.len(), 1);
        assert_eq!(funcs[0].cyclomatic_complexity, 1);
    }

    #[test]
    fn test_if_increments_complexity() {
        let content = "fn f(x: i32) { if x > 0 { println!(\"pos\"); } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 2);
    }

    #[test]
    fn test_else_if_increments_complexity() {
        let content =
            "fn f(x: i32) { if x > 0 { println!(\"pos\"); } else if x < 0 { println!(\"neg\"); } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 3);
    }

    #[test]
    fn test_match_increments_complexity() {
        let content = "fn f(x: i32) { match x { 1 => {}, 2 => {}, _ => {} } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));

        println!("Match test - functions: {:?}", funcs);
        assert_eq!(funcs[0].cyclomatic_complexity, 5);
    }

    #[test]
    fn test_match_arm_increments_complexity() {
        let content = "fn f(x: i32) { match x { 1 => {}, 2 => {}, 3 => {}, _ => {} } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 6);
    }

    #[test]
    fn test_for_increments_complexity() {
        let content = "fn f() { for i in 0..10 { let x = i; } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 2);
    }

    #[test]
    fn test_while_increments_complexity() {
        let content = "fn f() { while true { println!(\"loop\"); } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 2);
    }

    #[test]
    fn test_loop_increments_complexity() {
        let content = "fn f() { loop { break; } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 2);
    }

    #[test]
    fn test_and_operator_increments_complexity() {
        let content = "fn f(a: bool, b: bool) { if a && b { println!(\"both\"); } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 3);
    }

    #[test]
    fn test_or_operator_increments_complexity() {
        let content = "fn f(a: bool, b: bool) { if a || b { println!(\"either\"); } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 3);
    }

    #[test]
    fn test_match_counts_nesting_and_guards() {
        let content = "fn f(x: i32) { match x { n if n > 0 => { if n > 10 {} } _ => {} } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].nesting_depth, 2);
        // 1 base + 1 match + 2 arms + 1 guard + 1 inner if = 6
        assert_eq!(funcs[0].cyclomatic_complexity, 6);
    }

    #[test]
    fn test_detects_functions_in_inline_mod_and_trait_default() {
        let content = concat!(
            "mod inner { fn nested(x: bool) { if x {} } }\n",
            "trait Greeter { fn greet(&self) { if true {} } }\n"
        );
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        let names: Vec<&str> = funcs.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["nested", "greet"]);
    }

    #[test]
    fn test_question_operator_increments_complexity() {
        let content = "fn f(x: Option<i32>) -> Option<i32> { Some(x?) }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].cyclomatic_complexity, 2);
    }

    #[test]
    fn test_nesting_depth_simple_if() {
        let content = "fn f(x: i32) { if x > 0 { println!(\"hi\"); } }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs[0].nesting_depth, 1);
    }

    #[test]
    fn test_nesting_depth_if_for_if() {
        let content = r#"
fn example(x: i32) {
    if x > 0 {
        for i in 0..x {
            if i % 2 == 0 {
                println!("{i}");
            }
        }
    }
}
"#;
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert!(funcs[0].nesting_depth >= 3);
    }

    #[test]
    fn test_detect_method_in_impl() {
        let content = r#"
impl Foo {
    fn method(&self, x: i32) -> i32 { x }
}
"#;
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs.len(), 1);
        assert_eq!(funcs[0].name, "method");
    }

    #[test]
    fn test_detect_async_fn() {
        let content = "async fn async_main() { println!(\"hello\"); }";
        let dir = temp_file(content);
        let funcs = extract_complexity(content, &dir.path().join("test.rs"));
        assert_eq!(funcs.len(), 1);
        assert_eq!(funcs[0].name, "async_main");
    }

    #[test]
    fn test_violation_max_cyclomatic() {
        let mut collector = ComplexityCollector::new();
        collector.config.max_cyclomatic_per_function = Some(3);

        let content =
            "fn f(x: i32) { if x > 0 { if x > 10 { if x > 100 { println!(\"hi\"); } } } }";
        let dir = temp_file(content);
        let ctx = Context::new(dir.path().to_path_buf());
        let output = collector.collect(&ctx).unwrap();
        let details: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();

        let violations = details["violations"].as_array().unwrap();
        assert!(!violations.is_empty());
        assert!(
            violations
                .iter()
                .any(|v| v["ruleId"] == "complexity:max-cyclomatic-per-function")
        );
    }

    #[test]
    fn test_violation_max_nesting() {
        let mut collector = ComplexityCollector::new();
        collector.config.max_nesting_depth = Some(2);

        let content = "fn f() { if true { if true { if true { println!(\"deep\"); } } } }";
        let dir = temp_file(content);
        let ctx = Context::new(dir.path().to_path_buf());
        let output = collector.collect(&ctx).unwrap();
        let details: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();

        let violations = details["violations"].as_array().unwrap();
        assert!(!violations.is_empty());
        assert!(
            violations
                .iter()
                .any(|v| v["ruleId"] == "complexity:max-nesting-depth")
        );
    }

    #[test]
    fn test_growth_rules_report_nested_loops_and_branching_recursion() {
        let content = concat!(
            "fn fib(n: u64) -> u64 { if n < 2 { return n; } fib(n - 1) + fib(n - 2) }\n",
            "fn tree(n: u64) -> u64 { if n < 2 { return n; } tree(n - 1) + tree(n - 2) }\n",
            "fn cube(v: &[u32]) { for a in v { for b in v { for c in v { let _ = (a, b, c); } } } }\n",
        );
        let dir = temp_file(content);
        let ctx = Context::new(dir.path().to_path_buf());
        let config = ComplexityConfig {
            max_loop_nesting: Some(2),
            deny_branching_recursion: Some(true),
            allow_branching_recursion: vec!["test.rs::tree".to_string()],
            ..ComplexityConfig::default()
        };
        let output = ComplexityCollector::with_config(config)
            .collect(&ctx)
            .unwrap();
        let details: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();

        assert_eq!(details["maxLoopNesting"], 3);
        let found: Vec<(&str, &str, u64)> = details["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| {
                (
                    v["function"].as_str().unwrap(),
                    v["ruleId"].as_str().unwrap(),
                    v["actual"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            found,
            [
                ("fib", "complexity:branching-recursion", 2),
                ("cube", "complexity:max-loop-nesting", 3),
            ]
        );
        assert_eq!(output.status, crate::schema::CollectorStatus::Fail);

        // Without the rules switched on, the same source reports nothing.
        let quiet = ComplexityCollector::new().collect(&ctx).unwrap();
        assert_eq!(quiet.status, crate::schema::CollectorStatus::Pass);
    }

    #[test]
    fn test_no_config_no_violations() {
        let content = "fn f() { if true { for i in 0..10 { if i > 5 { println!(\"{i}\"); } } } }";
        let output = run_on_content(content);
        let details: serde_json::Value = serde_json::from_str(&output.stdout).unwrap();

        assert_eq!(details["functions"], 1);
        assert_eq!(details["violations"].as_array().unwrap().len(), 0);
        assert_eq!(output.status, crate::schema::CollectorStatus::Pass);
    }

    #[test]
    fn test_collector_name() {
        assert_eq!(ComplexityCollector::new().name(), "complexity");
    }

    #[test]
    fn test_collector_available() {
        assert!(ComplexityCollector::new().is_available());
    }
}

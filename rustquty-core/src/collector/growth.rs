//! Growth heuristics for the complexity collector: how deep loops nest, and whether a function's
//! recursion branches on a counter that shrinks by a constant, which grows exponentially.
//!
//! Both read the syntax tree only. They point at suspects; they do not prove a running time.

use syn::punctuated::Punctuated;
use syn::visit::Visit;
use syn::{BinOp, Block, Expr, Stmt, Token};

/// Deepest nesting of `for`, `while` and `loop` in a function body. Closures count as part of
/// the function; nested `fn` items do not.
pub(super) fn max_loop_nesting(block: &Block) -> u32 {
    let mut walker = LoopDepth::default();
    walker.visit_block(block);
    walker.max
}

#[derive(Default)]
struct LoopDepth {
    depth: u32,
    max: u32,
}

impl LoopDepth {
    fn nested(&mut self, visit: impl FnOnce(&mut Self)) {
        self.depth += 1;
        self.max = self.max.max(self.depth);
        visit(self);
        self.depth -= 1;
    }
}

impl<'ast> Visit<'ast> for LoopDepth {
    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        self.visit_expr(&node.expr);
        self.nested(|walker| walker.visit_block(&node.body));
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
        self.nested(|walker| syn::visit::visit_expr_while(walker, node));
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
        self.nested(|walker| syn::visit::visit_expr_loop(walker, node));
    }

    fn visit_item(&mut self, _item: &'ast syn::Item) {}
}

/// How many times `name` can call itself in one invocation with an argument that shrinks by a
/// constant (`n - 1`, `i + 1`, `&s[1..]`), on the worst path through `block`.
///
/// Two or more means the call tree doubles at every level, as in naive Fibonacci or subset
/// enumeration. Branches that exclude each other count once, a call inside a loop counts twice,
/// and recursion over halves (`n / 2`, `&v[..mid]`) or child nodes is not counted. A function
/// that writes to a map or set is taken to be memoized and is not reported.
pub(super) fn branching_recursion(name: &str, block: &Block) -> Option<u32> {
    let calls = Counter { name }.stmts(&block.stmts, 0);
    (calls >= 2 && !writes_to_a_cache(block)).then_some(calls)
}

#[derive(Clone, Copy)]
struct Counter<'a> {
    name: &'a str,
}

impl Counter<'_> {
    /// Worst-case self-calls of `stmts` followed by code that makes `rest` more.
    fn stmts(self, stmts: &[Stmt], mut rest: u32) -> u32 {
        for stmt in stmts.iter().rev() {
            let own = |walker: &mut ChildWalker<'_>| walker.visit_stmt(stmt);
            rest = match stmt {
                Stmt::Expr(expr, _) => self.branch(expr, rest),
                Stmt::Macro(node) if is_diverging_macro(&node.mac) => self.children(own),
                _ => self.children(own).saturating_add(rest),
            };
        }
        rest
    }

    /// Like `expr`, but a branch that returns does not go on to run `rest`.
    fn branch(self, expr: &Expr, rest: u32) -> u32 {
        match expr {
            Expr::If(node) => {
                let then = self.stmts(&node.then_branch.stmts, rest);
                let otherwise = match &node.else_branch {
                    Some((_, branch)) => self.branch(branch, rest),
                    None => rest,
                };
                self.expr(&node.cond).saturating_add(then.max(otherwise))
            }
            Expr::Match(node) => {
                let arms = node.arms.iter().map(|arm| {
                    let guard = arm.guard.as_ref().map_or(0, |(_, guard)| self.expr(guard));
                    guard.saturating_add(self.branch(&arm.body, rest))
                });
                self.expr(&node.expr)
                    .saturating_add(arms.max().unwrap_or(rest))
            }
            Expr::Block(node) => self.stmts(&node.block.stmts, rest),
            other if diverges(other) => self.expr(other),
            other => self.expr(other).saturating_add(rest),
        }
    }

    fn expr(self, expr: &Expr) -> u32 {
        match expr {
            Expr::If(_) | Expr::Match(_) | Expr::Block(_) => self.branch(expr, 0),
            Expr::ForLoop(node) => self
                .expr(&node.expr)
                .saturating_add(self.stmts(&node.body.stmts, 0).saturating_mul(2)),
            Expr::While(node) => self
                .expr(&node.cond)
                .saturating_add(self.stmts(&node.body.stmts, 0))
                .saturating_mul(2),
            Expr::Loop(node) => self.stmts(&node.body.stmts, 0).saturating_mul(2),
            Expr::Call(node) => {
                let own = u32::from(self.is_self_call(node) && node.args.iter().any(shrinks));
                own.saturating_add(
                    self.children(|walker| syn::visit::visit_expr_call(walker, node)),
                )
            }
            Expr::MethodCall(node) => {
                let own = u32::from(self.is_self_method(node) && node.args.iter().any(shrinks));
                let inner =
                    self.children(|walker| syn::visit::visit_expr_method_call(walker, node));
                own.saturating_add(inner)
            }
            other => self.children(|walker| syn::visit::visit_expr(walker, other)),
        }
    }

    /// Sum over the direct children of a node, each counted with `expr`.
    fn children(self, visit: impl FnOnce(&mut ChildWalker<'_>)) -> u32 {
        let mut walker = ChildWalker {
            counter: self,
            total: 0,
        };
        visit(&mut walker);
        walker.total
    }

    fn is_self_call(self, call: &syn::ExprCall) -> bool {
        let Expr::Path(path) = &*call.func else {
            return false;
        };
        let segments = &path.path.segments;
        let named = segments.last().is_some_and(|last| last.ident == self.name);
        let own_scope = segments.len() == 1
            || (segments.len() == 2
                && (segments[0].ident == "Self" || segments[0].ident == "self"));
        path.qself.is_none() && named && own_scope
    }

    fn is_self_method(self, call: &syn::ExprMethodCall) -> bool {
        call.method == self.name
            && matches!(&*call.receiver, Expr::Path(path) if path.path.is_ident("self"))
    }
}

struct ChildWalker<'a> {
    counter: Counter<'a>,
    total: u32,
}

impl<'ast> Visit<'ast> for ChildWalker<'_> {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        self.total = self.total.saturating_add(self.counter.expr(expr));
    }

    fn visit_block(&mut self, block: &'ast Block) {
        self.total = self
            .total
            .saturating_add(self.counter.stmts(&block.stmts, 0));
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        // `println!("{}", fib(n - 1))`: most macros take a comma-separated expression list.
        if let Ok(args) = mac.parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated) {
            for arg in &args {
                self.visit_expr(arg);
            }
        }
    }

    fn visit_item(&mut self, _item: &'ast syn::Item) {}
}

/// An argument one constant step away from the previous call: `n - 1`, `i + 1`, `&s[1..]`.
fn shrinks(arg: &Expr) -> bool {
    match arg {
        Expr::Binary(node) => matches!(node.op, BinOp::Add(_) | BinOp::Sub(_)),
        Expr::Reference(node) => shrinks(&node.expr),
        Expr::Paren(node) => shrinks(&node.expr),
        Expr::Cast(node) => shrinks(&node.expr),
        Expr::Index(node) => match &*node.index {
            Expr::Range(range) => {
                let start = range.start.as_deref().is_some_and(|start| {
                    is_nonzero_literal(start)
                        || matches!(start, Expr::Binary(b) if matches!(b.op, BinOp::Add(_)))
                });
                let end = range.end.as_deref().is_some_and(
                    |end| matches!(end, Expr::Binary(b) if matches!(b.op, BinOp::Sub(_))),
                );
                start || end
            }
            _ => false,
        },
        Expr::MethodCall(node) => {
            let method = node.method.to_string();
            ["saturating", "wrapping", "checked"]
                .iter()
                .any(|kind| method == format!("{kind}_sub") || method == format!("{kind}_add"))
        }
        _ => false,
    }
}

fn is_nonzero_literal(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Lit(syn::ExprLit { lit: syn::Lit::Int(int), .. }) if int.base10_digits() != "0"
    )
}

fn diverges(expr: &Expr) -> bool {
    match expr {
        Expr::Return(_) | Expr::Break(_) | Expr::Continue(_) => true,
        Expr::Macro(node) => is_diverging_macro(&node.mac),
        _ => false,
    }
}

fn is_diverging_macro(mac: &syn::Macro) -> bool {
    ["panic", "unreachable", "todo", "unimplemented", "bail"]
        .iter()
        .any(|name| mac.path.is_ident(name))
}

/// A body that inserts into a collection is taken to be caching results or marking visits.
fn writes_to_a_cache(block: &Block) -> bool {
    struct Writes(bool);
    impl<'ast> Visit<'ast> for Writes {
        fn visit_expr_method_call(&mut self, node: &'ast syn::ExprMethodCall) {
            let method = node.method.to_string();
            self.0 |= matches!(method.as_str(), "insert" | "entry" | "or_insert_with");
            syn::visit::visit_expr_method_call(self, node);
        }
    }
    let mut writes = Writes(false);
    writes.visit_block(block);
    writes.0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(source: &str) -> (String, Block) {
        let function: syn::ItemFn = syn::parse_str(source).unwrap();
        (function.sig.ident.to_string(), *function.block)
    }

    fn branching(source: &str) -> Option<u32> {
        let (name, block) = body(source);
        branching_recursion(&name, &block)
    }

    #[test]
    fn naive_fibonacci_and_subset_enumeration_branch() {
        assert_eq!(
            branching("fn fib(n: u64) -> u64 { if n < 2 { return n; } fib(n - 1) + fib(n - 2) }"),
            Some(2)
        );
        assert_eq!(
            branching(concat!(
                "fn pick(items: &[u32], i: usize, sum: u32) -> bool {\n",
                "    if i == items.len() { return sum == 0; }\n",
                "    pick(items, i + 1, sum) || pick(items, i + 1, sum - items[i])\n",
                "}\n"
            )),
            Some(2)
        );
        assert_eq!(
            branching(concat!(
                "fn lcs(a: &[u8], b: &[u8]) -> usize {\n",
                "    match (a.first(), b.first()) {\n",
                "        (Some(x), Some(y)) if x == y => 1 + lcs(&a[1..], &b[1..]),\n",
                "        (Some(_), Some(_)) => lcs(&a[1..], b).max(lcs(a, &b[1..])),\n",
                "        _ => 0,\n",
                "    }\n",
                "}\n"
            )),
            Some(2)
        );
    }

    #[test]
    fn calls_in_loops_closures_macros_and_methods_are_counted() {
        assert_eq!(
            branching("fn perms(k: usize, n: usize) { for i in k..n { perms(k + 1, n); } }"),
            Some(2)
        );
        assert_eq!(
            branching(
                "fn ways(n: u32) -> u32 { (1..3).map(|step| ways(n - step)).sum::<u32>() + ways(n - 1) }"
            ),
            Some(2)
        );
        assert_eq!(
            branching("fn show(n: u32) { println!(\"{} {}\", show(n - 1), show(n - 2)); }"),
            Some(2)
        );
        let (_, block) =
            body("fn walk(&self, n: u32) -> u32 { self.walk(n - 1) + Self::walk(self, n - 2) }");
        assert_eq!(branching_recursion("walk", &block), Some(2));
    }

    #[test]
    fn exclusive_branches_and_early_returns_count_once() {
        assert_eq!(
            branching(
                "fn step(n: i64) -> i64 { if n % 2 == 0 { step(n - 2) } else { step(n - 1) } }"
            ),
            None
        );
        assert_eq!(
            branching("fn down(n: u32) -> u32 { if n > 10 { return down(n - 10); } down(n - 1) }"),
            None
        );
        assert_eq!(
            branching(concat!(
                "fn pick(n: u32) -> u32 {\n",
                "    match n { 0 => 0, 1 => return pick(n + 1), _ => {} }\n",
                "    if n == 5 { panic!(\"five\") } else if n == 6 { return pick(n - 2); }\n",
                "    pick(n - 1)\n",
                "}\n"
            )),
            None
        );
    }

    #[test]
    fn divide_and_conquer_tree_walks_and_memoized_recursion_are_not_reported() {
        assert_eq!(
            branching(
                "fn sort(v: &mut [u32]) { let mid = v.len() / 2; sort(&mut v[..mid]); sort(&mut v[mid..]); }"
            ),
            None
        );
        assert_eq!(
            branching("fn pow(b: u64, e: u64) -> u64 { pow(b, e / 2) * pow(b, e / 2) }"),
            None
        );
        assert_eq!(
            branching(
                "fn depth(node: &Node) -> u32 { 1 + depth(&node.left).max(depth(&node.right)) }"
            ),
            None
        );
        assert_eq!(
            branching(
                "fn range(v: &[u32], lo: usize, hi: usize) \
                 { range(v, lo, mid(lo, hi)); range(v, mid(lo, hi) + 1, hi); }"
            ),
            None
        );
        assert_eq!(
            branching(concat!(
                "fn fib(n: u64, memo: &mut HashMap<u64, u64>) -> u64 {\n",
                "    if let Some(v) = memo.get(&n) { return *v; }\n",
                "    let r = fib(n - 1, memo) + fib(n - 2, memo);\n",
                "    memo.insert(n, r);\n    r\n}\n"
            )),
            None
        );
        assert_eq!(
            branching(
                "fn other(n: u32) -> u32 { helper(n - 1) + helper(n - 2) + module::other(n - 1) }"
            ),
            None
        );
    }

    #[test]
    fn loop_nesting_counts_loops_only_and_skips_nested_items() {
        let depth = |source: &str| max_loop_nesting(&body(source).1);
        assert_eq!(depth("fn f() { if true { let x = 1; } }"), 0);
        assert_eq!(depth("fn f() { for i in 0..3 {} while true {} }"), 1);
        assert_eq!(
            depth(
                "fn f(m: &[Vec<u32>]) { for row in m { for x in row { loop { if *x > 1 { break; } } } } }"
            ),
            3
        );
        assert_eq!(
            depth("fn f(v: &[u32]) { for a in v { v.iter().for_each(|b| { while a < b {} }); } }"),
            2
        );
        assert_eq!(
            depth("fn f() { for i in 0..3 { fn inner() { for j in 0..3 { for k in 0..3 {} } } } }"),
            1
        );
    }
}

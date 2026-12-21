//! Per-test timing, read from what the test runner prints.

use crate::schema::TestTiming;
use std::collections::BTreeMap;

const SLOWEST_LISTED: usize = 10;

/// Timing of every test the output mentions, slowest first.
///
/// cargo-nextest prints one status line per test. libtest prints no timing on stable Rust, only
/// a notice for a test that has run for over 60 seconds.
pub(super) fn parse_timings(output: &str) -> Vec<TestTiming> {
    let mut tests: BTreeMap<String, TestTiming> = BTreeMap::new();
    for line in output.lines() {
        let line = strip_ansi(line);
        let Some(event) = nextest_event(&line).or_else(|| libtest_event(&line)) else {
            continue;
        };
        let finished = tests
            .get(&event.name)
            .is_some_and(|known| known.status != "running");
        match event.seconds {
            // A final status line. nextest repeats failures after its summary, unchanged.
            Some(seconds) if event.status != "running" => {
                tests.insert(event.name.clone(), event.timing(seconds));
            }
            // A progress line: the test is still going, with a lower bound on its time.
            Some(seconds) if !finished => {
                let known = tests.get(&event.name).map_or(0.0, |known| known.seconds);
                tests.insert(event.name.clone(), event.timing(seconds.max(known)));
            }
            Some(_) => {}
            // libtest reports the end of a test without a time.
            None => {
                if let Some(known) = tests.get_mut(&event.name) {
                    known.status = event.status;
                }
            }
        }
    }
    let mut timings: Vec<TestTiming> = tests.into_values().collect();
    timings.sort_by(|a, b| b.seconds.total_cmp(&a.seconds).then(a.name.cmp(&b.name)));
    timings
}

/// Tests that broke the time budget: over `max_seconds`, stopped by the runner's own timeout, or
/// still running when the whole run was stopped.
pub(super) fn over_budget(
    timings: &[TestTiming],
    max_seconds: Option<u64>,
    run_timed_out: bool,
) -> Vec<TestTiming> {
    timings
        .iter()
        .filter(|timing| {
            let interrupted = matches!(timing.status.as_str(), "running" | "sigterm" | "sigkill");
            timing.status == "timeout"
                || (run_timed_out && interrupted)
                || max_seconds.is_some_and(|max| timing.seconds > max as f64)
        })
        .cloned()
        .collect()
}

/// Tests libtest had not reported as finished when a `cargo test` run was stopped.
///
/// libtest prints a test only when it ends, so the names come from a `-- --list` of the same
/// binaries: `run_stdout` tells which binary was running and what it finished, `list_stdout`
/// what that binary contains. Tests still queued behind the stuck ones are included.
pub(super) fn unfinished_libtest(
    run_stdout: &str,
    list_stdout: &str,
    seconds: f64,
) -> Vec<TestTiming> {
    let is_header = |line: &str| {
        line.starts_with("running ") && (line.ends_with(" tests") || line.ends_with(" test"))
    };
    let lines: Vec<&str> = run_stdout.lines().map(str::trim).collect();
    let Some(start) = lines.iter().rposition(|line| is_header(line)) else {
        return Vec::new();
    };
    let block = &lines[start + 1..];
    if block.iter().any(|line| line.starts_with("test result:")) {
        return Vec::new();
    }
    let finished: Vec<&str> = block
        .iter()
        .filter_map(|line| line.strip_prefix("test ")?.split_once(" ... "))
        .map(|(name, _)| name)
        .collect();
    let binary = lines[..start].iter().filter(|line| is_header(line)).count();

    // The listing ends each binary with a line like `12 tests, 0 benchmarks`.
    let mut listed: Vec<Vec<&str>> = vec![Vec::new()];
    for line in list_stdout.lines().map(str::trim) {
        if let Some(name) = line.strip_suffix(": test") {
            listed.last_mut().expect("starts with one block").push(name);
        } else if line.ends_with(" benchmarks") || line.ends_with(" benchmark") {
            listed.push(Vec::new());
        }
    }
    listed
        .get(binary)
        .into_iter()
        .flatten()
        .filter(|name| !finished.contains(name))
        .map(|name| TestTiming {
            name: name.to_string(),
            seconds,
            status: "running".to_string(),
        })
        .collect()
}

pub(super) fn slowest(timings: &[TestTiming]) -> Vec<TestTiming> {
    timings.iter().take(SLOWEST_LISTED).cloned().collect()
}

struct Event {
    name: String,
    status: String,
    seconds: Option<f64>,
}

impl Event {
    fn timing(&self, seconds: f64) -> TestTiming {
        TestTiming {
            name: self.name.clone(),
            seconds,
            status: self.status.clone(),
        }
    }
}

/// `        PASS [   0.005s] my-crate::bin tests::name`, with `>` before the time while the
/// test is still running, and on newer versions a `(3/42)` counter before the name.
fn nextest_event(line: &str) -> Option<Event> {
    let (status, rest) = line.trim().split_once(char::is_whitespace)?;
    if status.len() < 3 || !status.chars().all(|c| c.is_ascii_uppercase() || c == '-') {
        return None;
    }
    let (time, name) = rest.trim_start().strip_prefix('[')?.split_once(']')?;
    let running = time.contains('>');
    let seconds: f64 = time
        .trim_matches(|c: char| c == '>' || c.is_whitespace())
        .strip_suffix('s')?
        .parse()
        .ok()?;
    let mut name = name.trim();
    if name.starts_with('(')
        && let Some((_, after)) = name.split_once(')')
    {
        name = after.trim();
    }
    if name.is_empty() {
        return None;
    }
    let status = if running { "running" } else { status };
    Some(Event {
        name: name.to_string(),
        status: status.to_ascii_lowercase(),
        seconds: Some(seconds),
    })
}

/// `test a::b has been running for over 60 seconds`, then `test a::b ... ok` when it ends.
fn libtest_event(line: &str) -> Option<Event> {
    let rest = line.trim().strip_prefix("test ")?;
    if let Some((name, after)) = rest.split_once(" has been running for over ") {
        let seconds = after.split_whitespace().next()?.parse().ok()?;
        return Some(Event {
            name: name.to_string(),
            status: "running".to_string(),
            seconds: Some(seconds),
        });
    }
    let (name, outcome) = rest.split_once(" ... ")?;
    let status = match outcome.trim() {
        "ok" => "pass",
        "FAILED" => "fail",
        _ => return None,
    };
    Some(Event {
        name: name.to_string(),
        status: status.to_string(),
        seconds: None,
    })
}

/// Drop terminal colour sequences, which a runner emits when `CARGO_TERM_COLOR=always` is set.
pub(super) fn strip_ansi(line: &str) -> String {
    let mut plain = String::with_capacity(line.len());
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            plain.push(c);
        } else if chars.next() == Some('[') {
            // Parameters end at the first letter.
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summary(timings: &[TestTiming]) -> Vec<(&str, f64, &str)> {
        timings
            .iter()
            .map(|t| (t.name.as_str(), t.seconds, t.status.as_str()))
            .collect()
    }

    const NEXTEST: &str = concat!(
        "    Starting 4 tests across 2 binaries (19 skipped)\n",
        "        PASS [   0.005s] shop::basic tests::quick\n",
        "        \u{1b}[32;1mPASS\u{1b}[0m [   1.250s] (2/4) shop::basic tests::medium\n",
        "        SLOW [>  1.000s] shop::basic tests::stuck\n",
        "        SLOW [>  1.000s] shop::basic tests::hung\n",
        " TERMINATING [>  2.000s] shop::basic tests::stuck\n",
        "     TIMEOUT [   2.001s] shop::basic tests::stuck\n",
        "────────────\n",
        "     Summary [   2.002s] 4 tests run: 2 passed, 1 timed out, 19 skipped\n",
        "     TIMEOUT [   2.001s] shop::basic tests::stuck\n",
    );

    #[test]
    fn reads_nextest_status_lines_with_colours_counters_and_progress() {
        let timings = parse_timings(NEXTEST);
        assert_eq!(
            summary(&timings),
            [
                ("shop::basic tests::stuck", 2.001, "timeout"),
                ("shop::basic tests::medium", 1.25, "pass"),
                ("shop::basic tests::hung", 1.0, "running"),
                ("shop::basic tests::quick", 0.005, "pass"),
            ]
        );
    }

    #[test]
    fn budget_flags_timeouts_slow_tests_and_tests_cut_off_by_the_run_limit() {
        let timings = parse_timings(NEXTEST);
        let names = |found: Vec<TestTiming>| -> Vec<String> {
            found.into_iter().map(|timing| timing.name).collect()
        };
        assert_eq!(
            names(over_budget(&timings, None, false)),
            ["shop::basic tests::stuck"]
        );
        assert_eq!(
            names(over_budget(&timings, Some(1), false)),
            ["shop::basic tests::stuck", "shop::basic tests::medium"]
        );
        assert_eq!(
            names(over_budget(&timings, None, true)),
            ["shop::basic tests::stuck", "shop::basic tests::hung"]
        );
        assert_eq!(slowest(&timings).len(), 4);
    }

    #[test]
    fn reads_the_libtest_slow_notice_and_how_the_test_ended() {
        let timings = parse_timings(concat!(
            "running 3 tests\n",
            "test fast ... ok\n",
            "test solver::explodes has been running for over 60 seconds\n",
            "test solver::slow_but_ends has been running for over 60 seconds\n",
            "test solver::slow_but_ends ... ok\n",
            "test result: ok. 2 passed; 0 failed\n",
        ));
        assert_eq!(
            summary(&timings),
            [
                ("solver::explodes", 60.0, "running"),
                ("solver::slow_but_ends", 60.0, "pass"),
            ]
        );
        assert_eq!(over_budget(&timings, Some(30), true).len(), 2);
        assert_eq!(over_budget(&timings, Some(120), true).len(), 1);
    }

    #[test]
    fn names_the_tests_a_stopped_cargo_test_run_never_finished() {
        let run = concat!(
            "\nrunning 1 test\ntest unit::fine ... ok\n\n",
            "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n\n",
            "\nrunning 4 tests\ntest api::quick ... ok\ntest api::broken ... FAILED\n",
        );
        let list = concat!(
            "unit::fine: test\n\n1 test, 0 benchmarks\n",
            "api::quick: test\napi::broken: test\napi::explodes: test\napi::queued: test\n\n",
            "4 tests, 0 benchmarks\n",
            "later::never_started: test\n\n1 test, 0 benchmarks\n",
        );
        let unfinished = unfinished_libtest(run, list, 12.5);
        assert_eq!(
            summary(&unfinished),
            [
                ("api::explodes", 12.5, "running"),
                ("api::queued", 12.5, "running"),
            ]
        );
        assert_eq!(over_budget(&unfinished, None, true).len(), 2);

        // A run that ended its last binary, or never started one, has nothing unfinished.
        let complete = format!("{run}test result: FAILED. 1 passed; 1 failed\n");
        assert!(unfinished_libtest(&complete, list, 1.0).is_empty());
        assert!(unfinished_libtest("   Compiling shop v0.1.0\n", list, 1.0).is_empty());
    }

    #[test]
    fn ordinary_output_is_not_mistaken_for_a_status_line() {
        let timings = parse_timings(concat!(
            "   Compiling shop v0.1.0\n",
            "ERROR [not a time] something\n",
            "WARN [1.5s]\n",
            "TRY 2 FAIL [   0.100s] shop::basic tests::flaky\n",
            "test result: FAILED. 1 passed; 1 failed\n",
        ));
        assert!(timings.is_empty());
    }
}

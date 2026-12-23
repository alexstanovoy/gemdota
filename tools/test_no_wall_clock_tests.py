#!/usr/bin/env python3
"""Checks of what `no_wall_clock_tests.py` finds, and that this repository has nothing it refuses."""
import json
from pathlib import Path
import re
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import no_wall_clock_tests as scanner

REASON = "Its result holds on any machine because nothing it asserts is a time."


def rust(body: str, file: str = "crates/one/tests/net.rs", **others: str) -> list[scanner.Finding]:
    sources = {Path(file): body} | {Path(f"crates/one/tests/{name}.rs"): text for name, text in others.items()}
    return scanner.RustTests(sources).findings()


def rules(findings: list[scanner.Finding]) -> list[str]:
    return [finding.rule for finding in findings]


def python(body: str) -> list[scanner.Finding]:
    return sorted(scanner.PythonTests(Path("tools/test_x.py"), body).found)


class RustRules(unittest.TestCase):
    def test_a_thread_that_sleeps_is_refused_however_it_is_spelled(self):
        for body in (
            "fn t() { std::thread::sleep(TICK); }",
            "fn t() { thread::sleep(Duration::from_millis(5)); }",
            "use std::thread::{self, sleep};\nfn t() { sleep(TICK); }",
            "use std::thread::sleep as rest;\nfn t() { rest(TICK); }",
            "use std::thread as threads;\nfn t() { threads::sleep(TICK); }",
        ):
            self.assertEqual(rules(rust(body)), ["sleep"], body)

    def test_a_wait_is_bounded_by_the_hang_guard_alone(self):
        self.assertEqual(rules(rust("fn t() { rx.recv_timeout(Duration::from_secs(300)); }")), ["bounded-wait"])
        self.assertEqual(rules(rust("fn t() { stream.set_read_timeout(Some(Duration::from_secs(5))); }")), ["bounded-wait"])
        self.assertEqual(rust("fn t() { rx.recv_timeout(gemdota2_scratch::hang_guard()); }"), [])
        self.assertEqual(rust("fn t() { stream.set_read_timeout(None); }"), [])

    def test_a_constant_is_the_hang_guard_when_its_definition_is(self):
        guard = "pub const IO_GUARD: Duration = gemdota2_scratch::hang_guard();"
        use = "const WAIT: Duration = crate::common::IO_GUARD;\nfn t() { stream.set_read_timeout(Some(WAIT)); }"
        self.assertEqual(rust(use, common=guard), [])
        self.assertEqual(rules(rust(use, common="pub const IO_GUARD: Duration = Duration::from_secs(300);")), ["bounded-wait"])
        self.assertEqual(rules(rust(use)), ["bounded-wait"], "a definition that is not found is no guard")

    def test_a_name_with_two_meanings_in_a_crate_is_no_guard(self):
        found = rust(
            "fn t() { rx.recv_timeout(WAIT); }",
            a="const WAIT: Duration = hang_guard();",
            b="const WAIT: Duration = Duration::from_millis(1);",
        )
        self.assertEqual(rules(found), ["bounded-wait"])

    def test_time_is_neither_read_nor_compared(self):
        for clock in ("use std::time::Instant;", "use std::{\n    fs,\n    time::{Duration, Instant},\n};"):
            body = clock + "fn t() { let began = Instant::now(); work(); assert!(began.elapsed() < LIMIT); }"
            self.assertEqual(rules(rust(body)), ["clock-read", "elapsed"], clock)
        self.assertEqual(rules(rust("fn t() { let began = std::time::SystemTime::now(); }")), ["clock-read"])

    def test_a_deadline_of_one_hang_guard_may_be_polled(self):
        body = "use std::time::Instant;\nconst GUARD: Duration = hang_guard();\nfn t() { let deadline = Instant::now() + %s; while Instant::now() < deadline { poll(); } }"
        self.assertEqual(rust(body % "GUARD"), [])
        self.assertEqual(rules(rust(body % "SHORT")), ["clock-read", "clock-read"], "neither the deadline nor the look at it")

    def test_a_simulated_clock_may_be_compared(self):
        self.assertEqual(rust("use gemdota2_engine::api::Instant;\nfn t() { assert!(game.elapsed() < LIMIT); Instant::now(); }"), [])

    def test_only_test_code_is_judged(self):
        product = "fn run() { thread::sleep(TICK); }\n"
        self.assertEqual(rust(product, "crates/one/src/lib.rs"), [])
        self.assertEqual(rules(rust(product, "crates/one/src/net/tests.rs")), ["sleep"])
        self.assertEqual(rules(rust(product, "crates/one/src/transport_tests.rs")), ["sleep"])
        self.assertEqual(rules(rust(product, "crates/gemdota2_testkit/src/server.rs")), ["sleep"])
        marked = product + "#[cfg(test)]\nmod checks { fn t() { thread::sleep(TICK); } }\n" + product
        self.assertEqual([found.line for found in rust(marked, "crates/one/src/lib.rs")], [3])
        self.assertEqual(rust("#[cfg(not(test))]\n" + product, "crates/one/src/lib.rs"), [])
        self.assertEqual(rules(rust("#[cfg(any(test, feature = \"test-support\"))]\n" + product, "crates/one/src/lib.rs")), ["sleep"])

    def test_an_attribute_within_a_file_or_a_module_marks_all_of_it(self):
        inner = "%s\n//! What it checks.\nuse super::*;\nfn wait() { thread::sleep(TICK); }"
        self.assertEqual(rules(rust(inner % "#![cfg(test)]", "crates/one/src/checks.rs")), ["sleep"])
        self.assertEqual(rust(inner % "#![cfg(not(test))]", "crates/one/src/checks.rs"), [])
        body = "fn run() { thread::sleep(TICK); }\nmod checks {\n    #![cfg(test)]\n    fn wait() { thread::sleep(TICK); }\n}\nfn go() { thread::sleep(TICK); }"
        self.assertEqual([found.line for found in rust(body, "crates/one/src/lib.rs")], [4])

    def test_a_test_of_another_runtime_is_a_test(self):
        self.assertEqual(rules(rust("#[tokio::test]\nasync fn t() { thread::sleep(TICK); }", "crates/one/src/lib.rs")), ["sleep"])

    def test_two_on_one_line_are_two(self):
        self.assertEqual(rules(rust("fn t() { thread::sleep(TICK); thread::sleep(TICK); }")), ["sleep", "sleep"])

    def test_an_attribute_on_a_field_marks_the_field_alone(self):
        body = "struct S { #[cfg(test)] held: Option<(A, B)>, }\nfn run() { thread::sleep(TICK); }"
        self.assertEqual(rust(body, "crates/one/src/lib.rs"), [])

    def test_comments_strings_and_definitions_are_not_calls(self):
        body = '''
// thread::sleep(TICK);
fn t() { let told = "thread::sleep(TICK)"; }
impl Peer { fn recv_timeout(&mut self, wait: Duration) -> Option<Msg> { None } }
'''
        self.assertEqual(rust(body), [])


class PythonRules(unittest.TestCase):
    def test_a_sleep_and_a_measured_time_are_refused(self):
        self.assertEqual(rules(python("import time\ndef test_a():\n    time.sleep(0.1)\n")), ["sleep"])
        self.assertEqual(rules(python("from time import sleep\ndef test_a():\n    sleep(0.1)\n")), ["sleep"])
        self.assertEqual(rules(python("from time import sleep as rest\ndef test_a():\n    rest(0.1)\n")), ["sleep"])
        self.assertEqual(rules(python("import time as clock\ndef test_a():\n    clock.sleep(0.1)\n")), ["sleep"])
        self.assertEqual(python("def sleep(): pass\ndef test_a():\n    sleep()\n"), [])
        measured = "import time\ndef test_a():\n    began = time.monotonic()\n    assert time.monotonic() - began < 1\n"
        self.assertEqual(rules(python(measured)), ["clock-read", "clock-read"])

    def test_a_timeout_is_zero_or_ten_minutes_and_more(self):
        call = "import subprocess\ndef test_a():\n    subprocess.run(['x'], timeout=%s)\n"
        self.assertEqual(rules(python(call % "300")), ["short-timeout"])
        self.assertEqual(rules(python(call % "0.5")), ["short-timeout"])
        for limit in ("0", "600", "1800", "None"):
            self.assertEqual(python(call % limit), [], limit)

    def test_a_timeout_counts_without_its_name_too(self):
        calls = ("select.select([a], [], [], %s)", "event.wait(%s)", "condition.wait_for(ready, %s)", "thread.join(%s)", "process.wait(%s)",
                 "process.communicate(None, %s)", "lock.acquire(True, %s)", "future.result(%s)", "socket.settimeout(%s)")
        for call in calls:
            self.assertEqual(rules(python(call % "5")), ["short-timeout"], call)
            for limit in ("0", "600", "None", "GUARD"):
                self.assertEqual(python("GUARD = 1800\n" + call % limit), [], call)
        self.assertEqual(rules(python("from select import select\nselect([a], [], [], 5)")), ["short-timeout"])
        self.assertEqual(python("', '.join(names)\nprocess.wait()\nevent.wait(*limits)"), [])

    def test_a_timeout_that_is_worked_out_counts_by_its_value(self):
        self.assertEqual(rules(python("HALF = 2.5\nrun(timeout=2 + 3)\nrun(timeout=HALF * 2)\nevent.wait(600 / 2)")), ["short-timeout"] * 3)
        self.assertEqual(python("MINUTE = 60\nGUARD = 10 * MINUTE\nrun(timeout=GUARD)\nrun(timeout=5 / 0)\nrun(timeout=2 + unknown)"), [])

    def test_a_timeout_named_elsewhere_in_the_file_is_followed(self):
        body = "LIMIT = 5\ndef test_a():\n    run(boot_timeout=LIMIT)\n"
        self.assertEqual(rules(python(body)), ["short-timeout"])
        self.assertEqual(python(body.replace("5", "600")), [])

    def test_a_long_deadline_may_be_waited_for(self):
        body = "import time\ndef test_a():\n    deadline = time.monotonic() + %d\n    while time.monotonic() < deadline: poll()\n"
        self.assertEqual(python(body % 600), [])
        self.assertEqual(rules(python(body % 120)), ["clock-read"])


class Ledger(unittest.TestCase):
    found = scanner.Finding("crates/one/tests/net.rs", 7, "t", "sleep", "thread::sleep(TICK);")

    def ledger(self, *escapes: dict, cap: int | None = None) -> dict:
        return {"cap": len(escapes) if cap is None else cap, "escapes": list(escapes)}

    def escape(self, **changes: str | int) -> dict:
        return {"file": self.found.file, "symbol": "t", "rule": "sleep", "reason": REASON} | changes

    def test_a_finding_nothing_excuses_is_told_with_its_place(self):
        self.assertEqual(
            scanner.judge([self.found], self.ledger(), None),
            ["crates/one/tests/net.rs:7: [sleep] in `t`: thread::sleep(TICK);"],
        )

    def test_an_escape_covers_its_file_symbol_and_rule_alone(self):
        self.assertEqual(scanner.judge([self.found], self.ledger(self.escape()), None), [])
        for other in ({"file": "crates/one/tests/other.rs"}, {"symbol": "u"}, {"rule": "elapsed"}):
            problems = scanner.judge([self.found], self.ledger(self.escape(**other)), None)
            self.assertEqual(len(problems), 2, problems)
            self.assertIn("matches nothing", problems[1])

    def test_an_escape_says_why_and_is_listed_once(self):
        self.assertIn("does not say why", scanner.judge([self.found], self.ledger(self.escape(reason="flaky")), None)[0])
        self.assertIn("listed twice", scanner.judge([self.found], self.ledger(self.escape(), self.escape()), None)[0])

    def test_one_more_in_a_function_that_has_an_escape_is_told_with_every_place(self):
        more = scanner.Finding("crates/one/tests/net.rs", 9, "t", "sleep", "sleep(LONG);")
        problems = scanner.judge([self.found, more], self.ledger(self.escape()), None)
        self.assertEqual(problems[:2], [str(self.found), str(more)])
        self.assertIn("excuses 1 of the 2 places above", problems[2])
        self.assertEqual(scanner.judge([self.found, more], self.ledger(self.escape(count=2), cap=2), None), [])
        self.assertIn("matches 1 and not 2: lower its count", scanner.judge([self.found], self.ledger(self.escape(count=2), cap=2), None)[0])

    def test_the_cap_is_the_number_of_escaped_places_and_never_rises(self):
        self.assertIn("the cap is 1 for 2 places", scanner.judge([self.found] * 2, self.ledger(self.escape(count=2)), None)[0])
        self.assertIn("they must be equal", scanner.judge([self.found], self.ledger(self.escape(), cap=2), None)[0])
        self.assertIn("the cap rose from 0 to 1", scanner.judge([self.found], self.ledger(self.escape()), 0)[0])
        self.assertEqual(scanner.judge([self.found], self.ledger(self.escape()), 1), [])
        self.assertEqual(scanner.judge([], self.ledger(), 1), [])


class Repository(unittest.TestCase):
    def test_no_test_of_this_repository_depends_on_the_wall_clock(self):
        findings = scanner.scan(scanner.ROOT, scanner.tracked(scanner.ROOT))
        ledger = json.loads((scanner.ROOT / scanner.ESCAPES).read_text())
        self.assertEqual(scanner.judge(findings, ledger, scanner.main_branch_cap(scanner.ROOT)), [])

    def test_the_hang_guard_is_what_a_busy_machine_never_reaches(self):
        helper = (scanner.ROOT / "crates/gemdota2_scratch/src/lib.rs").read_text()
        guard = re.search(r"pub const fn hang_guard\(\) -> Duration \{\s*Duration::from_secs\((\d+)\)", helper)
        self.assertGreaterEqual(int(guard[1]), scanner.SHORTEST_GUARD_SECONDS)


if __name__ == "__main__":
    unittest.main()

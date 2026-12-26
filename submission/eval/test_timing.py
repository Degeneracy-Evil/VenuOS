"""Replay the embedded LTP log reader without running any guest binaries."""

import html
import re
import subprocess
import unittest
from html.parser import HTMLParser
from pathlib import Path

from timing import logs, report


class RunnerLogTest(unittest.TestCase):
    @staticmethod
    def filter_log(payload):
        root = Path(__file__).resolve().parents[2]
        source = (root / "os/StarryOS/kernel/src/entry.rs").read_text()
        script = re.search(r'const LTP_LOG: &str = r#"(.*?)"#;', source, re.S)[1]
        # The init shell passes this script as a single-quoted argument.
        assert "'" not in script
        return subprocess.run(
            ["awk", "-v", "trailer=@stop", script], input=payload, text=True, capture_output=True
        )

    def test_preserve_results_and_status(self):
        summary = "Summary:\npassed   3\nfailed   1\nbroken   0\nskipped  0\nwarnings 0\n"
        diagnostic = "test.c:4: TFAIL: real failure\n"
        payload = (
            "#### OS COMP TEST GROUP START ltp-glibc ####\n"
            "RUN LTP CASE sample\n"
            "test.c:1: TINFO: setup\n"
            "test.c:2: TPASS: detail\n"
            + "repeated diagnostic\n" * 10000
            + diagnostic
            + summary
            + "FAIL LTP CASE sample : 1\n"
            + "RUN LTP CASE helper\npartial line\nFAIL LTP CASE helper : 143\n"
            + "@stop 17\nunrelated output\n"
        )
        result = self.filter_log(payload)
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertIn(diagnostic + summary + "FAIL LTP CASE sample : 1\n", result.stdout)
        self.assertIn("RUN LTP CASE helper\npartial line\nFAIL LTP CASE helper : 143", result.stdout)
        self.assertIn("@omitted ", result.stdout)
        self.assertNotIn("unrelated output", result.stdout)
        self.assertLess(len(result.stdout), 1500)

    def test_legacy_diagnostics_only_ignore_result_index(self):
        first = "example  %4d  TBROK  :  unexpected signal (pid = 9040).\n"
        different = first.replace("9040", "9041")
        summary = "Summary:\npassed 0\nfailed 0\nbroken 2030\nskipped 0\nwarnings 0\n"
        payload = "RUN LTP CASE example\nexample 0 TINFO  :  setup\nexample 1 TPASS  :  detail\n"
        payload += "".join(first % i for i in range(4, 2030))
        payload += different % 2030 + different % 2031 + summary + "FAIL LTP CASE example : 139\n"
        result = self.filter_log(payload + "@stop 0\n")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            result.stdout,
            "RUN LTP CASE example\n" + first % 4 + "@repeated_errors 2024\n" + first % 2029
            + different % 2030 + different % 2031 + summary + "FAIL LTP CASE example : 139\n",
        )

    def test_repetition_boundaries_and_early_end(self):
        error = "a.c:1: TFAIL: expected 1 got 0\n"
        block = error + "@repeated_errors 1\n" + error
        boundary = "FAIL LTP CASE a : 1\nRUN LTP CASE b\n"
        for trailer, code in [("@stop 137\n", 137), ("", 1)]:
            result = self.filter_log("RUN LTP CASE a\n" + error * 3 + boundary + error * 3 + trailer)
            self.assertEqual(result.returncode, code)
            self.assertEqual(result.stdout, "RUN LTP CASE a\n" + block + boundary + block)

    def test_html_export_preserves_following_cases(self):
        diagnostic = "crash01.c:1: TBROK: rmdir(<abcdef\x18gef) &gt; failed\n"
        following = "FAIL LTP CASE crash01 : 2\nRUN LTP CASE creat09\nFAIL LTP CASE creat09 : 0\n"
        result = self.filter_log("RUN LTP CASE crash01\n" + diagnostic + following + "@stop 0\n")
        self.assertIn("rmdir([lt]abcdef gef) [amp]gt; failed", result.stdout)
        parser = HTMLParser()
        data = []
        parser.handle_data = data.append
        parser.feed("<div>" + result.stdout + "</div>")
        parser.close()
        self.assertIn(following, "".join(data))

    def test_late_phases_survive_budget_and_incomplete_group(self):
        line = "@ltp-late 1 8001 8003 12001 12012 14000\n"
        result = self.filter_log("RUN LTP CASE slow\n" + "verbose\n" * 400 + line + "@stop 137\n")
        group = "@begin glibc ltp_testcode.sh 0.00\n" + result.stdout
        self.assertIn(line, result.stdout)
        self.assertIn("late slow ms start=1 timeout=8001 term=8003 kill=12001 reap=12012 done=14000",
                      list(report(group))[-1])

    def test_recursive_cleanup_keeps_last_summary_and_exit(self):
        summary = "Summary:\npassed   3\nfailed   1\nbroken   {}\nskipped  0\nwarnings 0\n"
        first = "tst_cgroup.c:1039: TBROK: cgroup.subtree_control EBUSY\n"
        retry = "tst_cgroup.c:933: TBROK: cgroup.procs ENOENT\n"
        payload = "RUN LTP CASE example\n" + summary.format(0) + first + "\n" + summary.format(1)
        payload += "".join(retry + "\n" + summary.format(i) for i in range(2, 959))
        payload += "FAIL LTP CASE example : 139\n@stop 0\n"
        result = self.filter_log(payload)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.count("Summary:"), 1)
        self.assertIn(first, result.stdout)
        self.assertEqual(result.stdout.count(retry), 1)
        self.assertIn("@cgroup_cleanup_retries 958\n", result.stdout)
        self.assertIn(summary.format(958) + "FAIL LTP CASE example : 139", result.stdout)
        self.assertLess(len(result.stdout), 512)

    def test_cleanup_hints_on_both_sides(self):
        summary = "Summary:\npassed 0\nfailed 2\nbroken {}\nskipped 0\nwarnings 0\n"
        hint = "HINT: known kernel failures\nLow events: https://example.org/issue\n"
        error = "tst_cgroup.c:1012: TBROK: ENOTEMPTY\n"
        for block in (error + hint, hint + error):
            with self.subTest(block=block):
                payload = "RUN LTP CASE interrupted\n" + summary.format(1)
                payload += "".join(block + summary.format(i) for i in range(2, 301))
                result = self.filter_log(payload + "FAIL LTP CASE interrupted : 137\n@stop 0\n")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(result.stdout.count("Summary:"), 1)
                self.assertEqual(result.stdout.count(block), 1)
                self.assertIn("@cgroup_cleanup_retries 299\n" + summary.format(300), result.stdout)
                self.assertIn("FAIL LTP CASE interrupted : 137", result.stdout)

    def test_independent_summaries_and_interrupted_output(self):
        summary = "Summary:\npassed 1\nfailed 0\nbroken 0\nskipped 0\nwarnings 0\n"
        diagnostic = "tst_cgroup.c:12: TBROK: cleanup failed\n"
        changed = summary.replace("passed 1", "passed 2").replace("broken 0", "broken 1")
        partial = "Summary:\npassed 2\nfailed 0\n"
        result = self.filter_log(
            "RUN LTP CASE multi\n" + summary * 2 + diagnostic + changed
            + diagnostic + partial + "@stop 137\n"
        )
        self.assertEqual(result.returncode, 137, result.stderr)
        self.assertEqual(result.stdout.count(summary), 2)
        self.assertIn(changed + diagnostic + partial, result.stdout)
        self.assertNotIn("@cgroup_cleanup_retries", result.stdout)

    def test_complete_and_partial(self):
        start = (
            "@begin glibc ltp_testcode.sh 12.10\n"
            "RUN LTP CASE sample\nFAIL LTP CASE sample : 143\n"
            "@omitted 310\n@ltp 1 21.40 9.20\n"
        )
        end = "@end glibc ltp_testcode.sh 22.15 137\n"
        page = (
            '<div id="content101">' + html.escape(start + end) + '</div>'
            '<div id="content102">' + html.escape(start) + '...超过1MB的部分被截断...</div>'
        )
        data = dict(logs(page))
        rows = list(report(data["rv"]))
        self.assertIn("elapsed=10.05s rc=137", rows[0])
        self.assertIn("slow_total=9.20s", rows[1])
        self.assertIn("sample end=21.40", rows[2])
        self.assertIn("elapsed=partial", next(report(data["la"])))


if __name__ == "__main__":
    unittest.main()

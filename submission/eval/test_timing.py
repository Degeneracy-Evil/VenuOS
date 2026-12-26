"""Replay the embedded LTP log reader without running any guest binaries."""

import html
import re
import subprocess
import unittest
from pathlib import Path

from timing import logs, report


class RunnerLogTest(unittest.TestCase):
    @staticmethod
    def filter_log(payload):
        root = Path(__file__).resolve().parents[2]
        source = (root / "os/StarryOS/kernel/src/entry.rs").read_text()
        script = re.search(r'const LTP_LOG: &str = r#"(.*?)"#;', source, re.S)[1]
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

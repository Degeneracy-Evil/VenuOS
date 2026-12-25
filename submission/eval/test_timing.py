"""Replay the embedded LTP log reader without running any guest binaries."""

import html
import re
import subprocess
import unittest
from pathlib import Path

from timing import logs, report


class RunnerLogTest(unittest.TestCase):
    def test_preserve_results_and_status(self):
        root = Path(__file__).resolve().parents[2]
        source = (root / "os/StarryOS/kernel/src/entry.rs").read_text()
        script = re.search(r'const LTP_LOG: &str = r#"(.*?)"#;', source, re.S)[1]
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
        result = subprocess.run(
            ["awk", "-v", "trailer=@stop", script], input=payload, text=True, capture_output=True
        )
        self.assertEqual(result.returncode, 17, result.stderr)
        self.assertIn(diagnostic + summary + "FAIL LTP CASE sample : 1\n", result.stdout)
        self.assertIn("RUN LTP CASE helper\npartial line\nFAIL LTP CASE helper : 143", result.stdout)
        self.assertIn("@omitted ", result.stdout)
        self.assertNotIn("unrelated output", result.stdout)
        self.assertLess(len(result.stdout), 1500)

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

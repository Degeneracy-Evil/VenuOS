import tempfile
import unittest
from pathlib import Path

from audit_ltp import audit


START = "#### OS COMP TEST GROUP START ltp-glibc ####\n"
END = "#### OS COMP TEST GROUP END ltp-glibc ####\n"
CASE = "RUN LTP CASE a\n"
EXIT = "FAIL LTP CASE a : 0\n"
SUMMARY = "Summary:\npassed 1\nfailed 0\nbroken 0\nskipped 0\nwarnings 0\n"


class AuditTest(unittest.TestCase):
    def test_summary_optional_or_repeated(self):
        for n in (0, 1, 3):
            counts, errors = audit(START + CASE + SUMMARY * n + EXIT + END)
            self.assertEqual(errors, [])
            self.assertEqual(counts, [("glibc", 1, n, int(n == 0))])

    def test_missing_fields_and_cross_case_exit(self):
        _, errors = audit(START + CASE + "Summary:\npassed 2\n" + EXIT.replace("a :", "b :") + END)
        self.assertTrue(any("incomplete summary" in e for e in errors))
        self.assertTrue(any("exit for b" in e for e in errors))

    def test_group_timeout(self):
        _, errors = audit(START + CASE + END + "@end glibc ltp_testcode.sh 11.02 137\n")
        self.assertTrue(any("missing exit for a (group rc=137)" in e for e in errors))

    def test_truncated(self):
        _, errors = audit(START + CASE + EXIT + CASE + "...超过1MB的部分被截断...")
        self.assertTrue(any("truncated" in e for e in errors))
        self.assertTrue(any("missing END" in e for e in errors))

    def test_html_hides_markers(self):
        _, errors = audit(START + CASE + '<bad attr="\n' + EXIT + '">\n' + END)
        self.assertTrue(any("HTML round trip" in e for e in errors))

    def test_gap_between_complete_records(self):
        with tempfile.TemporaryDirectory() as d:
            (Path(d) / "glibc.lst").write_text("a\nb\nc\n")
            last = CASE.replace(" a", " c") + EXIT.replace(" a", " c")
            _, errors = audit(START + CASE + EXIT + last + END, Path(d))
            self.assertEqual(len(errors), 1)
            self.assertIn("expected ['b'], got c", errors[0])

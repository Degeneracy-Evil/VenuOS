"""Check replay attribution and refusal of incomplete fault-around observations."""
import unittest

import fault_around


class FaultAround(unittest.TestCase):
    def test_replay_requires_cached_missing_pages_and_same_mapping(self):
        rows = [
            [10, 1, 1, 0, 16, 15, 15],
            [20, 1, 1, 4096, 17, 14, 14],
            [30, 1, 1, 8192, 18, 12, 12],
            [40, 2, 1, 4096, 17, 2, 2],
            [50, 1, 2, 4096, 17, 2, 2],
            [60, 1, 1, 0, 16, 1, 1],
        ]
        result = fault_around.analyze(rows, [16, 100, len(rows), 0], 0, 100)
        for candidate in result['candidates']:
            self.assertEqual(candidate['avoided_faults'], 2)
            self.assertEqual(candidate['batches'], 4)
            self.assertEqual(candidate['speculative_pages'], 3)
            self.assertEqual(candidate['subsequently_faulted_pages'], 2)
            self.assertEqual(candidate['repeated_fault_block_resets'], 1)

    def test_incomplete_or_inconsistent_trace_is_rejected(self):
        row = [10, 1, 1, 0, 16, 1, 1]
        for rows, metadata, reason in [([row], [16, 100, 2, 0], 'transport incomplete'),
                                       ([row], [16, 100, 1, 1], 'buffer overflow'),
                                       ([row[:-1] + [3]], [16, 100, 1, 0], 'invalid.*record')]:
            with self.assertRaisesRegex(ValueError, reason):
                fault_around.analyze(rows, metadata, 0, 100)


if __name__ == '__main__':
    unittest.main()

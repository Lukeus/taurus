import unittest

from paging import page, page_count


class Hidden(unittest.TestCase):
    def test_counts(self):
        cases = [(0, 10, 1), (1, 10, 1), (9, 10, 1), (10, 10, 1), (11, 10, 2),
                 (20, 10, 2), (23, 10, 3), (30, 10, 3), (31, 10, 4), (7, 3, 3), (5, 1, 5)]
        for total, per, want in cases:
            self.assertEqual(page_count(total, per), want, (total, per))

    def test_last_partial_page(self):
        self.assertEqual(page(list(range(23)), 3, 10), [20, 21, 22])
        self.assertEqual(page(list(range(7)), 3, 3), [6])

    def test_out_of_range(self):
        for number in (0, 4):
            with self.assertRaises(IndexError):
                page(list(range(23)), number, 10)
        with self.assertRaises(ValueError):
            page_count(5, 0)

    def test_empty_first_page(self):
        self.assertEqual(page([], 1, 10), [])


if __name__ == "__main__":
    unittest.main()

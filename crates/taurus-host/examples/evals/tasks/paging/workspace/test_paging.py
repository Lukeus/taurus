import unittest

from paging import page, page_count


class PageCount(unittest.TestCase):
    def test_exact_fit(self):
        self.assertEqual(page_count(20, 10), 2)

    def test_empty_is_one_page(self):
        self.assertEqual(page_count(0, 10), 1)


class Page(unittest.TestCase):
    def test_first_page(self):
        self.assertEqual(page(list(range(20)), 1, 10), list(range(10)))


if __name__ == "__main__":
    unittest.main()

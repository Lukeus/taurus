import unittest

from money import format_price


class FormatPrice(unittest.TestCase):
    def test_float(self):
        self.assertEqual(format_price(1234.5), "$1,234.50")


if __name__ == "__main__":
    unittest.main()

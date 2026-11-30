import unittest

from money import format_price


class FormatPrice(unittest.TestCase):
    def test_cents(self):
        self.assertEqual(format_price(123450), "$1,234.50")


if __name__ == "__main__":
    unittest.main()

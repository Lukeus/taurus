import unittest

from catalog import listing
from money import format_price
from receipt import receipt


class Hidden(unittest.TestCase):
    def test_cents(self):
        self.assertEqual(format_price(123450), "$1,234.50")
        self.assertEqual(format_price(5), "$0.05")
        self.assertEqual(format_price(0), "$0.00")
        self.assertEqual(format_price(100000000), "$1,000,000.00")

    def test_receipt(self):
        self.assertEqual(
            receipt([("widget", 1999, 2), ("bolt", 5, 3)]),
            "widget            $39.98\nbolt               $0.15\nTOTAL             $40.13",
        )

    def test_catalog(self):
        self.assertEqual(listing(), ["bolt: $0.05", "gizmo: $1,250.00", "widget: $19.99"])


if __name__ == "__main__":
    unittest.main()

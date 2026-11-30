import unittest

from units import convert


class Hidden(unittest.TestCase):
    def test_miles(self):
        self.assertAlmostEqual(convert(10, "mi", "km"), 16.09344)
        self.assertAlmostEqual(convert(1, "mi", "ft"), 5280.0)

    def test_others_untouched(self):
        self.assertAlmostEqual(convert(12, "in", "ft"), 1.0)
        self.assertAlmostEqual(convert(3, "ft", "yd"), 1.0)


if __name__ == "__main__":
    unittest.main()

import unittest

from units import convert


class Convert(unittest.TestCase):
    def test_metres_to_km(self):
        self.assertAlmostEqual(convert(2500, "m", "km"), 2.5)


if __name__ == "__main__":
    unittest.main()

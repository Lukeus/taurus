import unittest

from wordstats import count_words


class Counting(unittest.TestCase):
    def test_case_is_ignored(self):
        self.assertEqual(count_words("The cat saw the dog")["the"], 2)


if __name__ == "__main__":
    unittest.main()

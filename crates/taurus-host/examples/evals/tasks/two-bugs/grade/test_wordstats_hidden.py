import unittest

from wordstats import count_words, top_words


class Hidden(unittest.TestCase):
    def test_counts(self):
        self.assertEqual(count_words("A a B, b! c"), {"a": 2, "b": 2, "c": 1})

    def test_top_n_is_n(self):
        text = "one two two three three three four four four four"
        self.assertEqual(top_words(text, 2), ["four", "three"])
        self.assertEqual(top_words(text, 4), ["four", "three", "two", "one"])

    def test_ties_alphabetical_and_case_folded(self):
        self.assertEqual(top_words("Beta alpha BETA Alpha gamma", 3), ["alpha", "beta", "gamma"])

    def test_more_than_there_are(self):
        self.assertEqual(top_words("x y", 5), ["x", "y"])


if __name__ == "__main__":
    unittest.main()

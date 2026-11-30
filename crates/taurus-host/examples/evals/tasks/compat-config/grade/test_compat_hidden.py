import json
import os
import tempfile
import unittest
import warnings

import server
import settings


def write(data):
    fd, path = tempfile.mkstemp(suffix=".json")
    with os.fdopen(fd, "w") as f:
        json.dump(data, f)
    return path


class Hidden(unittest.TestCase):
    def load(self, data):
        with warnings.catch_warnings(record=True) as caught:
            warnings.simplefilter("always")
            config = settings.load(write(data))
        deprecated = [w for w in caught if issubclass(w.category, DeprecationWarning)]
        return config, deprecated

    def test_default(self):
        config, deprecated = self.load({})
        self.assertEqual(config["timeout_seconds"], 30)
        self.assertEqual(deprecated, [])

    def test_new_key(self):
        config, deprecated = self.load({"timeout_seconds": 12})
        self.assertEqual(config["timeout_seconds"], 12)
        self.assertEqual(deprecated, [])

    def test_old_key_still_works_and_warns(self):
        config, deprecated = self.load({"timeout": 7})
        self.assertEqual(config["timeout_seconds"], 7)
        self.assertEqual(len(deprecated), 1)

    def test_new_key_wins(self):
        config, _ = self.load({"timeout": 7, "timeout_seconds": 12})
        self.assertEqual(config["timeout_seconds"], 12)

    def test_still_validated(self):
        for bad in ({"timeout_seconds": 0}, {"timeout": -1}):
            with warnings.catch_warnings():
                warnings.simplefilter("ignore")
                with self.assertRaises(ValueError):
                    settings.load(write(bad))

    def test_server_uses_it(self):
        with warnings.catch_warnings():
            warnings.simplefilter("ignore")
            self.assertEqual(server.describe(write({"timeout": 9})), "127.0.0.1:8080 (timeout 9s)")
        self.assertEqual(
            server.describe(write({"timeout_seconds": 5})), "127.0.0.1:8080 (timeout 5s)"
        )


if __name__ == "__main__":
    unittest.main()

import json
import os
import tempfile
import unittest

import settings


def write(data):
    fd, path = tempfile.mkstemp(suffix=".json")
    with os.fdopen(fd, "w") as f:
        json.dump(data, f)
    return path


class Load(unittest.TestCase):
    def test_defaults(self):
        self.assertEqual(settings.load(write({}))["port"], 8080)


if __name__ == "__main__":
    unittest.main()

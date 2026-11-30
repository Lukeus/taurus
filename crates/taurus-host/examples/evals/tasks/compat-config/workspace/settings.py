"""Loading the service's JSON config."""

import json

DEFAULTS = {"host": "127.0.0.1", "port": 8080, "timeout": 30}


def load(path):
    """The config at `path`, with defaults filled in."""
    with open(path) as f:
        raw = json.load(f)
    config = dict(DEFAULTS)
    config.update(raw)
    if not isinstance(config["timeout"], int) or config["timeout"] <= 0:
        raise ValueError("timeout must be a positive integer")
    return config

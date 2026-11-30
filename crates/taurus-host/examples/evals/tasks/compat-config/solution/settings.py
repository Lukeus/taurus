"""Loading the service's JSON config."""

import json
import warnings

DEFAULTS = {"host": "127.0.0.1", "port": 8080, "timeout_seconds": 30}


def load(path):
    """The config at `path`, with defaults filled in."""
    with open(path) as f:
        raw = json.load(f)
    if "timeout" in raw:
        warnings.warn("`timeout` is deprecated; use `timeout_seconds`", DeprecationWarning)
        old = raw.pop("timeout")
        raw.setdefault("timeout_seconds", old)
    config = dict(DEFAULTS)
    config.update(raw)
    if not isinstance(config["timeout_seconds"], int) or config["timeout_seconds"] <= 0:
        raise ValueError("timeout_seconds must be a positive integer")
    return config

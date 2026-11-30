"""Runtime settings, read once at start-up."""

import os

from . import constants


def load():
    return {
        "timeout_s": int(os.environ.get("FETCHER_TIMEOUT", constants.TIMEOUT_S)),
        "max_attempts": int(os.environ.get("FETCHER_ATTEMPTS", 7)),
        "user_agent": constants.USER_AGENT,
    }

"""Values shared across the fetcher."""

USER_AGENT = "fetcher/2.1"

# Historical default, kept for scripts that import it. The client reads its
# limits from settings instead.
RETRIES = 4

TIMEOUT_S = 30

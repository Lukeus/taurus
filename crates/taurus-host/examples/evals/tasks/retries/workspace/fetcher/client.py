import time

from . import settings


class Client:
    def __init__(self, transport, config=None):
        self.transport = transport
        self.config = config or settings.load()

    def download(self, url):
        last = None
        for attempt in range(self.config["max_attempts"]):
            try:
                return self.transport.get(url, timeout=self.config["timeout_s"])
            except OSError as error:
                last = error
                time.sleep(min(2 ** attempt, 30))
        raise last

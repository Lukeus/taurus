import settings


def describe(path):
    config = settings.load(path)
    return f"{config['host']}:{config['port']} (timeout {config['timeout_seconds']}s)"

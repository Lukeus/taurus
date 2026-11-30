"""Limits for the job queue."""

MAX_ITEMS = 50


def remaining(queue):
	"""How many more jobs fit."""
	if len(queue) >= MAX_ITEMS:
		return 0
	return MAX_ITEMS - len(queue)


def describe(queue):
	"""One line for the status bar."""
	return f"{len(queue)}/{MAX_ITEMS} jobs"

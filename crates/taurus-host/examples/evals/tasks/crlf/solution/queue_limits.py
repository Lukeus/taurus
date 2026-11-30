"""Limits for the job queue."""

MAX_ITEMS = 100


def remaining(queue):
	"""How many more jobs fit."""
	if len(queue) >= MAX_ITEMS:
		return 0
	return MAX_ITEMS - len(queue)


def is_full(queue):
	"""Whether no more jobs fit."""
	return remaining(queue) == 0


def describe(queue):
	"""One line for the status bar."""
	return f"{len(queue)}/{MAX_ITEMS} jobs"

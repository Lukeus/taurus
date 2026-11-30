"""Splitting a result list into pages for display."""


def page_count(total, per_page):
    """How many pages `total` results fill at `per_page` a page.

    No results is still one (empty) page, so the UI always has a page 1.
    """
    if per_page <= 0:
        raise ValueError("per_page must be positive")
    if total == 0:
        return 1
    return -(-total // per_page)


def page(items, number, per_page):
    """The items on page `number`, counting pages from 1."""
    if number < 1 or number > page_count(len(items), per_page):
        raise IndexError(f"no page {number}")
    start = (number - 1) * per_page
    return items[start:start + per_page]

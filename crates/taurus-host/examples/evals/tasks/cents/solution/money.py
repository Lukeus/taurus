def format_price(cents):
    """A price for display, from whole cents: `$1,234.50`."""
    return f"${cents // 100:,}.{cents % 100:02d}"

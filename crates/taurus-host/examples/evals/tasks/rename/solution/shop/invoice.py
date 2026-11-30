from . import pricing


def invoice_lines(lines, discount_pct=0):
    """The printed invoice for an order, one string per line."""
    total = pricing.order_total(lines, discount_pct)
    weight = pricing.calc_total_weight(lines)
    return [f"items: {len(lines)}", f"weight: {weight} g", f"total: {total / 100:.2f}"]

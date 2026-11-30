"""Totals for an order: a list of (unit_price_cents, qty, grams) lines."""


def order_total(lines, discount_pct=0):
    """What the order costs in cents, after a whole-order percentage discount."""
    gross = sum(price * qty for price, qty, _ in lines)
    return gross - gross * discount_pct // 100


def calc_total_weight(lines):
    """What the order weighs in grams."""
    return sum(grams * qty for _, qty, grams in lines)

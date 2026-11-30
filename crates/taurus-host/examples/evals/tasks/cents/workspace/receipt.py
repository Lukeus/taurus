from money import format_price


def receipt(lines):
    """Lines of (name, unit_cents, qty), printed with a total."""
    out = []
    total = 0
    for name, unit_cents, qty in lines:
        cost = unit_cents * qty
        total += cost
        out.append(f"{name:<12}{format_price(cost / 100):>12}")
    out.append(f"{'TOTAL':<12}{format_price(total / 100):>12}")
    return "\n".join(out)

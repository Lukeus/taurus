"""A stock list for a small shop. See SPEC.md."""

import re

_PRICE = re.compile(r"^\d+\.\d\d$")


def parse_line(line):
    fields = [f.strip() for f in line.split("|")]
    if len(fields) != 4:
        raise ValueError(f"expected 4 fields, got {len(fields)}")
    sku, name, qty, price = fields
    if not qty.isdigit():
        raise ValueError(f"bad qty: {qty!r}")
    if not _PRICE.match(price):
        raise ValueError(f"bad price: {price!r}")
    dollars, cents = price.split(".")
    return {
        "sku": sku.upper(),
        "name": name,
        "qty": int(qty),
        "price_cents": int(dollars) * 100 + int(cents),
    }


def load(text):
    items = []
    for number, line in enumerate(text.splitlines(), start=1):
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        try:
            items.append(parse_line(line))
        except ValueError as error:
            raise ValueError(f"line {number}: {error}") from None
    return items


def total_value(items):
    return sum(i["qty"] * i["price_cents"] for i in items)


def low_stock(items, threshold):
    return sorted(i["sku"] for i in items if i["qty"] < threshold)


def merge(a, b):
    from_b = {i["sku"]: i for i in b}
    result = []
    for item in a:
        other = from_b.get(item["sku"])
        if other is None:
            result.append(dict(item))
        else:
            merged = dict(other)
            merged["qty"] = item["qty"] + other["qty"]
            result.append(merged)
    in_a = {i["sku"] for i in a}
    result.extend(dict(i) for i in b if i["sku"] not in in_a)
    return result


def apply_sale(items, sku, qty):
    if qty <= 0:
        raise ValueError("qty must be positive")
    result = []
    found = False
    for item in items:
        copy = dict(item)
        if item["sku"] == sku:
            found = True
            if item["qty"] < qty:
                raise ValueError("not enough units")
            copy["qty"] -= qty
        result.append(copy)
    if not found:
        raise KeyError(sku)
    return result


def restock_plan(items, target, batch=10):
    plan = {}
    for item in items:
        short = target - item["qty"]
        if short > 0:
            plan[item["sku"]] = -(-short // batch) * batch
    return plan


def _dollars(cents):
    return f"{cents // 100}.{cents % 100:02d}"


def format_report(items):
    lines = [f"{'SKU':<8}{'NAME':<20} {'QTY':>5}{'VALUE':>11}"]
    for item in items:
        value = item["qty"] * item["price_cents"]
        lines.append(
            f"{item['sku']:<8}{item['name'][:20]:<20} {item['qty']:>5}{_dollars(value):>11}"
        )
    qty = sum(i["qty"] for i in items)
    lines.append(f"{'TOTAL':<28} {qty:>5}{_dollars(total_value(items)):>11}")
    return "\n".join(lines)

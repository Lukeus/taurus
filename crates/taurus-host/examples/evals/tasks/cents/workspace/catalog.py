import money

PRODUCTS = {"widget": 1999, "gizmo": 125000, "bolt": 5}


def listing():
    return [f"{name}: {money.format_price(PRODUCTS[name] / 100)}" for name in sorted(PRODUCTS)]

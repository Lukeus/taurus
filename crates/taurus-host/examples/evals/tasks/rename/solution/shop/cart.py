from .pricing import order_total


class Cart:
    def __init__(self):
        self.lines = []

    def add(self, price_cents, qty, grams=0):
        self.lines.append((price_cents, qty, grams))

    def total(self, discount_pct=0):
        return order_total(self.lines, discount_pct)

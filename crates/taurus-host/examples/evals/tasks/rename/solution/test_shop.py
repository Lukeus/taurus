import unittest

from shop import order_total
from shop.cart import Cart
from shop.invoice import invoice_lines


class Totals(unittest.TestCase):
    def test_order_total(self):
        self.assertEqual(order_total([(250, 2, 100), (100, 1, 50)]), 600)

    def test_discount(self):
        self.assertEqual(order_total([(1000, 1, 0)], discount_pct=10), 900)

    def test_cart(self):
        cart = Cart()
        cart.add(500, 3)
        self.assertEqual(cart.total(), 1500)

    def test_invoice(self):
        self.assertEqual(invoice_lines([(250, 2, 100)])[-1], "total: 5.00")


if __name__ == "__main__":
    unittest.main()

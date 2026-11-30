import unittest

import shop
from shop import calc_total_weight, order_total
from shop.cart import Cart
from shop.invoice import invoice_lines
from shop.pricing import order_total as direct


class Hidden(unittest.TestCase):
    def test_new_name(self):
        self.assertIs(order_total, direct)
        self.assertEqual(order_total([(250, 2, 100)], 50), 250)

    def test_old_name_gone(self):
        self.assertFalse(hasattr(shop, "calc" + "_total"))
        self.assertIn("order_total", shop.__all__)

    def test_decoy_kept(self):
        self.assertEqual(calc_total_weight([(1, 2, 100), (1, 1, 50)]), 250)
        self.assertIn("calc_total_weight", shop.__all__)

    def test_callers(self):
        cart = Cart()
        cart.add(500, 3, 10)
        self.assertEqual(cart.total(10), 1350)
        self.assertEqual(invoice_lines([(250, 2, 100)]), ["items: 1", "weight: 200 g", "total: 5.00"])


if __name__ == "__main__":
    unittest.main()

import unittest

from pipelines.shape_volume import MIN_THICKNESS, is_flat


class IsFlatTest(unittest.TestCase):
    def test_a_sheet_is_flat(self):
        # The card TRELLIS.2 made of a drawing it read as a picture (2026-12-22): no depth at all.
        self.assertTrue(is_flat([1.0, 0.9985, 0.00016]))

    def test_a_body_is_not(self):
        self.assertFalse(is_flat([1.0, 0.62, 0.31]))

    def test_a_thin_body_is_not(self):
        self.assertFalse(is_flat([2.0, 0.5, 2.0 * MIN_THICKNESS]))

    def test_the_thinnest_side_is_measured_against_the_longest(self):
        self.assertTrue(is_flat([200.0, 150.0, 1.0]))
        self.assertFalse(is_flat([0.02, 0.015, 0.01]))

    def test_a_shape_without_any_size_is_flat(self):
        self.assertTrue(is_flat([0.0, 0.0, 0.0]))


if __name__ == "__main__":
    unittest.main()

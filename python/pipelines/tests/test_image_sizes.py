import unittest

from pipelines.image_sizes import SizeRefused, aspect_ratio, generation_size


class GenerationSizeTest(unittest.TestCase):
    def test_a_size_on_the_grid_is_kept(self):
        self.assertEqual(generation_size(1024, 768), (1024, 768))

    def test_each_side_is_floored_to_the_grid(self):
        self.assertEqual(generation_size(1000, 750), (992, 736))

    def test_a_side_under_the_minimum_is_refused(self):
        with self.assertRaises(SizeRefused):
            generation_size(255, 1024)

    def test_more_than_4k_pixels_is_refused(self):
        with self.assertRaises(SizeRefused):
            generation_size(4112, 4096)

    def test_a_ratio_past_six_to_one_is_refused(self):
        with self.assertRaises(SizeRefused):
            generation_size(1600, 256)
        self.assertEqual(generation_size(1536, 256), (1536, 256))


class AspectRatioTest(unittest.TestCase):
    def test_lowest_terms(self):
        self.assertEqual(aspect_ratio(1536, 1024), "3:2")
        self.assertEqual(aspect_ratio(1024, 1024), "1:1")
        self.assertEqual(aspect_ratio(1024, 768), "4:3")


if __name__ == "__main__":
    unittest.main()

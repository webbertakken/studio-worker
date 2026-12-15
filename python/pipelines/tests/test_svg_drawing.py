import unittest
from xml.etree import ElementTree

from pipelines.svg_drawing import (
    ATTEMPTS,
    LAST_START_SECONDS,
    NoDrawing,
    PADDED_PX,
    RESCUE_TEMPERATURE,
    crop_to_picture,
    draw_until_usable,
    drawing_of,
    padded_area,
    sanitise,
)

SVG_NS = "{http://www.w3.org/2000/svg}"


def parse(text):
    return ElementTree.fromstring(text)


class DrawingOfTest(unittest.TestCase):
    def test_takes_the_svg_out_of_the_models_text(self):
        raw = 'SVG: <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4"><rect/></svg> trailing'
        self.assertEqual(drawing_of(raw).tag, f"{SVG_NS}svg")

    def test_refuses_text_without_a_whole_svg(self):
        for raw in ["", "no drawing", '<svg viewBox="0 0 1 1"><rect/>']:
            with self.subTest(raw=raw), self.assertRaises(NoDrawing):
                drawing_of(raw)

    def test_refuses_an_svg_that_does_not_parse(self):
        with self.assertRaises(NoDrawing):
            drawing_of("<svg><rect></svg>")


class PaddedAreaTest(unittest.TestCase):
    def test_a_wide_picture_sits_in_the_middle_of_the_square(self):
        # 1200 x 630 scaled to 2048 wide is 1075 high, 486 from the top (ImageOps.pad centring).
        self.assertEqual(padded_area(1200, 630), (0, 486, 2048, 1075))

    def test_a_tall_picture_sits_in_the_middle_of_the_square(self):
        self.assertEqual(padded_area(500, 1000), (512, 0, 1024, 2048))

    def test_a_square_picture_fills_the_square(self):
        self.assertEqual(padded_area(64, 64), (0, 0, PADDED_PX, PADDED_PX))


class CropToPictureTest(unittest.TestCase):
    def test_crops_the_view_box_to_the_picture_and_sizes_it_in_its_pixels(self):
        svg = parse('<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
                    'viewBox="0 0 1024 1024"/>')
        crop_to_picture(svg, 1200, 630)
        self.assertEqual(svg.get("viewBox"), "0 243 1024 537.5")
        self.assertEqual(svg.get("width"), "1200")
        self.assertEqual(svg.get("height"), "630")

    def test_follows_a_view_box_that_does_not_start_at_zero(self):
        svg = parse('<svg xmlns="http://www.w3.org/2000/svg" viewBox="10 20 2048 2048"/>')
        crop_to_picture(svg, 500, 1000)
        self.assertEqual(svg.get("viewBox"), "522 20 1024 2048")

    def test_reads_the_size_when_there_is_no_view_box(self):
        svg = parse('<svg xmlns="http://www.w3.org/2000/svg" width="1024px" height="1024"/>')
        crop_to_picture(svg, 64, 64)
        self.assertEqual(svg.get("viewBox"), "0 0 1024 1024")

    def test_refuses_a_drawing_without_a_size(self):
        with self.assertRaises(NoDrawing):
            crop_to_picture(parse('<svg xmlns="http://www.w3.org/2000/svg"/>'), 64, 64)


class SanitiseTest(unittest.TestCase):
    def test_drops_everything_a_browser_would_run_or_fetch(self):
        svg = parse(
            '<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" '
            'onload="x()">'
            '<script>alert(1)</script>'
            '<foreignObject><div/></foreignObject>'
            '<g onclick="x()"><rect fill="red" ONMOUSEOVER="x()"/></g>'
            '<use href="#a"/><use xlink:href="other.svg#a"/>'
            '<image href="https://x.invalid/a.png"/>'
            '<a href="javascript:alert(1)"><text>hi</text></a>'
            '<rect style="fill:url(javascript:x)"/>'
            '</svg>'
        )
        dropped = sanitise(svg)
        text = ElementTree.tostring(svg, encoding="unicode").lower()
        for active in ["script", "foreignobject", "onload", "onclick", "onmouseover",
                       "other.svg", "https:", "javascript:"]:
            self.assertNotIn(active, text, active)
        self.assertIn('href="#a"', text)
        self.assertIn("<text", text)
        self.assertEqual(dropped, 9)

    def test_leaves_a_passive_drawing_as_it_is(self):
        source = ('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 4 4">'
                  '<defs><linearGradient id="g"/></defs><rect fill="url(#g)"/></svg>')
        svg = parse(source)
        self.assertEqual(sanitise(svg), 0)
        self.assertEqual(ElementTree.tostring(svg, encoding="unicode"),
                         ElementTree.tostring(parse(source), encoding="unicode"))


class DrawUntilUsableTest(unittest.TestCase):
    def setUp(self):
        self.logged = []
        self.asked = []
        self.now = 0.0

    def clock(self):
        return self.now

    def usable(self, draw, temperature):
        return draw_until_usable(draw, temperature, self.logged.append, self.clock)

    def draws(self, outcomes):
        """A drawer answering each attempt from `outcomes` in turn: a drawing, or a reason it has none."""
        answers = iter(outcomes)

        def draw(temperature):
            self.asked.append(temperature)
            answer = next(answers)
            if isinstance(answer, NoDrawing):
                raise answer
            return answer

        return draw

    def test_keeps_the_first_drawing_at_the_temperature_asked(self):
        drawn = self.usable(self.draws(["drawing"]), 0.0)
        self.assertEqual(drawn, ("drawing", 0.0))
        self.assertEqual(self.asked, [0.0])
        self.assertEqual(self.logged, [])

    def test_samples_again_when_greedy_decoding_draws_nothing_usable(self):
        draw = self.draws([NoDrawing("no SVG in the output"), "drawing"])
        drawn = self.usable(draw, 0.0)
        self.assertEqual(drawn, ("drawing", RESCUE_TEMPERATURE))
        self.assertEqual(self.asked, [0.0, RESCUE_TEMPERATURE])
        self.assertEqual(len(self.logged), 1)
        self.assertIn("attempt 1, temperature 0: no SVG in the output", self.logged[0])

    def test_keeps_a_higher_temperature_asked_when_it_draws_again(self):
        draw = self.draws([NoDrawing("the SVG does not parse"), "drawing"])
        drawn = self.usable(draw, 0.7)
        self.assertEqual(drawn, ("drawing", 0.7))
        self.assertEqual(self.asked, [0.7, 0.7])

    def test_names_every_attempt_when_none_draws(self):
        draw = self.draws([NoDrawing("no SVG in the output")] * ATTEMPTS)
        with self.assertRaises(NoDrawing) as raised:
            self.usable(draw, 0.0)
        self.assertEqual(len(self.asked), ATTEMPTS)
        self.assertIn(f"no usable drawing in {ATTEMPTS} attempts", str(raised.exception))
        self.assertIn(f"attempt 2, temperature {RESCUE_TEMPERATURE:g}: no SVG in the output",
                      str(raised.exception))

    def test_samples_once_more_after_two_draws_that_fit_the_run(self):
        draw = self.draws([NoDrawing("no SVG in the output")] * 2 + ["drawing"])
        drawn = self.usable(draw, 0.0)
        self.assertEqual(drawn, ("drawing", RESCUE_TEMPERATURE))
        self.assertEqual(self.asked, [0.0, RESCUE_TEMPERATURE, RESCUE_TEMPERATURE])

    def test_starts_no_draw_that_could_outlast_the_run(self):
        outcomes = iter([NoDrawing("no SVG in the output")] * ATTEMPTS)

        def draw(temperature):
            self.asked.append(temperature)
            self.now += LAST_START_SECONDS / 2 + 1
            raise next(outcomes)

        with self.assertRaises(NoDrawing) as raised:
            self.usable(draw, 0.0)
        self.assertEqual(len(self.asked), 2)
        self.assertIn("no usable drawing in 2 attempts", str(raised.exception))
        self.assertIn("no time for another", self.logged[-1])

    def test_lets_any_other_failure_through(self):
        def draw(temperature):
            raise RuntimeError("CUDA error")

        with self.assertRaises(RuntimeError):
            self.usable(draw, 0.0)


if __name__ == "__main__":
    unittest.main()

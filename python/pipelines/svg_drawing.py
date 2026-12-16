"""An Unlimited-SVG drawing made fit to hand back (docs/engines/torch.md, "The svg kind"): taken out of
the model's text, cropped from the padded square back to the picture, and stripped of anything a
browser would run or fetch.  Standard library only, so its tests need no torch."""

import re
import time
from xml.etree import ElementTree

# The square the picture is padded to before the model sees it (upstream's 2048 x 2048 global view).
PADDED_PX = 2048
# Draws of one picture before it is refused, each on a seed of its own.  Greedy decoding falls into loops on
# texture-heavy pictures (woodcut specks counted out `y=685, 690, 695...`, a path's numbers counted to 1024), and a
# sampled draw may trace every speck until the token limit, the model's own context: either ends in no drawing.
ATTEMPTS = 3
# The temperatures the draws after the first sample at least at, in turn: 0.3 first, the top of upstream's band for
# flat art and the most faithful, then 0.5, the bottom of its band against loops, which finishes more often.
# Measured on a woodcut seedling: at 0.3, 2 of 5 draws gave a drawing, each faithful; at 0.5, 3 of 3 did, but over
# the live and measured takes 3 of 9 were unfaithful (a lost black ground, a broken anchor ring).
RESCUE_TEMPERATURES = (0.3, 0.5)
# A draw that runs to the token limit takes about 9 minutes; one starts only this long into the 30-minute run.
LAST_START_SECONDS = 18 * 60

SVG_NS = "http://www.w3.org/2000/svg"
XLINK_NS = "http://www.w3.org/1999/xlink"
ElementTree.register_namespace("", SVG_NS)
ElementTree.register_namespace("xlink", XLINK_NS)

# Elements that run code or embed a page.
ACTIVE_ELEMENTS = {"script", "foreignobject"}
_SVG_ELEMENT = re.compile(r"<svg\b.*?</svg>", re.DOTALL)
_NUMBER = re.compile(r"^\s*([0-9.]+)")


class NoDrawing(Exception):
    """The model's output holds no usable drawing."""


def _local(name):
    """A tag or attribute name without its `{namespace}`."""
    return name.rsplit("}", 1)[-1]


def drawing_of(raw):
    """The `<svg>` element in the model's text, parsed."""
    match = _SVG_ELEMENT.search(raw)
    if match is None:
        raise NoDrawing("no SVG in the output")
    try:
        return ElementTree.fromstring(match.group())
    except ElementTree.ParseError as error:
        raise NoDrawing(f"the SVG does not parse: {error}") from error


def draw_until_usable(draw, temperature, log, clock=time.monotonic):
    """The first usable drawing `draw(temperature)` makes, with the temperature it was drawn at.  A draw with no
    usable drawing (`NoDrawing`) is made again, sampled at least at the next of `RESCUE_TEMPERATURES`, while the run has time
    for it (`LAST_START_SECONDS` by `clock`)."""
    started = clock()
    reasons = []
    for attempt in range(1, ATTEMPTS + 1):
        if attempt > 1 and clock() - started > LAST_START_SECONDS:
            log(f"no time for another draw after {round(clock() - started)} s")
            break
        each = temperature if attempt == 1 else max(temperature, RESCUE_TEMPERATURES[attempt - 2])
        try:
            return draw(each), each
        except NoDrawing as error:
            reason = f"attempt {attempt}, temperature {each:g}: {error}"
            reasons.append(reason)
            log(f"no usable drawing at {reason}")
    raise NoDrawing(f"no usable drawing in {len(reasons)} attempts ({'; '.join(reasons)})")


def padded_area(width, height):
    """Where a `width` x `height` picture lands in the padded square, as `(x, y, w, h)` pixels: scaled
    so its long side fills the square, then centred, as `ImageOps.pad` places it."""
    scale = PADDED_PX / max(width, height)
    placed_w = min(PADDED_PX, round(width * scale))
    placed_h = min(PADDED_PX, round(height * scale))
    return (round((PADDED_PX - placed_w) * 0.5), round((PADDED_PX - placed_h) * 0.5), placed_w, placed_h)


def _view_box(svg):
    """The drawing's `(x, y, w, h)` in its own units: its `viewBox`, else its `width` and `height`."""
    box = svg.get("viewBox")
    if box:
        parts = [float(part) for part in box.replace(",", " ").split()]
        if len(parts) == 4 and parts[2] > 0 and parts[3] > 0:
            return parts
    sizes = [_NUMBER.match(svg.get(name) or "") for name in ("width", "height")]
    if all(sizes):
        return [0.0, 0.0, float(sizes[0].group(1)), float(sizes[1].group(1))]
    raise NoDrawing("the SVG has neither a viewBox nor a size")


def _number(value):
    """A coordinate as short as it can be written: `243`, `537.5`."""
    return f"{round(value, 3):g}"


def crop_to_picture(svg, width, height):
    """Crop the drawing from the padded square to the picture's own area, sized in its pixels."""
    box_x, box_y, box_w, box_h = _view_box(svg)
    unit_x, unit_y = box_w / PADDED_PX, box_h / PADDED_PX
    x, y, w, h = padded_area(width, height)
    crop = (box_x + x * unit_x, box_y + y * unit_y, w * unit_x, h * unit_y)
    svg.set("viewBox", " ".join(_number(value) for value in crop))
    svg.set("width", str(width))
    svg.set("height", str(height))


def _is_active_attribute(name, value):
    local = _local(name).lower()
    if local.startswith("on"):
        return True
    if "javascript:" in value.lower():
        return True
    return local == "href" and not value.strip().startswith("#")


def sanitise(svg):
    """Drop every element and attribute a browser would run or fetch; how many were dropped."""
    dropped = 0
    for parent in list(svg.iter()):
        for child in list(parent):
            if _local(child.tag).lower() in ACTIVE_ELEMENTS:
                parent.remove(child)
                dropped += 1
    for element in svg.iter():
        for name, value in list(element.attrib.items()):
            if _is_active_attribute(name, value):
                del element.attrib[name]
                dropped += 1
    return dropped


def serialise(svg):
    """The drawing as UTF-8 bytes."""
    return ElementTree.tostring(svg, encoding="unicode").encode("utf-8")

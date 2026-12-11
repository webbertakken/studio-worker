"""Sizes an Ideogram 4.6 dev job runs at (docs/engines/torch.md, "The image kind").  Pure, so the tests
run without torch or Pillow."""

# The model's grid: an output side is a multiple of 16 (patch 2 x VAE 8), a reference side of 32.
OUTPUT_GRID_PX = 16
# The sizes the model supports (upstream's `Ideogram4_6PipelineConfig`).
MIN_SIDE_PX = 256
MAX_SIDE_PX = 8192
MAX_PIXELS = 4096 * 4096
MAX_ASPECT = 6.0


class SizeRefused(ValueError):
    """A size the model cannot make, whatever the worker."""


def generation_size(width, height):
    """The size a `width` x `height` picture is generated at: each side floored to the model's grid.

    The picture is resized to `width` x `height` afterwards when they differ.  Raises `SizeRefused`
    for a size outside what the model supports.
    """
    if width < MIN_SIDE_PX or height < MIN_SIDE_PX:
        raise SizeRefused(f"{width}x{height}: each side must be at least {MIN_SIDE_PX} pixels")
    snapped = (width // OUTPUT_GRID_PX * OUTPUT_GRID_PX, height // OUTPUT_GRID_PX * OUTPUT_GRID_PX)
    w, h = snapped
    if max(w, h) > MAX_SIDE_PX or w * h > MAX_PIXELS:
        raise SizeRefused(f"{width}x{height}: at most {MAX_SIDE_PX} pixels a side and "
                          f"{MAX_PIXELS} pixels in all")
    if max(w, h) > MAX_ASPECT * min(w, h):
        raise SizeRefused(f"{width}x{height}: an aspect ratio of at most {MAX_ASPECT:g}:1")
    return snapped


def aspect_ratio(width, height):
    """`width:height` in lowest terms, as the magic prompt reads it (`3:2`)."""
    a, b = width, height
    while b:
        a, b = b, a % b
    return f"{width // a}:{height // a}"

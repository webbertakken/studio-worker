"""Whether a shape has an inside (docs/engines/torch.md, "Chains"): a refiner reads a shape as
occupied space, and a sheet occupies none.  Standard library only, so its tests need no torch."""

# The thinnest side a shape may have, against its longest: two of the 128 voxels a refiner reads
# its surface on.  Safe range 1/128..=1/16.
MIN_THICKNESS = 1 / 64


def is_flat(extent):
    """True when the shape's bounding box (`extent`: its three sides) is a sheet: one side thinner
    than `MIN_THICKNESS` of the longest, or no size at all."""
    longest = max(extent)
    return longest <= 0 or min(extent) < MIN_THICKNESS * longest

"""Where a moment of the media status lies in a recorder's file."""


def recorded_seconds(row, fps=30):
    """How long the file of a recorder's first take is, by its row in `destinations`; 0 without a row.
    `samples` alone is no place in the file: for ticks that the show skipped the file has silence, which only `silent` counts.
    Only for a script with one take: `samples` go on over a new take and `silent` does not. The status shows an earlier take,
    and this refuses it, only if that one lost something."""
    if not row:
        return 0
    if row.get("earlier_takes"):
        raise ValueError("a place in a second take is not known from the status")
    return row["samples"] / 48000 + row["silent"] / fps

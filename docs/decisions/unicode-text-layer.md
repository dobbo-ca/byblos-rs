# Unicode text in the stamped text layer

Status: accepted in review.

## Context

Go's `StampTextLayer` refuses every character outside printable ASCII (`ErrUnstampableRune`), so
one accented letter fails the whole file. Its source names a Type0/Identity-H font as the
follow-up.

## Decision

- A word of printable ASCII is written as before, with the simple TrueType font. Its output does
  not change.
- Any other word is written with an Identity-H Type0 font over the same `glyphless.ttf`, one per
  Unicode plane in use. The 2-byte code is the low 16 bits of the character and `/ToUnicode`
  supplies the plane, so there is no character table and no limit on distinct characters.
- A right-to-left word is written in visual order, which the text extractors expect.
- Control characters are still refused.

## Consequences

- Right-to-left words are not reordered by the full bidirectional algorithm; a word with nested
  directions, or punctuation next to digits, can extract with characters out of place.
- Brackets in a right-to-left word rely on the viewer mirroring them.
- Text extraction in this crate applies no bidirectional reordering, so it returns a stamped
  right-to-left word in visual order.
- A reader whose stream cap is below 131072 bytes cannot load the `/CIDToGIDMap`.

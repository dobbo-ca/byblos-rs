# Fidelity of `flatten_page`

The `raster-fidelity` Docker target (`.github/ci/Dockerfile`, run on every pull request) draws
synthetic pages with `Document::flatten_page` and with the distribution's `pdftoppm`, with
anti-aliasing off, and compares them (`examples/fidelity.rs`). `pdftoppm` is only run as a
program in CI: nothing of it is linked, shipped or vendored.

The same job stamps words outside ASCII, one of them Hebrew, on a blank page with
`stamp_text_layer` and checks that `pdftotext` reads them back (the `text-layer` line of the log).

Each measure is the worst 32x32 tile of the page. A pixel is ink when a channel is below 250.

| Measure | Meaning | Bound |
|---|---|---|
| missing | reference ink pixels with none of ours within the radius | 0 |
| extra | our ink pixels with none of the reference's within the radius | 0 |
| colour | mean absolute channel difference (0 to 255) | 48 |

The radius is 2 px at 150 dpi, and 1 px for the fixtures repeated at 300 and 400 dpi.

These bounds are starting values, set before any measurement. The job prints the numbers of every
fixture before it fails; tune the bounds from that log and record them here.

The `text-*`, `truetype-*` and `cid-*` fixtures embed their fonts: two of the bundled faces as CFF
programs, and a TrueType and a CID-keyed CFF program that the example builds. A font without a
program would compare two faces and not two renderers. A glyph here marks every pixel its outline
touches, and `pdftoppm` may move its origin to a whole pixel, so the fixtures run at 150 dpi only,
with the wider radius. Type 1 programs and the choice of a glyph for a code are left to the unit
tests.

`text-stroke`, `text-fill-stroke` and `text-clip` use the other rendering modes at 84 points, with
round joins: a join at a sharp corner of a glyph would compare two miter limits. The `type3-*`
fixtures draw a Type 3 font with a path and a stencil in the colour of the text and a glyph in its
own colours. They have no stroke in a glyph without colours, for which renderers do not agree on
the colour. The `layer-*` fixtures put bars in optional content groups and memberships that are on
and off. Every painted pixel of the bars that are off is a failure of `extra`. What is not settled
about layers is refused, so it has no fixture.

There are no fixtures for refused pages (the unit tests assert those).

The `image-*` fixtures draw images of large flat colour blocks, so that the two ways of resampling
differ only at the edges of the blocks.

The `alpha-*` fixtures paint at a constant alpha of a half. None fills and strokes one path at once:
the stroke then replaces the fill below it (ISO 32000-1 11.7.4.4), which renderers do not all follow,
so a unit test asserts it. The `annot-*` fixtures put annotations over the page.

The `space-*` fixtures paint three colours in each colour space that is not a device space, and in
Separation and DeviceN spaces with a function of each type. The calibrated spaces have gammas and
primaries close to those of sRGB, because not every renderer looks at them. An ICC profile has no
fixture: `flatten_page` does not read it, and a reference that does would compare two profiles.

The `blend-*` fixtures paint a bar in each blend mode over three opaque colours. None blends with
bare paper: the page is an isolated group (ISO 32000-1 11.4.7), so nothing is there to blend with,
while a renderer that starts from a white canvas blends with white. Unit tests assert our side.

`Hue` and `Saturation` have no page here. The reference renderer loses the middle component when it
sets a saturation: a source of (0.3, 0.5, 0.6) with `Hue` over (0.9, 0.3, 0.2) gives (103, 103, 255)
there, and the formulas of 11.3.5.3 give (30, 149, 208), which is what we draw to within one level.
The unit tests of the blend modes assert both.
The `group-*` fixtures paint a group at a half, isolated and not, and the `mask-*` ones paint
through a soft mask of each kind. The luminosity of a mask is taken from the sRGB pixels also for
CalGray and CalRGB mask groups, which ISO 32000-1 11.5.3 would compute from Y. This is a deliberate
choice that matches common renderers.

The `tiling-*` fixtures fill, stroke and show text with cells whose sides are whole pixels at 150
dpi. The edges of what is painted cross the middle of a square, because the reference can place a
tile one pixel off. The place of a tile is rounded to a whole pixel here, and other renderers scale
the cell instead, so a cell of another size would compare two ways to round. For the same reason no
page has a cell that is turned: the reference puts its tiles some pixels off their exact places, and
unit tests check the places. The
`shading-*` fixtures paint each type of shading once with `sh`, and one as a pattern. The colours of
a mesh go through a function, and no shading starts or ends in white, so that its edges are ink.

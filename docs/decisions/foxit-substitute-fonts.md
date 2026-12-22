# Substitute fonts: PDFium's Foxit faces

Status: accepted in review.

## Context

`render_page` draws a font that embeds no program with a bundled face. The Go original bundles
the Liberation TrueType files, which are under the SIL Open Font License. The crate's licences
are limited to MIT, Apache-2.0, BSD and Zlib.

## Decision

Bundle the fourteen Foxit faces of PDFium (BSD 3-Clause), one per standard-14 font, and no other
substitute. The data is the byte arrays of `core/fxge/fontdata/chromefontdata/Foxit*.cpp` at
PDFium commit `f318eb2d9bd1c8fa0d5630431fffe0fb02ce1d96`, unchanged, in
`src/render/fonts/*.cff`, with the licence beside them and in NOTICE. The two multiple-master
faces are not taken.

The faces are bare CFF, which the existing CFF path reads. Two things are added for them:

- Codes map to glyphs by name, through the tables of `src/render/encodings.rs` (WinAnsiEncoding
  for the Latin faces, the built-in encodings of Symbol and ZapfDingbats). The fonts' own
  encoding is the CFF Standard Encoding, which covers none of the three above 0x7f.
- Advances come from the charstring widths, except for the glyphs below, whose Foxit width
  differs from the standard-14 (AFM) one. Those use the AFM width (`src/render/substitute.rs`):
  Helvetica `Euro`, `guillemotleft`, `guillemotright`, `guilsinglright`; Helvetica-Bold `at`,
  `Euro`; Helvetica-Oblique `at`, `Euro`, `guilsinglleft`; Helvetica-BoldOblique `five`, `at`,
  `Euro`, `oslash`; Times-Roman, Times-Bold and Times-BoldItalic `Euro`.

## Consequences

- Symbol and ZapfDingbats now draw; with Liberation they advanced without drawing. A face whose
  name starts with `Symbol` or contains `ZapfDingbats` gets them; other symbol faces still do not
  draw.
- The bundled data is about 265 KB.
- Glyph coverage is smaller than Liberation's: WinAnsi and the two symbol sets only.
- Rendered pixels differ from Go's, so the parity run does not compare a render that used a
  substitute face (docs/parity.md).
- `cargo deny check licenses` (`deny.toml`, the `licenses` CI job) keeps dependency licences to
  the list above.

## The render check that replaces parity

`substitute_faces_match_the_golden_image` (`src/render_page.rs`) renders a synthetic page with
one line for each of the fourteen fonts and compares it with
`src/render/testdata/foxit-golden.png`, byte for byte. The image was reviewed by eye when it was
added. A change to it needs a new review. The parity run prints the name of each input it does
not compare.

Review of the first image: the twelve Latin faces show the right family, weight and slant, and
Symbol and ZapfDingbats draw. One known blemish: where a glyph uses the narrower AFM advance
(the `Euro` of several faces), its outline can touch the next glyph. Text positions stay right,
so the outlines are not scaled.

Parity does not compare 179 of the 1047 `render` outputs: 28 base inputs (the born-digital
corpus documents, their damaged variants and seven `fx-` fixtures) and their mutations.
[foxit-parity-skips.txt](foxit-parity-skips.txt) names each one.

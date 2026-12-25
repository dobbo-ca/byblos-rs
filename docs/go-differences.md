# Differences from Go

Where the Rust port differs from byblos 086b88b on purpose. The decisions are in docs/scope.md,
"Decisions taken for the port (2026-11-17)"; any of them can be reversed. Output
(PDF bytes, pixels, struct dumps, error classes) is meant to be identical except where a
difference below says otherwise.

## Decided

- **The global memory pool becomes a per-call `max_alloc`.** Go's `SetMemoryLimit`, `Reserve`,
  `ErrMemoryLimit` and the `GOMEMLIMIT`/cgroup default are gone (no global state for
  resources). Each call has its own ledger (`Limits::mem()`), charged by byblos and by the nested
  pdf-rs, jpeg-rs and deflate-rs together, and fails fast with `Error::Alloc` instead of waiting
  for other calls to release bytes. A caller that shared one pool across concurrent calls
  must split its budget per call. Go's up-front estimates (`reserveDCT`'s `4*w*h + len(data)`,
  `dct.Need()`, `TranscodePNG`'s row reservations) are no longer reservations: the real
  allocations are charged, and the estimates stay only where Go refuses with a `LimitError`.
- **WebP is not decoded.** Go's `image.Decode` in byblos also sniffs `RIFF....WEBPVP8`, because
  pdf-go registers `x/image/webp`. pdfcpu never produces WebP, so only a non-JPEG DCT payload
  that happens to start with that magic could reach it. `image::decode` returns an unknown-format
  error for it.
- **The TIFF reader is minimal.** `image::tiff` decodes only 8-bit, uncompressed, strip-based
  gray, RGB, RGBA, NRGBA and CMYK, which is all pdf-rs writes. Tiles, LZW, Deflate, PackBits,
  CCITT and JPEG compression, predictors, 1- and 16-bit samples, palettes (only `decode_config`
  returns `Paletted`) and YCbCr return `Error::Image("tiff: unsupported feature: ...")` where
  Go returns an image, or an error with its own class (for example `pdf/lzw/invalid-code`).
- **PNG: trailing bytes after the zlib stream of an IDAT chunk.** Go reads the IDAT through two
  `bufio.Reader`s and `io.ReadFull`, which reads 4096 bytes or more straight from the decoder;
  the port copies only the inner 4096-byte reader. Where the IDAT ends, and so the "too much
  pixel data" decision, can differ when trailing IDAT bytes follow a zlib stream that ends in a
  stored block, or straddle a 4096-byte boundary of the outer reader.
- **No `scratch` callback in `transcode_png`.** The buffers are charged to `max_alloc`.
- **`Limits` fields are plain public fields on one struct**, with `max_alloc` and `max_threads`
  added; Go's `X`, `XContext` and `XLimits` are one function taking `&Limits` and a cancel flag.
  Functions that took no limits in Go (`Sauvola`, `QuantizePNG`, `EncodeJBIG2*`, ...) take them
  too.
- **Cancellation is an `&AtomicBool`**, checked at every point where Go checks `ctx`, and also per
  row or block in Sauvola, downsample, quantize, JBIG2 and the image codecs, which Go does not
  do; that does not change output.
- **`ExtractStats` stays process-global**, behind one mutex. `fn extract_stats()` returns a
  snapshot whose `reasons` is a `BTreeMap`.
- **`ProcessedAt` takes a clock argument.** The operations that stamp it (`optimize`,
  `record_extraction`, `build_from_pages`) take `now: Option<pdf::GoTime>`; `None` is the system
  clock. The Go oracle applies a build-time `timeNow` patch to a copy of the upstream snapshot
  and pins it to 2000-01-01T00:00:00Z; the snapshot in the repository is not patched.
- **PDF inputs are `&[u8]`**, outputs `Vec<u8>`, instead of `io.ReadSeeker` and `io.Writer`.
  `build_from_pages` identifies a source by an index into `sources: &[&[u8]]`, where Go uses the
  reader's identity.
- **`image.Image` is a closed enum** (`byblos::Image`) of the concrete types byblos produces or
  consumes (Gray, Gray16, RGBA, RGBA64, NRGBA, NRGBA64, CMYK, Paletted, YCbCr). `At` outside the
  bounds returns the zero colour of the type, as Go does; a `Paletted` index past its palette
  reads as transparent black where Go panics.
- **Errors are one enum.** `errors.Is` sentinels are `Error::is_*` methods; `errors.As` on
  `*RasterRefusal` is `Error::Refused { page, reason, class, source }`.
- **Go's `sort.Slice` is ported** (`src/go/sort.rs`), as are `math.Sin`, `Cos`, `Atan2` and the
  amd64 `Hypot` (`src/go/math.rs`), because ties and last-bit differences are visible in the
  output. The oracle runs on amd64 with `GOAMD64=v1`; Go on arm64 fuses multiply-adds and would
  differ.
- **Flate levels 1 and 9** (`quantize_png`, `quantize_indexed`, `transcode_png`) are pdf-rs's
  Go-exact writer since pdf-rs `b2d3a4d`; their parity ops are enabled and match.

- **Object numbers of `BuildFromPages`.** Go copies page dictionaries in map iteration order
  (`internal/pdfdoc/buildpages.go:559,796`), so its object numbering is random per run. Rust
  copies in sorted key order, which is what the parity oracle's patched Go does.

- **Refusal reasons of byblos #139.** The port is of 086b88b, but
  `extract_page_raster` also gives the refusal reasons that byblos #139 (001e97a) added:
  `unsupported-colorspace-<space>` (`lab`, `calgray`, `indexed-<base>`, `devicen`, `unknown`
  for a family the PDF spec does not define; raised when pdf-rs's render step refuses the
  colour space, as pdfcpu's did) and `unsupported-codec-dct-<variant>` (`arith`, `lossless`,
  `12bit`, from `dct::Frame::variant`) in place of `unsupported-codec-jpg`. At 086b88b the
  colour-space case was a read failure (`pdf/unsupported-resource`); the oracle's Go side is at
  v0.12.0, which has these reasons. Neither
  class table changes: `divert_class` sends `unsupported-codec-dct-*` to `unsupported-codec`
  and `unsupported-colorspace-*` to `not-single-raster`, as Go's does, and
  `Error::UnsupportedColorSpace` keeps the class of the pdf-rs error it wraps.

- **The open-once `Document` of byblos #141, #143 and #144.** The port is of
  086b88b, but `opendoc::Document` also gives what those three added: `open_document`, `info`
  and `page_raster` over one parse (#141), the page index that makes a page lookup cost the
  depth of the tree and not its page count (#143, `pdfdoc/pageindex.rs`), and a parse that holds
  no image bytes, each page reading the ones it draws (#144, `pdfdoc::doc::open_lazy` over
  pdf-rs `read_lazy_with_mem` and `load_stream_raw`). The parity oracle compares it in the
  `opendoc` operation. Where the Rust differs:
  1. **API shape.** The input is an `Arc<Vec<u8>>`, not an `io.ReadSeeker`: the document keeps a
     clone of it to read images from, so the bytes live until the document is dropped. `Close`
     is `Drop`. Each call takes a cancel flag where Go takes a `context`; as in Go the open
     ignores it and it is checked before and after. The methods take `&mut self`, which is Go's
     "not safe for concurrent use" enforced.
  2. **No memory pool.** `max_alloc` is the document's own ledger: it holds the parse until the
     document is dropped, plus the page in progress. Go's "reserves nothing while open" and its
     no-starvation behaviour have no counterpart, so byblos #142's record of that trade-off
     (`docs/decisions.md` in Go) is not ported. `PeakReserved` and `ResetPeak` are not ported
     either: the tests read the ledger (`Mem::used`, `Mem::peak`), and take Go's "need" as the
     least `max_alloc` at which the one-shot call succeeds, because `decode_raster` decodes on a
     sub-ledger the first ledger's peak does not see.
  3. **One-shot `inspect`, `extract_page_raster` and `render_page` stay eager.** Making them lazy
     takes an owned `Arc`, which means copying the caller's `&[u8]`. The ledger charges real
     allocations, so an eager read charges at least what a lazy one does for the same page, and
     Go's guarantee (a page fits open-once whenever it fits one-shot) holds without the change.
     Two differences remain. The eager open charges every image stream's encoded bytes to
     `max_alloc` for the life of the document, and fails the whole open on an image stream it
     cannot read (`max_stream_bytes` included); the lazy read does both only when a page loads
     the stream. So the one-shot call can fail where `open_document`, `info` and `page_raster`
     succeed (a file with many large images under a small `max_alloc`, say), never the reverse.
     Go made the one-shot paths lazy so that both give the same verdict.
  4. **The cumulative caps span every call on a `Document`**, as in Go: decoded and parsed bytes,
     and the first cap breach a lookup had to swallow, which once set is reported by every later
     call that reaches a page. The page index is charged to the ledger (64 bytes a node, 16 a
     kid); a ledger that refuses it leaves the lookups on pdf-rs's path, with no new error.
  5. **The page index leaves a few cases to pdf-rs.** A float `/Rotate` (pdf-rs rounds it in
     relaxed mode) and anything Go's index also declines. It does not return the reference of
     the page or `resources_owner`; the write path in `text.rs` calls pdf-rs directly.
  6. **Go's reservation bookkeeping in `RawImage` is not ported** (`extra`, `handoff`,
     `releaseRaw`, `rawLen`): it sizes pool reservations, and pdf-rs charges the loads itself.
  7. **Counters.** Go's `Parses` and `PageTreeSteps` are `cfg(test)` thread-locals, as cargo runs
     tests in parallel. The measure workflow and the timing and goroutine tests are not ported.

- **Substitute faces.** `render_page` draws a font with no embedded program with PDFium's Foxit
  faces, not Go's Liberation, and so also draws Symbol and ZapfDingbats
  ([decisions/foxit-substitute-fonts.md](decisions/foxit-substitute-fonts.md)). Glyph shapes, and
  so the pixels, differ.
- **`Document::flatten_page` has no Go counterpart.** It draws all of a page or returns
  `Error::Unrenderable` with the reason; `render_page` keeps Go's skipping. The code is
  `src/render/archival`, and `max_raster_work` is its cap.
- **JPX images are drawn.** `render_page` and `flatten_page` decode JPEG 2000 with jp2k-rs, so a
  scan stored that way can be looked at and read. This is deliberately more than Go does: Go's
  `RenderPage` skips every JPX image. `extract_page_raster` keeps Go's refusal
  (`unsupported-codec-jpx`), and `upgrade` its capability rules. The `/ColorSpace` of the image
  dictionary overrides the `colr` box; without one the box is read (sRGB, greyscale, CMYK, or an
  ICC profile as the device space it is for). The `cdef` box says which components are colours, and
  an opacity among them is left out. Drawn with its masks. Refused by `flatten_page` and skipped by
  `render_page`: a palette in the file, `/SMaskInData`, a colour key mask, colours multiplied by
  the opacity, components of unequal depth or with fewer samples than pixels, regions of interest,
  a size or a number of colours other than the dictionary has, and a codestream without its end
  marker. The `render` outputs that differ for this are in `tests/parity/known-gaps.txt`.
- **The text layer takes any Unicode text.** Go's `StampTextLayer` refuses every rune outside
  printable ASCII; `stamp_text_layer` refuses only control characters
  ([decisions/unicode-text-layer.md](decisions/unicode-text-layer.md)). An ASCII-only layer is
  written as Go writes it.
- **`decrypt::decrypt` has no Go counterpart.** It writes a file that opens with the empty
  password without `/Encrypt`; `optimize` and `stamp_text_layer` still encrypt, as Go does.
  Unlike the decrypt of pdf-go it also removes `Crypt` stream filters, and it refuses an `/EFF`
  other than `/StmF`.

## Not checked yet

- Whether Rust's `{:.N}` matches Go's `%.Nf` on every exact tie. `src/go/fmt.rs` pins the cases
  that were worked out; if the parity run finds one more, Go's `strconv/ftoa` gets ported.

## pdfdoc `add_font_resource` on a page with inherited `/Resources`

Go writes the new `BbGl<i>` font into the ancestor's stored `/Resources /Font` (shared map), so
the ancestor and every inheriting page see it and later pages get `BbGl1`, `BbGl2`. The Rust port
binds in the ancestor too (`InheritedPageAttrs::resources_owner`) and gives each such page a copy
of the ancestor's final `/Resources` when the document is written, which is what Go serialises.
Go holds one map; the copies are N maps, each charged to `max_alloc` at its deep size for as long
as the document holds them, so N inheriting pages that each add a name (N^2 entries) can fail
with `limit/alloc` where Go succeeds.


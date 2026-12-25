# Dependencies

Dependency reasons go here, not in the README. `Cargo.lock` is committed. There
is no `cc`, `bindgen` or `-sys` crate, and no FFI. All five dependencies are dobbo-ca ports,
pinned by rev; jpeg-rs and deflate-rs are each linked once (see below). jpeg-rs and jp2k-rs are
built with `default-features = false`, so their `rayon` thread pools are off, and pdf-rs has none:
there is no crates.io crate in `Cargo.lock`.

| Crate | Source | Why |
|---|---|---|
| `pdf` | git, `dobbo-ca/pdf-rs`, rev `44c55af` | everything `internal/pdfdoc` takes from pdf-go: reading, validating, optimising and writing PDFs and extracting images. Also `Mem` (the shared `max_alloc` ledger, which several documents of one call share through the `*_with_mem` entry points), `GoTime` and `WriteEnv`, `filter::goflate::ZlibWriter` (Go's zlib at levels 1, 6 and 9, byte-exact), `filter::gojpeg` (Go's `image/jpeg` decoder) and `crypto::md5`. Wave 1 uses only the library parts, wave 2 the PDF API |
| `jpeg` | git, `dobbo-ca/jpeg-rs`, rev `2780b97` | the libjpeg-turbo-exact decode that `extract.go` runs through jpeg-go, with `Format::{Rgba, Gray}` |
| `deflate` | git, `dobbo-ca/deflate-rs`, rev `211232f` | every inflate byblos does is decode-only and Go-exact: png-rs (the PNG decoder), PNG text chunks, `TranscodePNG`, the adler32 check of a Flate stream |
| `png` | git, `dobbo-ca/png-rs`, rev `31aa8d9` | the PNG decoder (`Profile::Go`, `Format::Native`): Go `image/png`'s chunk walk, checksums, zlib stream, unfiltering and errors. `image/png_read.rs` turns its rows into Go's image types and maps its errors. It pins its own deflate-rs rev, bumped separately from byblos's |
| `jp2k` | git, `dobbo-ca/jp2k-rs`, rev `68705b3` | the JPEG 2000 decoder (Apache-2.0) behind the JPX images of `flatten_page` and `render_page`: `decode_components` on the codestream, with what is left of the ledger as its `max_alloc` and the cancel flag of the call. Go byblos decodes no JPX ([go-differences.md](go-differences.md)), and `extract_page_raster` still refuses it as Go does |

**One copy of jpeg-rs and deflate-rs.** byblos-rs pins the same revs as pdf-rs `44c55af`
(jpeg-rs `2780b97`, deflate-rs `211232f`), so each crate links once, and the types that cross
pdf-rs's API (`pdf::Error::Flate`, `pdf::Error::Jpeg`, the image types of `gojpeg::GoImage`) are
the ones byblos uses. Bump the three revs together.

Go's `compress/flate` encoder at levels 1 and 9 is pdf-rs's (`ZlibWriter::with_level`), so the
code is not duplicated. Anything else the Go library takes
from its standard library or `x/image` (`sort.Slice`, `math`, `encoding/xml`, `encoding/json`,
`math/big`, the PNG reader and writer, the JPEG writer, the draw scaler, `font/sfnt`, a TIFF
reader) is ported in-crate, because output parity needs Go's exact behaviour. NOTICE lists each
port with its licence.

All five git dependencies (pdf-rs, jpeg-rs, deflate-rs, png-rs, jp2k-rs) are public; CI fetches them once in
the `deps` stage of `.github/ci/Dockerfile`, and every later step runs offline. The separate fuzz crate (`tests/fuzz`)
adds `libfuzzer-sys`, which only that crate uses.

The Go side of the parity harness fetches nothing: the byblos non-test sources, pdf-go, a
trimmed jpeg-go and the public modules they build with are vendored under `tests/parity/go`
([parity.md](parity.md)).

**Licences.** `deny.toml` allows MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause and Zlib, with one
exception for the `pdf` crate's Adobe Core 14 metrics. The `licenses` job of `ci.yml` runs
`cargo deny check licenses`.

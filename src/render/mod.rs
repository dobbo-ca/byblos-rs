//! Wave 1e: port of byblos internal/render/{render,text,cff,type1,glyf,substitute}.go, with
//! PDFium's Foxit fonts in render/fonts as the substitute faces. `page.rs` is `render.go` and
//! `text.rs` is `text.go`. `archival` has no Go counterpart: it draws a whole page or refuses it.
pub mod archival;
pub mod cff;
pub mod encodings;
pub mod glyf;
pub mod page;
pub mod sfnt;
pub mod substitute;
pub mod text;
pub mod type1;

pub use page::{ImageFor, PageParams, RenderImage, page};
pub use text::{Font, FontFor};

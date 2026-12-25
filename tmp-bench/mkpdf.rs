//! pod-only: mkpdf <image>... writes <image>.pdf (one page, 300 dpi)
use byblos::build::{BuildPage, build_pdf};
use byblos::embed::{embed_jpeg, embed_png};
use byblos::Limits;
use std::sync::atomic::AtomicBool;
fn main() {
    let lim = Limits { max_image_pixels: 1 << 25, ..Limits::default() };
    let cancel = AtomicBool::new(false);
    for p in std::env::args().skip(1) {
        let d = std::fs::read(&p).unwrap();
        let (image, _) = if p.ends_with(".png") { embed_png(&d, &lim).unwrap() } else { embed_jpeg(&d, &lim).unwrap() };
        let page = BuildPage { image, dpi: 300.0, dpi_y: 300.0, ..BuildPage::default() };
        if p.ends_with(".png") {
            let img = byblos::image::decode(&d, &lim, &cancel).unwrap();
            let bm = byblos::sauvola::sauvola(&img, &lim, &cancel).unwrap();
            let mut pbm = format!("P4\n{} {}\n", bm.width, bm.height).into_bytes();
            pbm.extend_from_slice(&bm.pix);
            std::fs::write(format!("{p}.pbm"), pbm).unwrap();
            std::fs::write(format!("{p}.jb2"), byblos::jbig2::encode_generic(&bm, &lim, &cancel).unwrap()).unwrap();
        }
        std::fs::write(format!("{p}.pdf"), build_pdf(&[page], &lim, &cancel).unwrap()).unwrap();
    }
}

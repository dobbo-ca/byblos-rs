//! `text <file.pdf>`: prints the text of every page, each followed by a form feed, as
//! `pdftotext <file.pdf> -` does. tests/text/compare.sh compares the two.

use byblos::Limits;
use byblos::text::extract_text;
use std::error::Error;
use std::io::Write;
use std::sync::atomic::AtomicBool;

fn main() -> Result<(), Box<dyn Error>> {
    let path = std::env::args_os().nth(1).ok_or("usage: text <file.pdf>")?;
    let data = std::fs::read(path)?;
    let pages = extract_text(&data, &Limits::default(), &AtomicBool::new(false))?;
    let mut out = std::io::stdout().lock();
    for page in pages {
        write!(out, "{}\x0c", page.text)?;
    }
    Ok(())
}

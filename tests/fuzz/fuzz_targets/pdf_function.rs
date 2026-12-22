#![no_main]
#[path = "../common.rs"]
mod common;
use libfuzzer_sys::fuzz_target;
use std::sync::Arc;

const ALTERNATES: [&str; 3] = ["DeviceGray", "DeviceRGB", "DeviceCMYK"];

/// A page that paints, and draws an image, in a DeviceN space: `first` picks the number of
/// colorants and the alternate space. The tint transform is object 6, whose text is `function`;
/// it can refer to object 5, a function of one input and one output.
fn document(first: u8, function: &[u8]) -> Vec<u8> {
    let inputs = usize::from(first % 8) + 1;
    let names = "/A ".repeat(inputs);
    let alternate = ALTERNATES[usize::from(first / 8) % 3];
    let mut content = "/C cs 0 0 36 36 re f\n".to_string();
    for tint in ["0 ", "0.3 ", "1 ", "-7 "] {
        content += &tint.repeat(inputs);
        content += "scn 0 0 36 36 re f\n";
    }
    let samples = "1A40FF".repeat(inputs);
    content += "36 0 0 36 0 0 cm BI /W 3 /H 1 /BPC 8 /CS /C /F /AHx ID ";
    content += &format!("{samples}> EI");

    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 36 36] /Contents 4 0 R \
             /Resources << /ColorSpace << /C [/DeviceN [{names}] /{alternate} 6 0 R] >> >> >>"
        )
        .into_bytes(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
        .into_bytes(),
        b"<< /FunctionType 2 /Domain [0 1] /N 2 >>".to_vec(),
        function.to_vec(),
    ];
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut xref = "xref\n0 7\n0000000000 65535 f \n".to_string();
    for (i, object) in objects.iter().enumerate() {
        xref += &format!("{:010} 00000 n \n", out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(object);
        out.extend_from_slice(b"\nendobj\n");
    }
    let start = out.len();
    out.extend_from_slice(xref.as_bytes());
    let trailer = format!("trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
    out.extend_from_slice(trailer.as_bytes());
    out
}

fuzz_target!(|data: &[u8]| {
    let Some((first, function)) = data.split_first() else {
        return;
    };
    let lim = common::limits();
    let pdf = Arc::new(document(*first, function));
    match byblos::opendoc::open_document(pdf, &lim, &common::NEVER) {
        Err(e) => common::report(&e),
        Ok(mut doc) => {
            let (r, _, peak) = common::measure(|| doc.flatten_page(1, 72.0, &common::NEVER));
            if let Err(e) = r {
                common::report(&e);
            }
            // The 64 MiB is slack for what the ledger does not count (docs/limits.md).
            assert!(
                peak <= lim.max_alloc + (64 << 20),
                "peak {peak} bytes over max_alloc"
            );
        }
    }
});

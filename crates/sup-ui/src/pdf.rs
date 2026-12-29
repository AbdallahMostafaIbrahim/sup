//! A PDF's pages as pictures: the first one for the document bubble, any of
//! them for an assistant. Windows draws
//! it through `Windows.Data.Pdf`, part of Windows 10 and later, and macOS
//! through Core Graphics, so no PDF library ships with Sup. It runs on the media worker, never on the UI
//! thread.

use slint::{Rgba8Pixel, SharedPixelBuffer};

/// PDFs larger than this are not drawn: the whole file is copied into
/// memory first.
pub const MAX_PDF: usize = 100 << 20;

/// Whether `bytes` start like a PDF. The header may follow a little junk.
pub fn looks_like_pdf(bytes: &[u8]) -> bool {
    bytes[..bytes.len().min(1024)]
        .windows(5)
        .any(|w| w == b"%PDF-")
}

/// The first page, `width` pixels wide and at most twice as tall. None
/// when the file is not a PDF, is damaged, or Windows cannot draw it.
pub fn first_page(bytes: &[u8], width: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    page(bytes, 0, width).map(|(picture, _)| picture)
}

/// Page `at`, counted from 0, drawn like [`first_page`], and how many pages
/// there are.
pub fn page(bytes: &[u8], at: u32, width: u32) -> Option<(SharedPixelBuffer<Rgba8Pixel>, u32)> {
    if bytes.len() > MAX_PDF || !looks_like_pdf(bytes) {
        return None;
    }
    let (png, count) = render(bytes, at, width).ok()??;
    Some((crate::media::pixels(&png, width * 2)?, count))
}

/// A page as PNG, and the page count.
type Drawn = Option<(Vec<u8>, u32)>;

#[cfg(windows)]
fn render(bytes: &[u8], at: u32, width: u32) -> windows::core::Result<Drawn> {
    use windows::{
        Data::Pdf::{PdfDocument, PdfPageRenderOptions},
        Graphics::Imaging::BitmapEncoder,
        Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
        UI::Color,
        Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx},
    };
    // The media worker joins the shared apartment once; later calls are
    // no-ops.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let input = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&input)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    input.Seek(0)?;
    let document = PdfDocument::LoadFromStreamAsync(&input)?.join()?;
    let count = document.PageCount()?;
    if at >= count {
        return Ok(None);
    }
    let page = document.GetPage(at)?;
    let size = page.Size()?;
    if !(size.Width >= 1.0 && size.Height >= 1.0) {
        return Ok(None);
    }
    // Fit the width, and keep a very tall page within twice that.
    let scale = (width as f32 / size.Width).min(2.0 * width as f32 / size.Height);
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth(((size.Width * scale).round() as u32).max(1))?;
    options.SetDestinationHeight(((size.Height * scale).round() as u32).max(1))?;
    options.SetBackgroundColor(Color {
        A: 255,
        R: 255,
        G: 255,
        B: 255,
    })?;
    options.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;
    let output = InMemoryRandomAccessStream::new()?;
    page.RenderWithOptionsToStreamAsync(&output, &options)?
        .join()?;
    let len = output.Size()?;
    if len == 0 || len > MAX_PDF as u64 {
        return Ok(None);
    }
    let reader = DataReader::CreateDataReader(&output.GetInputStreamAt(0)?)?;
    reader.LoadAsync(len as u32)?.join()?;
    let mut png = vec![0; len as usize];
    reader.ReadBytes(&mut png)?;
    Ok(Some((png, count)))
}

/// Core Graphics draws the page into a bitmap that is then stored as PNG,
/// which the shared path reads back.
#[cfg(target_os = "macos")]
fn render(bytes: &[u8], at: u32, width: u32) -> Result<Drawn, image::ImageError> {
    use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImageAlphaInfo, CGPDFBox,
        CGPDFDocument, CGPDFPage,
    };
    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data));
    let Some(document) = CGPDFDocument::with_provider(provider.as_deref()) else {
        return Ok(None);
    };
    let count = CGPDFDocument::number_of_pages(Some(&document)) as u32;
    let Some(page) = CGPDFDocument::page(Some(&document), at as usize + 1) else {
        return Ok(None);
    };
    let area = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
    let turned = CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90;
    let (pw, ph) = if turned {
        (area.size.height, area.size.width)
    } else {
        (area.size.width, area.size.height)
    };
    if !(pw >= 1.0 && ph >= 1.0) {
        return Ok(None);
    }
    // Fit the width, and keep a very tall page within twice that.
    let scale = (width as f64 / pw).min(2.0 * width as f64 / ph);
    let w = ((pw * scale).round() as usize).max(1);
    let h = ((ph * scale).round() as usize).max(1);
    // White paper.
    let mut pixels = vec![255u8; w * h * 4];
    // SAFETY: the context draws into `pixels`, which has `h` rows of `w * 4`
    // bytes and outlives it.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            CGColorSpace::new_device_rgb().as_deref(),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    };
    let Some(context) = context else {
        return Ok(None);
    };
    // The page's own transform turns it but never enlarges it, so scale
    // the context and fit the page at its own size.
    CGContext::scale_ctm(Some(&context), w as f64 / pw, h as f64 / ph);
    let full = CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(pw, ph));
    let fit = CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, full, 0, true);
    CGContext::concat_ctm(Some(&context), fit);
    CGContext::clip_to_rect(Some(&context), area);
    CGContext::draw_pdf_page(Some(&context), Some(&page));
    drop(context);
    let Some(image) = image::RgbaImage::from_raw(w as u32, h as u32, pixels) else {
        return Ok(None);
    };
    let mut png = std::io::Cursor::new(vec![]);
    image.write_to(&mut png, image::ImageFormat::Png)?;
    Ok(Some((png.into_inner(), count)))
}

#[cfg(not(any(windows, target_os = "macos")))]
fn render(_: &[u8], _: u32, _: u32) -> Result<Drawn, ()> {
    Ok(None)
}

/// A small one-page PDF for tests and screenshots: a green title bar and
/// grey lines on an A4 page.
pub fn sample_pdf() -> Vec<u8> {
    let mut content = String::from("0.13 0.47 0.38 rg 60 760 475 28 re f\n0.6 0.62 0.63 rg\n");
    for i in 0..14 {
        let w = 300 + (i * 53) % 175;
        content.push_str(&format!("60 {} {w} 9 re f\n", 720 - i * 24));
    }
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R /Resources << >> >>"
            .to_string(),
        format!(
            "<< /Length {} >>\nstream\n{content}endstream",
            content.len()
        ),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = vec![];
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_page_renders_and_junk_does_not() {
        assert!(looks_like_pdf(&sample_pdf()));
        assert!(first_page(b"not a pdf", 480).is_none());
        assert!(first_page(b"%PDF-1.4 truncated", 480).is_none());
        if !cfg!(any(windows, target_os = "macos")) {
            return;
        }
        let page = first_page(&sample_pdf(), 240).expect("a page");
        assert_eq!(page.width(), 240);
        // A4 is taller than wide.
        assert!((330..=345).contains(&page.height()), "{}", page.height());
        let px = |x: u32, y: u32| page.as_slice()[(y * page.width() + x) as usize];
        let corner = px(2, 2);
        assert!(
            corner.r > 240 && corner.g > 240 && corner.b > 240,
            "white paper"
        );
        // The title bar near the top is green.
        let bar = px(120, 30);
        assert!(bar.g > bar.r && bar.g > bar.b, "{bar:?}");
    }
}

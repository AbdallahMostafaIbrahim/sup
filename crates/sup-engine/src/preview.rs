//! Link previews built on this PC, as WhatsApp Web builds them. Fetching a
//! page tells its site the user's IP address, so the composer asks only
//! when "Generate link previews" is on. Only `https` pages and images
//! load, with a timeout, size caps and no cookies. Parsing is pure and
//! tested offline; tests never fetch.

use std::sync::Arc;
use std::time::Duration;
use sup_core::rich::LinkPreview;

/// Fetches a preview for a URL, or nothing. Tests swap in a fake.
pub type Fetcher = Arc<dyn Fn(&str) -> Option<LinkPreview> + Send + Sync>;

/// The whole fetch, page and image together, must finish in this time.
const TIMEOUT: Duration = Duration::from_secs(6);
/// Pages larger than this are cut; the head comes first anyway.
const PAGE_CAP: u64 = 512 * 1024;
const IMAGE_CAP: u64 = 1024 * 1024;
const TITLE_CAP: usize = 200;
const DESCRIPTION_CAP: usize = 300;
/// The long edge of the inline thumbnail, as WhatsApp's small previews.
const THUMB_EDGE: u32 = 160;

/// The first link in a text that a preview may load: `https` only, to a
/// public host name.
pub fn first_link(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|w| w.trim_end_matches(['.', ',', ')', '!', '?', ';', ':', '"', '\'']))
        .find(|w| allowed(w))
        .map(str::to_owned)
}

/// Whether a URL may load: `https`, a host with a dot, and not a local
/// or private address.
pub fn allowed(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = if authority.starts_with('[') {
        return false;
    } else {
        authority.split(':').next().unwrap_or_default()
    }
    .to_ascii_lowercase();
    if host.is_empty() || !host.contains('.') || host.ends_with(".local") || host == "localhost" {
        return false;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_unspecified()
            || ip.is_broadcast());
    }
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// Title, description and image address from a page's `<head>`. Open
/// Graph tags win over `<title>` and `description`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Page {
    pub title: String,
    pub description: String,
    pub image: Option<String>,
}

pub fn parse(html: &str, base: &str) -> Page {
    let mut page = Page::default();
    let mut og_title = None;
    let mut og_description = None;
    let mut description = None;
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(rel) = lower[at..].find("<meta") {
        let start = at + rel;
        let Some(end) = lower[start..].find('>').map(|e| start + e) else {
            break;
        };
        let tag = &html[start..end];
        let key = attr(tag, "property")
            .or_else(|| attr(tag, "name"))
            .map(|k| k.to_ascii_lowercase());
        let content = attr(tag, "content").map(|c| clean(&c));
        if let (Some(key), Some(content)) = (key, content)
            && !content.is_empty()
        {
            match key.as_str() {
                "og:title" | "twitter:title" if og_title.is_none() => og_title = Some(content),
                "og:description" | "twitter:description" if og_description.is_none() => {
                    og_description = Some(content)
                }
                "description" if description.is_none() => description = Some(content),
                "og:image" | "og:image:url" | "og:image:secure_url" | "twitter:image"
                    if page.image.is_none() =>
                {
                    page.image = resolve(base, &content).filter(|u| allowed(u));
                }
                _ => {}
            }
        }
        at = end;
    }
    let title = og_title.or_else(|| {
        let start = lower.find("<title")?;
        let open = start + lower[start..].find('>')? + 1;
        let close = open + lower[open..].find("</title")?;
        Some(clean(&html[open..close]))
    });
    page.title = cap(&title.unwrap_or_default(), TITLE_CAP);
    page.description = cap(
        &og_description.or(description).unwrap_or_default(),
        DESCRIPTION_CAP,
    );
    page
}

/// An attribute's value in one tag, quoted or not.
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(name) {
        let at = from + rel;
        from = at + name.len();
        let before = lower[..at].chars().next_back().unwrap_or(' ');
        if !before.is_whitespace() {
            continue;
        }
        let rest = lower[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let offset = tag.len() - rest.len();
        let value = tag[offset..].trim_start();
        let skipped = tag.len() - offset - value.len();
        let begin = offset + skipped;
        return Some(match value.chars().next() {
            Some(q @ ('"' | '\'')) => {
                let inner = &tag[begin + 1..];
                inner[..inner.find(q).unwrap_or(inner.len())].to_owned()
            }
            _ => value
                .split(|c: char| c.is_whitespace() || c == '/')
                .next()
                .unwrap_or_default()
                .to_owned(),
        });
    }
    None
}

/// Decode common entities and fold whitespace.
fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        rest = &rest[amp..];
        let Some(semi) = rest[..rest.len().min(10)].find(';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let entity = &rest[1..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cap(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max - 1).collect();
    out.push('…');
    out
}

/// An address relative to `base`, made absolute.
fn resolve(base: &str, link: &str) -> Option<String> {
    if link.starts_with("https://") || link.starts_with("http://") {
        return Some(link.to_owned());
    }
    let (scheme, rest) = base.split_once("://")?;
    if let Some(rest) = link.strip_prefix("//") {
        return Some(format!("{scheme}://{rest}"));
    }
    let host_end = rest.find('/').unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", &rest[..host_end]);
    if link.starts_with('/') {
        return Some(format!("{origin}{link}"));
    }
    let path = &rest[host_end..];
    let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
    Some(format!(
        "{origin}{}{link}",
        if dir.is_empty() { "/" } else { dir }
    ))
}

/// A small JPEG for the preview card.
pub fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = image::load_from_memory(bytes).ok()?;
    let small = image.thumbnail(THUMB_EDGE, THUMB_EDGE).to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 70)
        .encode_image(&small)
        .ok()?;
    Some(out.into_inner())
}

/// Fetch a page and its image over `https` and build the preview.
pub fn fetch(url: &str) -> Option<LinkPreview> {
    use ureq::ResponseExt;
    if !allowed(url) {
        return None;
    }
    let agent = agent();
    let mut response = agent.get(url).header("Accept", "text/html").call().ok()?;
    let html = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.to_ascii_lowercase().contains("text/html"));
    if !html {
        return None;
    }
    let final_url = response.get_uri().to_string();
    // A page over the cap still has its head, so keep what came.
    let mut body = Vec::new();
    std::io::Read::read_to_end(
        &mut std::io::Read::take(response.body_mut().as_reader(), PAGE_CAP),
        &mut body,
    )
    .ok()?;
    let page = parse(&String::from_utf8_lossy(&body), &final_url);
    if page.title.is_empty() && page.description.is_empty() {
        return None;
    }
    let thumbnail = page
        .image
        .as_deref()
        .and_then(|image| {
            let mut r = agent.get(image).call().ok()?;
            r.body_mut()
                .with_config()
                .limit(IMAGE_CAP)
                .read_to_vec()
                .ok()
        })
        .and_then(|bytes| thumbnail(&bytes))
        .unwrap_or_default();
    Some(LinkPreview {
        url: url.to_owned(),
        title: page.title,
        description: page.description,
        thumbnail,
    })
}

fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(TIMEOUT))
        .max_redirects(3)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Sup")
        .tls_config(
            TlsConfig::builder()
                .provider(TlsProvider::Rustls)
                .root_certs(RootCerts::WebPki)
                .unversioned_rustls_crypto_provider(provider)
                .build(),
        )
        .build()
        .new_agent()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_public_https_links_load() {
        assert!(allowed("https://example.com/a?b=1"));
        assert!(allowed("https://sub.example.co.uk"));
        for bad in [
            "http://example.com",
            "https://localhost/x",
            "https://intranet/x",
            "https://192.168.1.4/",
            "https://127.0.0.1:8080/",
            "https://10.0.0.1",
            "https://[::1]/",
            "https://user@example.com",
            "https://printer.local/",
            "ftp://example.com",
            "https://exa mple.com",
        ] {
            assert!(!allowed(bad), "{bad}");
        }
        assert_eq!(
            first_link("see http://a.com and https://trail.example.com/map."),
            Some("https://trail.example.com/map".into())
        );
        assert_eq!(first_link("no links here"), None);
    }

    #[test]
    fn open_graph_wins_over_the_title() {
        let html = r#"<html><head><title>Plain &amp; simple</title>
            <meta name="description" content="Fallback text">
            <meta property="og:title" content="Coastal trail &#8212; day 2" />
            <META PROPERTY='og:description' CONTENT='Cliffs,   coves
              and a lighthouse'>
            <meta property="og:image" content="/img/trail.jpg">
            </head><body>…</body></html>"#;
        let page = parse(html, "https://example.com/posts/trail");
        assert_eq!(page.title, "Coastal trail — day 2");
        assert_eq!(page.description, "Cliffs, coves and a lighthouse");
        assert_eq!(
            page.image.as_deref(),
            Some("https://example.com/img/trail.jpg")
        );
    }

    #[test]
    fn plain_pages_fall_back_and_unsafe_images_drop() {
        let html = "<title>\n  مرحبا   بالعالم \n</title><meta name=description content=Short>\
            <meta property=\"og:image\" content=\"http://example.com/a.png\">";
        let page = parse(html, "https://example.com/");
        assert_eq!(page.title, "مرحبا بالعالم");
        assert_eq!(page.description, "Short");
        assert_eq!(page.image, None, "http images never load");
        let long = format!("<title>{}</title>", "a".repeat(500));
        assert_eq!(parse(&long, "https://x.com").title.chars().count(), 200);
        assert_eq!(
            resolve("https://x.com/a/b.html", "c.png").as_deref(),
            Some("https://x.com/a/c.png")
        );
        assert_eq!(
            resolve("https://x.com", "//cdn.x.com/c.png").as_deref(),
            Some("https://cdn.x.com/c.png")
        );
    }

    #[test]
    fn thumbnails_are_small_jpegs() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(800, 400, image::Rgb([20, 200, 120]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let jpeg = thumbnail(png.get_ref()).unwrap();
        let back = image::load_from_memory(&jpeg).unwrap();
        assert_eq!((back.width(), back.height()), (160, 80));
        assert!(thumbnail(b"not an image").is_none());
    }
}

//! SVG: the file an `svg` job answers with (`docs/engines/torch.md`, "The svg kind").
//!
//! [`check`] refuses bytes that are not a passive SVG drawing, so an engine never hands back a file
//! a browser would run; [`square`] writes the synthetic engine's drawing, so an svg job runs end to
//! end without a GPU.

/// The largest SVG a job answers with: a photo measured 40 kB.  Safe range 1..=25 MiB (the
/// studio's upload cap).
pub const MAX_SVG_BYTES: usize = 5 * 1024 * 1024;

/// Why bytes are not a passive SVG drawing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SvgError {
    #[error("not an SVG: {0} bytes is over the {MAX_SVG_BYTES}-byte cap")]
    TooLarge(usize),
    #[error("not an SVG: the bytes are not UTF-8")]
    NotUtf8,
    #[error("not an SVG: the file does not open with an `<svg>` root and close it")]
    NoRoot,
    #[error("not a passive SVG: it holds {0}")]
    ActiveContent(&'static str),
}

/// Check that `bytes` are one `<svg>` element with nothing a browser runs in it.
pub fn check(bytes: &[u8]) -> Result<(), SvgError> {
    if bytes.len() > MAX_SVG_BYTES {
        return Err(SvgError::TooLarge(bytes.len()));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| SvgError::NotUtf8)?;
    let body = without_declaration(text.trim());
    if !opens_svg_root(body) || !body.ends_with("</svg>") {
        return Err(SvgError::NoRoot);
    }
    match active_content(&body.to_ascii_lowercase()) {
        Some(what) => Err(SvgError::ActiveContent(what)),
        None => Ok(()),
    }
}

/// The text after an XML declaration (`<?xml ...?>`), if it opens with one.
fn without_declaration(text: &str) -> &str {
    if !text.starts_with("<?xml") {
        return text;
    }
    text.find("?>")
        .map_or(text, |end| text[end + 2..].trim_start())
}

fn opens_svg_root(text: &str) -> bool {
    text.strip_prefix("<svg").is_some_and(|rest| {
        rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
    })
}

/// The first thing in lower-cased SVG text that a browser would run or fetch, if any.
fn active_content(lower: &str) -> Option<&'static str> {
    if lower.contains("<script") {
        return Some("a script element");
    }
    if lower.contains("<foreignobject") {
        return Some("a foreignObject element");
    }
    if lower.contains("javascript:") {
        return Some("a javascript: URL");
    }
    if has_event_handler(lower) {
        return Some("an event handler attribute");
    }
    if has_outside_reference(lower) {
        return Some("a reference outside the file");
    }
    None
}

/// Whether an attribute named `on<letters>` is set (`onload=`, `onclick =`).
fn has_event_handler(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    (1..bytes.len()).any(|i| {
        bytes[i - 1].is_ascii_whitespace()
            && lower[i..].starts_with("on")
            && attribute_follows(&lower[i + 2..])
    })
}

/// Whether `rest` is the tail of an attribute name followed by `=`: letters, spaces, `=`.
fn attribute_follows(rest: &str) -> bool {
    let name_end = rest
        .find(|c: char| !c.is_ascii_alphabetic())
        .unwrap_or(rest.len());
    name_end > 0 && rest[name_end..].trim_start().starts_with('=')
}

/// Whether an `href` (or `xlink:href`) points anywhere but a `#fragment` of the file itself.
fn has_outside_reference(lower: &str) -> bool {
    lower.match_indices("href").any(|(at, _)| {
        let rest = lower[at + 4..].trim_start();
        let Some(value) = rest.strip_prefix('=') else {
            return false;
        };
        let value = value.trim_start().trim_start_matches(['"', '\'']);
        !value.starts_with('#')
    })
}

/// The synthetic engine's drawing: a square of `rgb` on a `width` x `height` canvas.
pub fn square(rgb: [u8; 3], width: u32, height: u32) -> Vec<u8> {
    let [r, g, b] = rgb;
    let side = width.min(height) / 2;
    let x = (width - side) / 2;
    let y = (height - side) / 2;
    format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\" \
         viewBox=\"0 0 {width} {height}\"><rect x=\"{x}\" y=\"{y}\" width=\"{side}\" \
         height=\"{side}\" fill=\"#{r:02x}{g:02x}{b:02x}\"/></svg>"
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAWING: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\">\
        <defs><linearGradient id=\"g\"/></defs><rect fill=\"url(#g)\" width=\"10\" height=\"10\"/>\
        <use href=\"#g\"/><text font-family=\"monospace\">on = off</text></svg>";

    #[test]
    fn a_passive_drawing_passes() {
        assert_eq!(check(DRAWING.as_bytes()), Ok(()));
    }

    #[test]
    fn an_xml_declaration_and_surrounding_space_are_allowed() {
        let text = format!("\n<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n{DRAWING}\n");
        assert_eq!(check(text.as_bytes()), Ok(()));
    }

    #[test]
    fn what_is_not_one_svg_root_is_refused() {
        for text in [
            "",
            "<html></html>",
            "<svgx></svgx>",
            "<svg viewBox=\"0 0 1 1\">",
            "text <svg></svg>",
        ] {
            assert_eq!(check(text.as_bytes()), Err(SvgError::NoRoot), "{text}");
        }
    }

    #[test]
    fn bytes_that_are_not_utf8_are_refused() {
        assert_eq!(check(&[0x3c, 0xff, 0xfe]), Err(SvgError::NotUtf8));
    }

    #[test]
    fn a_drawing_over_the_cap_is_refused_before_it_is_read() {
        let big = vec![b' '; MAX_SVG_BYTES + 1];
        assert_eq!(check(&big), Err(SvgError::TooLarge(MAX_SVG_BYTES + 1)));
    }

    #[test]
    fn active_content_is_refused_and_named() {
        let cases = [
            ("<script>alert(1)</script>", "a script element"),
            ("<SCRIPT src=x></SCRIPT>", "a script element"),
            (
                "<foreignObject><p/></foreignObject>",
                "a foreignObject element",
            ),
            ("<a href=\"javascript:alert(1)\"/>", "a javascript: URL"),
            ("<rect onload=\"x()\"/>", "an event handler attribute"),
            ("<rect\nonClick = 'x()'/>", "an event handler attribute"),
            (
                "<image href=\"https://x.invalid/a.png\"/>",
                "a reference outside the file",
            ),
            (
                "<use xlink:href='other.svg#a'/>",
                "a reference outside the file",
            ),
        ];
        for (inner, what) in cases {
            let text = format!("<svg>{inner}</svg>");
            assert_eq!(
                check(text.as_bytes()),
                Err(SvgError::ActiveContent(what)),
                "{text}"
            );
        }
    }

    #[test]
    fn the_synthetic_square_is_a_passive_drawing_in_its_colour() {
        let bytes = square([200, 100, 50], 40, 20);
        assert_eq!(check(&bytes), Ok(()));
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.contains("fill=\"#c86432\""), "{text}");
        assert!(text.contains("viewBox=\"0 0 40 20\""), "{text}");
        assert!(
            text.contains("x=\"15\" y=\"5\" width=\"10\" height=\"10\""),
            "{text}"
        );
    }
}

//! A lender code: what a Spinner hands out to let one computer lend to it.  One pasteable string
//! that says where the main is, proves the main made it, and names the certificate the main
//! serves.  Shape: docs/runtime/lend-to-spinner.md, "Joining".

use base64::Engine as _;
use serde::Deserialize;

/// What a lender code starts with.
pub const LENDER_CODE_PREFIX: &str = "spinner-lend-";
/// What a code for a whole Spinner starts with: the other kind, easily pasted by mistake.
const MEMBER_CODE_PREFIX: &str = "spinner-join-";

/// Why a text is no lender code, said to whoever pasted it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LenderCodeError {
    #[error("this is no lender code; it starts with spinner-lend-")]
    NotOne,
    #[error("this code is for a computer that runs Spinner itself; ask for a lender code")]
    ForAMember,
    #[error("this lender code is incomplete; copy it again, the whole of it")]
    Garbled,
    #[error("this lender code is of a newer kind; update studio-worker first")]
    Newer,
}

/// A lender code, read.  Its secret is never printed.
#[derive(Clone, PartialEq, Eq)]
pub struct LenderCode {
    /// Where the main may be, `https` addresses, to be tried in order.
    pub addresses: Vec<String>,
    /// Proves the code came from the main; worth one join.
    pub secret: String,
    /// SHA-256 of the certificate the main serves: `AB:CD:…`.
    pub fingerprint: String,
    /// The main is in another house: `addresses` name the studio, through which it is reached.
    pub through_studio: bool,
}

impl std::fmt::Debug for LenderCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LenderCode")
            .field("addresses", &self.addresses)
            .finish_non_exhaustive()
    }
}

/// The version of a code for the home network, and of one for the way through the studio.
const HOME: u64 = 1;
const STUDIO: u64 = 2;
/// Where a developer's own studio may be, without HTTPS.
const LOOPBACK: [&str; 2] = ["http://127.0.0.1:", "http://localhost:"];

#[derive(Deserialize)]
struct Body {
    #[serde(default)]
    w: String,
    #[serde(default)]
    a: Vec<String>,
    #[serde(default)]
    s: String,
    #[serde(default)]
    f: String,
}

impl LenderCode {
    /// Read `text` as it was pasted: whitespace in it is dropped.
    pub fn parse(text: &str) -> Result<Self, LenderCodeError> {
        let compact: String = text.split_whitespace().collect();
        if compact.starts_with(MEMBER_CODE_PREFIX) {
            return Err(LenderCodeError::ForAMember);
        }
        let encoded = compact
            .strip_prefix(LENDER_CODE_PREFIX)
            .ok_or(LenderCodeError::NotOne)?;
        let json: serde_json::Value = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded.trim_end_matches('='))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .ok_or(LenderCodeError::Garbled)?;
        let through_studio = match json["v"].as_u64() {
            Some(HOME) => false,
            Some(STUDIO) => true,
            Some(v) if v > STUDIO => return Err(LenderCodeError::Newer),
            _ => return Err(LenderCodeError::Garbled),
        };
        let Body { w, a, s, f } =
            serde_json::from_value(json).map_err(|_| LenderCodeError::Garbled)?;
        let is_address = |address: &String| {
            address.starts_with("https://")
                || (through_studio && LOOPBACK.iter().any(|own| address.starts_with(own)))
        };
        let whole = !a.is_empty()
            && a.iter().all(is_address)
            && (w == "studio") == through_studio
            && !s.is_empty()
            && is_fingerprint(&f);
        whole
            .then_some(Self {
                addresses: a,
                secret: s,
                fingerprint: f,
                through_studio,
            })
            .ok_or(LenderCodeError::Garbled)
    }
}

/// `AB:CD:…`: the 32 bytes of a SHA-256 as upper-case hex pairs.
fn is_fingerprint(text: &str) -> bool {
    let pairs: Vec<&str> = text.split(':').collect();
    let is_pair = |pair: &&str| {
        pair.len() == 2
            && pair
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b))
    };
    pairs.len() == 32 && pairs.iter().all(is_pair)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn code_of(body: serde_json::Value) -> String {
        let encoded =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(body.to_string().as_bytes());
        format!("{LENDER_CODE_PREFIX}{encoded}")
    }

    fn body() -> serde_json::Value {
        json!({
            "v": 1,
            "a": ["https://main.example:5173", "https://192.0.2.7:5173"],
            "s": "the-secret",
            "f": vec!["AB"; 32].join(":"),
        })
    }

    #[test]
    fn a_code_names_the_main_its_secret_and_its_certificate() {
        let code = LenderCode::parse(&code_of(body())).unwrap();
        assert_eq!(
            code.addresses,
            ["https://main.example:5173", "https://192.0.2.7:5173"]
        );
        assert_eq!(code.secret, "the-secret");
        assert_eq!(code.fingerprint, vec!["AB"; 32].join(":"));
    }

    #[test]
    fn a_code_for_another_house_names_the_studio() {
        let at = |address: &str| {
            let mut body = body();
            body["v"] = json!(2);
            body["w"] = json!("studio");
            body["a"] = json!([address]);
            LenderCode::parse(&code_of(body))
        };
        let code = at("https://studio.takken.io").unwrap();
        assert!(code.through_studio);
        assert_eq!(code.addresses, ["https://studio.takken.io"]);
        assert!(!LenderCode::parse(&code_of(body())).unwrap().through_studio);
        assert!(at("http://127.0.0.1:5400").is_ok());
        assert!(at("http://localhost:5400").is_ok());
        assert!(at("http://localhost.example.com:80").is_err());
        assert_eq!(at("http://studio.takken.io"), Err(LenderCodeError::Garbled));
    }

    #[test]
    fn a_code_pasted_out_of_a_chat_may_hold_line_breaks() {
        let text = code_of(body());
        let (start, end) = text.split_at(40);
        let pasted = format!("  {start}\r\n {end}\n");
        assert_eq!(LenderCode::parse(&pasted), LenderCode::parse(&text));
        assert!(LenderCode::parse(&pasted).is_ok());
    }

    #[test]
    fn what_is_no_code_is_told_apart() {
        let without = |field: &str| {
            let mut body = body();
            body.as_object_mut().unwrap().remove(field);
            code_of(body)
        };
        let with = |field: &str, value: serde_json::Value| {
            let mut body = body();
            body[field] = value;
            code_of(body)
        };
        let whole = code_of(body());
        for (text, expected) in [
            (String::new(), LenderCodeError::NotOne),
            ("hello".into(), LenderCodeError::NotOne),
            ("spinner-join-abc".into(), LenderCodeError::ForAMember),
            ("spinner-lend-".into(), LenderCodeError::Garbled),
            (whole[..60].into(), LenderCodeError::Garbled),
            (without("v"), LenderCodeError::Garbled),
            (without("a"), LenderCodeError::Garbled),
            (without("s"), LenderCodeError::Garbled),
            (without("f"), LenderCodeError::Garbled),
            (with("a", json!([7])), LenderCodeError::Garbled),
            (with("a", json!(["http://x"])), LenderCodeError::Garbled),
            (with("f", json!("ab:cd")), LenderCodeError::Garbled),
            (
                with("f", json!(vec!["ab"; 32].join(":"))),
                LenderCodeError::Garbled,
            ),
            (with("v", json!(3)), LenderCodeError::Newer),
            // Of the way through the studio, and does not say so; or says so in a code for the home network.
            (with("v", json!(2)), LenderCodeError::Garbled),
            (with("w", json!("studio")), LenderCodeError::Garbled),
        ] {
            assert_eq!(LenderCode::parse(&text), Err(expected), "{text}");
        }
    }

    #[test]
    fn a_code_is_never_printed_whole() {
        let code = LenderCode::parse(&code_of(body())).unwrap();
        let printed = format!("{code:?}");
        assert!(printed.contains("main.example"), "{printed}");
        assert!(!printed.contains("the-secret"), "{printed}");
    }
}

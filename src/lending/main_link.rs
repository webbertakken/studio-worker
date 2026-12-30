//! This computer's own calls to the main it lends to: join it with a lender code, fetch the Linux
//! environment, leave it.  The lender program makes every other call itself.
//! Rule: docs/runtime/lend-to-spinner.md, "Joining".

use std::error::Error;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use reqwest::blocking::{Client, ClientBuilder, Response};
use reqwest::header::{ETAG, IF_NONE_MATCH};
use reqwest::StatusCode;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, CryptoProvider};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{CertificateError, DigitallySignedStruct, SignatureScheme};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::lender_code::LenderCode;
use super::road::{Door, RoadAccess};
use super::wire::Main;

/// How long the main may take over one answer.  Safe range 5..=60 s.
pub const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// How long the image may stay silent: the main builds its program before it first answers.
/// Safe range 5..=30 min.
pub const IMAGE_TIMEOUT: Duration = Duration::from_secs(600);
const IMAGE_PART: usize = 256 * 1024;

/// What this computer says of itself when it joins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Computer {
    pub name: String,
    pub cores: usize,
    pub memory_bytes: u64,
}

impl Computer {
    /// A name the main takes: one line of at most this many characters.
    const LONGEST_NAME: usize = 64;

    pub fn this_one() -> Self {
        Self {
            name: crate::sys::machine_name()
                .chars()
                .filter(|c| !c.is_control())
                .take(Self::LONGEST_NAME)
                .collect(),
            cores: std::thread::available_parallelism().map_or(1, usize::from),
            // The main asks for a number and only shows it.
            memory_bytes: crate::sys::total_memory_bytes().unwrap_or(1),
        }
    }
}

/// Why a call to the main brought nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MainError {
    /// It could not be reached; the next time it may be.
    #[error("{0}")]
    Away(String),
    /// It answered no, in its own words.
    #[error("{0}")]
    Refused(String),
    /// It does not know this computer any more.
    #[error("the main does not know this computer any more")]
    Forgotten,
    /// Whoever asked wants it no longer.
    #[error("no longer wanted")]
    Unwanted,
}

/// Ask the main something: over the home network, or by the road when it is in another house.
/// `road` opens that one, and is there once the studio knows this computer.
pub fn reach<T>(
    main: &Main,
    road: Option<RoadAccess>,
    ask: impl FnOnce(&Main) -> Result<T, MainError>,
) -> Result<T, MainError> {
    if !main.through_studio {
        return ask(main);
    }
    let door = door_of(road)?;
    let there = Main {
        address: door.address().to_string(),
        ..main.clone()
    };
    said_by(&door, ask(&there))
}

fn door_of(road: Option<RoadAccess>) -> Result<Door, MainError> {
    let access = road.ok_or_else(|| away("the studio has not let this computer in yet"))?;
    Door::open(access).map_err(away)
}

/// An answer that came by the road: whoever could not be reached there knows best why.
fn said_by<T>(door: &Door, answer: Result<T, MainError>) -> Result<T, MainError> {
    answer.map_err(|error| match (error, door.refusal()) {
        (MainError::Away(_), Some(why)) => MainError::Away(why),
        (error, _) => error,
    })
}

/// Trade `code` for a place among the main's lenders.
pub fn join(
    code: &LenderCode,
    computer: &Computer,
    road: Option<RoadAccess>,
) -> Result<Main, MainError> {
    if code.through_studio {
        let door = door_of(road)?;
        let main = said_by(&door, join_at(door.address(), code, computer))?;
        return Ok(Main {
            through_studio: true,
            ..main
        });
    }
    let mut last = MainError::Away("the lender code names no address".into());
    for address in &code.addresses {
        match join_at(address, code, computer) {
            Err(MainError::Away(why)) => last = MainError::Away(why),
            answered => return answered,
        }
    }
    Err(last)
}

fn join_at(address: &str, code: &LenderCode, computer: &Computer) -> Result<Main, MainError> {
    #[derive(Deserialize)]
    struct Admitted {
        token: String,
        ca: String,
        main: Whereabouts,
    }
    #[derive(Deserialize)]
    struct Whereabouts {
        address: String,
        name: String,
    }
    let verifier = Arc::new(NamedCertificate::new(&code.fingerprint));
    let client = client(
        Client::builder().tls_backend_preconfigured(trusting(verifier.clone()).map_err(away)?),
    )?;
    let sent = client
        .post(format!("{address}/api/swarm/lenders"))
        .json(&serde_json::json!({ "secret": code.secret, "lender": computer }))
        .send();
    if verifier.met_another.load(Ordering::SeqCst) {
        return Err(MainError::Refused(format!(
            "{address} is not the Spinner this lender code came from"
        )));
    }
    let nonsense = || MainError::Refused(format!("{address} gave an answer that says nothing"));
    let admitted: Admitted = answer_of(sent.map_err(unreachable)?)?
        .json()
        .map_err(|_| nonsense())?;
    let main = Main {
        name: admitted.main.name,
        address: admitted.main.address.trim_end_matches('/').to_string(),
        token: admitted.token,
        ca: admitted.ca,
        through_studio: false,
    };
    if !main.address.starts_with("https://") || main.token.is_empty() {
        return Err(nonsense());
    }
    authorities(&main)?;
    Ok(main)
}

/// The Linux environment that is on this computer, by what it was made of.
pub enum Environment<'a> {
    None,
    /// Of the image the main called so; one made before images had names has none.
    Of(Option<&'a str>),
}

/// What became of the question for an image.
#[derive(Debug, PartialEq, Eq)]
pub enum Image {
    /// The environment that is there is as good as a new one.
    Same,
    /// Another one is here, whole.
    Fetched { bytes: u64, name: Option<String> },
}

/// Fetch the Linux environment's image into `to`, unless `environment` was made of it, telling
/// `on_bytes` how much has come.
pub fn fetch_image(
    main: &Main,
    environment: &Environment,
    to: &Path,
    on_bytes: &mut dyn FnMut(u64),
    unwanted: &dyn Fn() -> bool,
) -> Result<Image, MainError> {
    let local = |e: std::io::Error| MainError::Refused(format!("{}: {e}", to.display()));
    let mut asked = client_for(main)?
        .get(format!("{}/api/swarm/lending/image", main.address))
        .timeout(IMAGE_TIMEOUT)
        .bearer_auth(&main.token);
    if let Environment::Of(Some(name)) = environment {
        asked = asked.header(IF_NONE_MATCH, *name);
    }
    let answer = asked.send().map_err(unreachable)?;
    if answer.status() == StatusCode::NOT_MODIFIED {
        return Ok(Image::Same);
    }
    let mut image = lenders_answer_of(answer)?;
    let name = image.headers().get(ETAG);
    let name = name.and_then(|name| name.to_str().ok().map(String::from));
    if name.is_none() && matches!(environment, Environment::Of(_)) {
        return Ok(Image::Same);
    }
    let mut file = std::fs::File::create(to).map_err(local)?;
    let mut part = vec![0; IMAGE_PART];
    let mut fetched = 0;
    loop {
        if unwanted() {
            return Err(MainError::Unwanted);
        }
        let read = image
            .read(&mut part)
            .map_err(|e| away(format!("the image broke off: {}", root_cause(&e))))?;
        if read == 0 {
            break;
        }
        file.write_all(&part[..read]).map_err(local)?;
        fetched += read as u64;
        on_bytes(fetched);
    }
    file.sync_all().map_err(local)?;
    Ok(Image::Fetched {
        bytes: fetched,
        name,
    })
}

/// Tell the main that this computer lends no more.  One that has forgotten it already is content.
pub fn leave(main: &Main) -> Result<(), MainError> {
    let sent = client_for(main)?
        .post(format!("{}/api/swarm/lending/leave", main.address))
        .bearer_auth(&main.token)
        .json(&serde_json::json!({}))
        .send();
    match lenders_answer_of(sent.map_err(unreachable)?) {
        Ok(_) | Err(MainError::Forgotten) => Ok(()),
        Err(other) => Err(other),
    }
}

/// A client that trusts the authority the main gave when this computer joined, and nothing else.
fn client_for(main: &Main) -> Result<Client, MainError> {
    client(Client::builder().tls_certs_only(authorities(main)?))
}

fn authorities(main: &Main) -> Result<Vec<reqwest::Certificate>, MainError> {
    reqwest::Certificate::from_pem_bundle(main.ca.as_bytes())
        .ok()
        .filter(|certificates| !certificates.is_empty())
        .ok_or_else(|| MainError::Refused("the main's certificate cannot be read".into()))
}

/// The main is on this network: no proxy stands before it, and it sends nobody elsewhere.
fn client(builder: ClientBuilder) -> Result<Client, MainError> {
    builder
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(CALL_TIMEOUT)
        .timeout(CALL_TIMEOUT)
        .build()
        .map_err(|e| away(root_cause(&e)))
}

/// The answer, or what the main says is wrong.
fn answer_of(response: Response) -> Result<Response, MainError> {
    #[derive(Deserialize)]
    struct Said {
        error: String,
    }
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    Err(match response.json::<Said>() {
        Ok(Said { error }) => MainError::Refused(error),
        // A proxy in front of a Spinner that starts, for one: worth another try.
        Err(_) => away(format!("the main answered {status}")),
    })
}

/// The answer to a call with this computer's token, which a main that forgot it does not take.
fn lenders_answer_of(response: Response) -> Result<Response, MainError> {
    if response.status() == StatusCode::UNAUTHORIZED {
        return Err(MainError::Forgotten);
    }
    answer_of(response)
}

fn away(why: impl ToString) -> MainError {
    MainError::Away(why.to_string())
}

fn unreachable(error: reqwest::Error) -> MainError {
    away(format!(
        "the main cannot be reached: {}",
        root_cause(&error)
    ))
}

/// The innermost reason: the outer ones only say that a request failed.
fn root_cause(error: &dyn Error) -> String {
    let mut innermost = error;
    while let Some(source) = innermost.source() {
        innermost = source;
    }
    innermost.to_string()
}

/// TLS that accepts one certificate, whoever signed it, on whichever address.
fn trusting(verifier: Arc<NamedCertificate>) -> Result<rustls::ClientConfig, rustls::Error> {
    let mut config = rustls::ClientConfig::builder_with_provider(verifier.provider.clone())
        .with_safe_default_protocol_versions()?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(config)
}

/// Accepts only the certificate a lender code names.  The handshake's signatures are checked as
/// always, so whoever shows a copy of it without its key gets nothing.
#[derive(Debug)]
struct NamedCertificate {
    fingerprint: String,
    provider: Arc<CryptoProvider>,
    /// Somebody else answered.
    met_another: AtomicBool,
}

impl NamedCertificate {
    fn new(fingerprint: &str) -> Self {
        Self {
            fingerprint: fingerprint.to_string(),
            provider: Arc::new(crate::net::ring_provider()),
            met_another: AtomicBool::new(false),
        }
    }
}

/// SHA-256 of a certificate as a lender code writes it: `AB:CD:…`.
pub fn fingerprint_of(certificate: &[u8]) -> String {
    let pairs: Vec<String> = Sha256::digest(certificate)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    pairs.join(":")
}

impl ServerCertVerifier for NamedCertificate {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if fingerprint_of(end_entity) == self.fingerprint {
            return Ok(ServerCertVerified::assertion());
        }
        self.met_another.store(true, Ordering::SeqCst);
        Err(CertificateError::ApplicationVerificationFailure.into())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls12_signature(message, cert, dss, algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        let algorithms = &self.provider.signature_verification_algorithms;
        verify_tls13_signature(message, cert, dss, algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fake_main::{Answer, FakeMain};

    fn computer() -> Computer {
        Computer {
            name: "Guest".into(),
            cores: 16,
            memory_bytes: 64 << 30,
        }
    }

    #[test]
    fn this_computer_can_introduce_itself() {
        let this = Computer::this_one();
        assert!(!this.name.is_empty() && this.name.chars().count() <= 64);
        assert!(this.cores > 0 && this.memory_bytes > 0);
    }

    #[test]
    fn a_code_is_traded_for_a_place_at_the_main() {
        let spinner = FakeMain::start();
        let main = join(&spinner.code(), &computer(), None).unwrap();
        assert_eq!(main, spinner.credential());
        let call = &spinner.calls()[0];
        assert_eq!(call.route, "POST /api/swarm/lenders");
        assert_eq!(call.token, None);
        let body: serde_json::Value = serde_json::from_slice(&call.body).unwrap();
        assert_eq!(
            body,
            serde_json::json!({
                "secret": spinner.code().secret,
                "lender": { "name": "Guest", "cores": 16, "memoryBytes": 68_719_476_736_u64 },
            })
        );
    }

    #[test]
    fn the_secret_goes_to_nobody_but_the_main_the_code_names() {
        let impostor = FakeMain::start();
        let code = LenderCode {
            fingerprint: fingerprint_of(b"the real one"),
            ..impostor.code()
        };
        let refused = join(&code, &computer(), None).unwrap_err();
        assert!(
            matches!(&refused, MainError::Refused(why) if why.contains("is not the Spinner")),
            "{refused:?}"
        );
        assert!(impostor.calls().is_empty(), "nothing was said to it");
    }

    #[test]
    fn an_address_nobody_answers_on_gives_way_to_the_next() {
        let spinner = FakeMain::start();
        let nobody = "https://127.0.0.1:1".to_string();
        let code = LenderCode {
            addresses: vec![nobody.clone(), spinner.address()],
            ..spinner.code()
        };
        assert!(join(&code, &computer(), None).is_ok());

        let alone = LenderCode {
            addresses: vec![nobody],
            ..code
        };
        let away = join(&alone, &computer(), None).unwrap_err();
        assert!(
            matches!(&away, MainError::Away(why) if why.contains("cannot be reached")),
            "{away:?}"
        );
    }

    #[test]
    fn a_refusal_is_told_in_the_mains_own_words() {
        let spinner = FakeMain::start();
        spinner.answer(
            "POST /api/swarm/lenders",
            Answer::json(
                401,
                r#"{"ok":false,"error":"The code has expired","code":"invalid-code"}"#,
            ),
        );
        assert_eq!(
            join(&spinner.code(), &computer(), None),
            Err(MainError::Refused("The code has expired".into()))
        );
        for nonsense in [
            r#"{"ok":true}"#.to_string(),
            r#"{"token":"t","ca":"c","main":{"address":"http://plain","name":"n"}}"#.to_string(),
            r#"{"token":"t","ca":"c","main":{"address":"https://main","name":"n"}}"#.to_string(),
        ] {
            spinner.answer("POST /api/swarm/lenders", Answer::json(200, &nonsense));
            let refused = join(&spinner.code(), &computer(), None).unwrap_err();
            assert!(matches!(refused, MainError::Refused(_)), "{refused:?}");
        }
    }

    #[test]
    fn the_image_is_fetched_from_the_main_alone() {
        let spinner = FakeMain::start();
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("image.tar");
        let mut last = 0;
        let fetched = fetch_image(
            &spinner.credential(),
            &Environment::None,
            &to,
            &mut |fetched| last = fetched,
            &|| false,
        )
        .unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), spinner.image());
        let bytes = spinner.image().len() as u64;
        let name = Some("image-1".to_string());
        assert_eq!((fetched, last), (Image::Fetched { bytes, name }, bytes));
        assert_eq!(
            spinner.calls()[0].token.as_deref(),
            Some(spinner.credential().token.as_str())
        );

        // Another authority signed for it: not one byte of the token is sent there.
        let other = FakeMain::start();
        let misled = Main {
            ca: other.credential().ca,
            ..spinner.credential()
        };
        let refused =
            fetch_image(&misled, &Environment::None, &to, &mut |_| {}, &|| false).unwrap_err();
        assert!(matches!(refused, MainError::Away(_)), "{refused:?}");
        assert_eq!(spinner.calls().len(), 1);

        let unreadable = Main {
            ca: "nonsense".into(),
            ..spinner.credential()
        };
        assert!(matches!(
            fetch_image(&unreadable, &Environment::None, &to, &mut |_| {}, &|| false),
            Err(MainError::Refused(_))
        ));
    }

    #[test]
    fn an_image_nobody_wants_any_more_is_left() {
        let spinner = FakeMain::start();
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("image.tar");
        assert_eq!(
            fetch_image(
                &spinner.credential(),
                &Environment::None,
                &to,
                &mut |_| {},
                &|| true
            ),
            Err(MainError::Unwanted)
        );
        let nowhere = dir.path().join("missing").join("image.tar");
        assert!(matches!(
            fetch_image(
                &spinner.credential(),
                &Environment::None,
                &nowhere,
                &mut |_| {},
                &|| false
            ),
            Err(MainError::Refused(_))
        ));
    }

    #[test]
    fn a_main_that_forgot_this_computer_says_so() {
        let spinner = FakeMain::start();
        let forgotten = Answer::json(401, r#"{"error":"Unauthorised"}"#);
        spinner.answer("GET /api/swarm/lending/image", forgotten.clone());
        spinner.answer("POST /api/swarm/lending/leave", forgotten);
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("image.tar");
        assert_eq!(
            fetch_image(
                &spinner.credential(),
                &Environment::None,
                &to,
                &mut |_| {},
                &|| false
            ),
            Err(MainError::Forgotten)
        );
        assert_eq!(leave(&spinner.credential()), Ok(()));
    }

    #[test]
    fn leaving_tells_the_main() {
        let spinner = FakeMain::start();
        assert_eq!(leave(&spinner.credential()), Ok(()));
        assert_eq!(spinner.calls()[0].route, "POST /api/swarm/lending/leave");

        spinner.answer(
            "POST /api/swarm/lending/leave",
            Answer::text(502, "bad gateway"),
        );
        let away = leave(&spinner.credential()).unwrap_err();
        assert!(
            matches!(&away, MainError::Away(why) if why.contains("502")),
            "{away:?}"
        );
    }
}

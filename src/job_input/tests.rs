//! The job input address rule, driven against loopback servers and canned name lookups: no
//! network.

use std::cell::RefCell;
use std::io::Write as _;
use std::net::TcpListener;
use std::rc::Rc;
use std::sync::mpsc;

use super::*;
use crate::types::{
    AudioJudgeParams, AudioSttParams, ImageParams, JudgeAnswer, JudgeQuestion, JudgeSubject,
    JudgeTake, LlmParams, MeshParams, SoundParams, SvgParams, VideoParams,
};

const PNG: &[u8] = &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];

/// A loopback HTTP server that gives every connection the next answer and keeps what it heard.
struct Server {
    origin: String,
    heard: mpsc::Receiver<String>,
}

impl Server {
    fn answering(answers: Vec<Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let (tell, heard) = mpsc::channel();
        std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                let _ = tell.send(String::from_utf8_lossy(&request).to_ascii_lowercase());
                let _ = stream.write_all(&answer);
            }
        });
        Self { origin, heard }
    }

    fn requests(&self) -> Vec<String> {
        self.heard.try_iter().collect()
    }

    fn credential(&self) -> Option<StudioCredential> {
        StudioCredential::new(&self.origin, "tok-studio")
    }
}

fn ok(body: &[u8]) -> Vec<u8> {
    let mut answer = format!(
        "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    answer.extend_from_slice(body);
    answer
}

fn redirect(location: &str) -> Vec<u8> {
    format!("HTTP/1.1 302 Found\r\nlocation: {location}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
        .into_bytes()
}

/// A listener nothing may connect to.
struct Untouched(TcpListener);

impl Untouched {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        Self(listener)
    }

    fn url(&self, scheme: &str) -> String {
        format!("{scheme}://{}/marker", self.0.local_addr().unwrap())
    }

    fn assert_untouched(&self) {
        let refused = self.0.accept().unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::WouldBlock);
    }
}

fn mesh(url: &str) -> Task {
    Task::Mesh(MeshParams {
        image_url: url.into(),
        ..Default::default()
    })
}

/// The input's name in every message about [`mesh`].
fn unfetched() -> JobInputError {
    JobInputError::Unfetched {
        input: "the input image".into(),
    }
}

fn not_allowed() -> JobInputError {
    JobInputError::NotAllowed {
        input: "the input image".into(),
    }
}

/// The rule with canned name lookups, one answer per lookup, and the names it was asked.
fn resolving(answers: Vec<Vec<&'static str>>) -> (Rule, Rc<RefCell<Vec<String>>>) {
    let asked = Rc::new(RefCell::new(Vec::new()));
    let answers = RefCell::new(answers.into_iter());
    let lookup = {
        let asked = asked.clone();
        move |host: &str, port: u16| {
            asked.borrow_mut().push(host.to_string());
            let answer = answers.borrow_mut().next().expect("one lookup too many");
            Ok(answer
                .into_iter()
                .map(|ip| SocketAddr::new(ip.parse().unwrap(), port))
                .collect())
        }
    };
    let rule = Rule {
        lookup: Box::new(lookup),
        ..Rule::of(None)
    };
    (rule, asked)
}

#[test]
fn the_studios_own_input_is_fetched_with_its_token_and_put_inline() {
    let studio = Server::answering(vec![ok(PNG)]);
    let task = bring_in(
        mesh(&format!("{}/input", studio.origin)),
        studio.credential(),
    )
    .unwrap();
    let Task::Mesh(params) = task else {
        panic!("a mesh stays a mesh");
    };
    assert!(params.image_url.starts_with("data:image/png;base64,"));
    assert_eq!(picture(&params.image_url).unwrap(), PNG);
    let requests = studio.requests();
    assert_eq!(requests.len(), 1);
    assert!(
        requests[0].contains("authorization: bearer tok-studio"),
        "{requests:?}"
    );
}

#[test]
fn inline_inputs_and_absent_ones_pass_untouched() {
    let task = Task::Image(ImageParams {
        init_image_url: Some("data:image/png;base64,UE5H".into()),
        mask_url: Some(String::new()),
        ..Default::default()
    });
    let Task::Image(params) = bring_in(task, None).unwrap() else {
        panic!("an image stays an image");
    };
    assert_eq!(
        params.init_image_url.as_deref(),
        Some("data:image/png;base64,UE5H")
    );
    assert_eq!(params.mask_url.as_deref(), Some(""));
    assert_eq!(params.ref_image_url, None);
}

#[test]
fn every_address_a_task_names_is_held_to_the_rule() {
    let bad = || Some("http://192.0.2.1/x".to_string());
    let tasks = [
        Task::Image(ImageParams {
            init_image_url: bad(),
            ..Default::default()
        }),
        Task::Image(ImageParams {
            ref_image_url: bad(),
            ..Default::default()
        }),
        Task::Image(ImageParams {
            mask_url: bad(),
            ..Default::default()
        }),
        Task::Video(VideoParams {
            init_image_url: bad(),
            ..Default::default()
        }),
        Task::Llm(LlmParams {
            images: vec!["data:image/png;base64,UE5H".into(), bad().unwrap()],
            ..Default::default()
        }),
        Task::AudioStt(AudioSttParams {
            input_url: bad().unwrap(),
            ..Default::default()
        }),
        sound(bad()),
        Task::Svg(SvgParams {
            image_url: bad().unwrap(),
            ..Default::default()
        }),
        mesh("http://192.0.2.1/x"),
    ];
    for task in tasks {
        let kind = task.kind();
        let error = bring_in(task, None).unwrap_err();
        assert!(error.is_permanent(), "{kind:?}: {error}");
    }
}

fn sound(init_audio_url: Option<String>) -> Task {
    Task::Sound(SoundParams {
        prompt: "a knock".into(),
        seconds: 0.35,
        seed: None,
        looped: false,
        ext: "wav".into(),
        init_audio_url,
        denoise: None,
    })
}

#[test]
fn a_sound_names_an_input_only_when_it_varies_one() {
    assert!(inputs(&mut sound(None)).is_empty());
    let mut varied = sound(Some("data:audio/wav;base64,UklGRg==".into()));
    let named = inputs(&mut varied);
    assert_eq!(named.len(), 1);
    assert_eq!(named[0].name, "the start sound");
    assert_eq!(named[0].media, Media::Audio);
    assert_eq!(named[0].max_bytes, MAX_INIT_SOUND_BYTES);
}

fn hearing(urls: &[&str]) -> Task {
    Task::AudioJudge(AudioJudgeParams {
        subject: JudgeSubject::Sound,
        brief: "a knock".into(),
        questions: vec![JudgeQuestion {
            id: "dry".into(),
            ask: "Is it dry?".into(),
            wants: JudgeAnswer::Yes,
        }],
        captions: vec![],
        takes: urls
            .iter()
            .enumerate()
            .map(|(index, url)| JudgeTake {
                id: format!("t{index}"),
                url: (*url).into(),
                unread: None,
            })
            .collect(),
        notes: 0,
    })
}

#[test]
fn a_take_that_cannot_be_had_fails_alone() {
    let server = Server::answering(vec![
        ok(b"RIFF"),
        b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n".to_vec(),
        ok(b"OggS"),
    ]);
    let studio = |path: &str| format!("{}/{path}", server.origin);
    let inline_take = "data:audio/wav;base64,UklGRg==";
    let task = hearing(&[
        &studio("a"),
        &studio("b"),
        "file:///etc/hostname",
        inline_take,
        &studio("c"),
    ]);
    let Task::AudioJudge(heard) = bring_in(task, server.credential()).unwrap() else {
        panic!("another kind")
    };
    let takes: Vec<(bool, Option<&str>)> = heard
        .takes
        .iter()
        .map(|t| (t.url.starts_with("data:audio/"), t.unread.as_deref()))
        .collect();
    let not_allowed = JobInputError::NotAllowed {
        input: "take \"t2\"".into(),
    }
    .to_string();
    assert_eq!(
        takes,
        [
            (true, None),
            (false, Some("take \"t1\" could not be fetched")),
            (false, Some(not_allowed.as_str())),
            (true, None),
            (true, None),
        ]
    );
    assert_eq!(heard.takes[3].url, inline_take);
}

#[test]
fn an_address_that_breaks_the_rule_as_written_is_never_requested() {
    let studio = Untouched::new();
    let neighbour = Untouched::new();
    let credential = StudioCredential::new(&studio.url("http"), "tok");
    for url in [
        neighbour.url("http"),
        neighbour.url("https"),
        neighbour.url("http").replace("127.0.0.1", "localhost"),
        neighbour.url("https").replace("127.0.0.1", "2130706433"),
        neighbour
            .url("https")
            .replace("127.0.0.1", "[::ffff:127.0.0.1]"),
        studio.url("https"),
        "https://192.168.1.1/".into(),
        "https://100.64.0.1/".into(),
        "https://169.254.169.254/".into(),
        "https://[::1]/".into(),
        "https://[fe80::1]/".into(),
        "http://example.com/a.png".into(),
        "ftp://example.com/a.png".into(),
        "file:///etc/hostname".into(),
        "/etc/hostname".into(),
        "not an address".into(),
    ] {
        assert_eq!(
            bring_in(mesh(&url), credential.clone()).unwrap_err(),
            not_allowed(),
            "{url}"
        );
    }
    studio.assert_untouched();
    neighbour.assert_untouched();
}

#[test]
fn a_name_is_refused_unless_every_address_it_has_is_public() {
    for addresses in [
        vec!["127.0.0.1"],
        vec!["192.168.1.20"],
        vec!["::1"],
        vec!["fe80::1"],
        vec!["::ffff:10.0.0.1"],
        vec!["1.1.1.1", "10.0.0.1"],
        vec![],
    ] {
        let (rule, asked) = resolving(vec![addresses.clone()]);
        let error = rule
            .bring_in(mesh("https://inputs.test/a.png"))
            .unwrap_err();
        assert_eq!(error, unfetched(), "{addresses:?}");
        assert_eq!(*asked.borrow(), ["inputs.test"]);
    }
}

#[test]
fn the_connection_goes_to_the_address_that_was_checked() {
    let checked = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = checked.local_addr().unwrap().port();
    let connected = std::thread::spawn(move || {
        let (mut stream, _) = checked.accept().unwrap();
        // The whole TLS record: the name may stand anywhere in it.
        let mut header = [0u8; 5];
        stream.read_exact(&mut header).unwrap();
        let length = u16::from_be_bytes([header[3], header[4]]);
        let mut hello = vec![0u8; length.into()];
        stream.read_exact(&mut hello).unwrap();
        String::from_utf8_lossy(&hello).into_owned()
    });
    // A second lookup would panic: the name is resolved once, for the check and the connection.
    let (rule, asked) = resolving(vec![vec!["127.0.0.1"]]);
    let rule = Rule {
        is_public: |ip| ip.is_loopback(),
        ..rule
    };
    let url = format!("https://inputs.test:{port}/a.png");
    assert_eq!(rule.bring_in(mesh(&url)).unwrap_err(), unfetched());
    assert_eq!(*asked.borrow(), ["inputs.test"]);
    let hello = connected.join().unwrap();
    assert!(hello.contains("inputs.test"), "a TLS hello for the name");
}

#[test]
fn a_redirect_is_held_to_the_rule_again() {
    let neighbour = Untouched::new();
    for (location, answers) in [
        (neighbour.url("http"), vec![]),
        (neighbour.url("https"), vec![]),
        ("https://192.168.1.1/a.png".into(), vec![]),
        ("https://inputs.test/a.png".into(), vec![vec!["10.0.0.1"]]),
        ("file:///etc/hostname".into(), vec![]),
    ] {
        let studio = Server::answering(vec![redirect(&location)]);
        let (rule, _) = resolving(answers);
        let rule = Rule {
            studio: studio.credential(),
            ..rule
        };
        let error = rule
            .bring_in(mesh(&format!("{}/input", studio.origin)))
            .unwrap_err();
        assert_eq!(error, unfetched(), "{location}");
    }
    neighbour.assert_untouched();
}

#[test]
fn a_redirect_within_the_studio_is_followed() {
    let studio = Server::answering(vec![redirect("/moved"), ok(PNG)]);
    bring_in(
        mesh(&format!("{}/input", studio.origin)),
        studio.credential(),
    )
    .unwrap();
    let requests = studio.requests();
    assert!(requests[1].starts_with("get /moved "), "{requests:?}");
}

#[test]
fn redirects_end() {
    let studio = Server::answering(vec![redirect("/again"); MAX_REDIRECTS + 1]);
    let error = bring_in(
        mesh(&format!("{}/input", studio.origin)),
        studio.credential(),
    )
    .unwrap_err();
    assert_eq!(error, unfetched());
    assert_eq!(studio.requests().len(), MAX_REDIRECTS + 1);
}

#[test]
fn the_error_keeps_the_answer_to_the_workers_log() {
    for (answer, logged) in [
        (
            b"HTTP/1.1 418 I'm a teapot\r\ncontent-length: 0\r\n\r\n".to_vec(),
            "418",
        ),
        (ok(b""), "an empty body"),
        (
            b"HTTP/1.1 302 Found\r\ncontent-length: 0\r\n\r\n".to_vec(),
            "without a location",
        ),
        (
            format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\n\r\n",
                MAX_IMAGE_BYTES + 1
            )
            .into_bytes(),
            "at most",
        ),
    ] {
        let studio = Server::answering(vec![answer]);
        let url = format!("{}/input", studio.origin);
        let (task, credential) = (mesh(&url), studio.credential());
        let logs = crate::test_support::capture(move || {
            let error = bring_in(task, credential).unwrap_err();
            assert!(!error.is_permanent());
            assert_eq!(
                format!("{:#}", anyhow::Error::new(error)),
                "the input image could not be fetched"
            );
        });
        assert!(logs.contains("WARN"), "{logs}");
        assert!(logs.contains(logged), "{logged}: {logs}");
        assert!(logs.contains(&url), "{logs}");
    }
}

#[test]
fn a_body_past_its_bound_is_refused_even_undeclared() {
    let mut answer = b"HTTP/1.1 200 OK\r\nconnection: close\r\n\r\n".to_vec();
    answer.extend_from_slice(PNG);
    let studio = Server::answering(vec![answer]);
    let rule = Rule::of(studio.credential());
    let url = Url::parse(&studio.origin).unwrap();
    let error = rule.follow(url, PNG.len() as u64 - 1).unwrap_err();
    assert!(
        format!("{error:#}").contains("more than 10 bytes"),
        "{error:#}"
    );
}

#[test]
fn an_inline_input_is_base64_of_the_media_it_is_read_as() {
    assert_eq!(picture("data:image/png;base64,UE5H").unwrap(), b"PNG");
    assert_eq!(audio("data:audio/wav;base64,UE5H").unwrap(), b"PNG");
    for url in [
        "data:text/plain;base64,UE5H",
        "data:audio/wav;base64,UE5H",
        "data:image/png,PNG",
        "data:image/png;base64,***",
        "data:image/png;base64,",
        "https://example.com/a.png",
        "file:///etc/hostname",
    ] {
        assert!(picture(url).is_err(), "{url}");
    }
    assert!(audio("data:image/png;base64,UE5H").is_err());
    assert!(audio("file:///etc/hostname").is_err());
}

#[test]
fn a_fetched_clip_is_put_inline_as_audio() {
    let url = inline(Media::Audio, b"RIFF");
    assert_eq!(audio(&url).unwrap(), b"RIFF");
}

#[test]
fn a_picture_is_written_under_the_extension_its_bytes_have() {
    let dir = tempfile::tempdir().unwrap();
    // The studio serves JPEG bytes under a `.webp` address: only the bytes tell the format.
    let jpeg = inline(Media::Picture, &[0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10]);
    let mislabelled = jpeg.replace("image/jpg", "image/webp");
    let path = write_picture(&mislabelled, dir.path(), "out-init").unwrap();
    assert_eq!(path, dir.path().join("out-init.jpg"));
    let unknown = write_picture("data:image/png;base64,UE5H", dir.path(), "out-mask").unwrap();
    assert_eq!(unknown, dir.path().join("out-mask.webp"));
    assert_eq!(std::fs::read(unknown).unwrap(), b"PNG");
}

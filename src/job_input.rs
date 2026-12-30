//! A job's inputs: the pictures and audio its task names by address.
//!
//! The daemon brings every input in before an engine runs ([`bring_in`]) and hands it over inline,
//! as a `data:` URL, so an engine never opens an address: it only reads inline bytes
//! ([`picture`], [`audio`], [`write_picture`]).  The addresses come from whoever queued the job,
//! so they have a rule of their own, apart from the operator's downloads ([`crate::net`]): `https`
//! on a public address, the worker's own studio, or inline data.  Spec:
//! `docs/runtime/job-inputs.md`.

mod public_address;

use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use tracing::{info, warn};
use url::{Host, Url};

use crate::net::StudioCredential;
use crate::types::{AudioJudgeParams, JudgeSubject, Task};
use crate::vision::MAX_IMAGE_BYTES;

const TRACE_TARGET: &str = "studio_worker::job_input";

/// Largest picture an image or video job edits (base, reference, mask), in bytes: a lossless 4K
/// picture fits.
pub const MAX_EDIT_PICTURE_BYTES: u64 = 100 * 1024 * 1024;

/// Largest sound a sound job varies, in bytes: two minutes of 48 kHz stereo 32-bit WAV fit.
pub const MAX_INIT_SOUND_BYTES: u64 = 64 * 1024 * 1024;

/// Largest take of a sound a judge hears, in bytes: a minute of 48 kHz stereo 16-bit WAV fits.
pub const MAX_SOUND_TAKE_BYTES: u64 = 16 * 1024 * 1024;

/// Largest take of a song a judge hears, in bytes: five minutes of 48 kHz stereo 16-bit WAV fit.
pub const MAX_SONG_TAKE_BYTES: u64 = 64 * 1024 * 1024;

/// Largest audio clip, in bytes: about an hour of 48 kHz stereo 16-bit WAV.
pub const MAX_AUDIO_BYTES: u64 = 700 * 1024 * 1024;

/// How long connecting, or any one read, may take.
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

/// Most redirects followed for one input.
const MAX_REDIRECTS: usize = 5;

/// Why a job's input is missing.  This is what the studio is told, so it never carries the address
/// or what the network answered; the worker's log does.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JobInputError {
    /// The address as written breaks the rule: it would on any worker of this studio.
    #[error(
        "{input} has an address jobs may not use: an input is https on a public address, \
         this studio's own, or inline data"
    )]
    NotAllowed { input: String },
    #[error("{input} could not be fetched")]
    Unfetched { input: String },
}

impl JobInputError {
    /// Whether the same job would fail the same way on any worker.
    pub fn is_permanent(&self) -> bool {
        matches!(self, Self::NotAllowed { .. })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Media {
    Picture,
    Audio,
}

/// One input a task names: what to call it, what it holds, how large it may be, and its address.
struct Input<'a> {
    name: String,
    media: Media,
    max_bytes: u64,
    address: &'a mut String,
}

/// Every address `task` names.
fn inputs(task: &mut Task) -> Vec<Input<'_>> {
    fn picture<'a>(name: &str, max_bytes: u64, address: &'a mut String) -> Input<'a> {
        Input {
            name: name.into(),
            media: Media::Picture,
            max_bytes,
            address,
        }
    }
    let named: Vec<Input<'_>> = match task {
        Task::Image(p) => [
            ("the init image", &mut p.init_image_url),
            ("the reference image", &mut p.ref_image_url),
            ("the mask", &mut p.mask_url),
        ]
        .into_iter()
        .filter_map(|(name, address)| {
            Some(picture(name, MAX_EDIT_PICTURE_BYTES, address.as_mut()?))
        })
        .collect(),
        Task::Video(p) => p
            .init_image_url
            .iter_mut()
            .map(|address| picture("the init image", MAX_EDIT_PICTURE_BYTES, address))
            .collect(),
        Task::Llm(p) => {
            let count = p.images.len();
            p.images
                .iter_mut()
                .enumerate()
                .map(|(index, address)| {
                    let name = format!("input image {} of {count}", index + 1);
                    picture(&name, MAX_IMAGE_BYTES, address)
                })
                .collect()
        }
        Task::Mesh(p) => vec![picture(
            "the input image",
            MAX_IMAGE_BYTES,
            &mut p.image_url,
        )],
        Task::Svg(p) => vec![picture(
            "the input image",
            MAX_IMAGE_BYTES,
            &mut p.image_url,
        )],
        Task::AudioStt(p) => vec![Input {
            name: "the input audio".into(),
            media: Media::Audio,
            max_bytes: MAX_AUDIO_BYTES,
            address: &mut p.input_url,
        }],
        Task::Sound(p) => p
            .init_audio_url
            .iter_mut()
            .map(|address| Input {
                name: "the start sound".into(),
                media: Media::Audio,
                max_bytes: MAX_INIT_SOUND_BYTES,
                address,
            })
            .collect(),
        // A hearing's takes are brought in one by one ([`Rule::bring_in_takes`]).
        Task::AudioTts(_) | Task::ModelConvert(_) | Task::Music(_) | Task::AudioJudge(_) => vec![],
    };
    named
        .into_iter()
        .filter(|input| !input.address.is_empty())
        .collect()
}

/// `task` with every input it names fetched and put inline, under the job input address rule.
/// `studio` is the studio the job came from: its own origin is allowed, and only it sees the
/// worker token.
pub fn bring_in(task: Task, studio: Option<StudioCredential>) -> Result<Task, JobInputError> {
    Rule::of(studio).bring_in(task)
}

type Lookup = dyn Fn(&str, u16) -> std::io::Result<Vec<SocketAddr>>;

/// The address rule: which addresses a job's inputs may be fetched from, and how.
struct Rule {
    studio: Option<StudioCredential>,
    /// Name resolution, and which addresses count as public: fields so a test can serve both from
    /// loopback.  [`Rule::of`] is the only way to one outside this module's tests.
    lookup: Box<Lookup>,
    is_public: fn(IpAddr) -> bool,
}

/// How an allowed address is reached.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// The worker's own studio, reached as every other request to it is.
    Studio,
    /// A public host, reached at exactly these checked addresses.
    Public(Vec<SocketAddr>),
}

/// What an address as written allows, before any name is resolved.
#[derive(Debug, PartialEq, Eq)]
enum Written {
    Studio,
    PublicIp(SocketAddr),
    Name(String, u16),
}

impl Rule {
    fn of(studio: Option<StudioCredential>) -> Self {
        Self {
            studio,
            lookup: Box::new(|host, port| Ok((host, port).to_socket_addrs()?.collect())),
            is_public: public_address::is_public,
        }
    }

    fn bring_in(&self, mut task: Task) -> Result<Task, JobInputError> {
        for input in inputs(&mut task) {
            if input.address.starts_with("data:") {
                continue;
            }
            let bytes = self.fetch(&input)?;
            *input.address = inline(input.media, &bytes);
        }
        if let Task::AudioJudge(hearing) = &mut task {
            self.bring_in_takes(hearing);
        }
        Ok(task)
    }

    /// Bring in every take of a hearing.  One that cannot be had is marked with why and fails
    /// alone; it never fails the others.
    fn bring_in_takes(&self, hearing: &mut AudioJudgeParams) {
        let max_bytes = match hearing.subject {
            JudgeSubject::Sound => MAX_SOUND_TAKE_BYTES,
            JudgeSubject::Music => MAX_SONG_TAKE_BYTES,
        };
        for take in &mut hearing.takes {
            if take.url.starts_with("data:") {
                continue;
            }
            let input = Input {
                name: format!("take {:?}", take.id),
                media: Media::Audio,
                max_bytes,
                address: &mut take.url,
            };
            match self.fetch(&input) {
                Ok(bytes) => *input.address = inline(Media::Audio, &bytes),
                Err(error) => take.unread = Some(error.to_string()),
            }
        }
    }

    /// The bytes at `input`'s address.  The log gets the whole story; the error does not.
    fn fetch(&self, input: &Input<'_>) -> Result<Vec<u8>, JobInputError> {
        let started = Instant::now();
        let refused = |error: &anyhow::Error, told: JobInputError| {
            warn!(
                target: TRACE_TARGET,
                op = "fetch",
                input = %input.name,
                url = %input.address,
                elapsed_ms = started.elapsed().as_millis() as u64,
                error = %format!("{error:#}"),
                "a job input was not fetched"
            );
            told
        };
        let url = Url::parse(input.address)
            .context("the address does not parse")
            .and_then(|url| self.written(&url).map(|_| url))
            .map_err(|e| {
                let input = input.name.clone();
                refused(&e, JobInputError::NotAllowed { input })
            })?;
        let bytes = self.follow(url, input.max_bytes).map_err(|e| {
            let input = input.name.clone();
            refused(&e, JobInputError::Unfetched { input })
        })?;
        info!(
            target: TRACE_TARGET,
            op = "fetch",
            input = %input.name,
            url = %input.address,
            bytes = bytes.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "job input fetched"
        );
        Ok(bytes)
    }

    /// Fetch `url`, holding it and every address it redirects to, to the rule.
    fn follow(&self, mut url: Url, max_bytes: u64) -> Result<Vec<u8>> {
        for _ in 0..=MAX_REDIRECTS {
            let route = self.route(&url)?;
            let response = self.request(&url, route)?;
            let status = response.status();
            if status.is_redirection() {
                let location = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .with_context(|| format!("{url}: HTTP {status} without a location"))?
                    .to_str()
                    .with_context(|| format!("{url}: an unreadable location"))?;
                url = url
                    .join(location)
                    .with_context(|| format!("{url}: redirected to {location:?}"))?;
                continue;
            }
            if !status.is_success() {
                bail!("{url}: HTTP {status}");
            }
            return read_bounded(response, max_bytes).with_context(|| url.to_string());
        }
        bail!("more than {MAX_REDIRECTS} redirects");
    }

    /// One request to `url`, over the connection its route allows and following nothing.
    fn request(&self, url: &Url, route: Route) -> Result<reqwest::blocking::Response> {
        let client = crate::net::http_client()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(FETCH_TIMEOUT)
            .user_agent(concat!("studio-worker/", env!("CARGO_PKG_VERSION")));
        let client = match route {
            Route::Studio => client,
            // A proxy would resolve the name again, on its own network.
            Route::Public(addresses) => client
                .no_proxy()
                .dns_resolver(Arc::new(CheckedAddresses(addresses))),
        }
        .build()
        .context("building the job input client")?;
        let mut request = client.get(url.clone());
        if let Some(token) = self
            .studio
            .as_ref()
            .and_then(|s| s.bearer_for(url.as_str()))
        {
            request = request.bearer_auth(token);
        }
        request.send().with_context(|| format!("GET {url}"))
    }

    /// How `url` may be reached: resolves its name once, and refuses it unless every address it
    /// has is public.
    fn route(&self, url: &Url) -> Result<Route> {
        let (host, port) = match self.written(url)? {
            Written::Studio => return Ok(Route::Studio),
            Written::PublicIp(address) => return Ok(Route::Public(vec![address])),
            Written::Name(host, port) => (host, port),
        };
        let addresses = (self.lookup)(&host, port).with_context(|| format!("resolving {host}"))?;
        if addresses.is_empty() {
            bail!("{host} has no address");
        }
        if let Some(address) = addresses.iter().find(|a| !(self.is_public)(a.ip())) {
            bail!("{host} is {}, which is not a public address", address.ip());
        }
        Ok(Route::Public(addresses))
    }

    /// What `url` allows as written, its name unresolved.
    fn written(&self, url: &Url) -> Result<Written> {
        if self.studio.as_ref().is_some_and(|s| s.serves(url)) {
            return Ok(Written::Studio);
        }
        if url.scheme() != "https" {
            bail!("{url} is neither https nor on this worker's studio");
        }
        let port = url.port_or_known_default().unwrap_or(443);
        let ip = match url.host().context("the address has no host")? {
            Host::Domain(name) => return Ok(Written::Name(name.to_string(), port)),
            Host::Ipv4(ip) => IpAddr::V4(ip),
            Host::Ipv6(ip) => IpAddr::V6(ip),
        };
        if !(self.is_public)(ip) {
            bail!("{ip} is not a public address");
        }
        Ok(Written::PublicIp(SocketAddr::new(ip, port)))
    }
}

/// Answers every name with the addresses already checked for it, so the connection goes to them
/// and the name is never resolved a second time.
struct CheckedAddresses(Vec<SocketAddr>);

impl reqwest::dns::Resolve for CheckedAddresses {
    fn resolve(&self, _name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let addresses: reqwest::dns::Addrs = Box::new(self.0.clone().into_iter());
        Box::pin(std::future::ready(Ok(addresses)))
    }
}

/// The body of `response`: something, and at most `max_bytes` of it.
fn read_bounded(response: reqwest::blocking::Response, max_bytes: u64) -> Result<Vec<u8>> {
    if let Some(length) = response.content_length().filter(|l| *l > max_bytes) {
        bail!("{length} bytes; at most {max_bytes}");
    }
    let mut bytes = Vec::new();
    response
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .context("reading the body")?;
    if bytes.len() as u64 > max_bytes {
        bail!("more than {max_bytes} bytes");
    }
    if bytes.is_empty() {
        bail!("an empty body");
    }
    Ok(bytes)
}

/// `bytes` as a `data:` URL.
fn inline(media: Media, bytes: &[u8]) -> String {
    let kind = match media {
        Media::Picture => format!(
            "image/{}",
            crate::engine::download::sniff_image_extension(bytes).unwrap_or("unknown")
        ),
        Media::Audio => "audio/unknown".into(),
    };
    format!(
        "data:{kind};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

/// The bytes of an inline picture: `data:image/<type>;base64,<bytes>`.  Anything else is refused.
pub fn picture(url: &str) -> Result<Vec<u8>> {
    decode_inline(url, "image")
}

/// The bytes of an inline audio clip: `data:audio/<type>;base64,<bytes>`.  Anything else is
/// refused.
pub fn audio(url: &str) -> Result<Vec<u8>> {
    decode_inline(url, "audio")
}

fn decode_inline(url: &str, media: &str) -> Result<Vec<u8>> {
    let Some(rest) = url
        .strip_prefix("data:")
        .and_then(|rest| rest.strip_prefix(media))
        .and_then(|rest| rest.strip_prefix('/'))
    else {
        bail!("an inline input must be a data:{media}/... URL");
    };
    let Some((_, payload)) = rest.split_once(";base64,") else {
        bail!("an inline input must be base64: data:{media}/<type>;base64,<bytes>");
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload)
        .context("decoding the inline input")?;
    if bytes.is_empty() {
        bail!("the inline input is empty");
    }
    Ok(bytes)
}

/// Write an inline picture into `dir` as `<stem>.<ext>` and return its path.  The extension is the
/// one its bytes have (`webp` when they say nothing): `sd-cli` picks its decoder from it.
pub fn write_picture(url: &str, dir: &Path, stem: &str) -> Result<PathBuf> {
    let bytes = picture(url)?;
    let extension = crate::engine::download::sniff_image_extension(&bytes).unwrap_or("webp");
    let path = dir.join(format!("{stem}.{extension}"));
    std::fs::write(&path, &bytes)
        .inspect_err(|_| crate::engine::download::remove_temp_file(&path))
        .with_context(|| format!("writing {}", path.display()))?;
    info!(
        target: TRACE_TARGET,
        op = "write",
        path = %path.display(),
        bytes = bytes.len(),
        "job input written for the engine"
    );
    Ok(path)
}

#[cfg(test)]
mod tests;

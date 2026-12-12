//! Moving to the studio's announced URL by a software update alone
//! (docs/runtime/relocation.md).
//!
//! Every studio's `welcome` may carry `canonicalUrl`: where it wants workers to connect.  A worker
//! whose URL differs probes the new URL with its own token and moves only when that studio knows
//! it.  It keeps the URL it left (`relocated_from`) until its first welcome at the new one; any
//! failure before that welcome sends it back, and it will not try that move again for a while.
//! The worker wire is the same on every studio, so a move never loses a job.

use std::time::{Duration, Instant};

use crate::config::Config;

/// How long a worker that fell back leaves the announced URL alone before probing it again.
pub const RETRY_AFTER_FALLBACK: Duration = Duration::from_secs(60 * 60);

/// Two studio URLs name the same studio: equal after their trailing slashes and the
/// `/graphics/api` suffix a config may carry.
pub fn same_studio(a: &str, b: &str) -> bool {
    normalised(a) == normalised(b)
}

fn normalised(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    trimmed
        .strip_suffix("/graphics/api")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

/// Only an `https` URL is ever a move target, so an announcement cannot downgrade a worker to
/// plain HTTP; `http` on a loopback host is allowed for local studios.
pub fn acceptable_target(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    match parsed.scheme() {
        "https" => parsed.host_str().is_some(),
        "http" => matches!(parsed.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")),
        _ => false,
    }
}

/// What a welcome's announcement asks of this worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Announcement {
    /// No announcement, or it names the studio the worker is on.
    Stay,
    /// A different, acceptable studio: probe it, and move if it knows this worker.
    Probe(String),
    /// A different URL this worker never moves to (not https, or unparsable).
    Refused(String),
}

pub fn read_announcement(current: &str, canonical: Option<&str>) -> Announcement {
    match canonical.map(str::trim) {
        None | Some("") => Announcement::Stay,
        Some(url) if same_studio(current, url) => Announcement::Stay,
        Some(url) if acceptable_target(url) => {
            Announcement::Probe(url.trim_end_matches('/').to_string())
        }
        Some(url) => Announcement::Refused(url.to_string()),
    }
}

/// Move to `target`, remembering the URL left behind.
pub fn move_to(cfg: &mut Config, target: &str) {
    let left = std::mem::replace(&mut cfg.api_base_url, format!("{target}/"));
    cfg.relocated_from = Some(left);
}

/// A move is unconfirmed until the first welcome at the new URL.
pub fn unconfirmed(cfg: &Config) -> bool {
    cfg.relocated_from.is_some()
}

/// The first welcome at the new URL: the move holds, the old URL is forgotten.  True when a move
/// was confirmed (the config changed).
pub fn confirm(cfg: &mut Config) -> bool {
    cfg.relocated_from.take().is_some()
}

/// Go back to the URL left behind; answers the URL given up, or `None` when there was no move.
pub fn fall_back(cfg: &mut Config) -> Option<String> {
    let previous = cfg.relocated_from.take()?;
    Some(std::mem::replace(&mut cfg.api_base_url, previous))
}

/// The runtime memory of a failed move: which URL, and when it may be probed again.
#[derive(Debug, Default)]
pub struct Cooldown {
    refused: Option<(String, Instant)>,
}

impl Cooldown {
    pub fn note_fallback(&mut self, url: &str, now: Instant) {
        self.refused = Some((normalised(url), now));
    }

    pub fn allows(&self, url: &str, now: Instant) -> bool {
        match &self.refused {
            Some((refused, at)) if *refused == normalised(url) => {
                now.duration_since(*at) >= RETRY_AFTER_FALLBACK
            }
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_at(url: &str) -> Config {
        Config {
            api_base_url: url.into(),
            ..Config::default()
        }
    }

    #[test]
    fn names_the_same_studio_whatever_its_trailing_slash_or_wire_suffix() {
        assert!(same_studio(
            "https://studio.minis.gg/",
            "https://studio.minis.gg"
        ));
        assert!(same_studio(
            "https://studio.minis.gg/graphics/api",
            "https://STUDIO.minis.gg/"
        ));
        assert!(!same_studio(
            "https://studio.minis.gg/",
            "https://studio.takken.io"
        ));
    }

    #[test]
    fn moves_only_to_https_or_a_loopback_studio() {
        assert!(acceptable_target("https://studio.takken.io"));
        assert!(acceptable_target("http://127.0.0.1:5400"));
        assert!(!acceptable_target("http://studio.takken.io"));
        assert!(!acceptable_target("ftp://studio.takken.io"));
        assert!(!acceptable_target("not a url"));
    }

    #[test]
    fn reads_an_announcement() {
        let here = "https://studio.minis.gg/";
        assert_eq!(read_announcement(here, None), Announcement::Stay);
        assert_eq!(read_announcement(here, Some("  ")), Announcement::Stay);
        assert_eq!(
            read_announcement(here, Some("https://studio.minis.gg")),
            Announcement::Stay
        );
        assert_eq!(
            read_announcement(here, Some("https://studio.takken.io/")),
            Announcement::Probe("https://studio.takken.io".into())
        );
        assert_eq!(
            read_announcement(here, Some("http://evil.example")),
            Announcement::Refused("http://evil.example".into())
        );
    }

    #[test]
    fn moves_remembering_where_it_came_from_and_confirms_on_the_first_welcome() {
        let mut cfg = config_at("https://studio.minis.gg/");
        move_to(&mut cfg, "https://studio.takken.io");
        assert_eq!(cfg.api_base_url, "https://studio.takken.io/");
        assert_eq!(
            cfg.relocated_from.as_deref(),
            Some("https://studio.minis.gg/")
        );
        assert!(unconfirmed(&cfg));
        assert!(confirm(&mut cfg));
        assert!(!unconfirmed(&cfg));
        assert!(!confirm(&mut cfg), "a second welcome confirms nothing");
        assert_eq!(cfg.api_base_url, "https://studio.takken.io/");
    }

    #[test]
    fn falls_back_to_the_url_it_left_and_only_after_a_move() {
        let mut cfg = config_at("https://studio.minis.gg/");
        assert_eq!(fall_back(&mut cfg), None);
        move_to(&mut cfg, "https://studio.takken.io");
        assert_eq!(
            fall_back(&mut cfg).as_deref(),
            Some("https://studio.takken.io/")
        );
        assert_eq!(cfg.api_base_url, "https://studio.minis.gg/");
        assert_eq!(cfg.relocated_from, None);
    }

    #[test]
    fn waits_an_hour_before_trying_a_failed_move_again() {
        let start = Instant::now();
        let mut cooldown = Cooldown::default();
        assert!(cooldown.allows("https://studio.takken.io", start));
        cooldown.note_fallback("https://studio.takken.io/", start);
        assert!(!cooldown.allows("https://studio.takken.io", start));
        assert!(cooldown.allows("https://other.example", start));
        assert!(cooldown.allows("https://studio.takken.io", start + RETRY_AFTER_FALLBACK));
    }
}

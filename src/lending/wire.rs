//! What the daemon tells about lending and what it can be asked (`GET /daemon/status`,
//! `PUT /daemon/lending`), and what of it is kept in the config.
//! Rule: docs/runtime/lend-to-spinner.md.

use serde::{Deserialize, Serialize};

/// The `[lending]` part of `config.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LendingConfig {
    /// The switch **Lend to Spinner**.
    #[serde(default)]
    pub on: bool,
    /// Take jobs only while nobody uses this computer.
    #[serde(default)]
    pub only_when_idle: bool,
    /// The main this computer has joined.  A credential.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub main: Option<Main>,
    /// What the main called the image the Linux environment was made of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// When the last mishap was that the studio was told of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mishaps_told: Option<chrono::DateTime<chrono::Utc>>,
    /// Which look told it: another one starts from the beginning.
    #[serde(default)]
    pub mishaps_look: u32,
}

/// The main this computer lends to, and what lets it: never printed whole.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Main {
    /// What the person there calls it.
    pub name: String,
    /// An `https` origin.
    pub address: String,
    pub token: String,
    /// The only certificate authority its calls trust, as PEM.
    pub ca: String,
    /// It is in another house: every call goes through the studio.
    #[serde(default)]
    pub through_studio: bool,
}

impl std::fmt::Debug for Main {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Main")
            .field("name", &self.name)
            .field("address", &self.address)
            .finish_non_exhaustive()
    }
}

/// Where lending stands: docs/runtime/lend-to-spinner.md, "What it goes through".
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LendingPhase {
    #[default]
    Off,
    NeedsCode,
    Joining,
    NeedsWsl,
    InstallingWsl,
    NeedsRestart,
    Fetching,
    Importing,
    Connecting,
    Ready,
    HeldBack,
    Running,
    TryingAgain,
    Leaving,
    Removing,
}

/// `lending` in `GET /daemon/status`: everything the card shows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LendingStatus {
    pub on: bool,
    pub only_when_idle: bool,
    /// The name of the main this computer has joined.
    pub main: Option<String>,
    /// That main is in another house, and is reached through the studio.
    #[serde(default)]
    pub through_studio: bool,
    pub phase: LendingPhase,
    /// How many lent jobs run.
    pub jobs: u32,
    /// What went wrong, or how far a step is.
    pub detail: Option<String>,
    /// The Linux environment is on this computer.
    pub environment: bool,
}

/// `PUT /daemon/lending`: what the person changed; what is absent stays.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LendingChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_when_idle: Option<bool>,
    /// A lender code, as it was pasted.  A secret: never printed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl std::fmt::Debug for LendingChange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LendingChange")
            .field("on", &self.on)
            .field("only_when_idle", &self.only_when_idle)
            .field("code", &self.code.as_ref().map(|_| "(a code)"))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_is_kept_but_never_printed() {
        let main = Main {
            through_studio: false,
            name: "Desk".into(),
            address: "https://desk.example:5173".into(),
            token: "tok-secret".into(),
            ca: "PEM-secret".into(),
        };
        let printed = format!("{main:?}");
        assert!(printed.contains("Desk"), "{printed}");
        assert!(!printed.contains("secret"), "{printed}");

        let kept = LendingConfig {
            on: true,
            only_when_idle: false,
            main: Some(main),
            image: None,
            mishaps_told: Some("2026-12-26T02:05:12.123456700Z".parse().unwrap()),
            mishaps_look: 3,
        };
        let text = toml::to_string(&kept).unwrap();
        assert_eq!(toml::from_str::<LendingConfig>(&text).unwrap(), kept);
    }

    #[test]
    fn a_change_says_that_it_holds_a_code_not_which() {
        let change = LendingChange {
            on: Some(true),
            code: Some("spinner-lend-secret".into()),
            ..LendingChange::default()
        };
        let printed = format!("{change:?}");
        assert!(printed.contains("(a code)"), "{printed}");
        assert!(!printed.contains("spinner-lend"), "{printed}");
        assert_eq!(
            serde_json::to_value(LendingChange {
                on: Some(false),
                ..LendingChange::default()
            })
            .unwrap(),
            serde_json::json!({ "on": false })
        );
    }

    #[test]
    fn a_phase_travels_in_snake_case() {
        assert_eq!(
            serde_json::to_value(LendingPhase::TryingAgain).unwrap(),
            "trying_again"
        );
    }
}

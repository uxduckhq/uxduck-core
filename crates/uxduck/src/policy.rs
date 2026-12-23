//! A computer's policy file (ADR-0068 M9, M10): where its administrators
//! place it, what it says, reading it so that one that cannot be used
//! turns every feature but the floor off, watching it, and
//! `uxduck policy check`.
//!
//! ```json
//! { "uxduck": "policy/1", "organization": "Acme Aerial", "contact": "ops@acme.example",
//!   "features": { "ai": "off", "parameters": "view" },
//!   "settings": { "share-conversations": "locked" } }
//! ```

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::de::{self, Deserializer, MapAccess, Visitor};
use uxduck_contracts::dto::features::{Feature, FeatureGroup, FeatureState, PolicyFile};
use uxduck_contracts::dto::settings::LockableSetting;
use uxduck_engine::features::ComputerPolicy;

use crate::daemon::engine_task::EngineHandle;

/// The format this UXDuck reads.
pub const VERSION: &str = "policy/1";

/// A second policy file, for development and tests. It only adds a layer:
/// the system's file stays in force beside it, and the stricter of the two
/// holds each feature (M4).
pub const EXTRA_FILE: &str = "UXDUCK_POLICY_FILE";

/// Where a computer's administrators place its policy file (M9).
#[must_use]
pub fn system_path() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from("/Library/Application Support/UXDuck/policy.json")
    } else if cfg!(windows) {
        let data = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(data).join("UXDuck").join("policy.json")
    } else {
        PathBuf::from("/etc/uxduck/policy.json")
    }
}

/// The files this UXDuck reads: the system's, then the one
/// `UXDUCK_POLICY_FILE` names.
#[must_use]
pub fn paths() -> Vec<PathBuf> {
    let mut paths = vec![system_path()];
    if let Some(extra) = std::env::var_os(EXTRA_FILE).filter(|p| !p.is_empty()) {
        paths.push(PathBuf::from(extra));
    }
    paths
}

/// What is wrong with a file, and where.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "line {}, column {}: {}",
            self.line, self.column, self.message
        )
    }
}

/// A file that can be used.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    pub organization: Option<String>,
    pub contact: Option<String>,
    /// Each feature it holds below On, a group given to its features. A
    /// feature named more than once, as by itself and by its group, holds
    /// the strictest.
    pub states: BTreeMap<Feature, FeatureState>,
    /// The settings it locks to their stricter side (ADR-0068 M8).
    pub locks: BTreeSet<LockableSetting>,
}

/// Reads a policy file's text.
///
/// # Errors
/// The first problem, with its line and column.
pub fn parse(text: &str) -> Result<Policy, Problem> {
    let mut reader = serde_json::Deserializer::from_str(text);
    let policy = reader
        .deserialize_map(PolicyVisitor)
        .and_then(|policy| reader.end().map(|()| policy))
        .map_err(|error| {
            let full = error.to_string();
            let at = format!(" at line {} column {}", error.line(), error.column());
            Problem {
                line: error.line(),
                column: error.column(),
                message: full.strip_suffix(&at).unwrap_or(&full).to_owned(),
            }
        })?;
    Ok(policy)
}

/// A file as the engine takes it: none when there is none, and one that
/// exists but cannot be read or used kept with why, so every feature but
/// the floor is Off (M10).
#[must_use]
pub fn read(path: &Path) -> Option<ComputerPolicy> {
    let file = |organization, contact, error| PolicyFile {
        path: path.display().to_string(),
        organization,
        contact,
        error,
    };
    let failed = |error: String| ComputerPolicy {
        file: file(None, None, Some(error)),
        states: BTreeMap::new(),
        locks: BTreeSet::new(),
    };
    match std::fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => Some(failed(format!("it cannot be read ({error})"))),
        Ok(text) => Some(match parse(&text) {
            Ok(policy) => ComputerPolicy {
                file: file(policy.organization, policy.contact, None),
                states: policy.states,
                locks: policy.locks,
            },
            Err(problem) => failed(problem.to_string()),
        }),
    }
}

/// Every file this UXDuck reads, in order.
#[must_use]
pub fn read_all(paths: &[PathBuf]) -> Vec<ComputerPolicy> {
    paths.iter().filter_map(|path| read(path)).collect()
}

/// Reads the files again every two seconds, off the engine, and gives it
/// what changed (M12): a file placed, edited, broken or removed.
pub fn watch(engine: EngineHandle, paths: Vec<PathBuf>, mut last: Vec<ComputerPolicy>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            crate::wakes::count("policy file: watch (every 2 s)");
            let read = paths.clone();
            let Ok(now) = tokio::task::spawn_blocking(move || read_all(&read)).await else {
                break;
            };
            if now == last {
                continue;
            }
            last.clone_from(&now);
            if engine
                .run(move |e| e.set_computer_policies(&now))
                .await
                .is_err()
            {
                break;
            }
        }
    });
}

/// `uxduck policy check <file>`: whether the file can be used, and what it
/// turns off, before it is deployed.
///
/// # Errors
/// The file's problem, with its line, for a nonzero exit.
pub fn check(path: &Path) -> Result<String, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| format!("{}: cannot be read ({error})", path.display()))?;
    let policy = parse(&text).map_err(|problem| {
        format!(
            "{}:{}:{}: {}",
            path.display(),
            problem.line,
            problem.column,
            problem.message
        )
    })?;
    let mut out = format!("{} is a valid {VERSION} file", path.display());
    if let Some(organization) = &policy.organization {
        let _ = write!(out, " for {organization}");
    }
    if let Some(contact) = &policy.contact {
        let _ = write!(out, ", who to ask: {contact}");
    }
    out.push('.');
    let composed = uxduck_engine::features::compose(
        &[ComputerPolicy {
            file: PolicyFile {
                path: path.display().to_string(),
                organization: policy.organization,
                contact: policy.contact,
                error: None,
            },
            states: policy.states,
            locks: policy.locks.clone(),
        }],
        None,
    );
    let held: Vec<_> = composed
        .features
        .iter()
        .filter(|status| status.state != FeatureState::On)
        .collect();
    if held.is_empty() && composed.locks.is_empty() {
        out.push_str("\nIt turns nothing off.");
    }
    for status in held {
        let state = match status.state {
            FeatureState::View => "View only",
            FeatureState::Off | FeatureState::On => "Off",
        };
        let _ = write!(
            out,
            "\n  {}  {}: {state}",
            status.id.id(),
            status.id.title()
        );
        if status.reasons.iter().all(|r| r.needs.is_some())
            && let Some(need) = status.reasons.iter().find_map(|r| r.needs)
        {
            let _ = write!(out, ", since it needs {}", need.title());
        }
    }
    for lock in &composed.locks {
        let _ = write!(out, "\n  {}  {}: locked off", lock.id.id(), lock.id.title());
    }
    Ok(out)
}

struct PolicyVisitor;

impl<'de> Visitor<'de> for PolicyVisitor {
    type Value = Policy;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a policy file: one JSON object")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Policy, A::Error> {
        let mut policy = Policy::default();
        let mut seen: Vec<String> = Vec::new();
        while let Some(mut key) = map.next_key::<String>()? {
            // Either spelling names it, so a British one doesn't turn everything off.
            if key == "organisation" {
                "organization".clone_into(&mut key);
            }
            if seen.contains(&key) {
                return Err(de::Error::custom(format!("\"{key}\" is given twice")));
            }
            match key.as_str() {
                "uxduck" => {
                    let version: String = map.next_value()?;
                    if version != VERSION {
                        return Err(de::Error::custom(format!(
                            "\"{version}\" is not a version this UXDuck reads. It reads \"{VERSION}\""
                        )));
                    }
                }
                "organization" => policy.organization = Some(text(&map.next_value::<String>()?)?),
                "contact" => policy.contact = Some(text(&map.next_value::<String>()?)?),
                "features" => policy.states = map.next_value::<States>()?.0,
                "settings" => policy.locks = map.next_value::<Locks>()?.0,
                _ => {
                    return Err(de::Error::custom(format!(
                        "\"{key}\" is not a key of a {VERSION} file. It has uxduck, organization, contact, features and settings"
                    )));
                }
            }
            seen.push(key);
        }
        if !seen.iter().any(|key| key == "uxduck") {
            return Err(de::Error::custom(format!(
                "the file must say \"uxduck\": \"{VERSION}\""
            )));
        }
        Ok(policy)
    }
}

/// An organisation or contact as people read it: some words.
fn text<E: de::Error>(value: &str) -> Result<String, E> {
    let value = value.trim().to_owned();
    if value.is_empty() {
        return Err(E::custom("an organisation or contact needs some words"));
    }
    Ok(value)
}

/// `settings`: each setting it locks, `"locked"` (M8).
struct Locks(BTreeSet<LockableSetting>);

impl<'de> serde::Deserialize<'de> for Locks {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(LocksVisitor)
    }
}

struct LocksVisitor;

impl<'de> Visitor<'de> for LocksVisitor {
    type Value = Locks;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("settings, each \"locked\"")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Locks, A::Error> {
        let mut locks = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            let Some(setting) = LockableSetting::from_id(&key) else {
                let ids: Vec<&str> = LockableSetting::ALL
                    .into_iter()
                    .map(LockableSetting::id)
                    .collect();
                return Err(de::Error::custom(format!(
                    "\"{key}\" is not a setting a policy can lock. It can lock {}",
                    ids.join(", ")
                )));
            };
            if !locks.insert(setting) {
                return Err(de::Error::custom(format!("\"{key}\" is given twice")));
            }
            let value: String = map.next_value()?;
            if value != "locked" {
                return Err(de::Error::custom(format!(
                    "\"{value}\" is not how a setting is locked. Use \"locked\", which holds it off"
                )));
            }
        }
        Ok(Locks(locks))
    }
}

struct States(BTreeMap<Feature, FeatureState>);

impl<'de> serde::Deserialize<'de> for States {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_map(StatesVisitor)
    }
}

struct StatesVisitor;

impl<'de> Visitor<'de> for StatesVisitor {
    type Value = States;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("features and groups, each \"on\", \"view\" or \"off\"")
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<States, A::Error> {
        let mut states = BTreeMap::new();
        let mut seen: Vec<String> = Vec::new();
        while let Some(key) = map.next_key::<String>()? {
            if seen.contains(&key) {
                return Err(de::Error::custom(format!("\"{key}\" is given twice")));
            }
            let features: Vec<Feature> =
                if let Some(group) = FeatureGroup::ALL.into_iter().find(|g| g.id() == key) {
                    group.features().collect()
                } else if let Some(feature) = Feature::ALL.into_iter().find(|f| f.id() == key) {
                    vec![feature]
                } else {
                    return Err(de::Error::custom(format!(
                        "\"{key}\" is not a feature or a group. uxduck features lists them"
                    )));
                };
            let value: String = map.next_value()?;
            let state = match value.as_str() {
                "on" => FeatureState::On,
                "view" => FeatureState::View,
                "off" => FeatureState::Off,
                _ => {
                    return Err(de::Error::custom(format!(
                        "\"{value}\" is not a state. Use \"on\", \"view\" or \"off\""
                    )));
                }
            };
            for feature in features {
                let held = states.entry(feature).or_insert(state);
                *held = (*held).max(state);
            }
            seen.push(key);
        }
        states.retain(|_, state| *state != FeatureState::On);
        Ok(States(states))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a test")]

    use super::*;

    #[test]
    fn reads_groups_and_features_and_the_strictest_wins() {
        let policy = parse(
            r#"{"uxduck": "policy/1", "organization": "Acme Aerial", "contact": "ops@acme.example",
                "features": {"ai": "off", "ai-chat": "on", "parameters": "view"}}"#,
        )
        .unwrap();
        assert_eq!(policy.organization.as_deref(), Some("Acme Aerial"));
        assert_eq!(policy.contact.as_deref(), Some("ops@acme.example"));
        assert_eq!(policy.states[&Feature::AiChat], FeatureState::Off);
        assert_eq!(policy.states[&Feature::Voice], FeatureState::Off);
        assert_eq!(policy.states[&Feature::Parameters], FeatureState::View);
        assert!(!policy.states.contains_key(&Feature::Cockpit));
    }

    #[test]
    fn reads_the_settings_it_locks() {
        let policy = parse(
            r#"{"uxduck": "policy/1",
                "settings": {"share-conversations": "locked", "usage-analytics": "locked"}}"#,
        )
        .unwrap();
        assert_eq!(
            policy.locks.into_iter().collect::<Vec<_>>(),
            [
                LockableSetting::UsageAnalytics,
                LockableSetting::ShareConversations
            ]
        );
        let problem = |text: &str| parse(text).unwrap_err().message;
        assert_eq!(
            problem(r#"{"uxduck": "policy/1", "settings": {"units": "locked"}}"#),
            "\"units\" is not a setting a policy can lock. It can lock usage-analytics, share-conversations, share-flight-data, live-sharing, beta-releases, place-search"
        );
        assert_eq!(
            problem(r#"{"uxduck": "policy/1", "settings": {"live-sharing": "off"}}"#),
            "\"off\" is not how a setting is locked. Use \"locked\", which holds it off"
        );
    }

    #[test]
    fn takes_either_spelling_of_organization_once() {
        let policy = parse(r#"{"uxduck": "policy/1", "organisation": "Acme Aerial"}"#).unwrap();
        assert_eq!(policy.organization.as_deref(), Some("Acme Aerial"));
        assert_eq!(
            parse(r#"{"uxduck": "policy/1", "organization": "Acme", "organisation": "Acme"}"#)
                .unwrap_err()
                .message,
            "\"organization\" is given twice"
        );
    }

    #[test]
    fn names_the_line_and_the_problem() {
        let problem = |text: &str| parse(text).unwrap_err();
        let unknown = problem("{\n  \"uxduck\": \"policy/1\",\n  \"locks\": {}\n}");
        assert_eq!(unknown.line, 3);
        assert_eq!(
            unknown.message,
            "\"locks\" is not a key of a policy/1 file. It has uxduck, organization, contact, features and settings"
        );
        let enroll = problem("{\"uxduck\": \"policy/1\", \"enroll\": {}}");
        assert!(
            enroll.message.starts_with("\"enroll\" is not a key"),
            "{enroll}"
        );
        let feature =
            problem("{\"uxduck\": \"policy/1\",\n\"features\": {\n  \"parameter\": \"off\"}}");
        assert_eq!(feature.line, 3);
        assert_eq!(
            feature.message,
            "\"parameter\" is not a feature or a group. uxduck features lists them"
        );
        let state = problem("{\"uxduck\": \"policy/1\", \"features\": {\"ai\": \"hidden\"}}");
        assert_eq!(
            state.message,
            "\"hidden\" is not a state. Use \"on\", \"view\" or \"off\""
        );
        let syntax = problem("{\"uxduck\": \"policy/1\"\n\"organization\": \"Acme\"}");
        assert_eq!(
            (syntax.line, syntax.message.as_str()),
            (2, "expected `,` or `}`")
        );
        assert_eq!(
            problem("{\"organization\": \"Acme\"}").message,
            "the file must say \"uxduck\": \"policy/1\""
        );
        assert!(
            problem("{\"uxduck\": \"policy/2\"}")
                .message
                .contains("It reads \"policy/1\"")
        );
        assert_eq!(
            problem("{\"uxduck\": \"policy/1\", \"features\": {\"ai\": \"off\", \"ai\": \"on\"}}")
                .message,
            "\"ai\" is given twice"
        );
        for text in ["", "[]", "{\"uxduck\": \"policy/1\"} {}"] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_missing_file_adds_nothing_and_an_unreadable_one_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        assert_eq!(read(&path), None);
        std::fs::write(
            &path,
            "{\"uxduck\": \"policy/1\", \"features\": {\"ai\": off}}",
        )
        .unwrap();
        let broken = read(&path).unwrap();
        assert!(
            broken
                .file
                .error
                .as_deref()
                .unwrap()
                .starts_with("line 1, column")
        );
        let all_off = uxduck_engine::features::compose(&[broken], None);
        assert!(
            all_off
                .features
                .iter()
                .all(|s| s.state == FeatureState::Off)
        );
        std::fs::write(
            &path,
            "{\"uxduck\": \"policy/1\", \"organization\": \"Acme Aerial\"}",
        )
        .unwrap();
        let fine = read(&path).unwrap();
        assert_eq!(fine.file.error, None);
        assert_eq!(fine.file.organization.as_deref(), Some("Acme Aerial"));
        let unreadable = read(dir.path()).unwrap();
        assert!(
            unreadable
                .file
                .error
                .unwrap()
                .starts_with("it cannot be read"),
            "a folder cannot be read as a file"
        );
    }

    #[test]
    fn check_says_what_a_file_turns_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        std::fs::write(
            &path,
            "{\"uxduck\": \"policy/1\", \"organization\": \"Acme Aerial\", \"features\": {\"parameters\": \"off\", \"cockpit\": \"view\"}}",
        )
        .unwrap();
        let said = check(&path).unwrap();
        assert!(
            said.contains("is a valid policy/1 file for Acme Aerial."),
            "{said}"
        );
        assert!(said.contains("parameters  Parameters: Off"), "{said}");
        assert!(
            said.contains("tuning  Tuning: Off, since it needs Parameters"),
            "{said}"
        );
        assert!(said.contains("cockpit  Cockpit: View only"), "{said}");
        std::fs::write(
            &path,
            "{\"uxduck\": \"policy/1\", \"settings\": {\"share-conversations\": \"locked\"}}",
        )
        .unwrap();
        let said = check(&path).unwrap();
        assert!(
            said.contains("share-conversations  Sharing chats with UXDuck: locked off"),
            "{said}"
        );
        assert!(!said.contains("turns nothing off"), "{said}");
        std::fs::write(
            &path,
            "{\"uxduck\": \"policy/1\",\n \"features\": {\"ai\": \"of\"}}",
        )
        .unwrap();
        let wrong = check(&path).unwrap_err();
        assert!(
            wrong.ends_with(":2:25: \"of\" is not a state. Use \"on\", \"view\" or \"off\""),
            "{wrong}"
        );
    }
}

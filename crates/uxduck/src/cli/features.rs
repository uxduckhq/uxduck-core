//! `uxduck features` (ADR-0068 M1, M9): every feature by group, with what
//! it covers, what it needs, what View only means and what this computer's
//! policy file holds, and the reference page in `docs/site/features.md`
//! generated from the same list (ADR-0045 D3).

use std::fmt::Write;

use uxduck_contracts::dto::features::{FeatureState, feature_groups};

const FLOOR: &str = "The core is never turned off: the vehicle's warnings and messages, \
notifications and approvals, spoken alarms, airspace alerts, every vehicle on the map and in \
Telemetry, Land, RTL, Brake or Loiter and Disarm for anyone whose Cockpit is On, \
Settings › Account, Help and About.";

pub fn print(json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&feature_groups()).unwrap_or_default()
        );
        return;
    }
    let files = crate::policy::read_all(&crate::policy::paths());
    let held = uxduck_engine::features::compose(&files, None);
    let mut text = String::new();
    for group in feature_groups() {
        let _ = writeln!(text, "{}", group.title);
        for feature in group.features {
            let status = held.status(feature.id);
            let state = match status.state {
                FeatureState::On => String::new(),
                FeatureState::View => "  (View only on this computer)".into(),
                FeatureState::Off => "  (Off on this computer)".into(),
            };
            let _ = writeln!(text, "  {}  {}{state}", feature.id.id(), feature.title);
            let _ = writeln!(text, "    {}", feature.covers);
            if !feature.needs.is_empty() {
                let needs: Vec<_> = feature.needs.iter().map(|need| need.id()).collect();
                let _ = writeln!(text, "    Needs: {}", needs.join(", "));
            }
            if let Some(view_only) = feature.view_only {
                let _ = writeln!(text, "    View only: {view_only}");
            }
        }
        text.push('\n');
    }
    let _ = writeln!(text, "{FLOOR}");
    if files.is_empty() {
        let _ = write!(
            text,
            "This computer has no policy file at {}, so every feature is On.",
            crate::policy::system_path().display()
        );
    }
    for file in &files {
        let file = &file.file;
        let _ = match (&file.error, &file.organization) {
            (Some(error), _) => writeln!(
                text,
                "This computer's policy file {} cannot be used: {error}. Every feature but the core is Off until it is fixed.",
                file.path
            ),
            (None, Some(organization)) => {
                writeln!(text, "Policy file: {}, from {organization}.", file.path)
            }
            (None, None) => writeln!(text, "Policy file: {}.", file.path),
        };
    }
    println!("{}", text.trim_end());
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "a test")]

    use uxduck_contracts::dto::features::Feature;

    use super::*;

    const POLICY: &str = "A computer's policy file can turn features off or make them View only. \
    `uxduck features` shows what this computer's file holds, and Managing UXDuck on your computers \
    says how to write one.";

    fn ids(features: &[Feature]) -> String {
        features
            .iter()
            .map(|feature| format!("`{}`", feature.id()))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// `docs/site/features.md`, from the list `uxduck features` prints.
    fn reference_page() -> String {
        let mut page = String::from(
            "---\n\
             title: Feature list\n\
             search: UXDuck's features, what each covers and what View only means\n\
             order: 20\n\
             group: Debug and integrate\n\
             summary: Every feature, what it covers, what it needs and what View only means.\n\
             ---\n\n",
        );
        let _ = writeln!(
            page,
            "Each part of UXDuck belongs to one of these features or to the core. A feature is On, \
             View only or Off. View only keeps what a feature shows and none of what it changes. A \
             feature that needs another is held as far as that one is: Off while it is Off, and View \
             only while it is View only.\n\n{FLOOR}\n\n{POLICY}\n\n\
             This page is generated from the same list a terminal prints:\n\n\
             ```sh\nuxduck features\nuxduck features --json\n```"
        );
        for group in feature_groups() {
            let _ = writeln!(page, "\n## {}\n", group.title);
            let _ = writeln!(page, "| Feature | What it covers | Needs | View only |");
            let _ = writeln!(page, "| --- | --- | --- | --- |");
            for feature in group.features {
                let _ = writeln!(
                    page,
                    "| {} (`{}`) | {} | {} | {} |",
                    feature.title,
                    feature.id.id(),
                    feature.covers.replace('|', "\\|"),
                    ids(&feature.needs),
                    feature.view_only.as_deref().unwrap_or("")
                );
            }
        }
        page
    }

    /// Rewritten with `UXDUCK_BLESS_DOCS=1`.
    #[test]
    fn the_reference_page_is_the_list() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/site/features.md");
        let page = reference_page();
        if std::env::var_os("UXDUCK_BLESS_DOCS").is_some() {
            std::fs::write(&path, &page).unwrap();
        }
        let current = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        assert!(
            current == page,
            "docs/site/features.md is not the list `uxduck features` prints: run \
             UXDUCK_BLESS_DOCS=1 cargo test -p uxduck the_reference_page_is_the_list"
        );
    }

    #[test]
    fn every_line_is_free_of_semicolons() {
        assert!(!reference_page().contains(';'));
    }
}

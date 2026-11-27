//! Project links (Help menu, About dialog).

/// This app's source repository.
pub const GITHUB: &str = "https://github.com/vonsamurai/negcraft-app";
/// The user documentation (docs/ in the repository).
pub const HELP: &str = "https://github.com/vonsamurai/negcraft-app/tree/main/docs";
/// Where feedback and bug reports go.
pub const FEEDBACK: &str = "https://github.com/vonsamurai/negcraft-app/issues/new";
/// LightCraft, the project this app is a fork of (named in the About dialog as its origin).
pub const UPSTREAM: &str = "https://github.com/storytold/lightcraft";

/// (UI command id, menu label, URL) for each link, in Help-menu order.
pub const LINKS: &[(&str, &str, &str)] =
    &[("app.help", "NegCraft Help", HELP), ("app.github", "NegCraft on GitHub", GITHUB), ("app.feedback", "Send Feedback…", FEEDBACK)];

/// The URL behind a link command id.
pub fn url_of(cmd: &str) -> Option<&'static str> {
    LINKS.iter().find(|(id, _, _)| *id == cmd).map(|(_, _, u)| *u)
}

/// Open `url` in the user's browser (through the host's `open_url` service).
pub fn open(app: &mut crate::LightcraftApp, url: &str) -> Result<serde_json::Value, String> {
    let open = app.services.open_url.as_mut().ok_or("can't open links here")?;
    open(url)?;
    Ok(serde_json::json!({ "url": url }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_are_https_and_point_at_this_fork() {
        for (id, label, url) in LINKS {
            assert!(url.starts_with("https://"), "{id}");
            assert!(!label.is_empty());
            assert_eq!(url_of(id), Some(*url));
        }
        assert!(HELP.starts_with(GITHUB) && FEEDBACK.starts_with(GITHUB));
        // the fork's own links never point at the upstream project or its community
        assert!(LINKS.iter().all(|(_, _, u)| !u.contains("storytold") && !u.contains("artcraft")));
    }
}

//! Which app this process is: LightCraft (the full photo editor with the NegCraft film panel) or
//! NegCraft (the standalone film-negative app built from the same code).
//!
//! The brand is chosen once, at startup, before any path is resolved ([`set`]); it decides the app
//! name, the settings folder and the default library, so the two apps never share a library or
//! preferences by accident. Unset, everything is LightCraft (tests, the CLI, the web build).

use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Brand {
    LightCraft,
    NegCraft,
}

static BRAND: OnceLock<Brand> = OnceLock::new();

/// Choose the brand. Only the first call counts; returns whether this call set it.
pub fn set(b: Brand) -> bool {
    BRAND.set(b).is_ok()
}

pub fn get() -> Brand {
    BRAND.get().copied().unwrap_or(Brand::LightCraft)
}

pub fn is_negcraft() -> bool {
    get() == Brand::NegCraft
}

impl Brand {
    /// The app's display name (window title, menus, dialogs).
    pub fn name(self) -> &'static str {
        match self {
            Brand::LightCraft => "LightCraft",
            Brand::NegCraft => "NegCraft",
        }
    }

    /// Settings folder name: `~/Library/Application Support/<this>` on macOS, `%APPDATA%\<this>`
    /// on Windows; lower-cased under `$XDG_CONFIG_HOME` elsewhere.
    pub fn config_folder(self) -> &'static str {
        self.name()
    }

    /// The default library's folder name inside Pictures.
    pub fn library_name(self) -> &'static str {
        match self {
            Brand::LightCraft => "LightCraft Library",
            Brand::NegCraft => "NegCraft Library",
        }
    }

    /// The environment variable that overrides the default library location.
    pub fn library_env(self) -> &'static str {
        match self {
            Brand::LightCraft => "LIGHTCRAFT_LIBRARY",
            Brand::NegCraft => "NEGCRAFT_LIBRARY",
        }
    }

    /// Reverse-DNS app id (Wayland app id, `.desktop` file, icon name).
    pub fn app_id(self) -> &'static str {
        match self {
            Brand::LightCraft => "ai.storyteller.lightcraft",
            Brand::NegCraft => "app.negcraft.NegCraft",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_brands_never_share_folders() {
        let (a, b) = (Brand::LightCraft, Brand::NegCraft);
        assert_ne!(a.config_folder(), b.config_folder());
        assert_ne!(a.library_name(), b.library_name());
        assert_ne!(a.library_env(), b.library_env());
        assert_ne!(a.app_id(), b.app_id());
    }
}

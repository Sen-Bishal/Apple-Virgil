//! `virgil.toml`: the project manifest.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};

use crate::platform::Platform;

pub const MANIFEST_FILE: &str = "virgil.toml";

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub app: App,
    #[serde(default)]
    pub build: Build,
    #[serde(default)]
    pub signing: Signing,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct App {
    /// Bundle and executable name, e.g. `HelloIPad`.
    pub name: String,
    pub bundle_id: String,
    pub platform: Platform,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default = "default_build_number")]
    pub build_number: String,
    /// Lowest OS version the app runs on. Defaults per platform.
    #[serde(default)]
    pub min_os: Option<String>,
    /// Extra Info.plist keys. They override the generated ones.
    #[serde(default)]
    pub info_plist: toml::Table,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    /// Source files or folders (searched recursively), relative to the manifest.
    #[serde(default = "default_sources")]
    pub sources: Vec<PathBuf>,
    /// Files, or folders whose contents, are copied into the bundle's resources.
    #[serde(default)]
    pub resources: Vec<PathBuf>,
    #[serde(default)]
    pub frameworks: Vec<String>,
    /// Libraries to link, without the `lib` prefix (`z` links libz).
    #[serde(default)]
    pub libraries: Vec<String>,
    #[serde(default)]
    pub cflags: Vec<String>,
    #[serde(default)]
    pub ldflags: Vec<String>,
    #[serde(default = "default_arch")]
    pub arch: String,
}

impl Default for Build {
    fn default() -> Self {
        Self {
            sources: default_sources(),
            resources: Vec::new(),
            frameworks: Vec::new(),
            libraries: Vec::new(),
            cflags: Vec::new(),
            ldflags: Vec::new(),
            arch: default_arch(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signing {
    /// Signing certificate and private key, exported as a .p12 file.
    pub p12: Option<PathBuf>,
    /// File whose first line is the .p12 password. If omitted, rcodesign asks for it.
    pub p12_password_file: Option<PathBuf>,
    /// Provisioning profile (`.mobileprovision`). Required for iOS and iPadOS.
    pub profile: Option<PathBuf>,
    /// Entitlements plist. If omitted, they are taken from the provisioning profile.
    pub entitlements: Option<PathBuf>,
}

fn default_version() -> String {
    "1.0".into()
}
fn default_build_number() -> String {
    "1".into()
}
fn default_sources() -> Vec<PathBuf> {
    vec![PathBuf::from("src")]
}
fn default_arch() -> String {
    "arm64".into()
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        let manifest: Manifest = toml::from_str(text)?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<()> {
        let app = &self.app;
        ensure!(
            !app.name.is_empty()
                && app
                    .name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
            "app.name `{}` must use only letters, digits, `-` or `_` (it becomes the executable name)",
            app.name
        );
        ensure!(
            app.bundle_id.contains('.')
                && app
                    .bundle_id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'),
            "app.bundle_id `{}` must look like `com.example.app` (letters, digits, `.` and `-`)",
            app.bundle_id
        );
        ensure!(
            !self.build.sources.is_empty(),
            "build.sources must list at least one file or folder"
        );
        Ok(())
    }

    pub fn min_os(&self) -> &str {
        self.app
            .min_os
            .as_deref()
            .unwrap_or(self.app.platform.default_min_os())
    }

    pub fn display_name(&self) -> &str {
        self.app.display_name.as_deref().unwrap_or(&self.app.name)
    }
}

/// Debug or release build. Each gets its own folder under `build/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildConfig {
    Debug,
    Release,
}

impl BuildConfig {
    pub fn dir_name(self) -> &'static str {
        match self {
            BuildConfig::Debug => "debug",
            BuildConfig::Release => "release",
        }
    }
}

/// A loaded manifest plus the folder it lives in.
#[derive(Debug, Clone)]
pub struct Project {
    pub root: PathBuf,
    pub manifest: Manifest,
}

impl Project {
    /// Loads `virgil.toml` from `path`, which may be the file itself or its folder.
    pub fn load(path: &Path) -> Result<Self> {
        let file = if path.is_dir() {
            path.join(MANIFEST_FILE)
        } else {
            path.to_path_buf()
        };
        let text = fs::read_to_string(&file)
            .with_context(|| format!("could not read {}", file.display()))?;
        let manifest =
            Manifest::parse(&text).with_context(|| format!("invalid {}", file.display()))?;
        let root = match file.parent() {
            Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
            _ => PathBuf::from("."),
        };
        Ok(Self {
            root: std::path::absolute(&root)?,
            manifest,
        })
    }

    /// Resolves a manifest path relative to the project folder. Rebuilding the path from its
    /// components turns `signing/dev.p12` into `signing\dev.p12` on Windows.
    pub fn resolve(&self, path: &Path) -> PathBuf {
        let native: PathBuf = path.components().collect();
        if native.is_absolute() {
            native
        } else {
            self.root.join(native)
        }
    }

    pub fn name(&self) -> &str {
        &self.manifest.app.name
    }

    pub fn build_dir(&self, config: BuildConfig) -> PathBuf {
        self.root.join("build").join(config.dir_name())
    }

    pub fn bundle_dir(&self, config: BuildConfig) -> PathBuf {
        self.build_dir(config).join(format!("{}.app", self.name()))
    }

    pub fn package_path(&self, config: BuildConfig) -> PathBuf {
        self.build_dir(config).join(format!(
            "{}.{}",
            self.name(),
            self.manifest.app.platform.package_extension()
        ))
    }

    pub fn entitlements_path(&self, config: BuildConfig) -> PathBuf {
        self.build_dir(config)
            .join(format!("{}.entitlements", self.name()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_manifest_gets_defaults() {
        let m = Manifest::parse(
            r#"
            [app]
            name = "Hello"
            bundle_id = "com.example.hello"
            platform = "ipados"
            "#,
        )
        .unwrap();
        assert_eq!(m.min_os(), "16.0");
        assert_eq!(m.build.sources, vec![PathBuf::from("src")]);
        assert_eq!(m.build.arch, "arm64");
        assert_eq!(m.app.version, "1.0");
        assert!(m.signing.p12.is_none());
    }

    #[test]
    fn rejects_bad_bundle_id() {
        let err = Manifest::parse(
            r#"
            [app]
            name = "Hello"
            bundle_id = "hello world"
            platform = "ios"
            "#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("bundle_id"), "{err}");
    }

    #[test]
    fn rejects_unknown_keys() {
        assert!(
            Manifest::parse(
                r#"
                [app]
                name = "Hello"
                bundle_id = "com.example.hello"
                platform = "ios"
                bundel_id = "typo"
                "#,
            )
            .is_err()
        );
    }
}

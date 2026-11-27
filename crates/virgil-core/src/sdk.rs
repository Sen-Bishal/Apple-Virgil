//! Apple SDKs (`iPhoneOS.sdk`, `MacOSX.sdk`) and the registry of the ones the user has added.
//!
//! virgil never ships an SDK. Apple's Xcode and Apple SDKs Agreement governs its use, so each
//! user supplies their own copy.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};

use crate::platform::Platform;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sdk {
    /// e.g. `iphoneos18.2`
    pub canonical_name: String,
    /// `PLATFORM_NAME`, e.g. `iphoneos` or `macosx`
    pub platform_name: String,
    /// e.g. `18.2`
    pub version: String,
    pub path: PathBuf,
}

impl Sdk {
    pub fn supports(&self, platform: Platform) -> bool {
        self.platform_name == platform.sdk_platform_name()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SdkSettings {
    canonical_name: String,
    version: String,
    #[serde(default)]
    default_properties: DefaultProperties,
}

#[derive(Deserialize, Default)]
struct DefaultProperties {
    #[serde(rename = "PLATFORM_NAME")]
    platform_name: Option<String>,
}

/// Reads an SDK folder (e.g. `.../SDKs/iPhoneOS.sdk`) and works out what it is.
pub fn inspect(path: &Path) -> Result<Sdk> {
    ensure!(path.is_dir(), "{} is not a folder", path.display());
    let settings = read_settings(path)?;
    ensure!(
        path.join("usr").join("include").is_dir()
            && path.join("System").join("Library").join("Frameworks").is_dir(),
        "{} is missing usr/include or System/Library/Frameworks. If you copied it from a Mac, \
         copy it with symlinks resolved (for example `tar -chzf` on the Mac).",
        path.display()
    );
    let platform_name = settings
        .default_properties
        .platform_name
        .unwrap_or_else(|| {
            settings
                .canonical_name
                .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
                .to_string()
        })
        .to_ascii_lowercase();
    Ok(Sdk {
        canonical_name: settings.canonical_name,
        platform_name,
        version: settings.version,
        path: std::path::absolute(path)?,
    })
}

/// Just the SDK's version, e.g. `18.2`, from its SDKSettings file.
pub(crate) fn read_version(path: &Path) -> Result<String> {
    Ok(read_settings(path)?.version)
}

fn read_settings(path: &Path) -> Result<SdkSettings> {
    let json = path.join("SDKSettings.json");
    let plist_file = path.join("SDKSettings.plist");
    let settings: SdkSettings = if json.is_file() {
        serde_json::from_slice(&fs::read(&json)?)
            .with_context(|| format!("could not parse {}", json.display()))?
    } else if plist_file.is_file() {
        plist::from_file(&plist_file)
            .with_context(|| format!("could not parse {}", plist_file.display()))?
    } else {
        bail!(
            "{} has no SDKSettings.json or SDKSettings.plist. Point at the `.sdk` folder itself, \
             for example `...\\SDKs\\iPhoneOS.sdk`.",
            path.display()
        );
    };
    Ok(settings)
}

/// Splits `18.2.1` into `[18, 2, 1]` so versions compare numerically.
pub fn version_key(version: &str) -> Vec<u32> {
    version
        .split('.')
        .map(|part| part.parse().unwrap_or(0))
        .collect()
}

/// SDKs the user has added, stored as JSON in virgil's data folder.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub sdks: Vec<Sdk>,
}

impl Registry {
    /// `%VIRGIL_HOME%` if set, otherwise `%LOCALAPPDATA%\apple-virgil`.
    pub fn home_dir() -> Result<PathBuf> {
        if let Some(home) = std::env::var_os("VIRGIL_HOME") {
            return Ok(PathBuf::from(home));
        }
        dirs::data_local_dir()
            .map(|d| d.join("apple-virgil"))
            .context("could not find a local data folder; set VIRGIL_HOME")
    }

    pub fn default_path() -> Result<PathBuf> {
        Ok(Self::home_dir()?.join("sdks.json"))
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let bytes = fs::read(path).with_context(|| format!("could not read {}", path.display()))?;
        serde_json::from_slice(&bytes).with_context(|| format!("could not parse {}", path.display()))
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, serde_json::to_vec_pretty(self)?)
            .with_context(|| format!("could not write {}", path.display()))
    }

    /// Adds an SDK, replacing any earlier entry with the same canonical name.
    pub fn add(&mut self, sdk: Sdk) {
        self.sdks.retain(|s| s.canonical_name != sdk.canonical_name);
        self.sdks.push(sdk);
        self.sdks.sort_by(|a, b| {
            (&a.platform_name, version_key(&a.version))
                .cmp(&(&b.platform_name, version_key(&b.version)))
        });
    }

    /// The newest SDK that can build for `platform`.
    pub fn find(&self, platform: Platform) -> Option<&Sdk> {
        self.sdks
            .iter()
            .filter(|s| s.supports(platform))
            .max_by_key(|s| version_key(&s.version))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::fake_sdk;

    #[test]
    fn inspects_json_sdk() {
        let tmp = tempfile::tempdir().unwrap();
        let path = fake_sdk(tmp.path(), "iphoneos", "18.2");
        let sdk = inspect(&path).unwrap();
        assert_eq!(sdk.canonical_name, "iphoneos18.2");
        assert_eq!(sdk.platform_name, "iphoneos");
        assert_eq!(sdk.version, "18.2");
        assert!(sdk.supports(Platform::Ipados));
        assert!(!sdk.supports(Platform::Macos));
    }

    #[test]
    fn inspects_plist_sdk_without_platform_name() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("MacOSX.sdk");
        fs::create_dir_all(path.join("usr/include")).unwrap();
        fs::create_dir_all(path.join("System/Library/Frameworks")).unwrap();
        let mut dict = plist::Dictionary::new();
        dict.insert("CanonicalName".into(), "macosx15.1".into());
        dict.insert("Version".into(), "15.1".into());
        plist::Value::Dictionary(dict)
            .to_file_xml(path.join("SDKSettings.plist"))
            .unwrap();
        let sdk = inspect(&path).unwrap();
        assert_eq!(sdk.platform_name, "macosx");
    }

    #[test]
    fn rejects_folder_without_settings() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(inspect(tmp.path()).is_err());
    }

    #[test]
    fn registry_finds_newest_and_round_trips() {
        let tmp = tempfile::tempdir().unwrap();
        let mut reg = Registry::default();
        reg.add(inspect(&fake_sdk(&tmp.path().join("a"), "iphoneos", "17.5")).unwrap());
        reg.add(inspect(&fake_sdk(&tmp.path().join("b"), "iphoneos", "18.10")).unwrap());
        reg.add(inspect(&fake_sdk(&tmp.path().join("c"), "iphoneos", "18.2")).unwrap());
        reg.add(inspect(&fake_sdk(&tmp.path().join("d"), "macosx", "15.0")).unwrap());
        assert_eq!(reg.find(Platform::Ios).unwrap().version, "18.10");
        assert_eq!(reg.find(Platform::Macos).unwrap().version, "15.0");

        let file = tmp.path().join("sdks.json");
        reg.save_to(&file).unwrap();
        let loaded = Registry::load_from(&file).unwrap();
        assert_eq!(loaded.sdks.len(), 4);
    }
}

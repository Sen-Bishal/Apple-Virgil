//! The `.app` bundle: folder layout, Info.plist and resources.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use plist::{Dictionary, Value};
use walkdir::WalkDir;

use crate::manifest::{BuildConfig, Project};
use crate::platform::Platform;
use crate::sdk::Sdk;

/// Where things go inside a bundle. iOS bundles are flat; macOS bundles use `Contents/`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    pub contents: PathBuf,
    pub executable_dir: PathBuf,
    pub resources_dir: PathBuf,
    pub info_plist: PathBuf,
}

pub fn layout(platform: Platform, bundle_dir: &Path) -> Layout {
    if platform.is_mac() {
        let contents = bundle_dir.join("Contents");
        Layout {
            executable_dir: contents.join("MacOS"),
            resources_dir: contents.join("Resources"),
            info_plist: contents.join("Info.plist"),
            contents,
        }
    } else {
        Layout {
            contents: bundle_dir.to_path_buf(),
            executable_dir: bundle_dir.to_path_buf(),
            resources_dir: bundle_dir.to_path_buf(),
            info_plist: bundle_dir.join("Info.plist"),
        }
    }
}

/// Generates Info.plist. Keys from `[app.info_plist]` in the manifest win over generated ones.
pub fn info_plist(project: &Project, sdk: &Sdk) -> Dictionary {
    let m = &project.manifest;
    let app = &m.app;
    let platform = app.platform;
    let s = |v: &str| Value::String(v.to_string());
    let list = |items: &[&str]| Value::Array(items.iter().map(|v| s(v)).collect());

    let mut d = Dictionary::new();
    d.insert("CFBundleDevelopmentRegion".into(), s("en"));
    d.insert("CFBundleDisplayName".into(), s(m.display_name()));
    d.insert("CFBundleExecutable".into(), s(&app.name));
    d.insert("CFBundleIdentifier".into(), s(&app.bundle_id));
    d.insert("CFBundleInfoDictionaryVersion".into(), s("6.0"));
    d.insert("CFBundleName".into(), s(&app.name));
    d.insert("CFBundlePackageType".into(), s("APPL"));
    d.insert("CFBundleShortVersionString".into(), s(&app.version));
    d.insert("CFBundleVersion".into(), s(&app.build_number));
    d.insert(
        "CFBundleSupportedPlatforms".into(),
        list(&[platform.bundle_platform()]),
    );
    d.insert("DTPlatformName".into(), s(platform.sdk_platform_name()));
    d.insert("DTPlatformVersion".into(), s(&sdk.version));
    d.insert("DTSDKName".into(), s(&sdk.canonical_name));

    if platform.is_mac() {
        d.insert("LSMinimumSystemVersion".into(), s(m.min_os()));
        d.insert("NSPrincipalClass".into(), s("NSApplication"));
        d.insert("NSHighResolutionCapable".into(), Value::Boolean(true));
    } else {
        d.insert("MinimumOSVersion".into(), s(m.min_os()));
        d.insert("LSRequiresIPhoneOS".into(), Value::Boolean(true));
        d.insert(
            "UIDeviceFamily".into(),
            Value::Array(
                platform
                    .device_families()
                    .iter()
                    .map(|&f| Value::Integer(f.into()))
                    .collect(),
            ),
        );
        d.insert("UIRequiredDeviceCapabilities".into(), list(&["arm64"]));
        // An empty UILaunchScreen gives a plain launch screen without a storyboard (iOS 14+).
        d.insert("UILaunchScreen".into(), Value::Dictionary(Dictionary::new()));
        d.insert(
            "UISupportedInterfaceOrientations".into(),
            list(&[
                "UIInterfaceOrientationPortrait",
                "UIInterfaceOrientationLandscapeLeft",
                "UIInterfaceOrientationLandscapeRight",
            ]),
        );
        d.insert(
            "UISupportedInterfaceOrientations~ipad".into(),
            list(&[
                "UIInterfaceOrientationPortrait",
                "UIInterfaceOrientationPortraitUpsideDown",
                "UIInterfaceOrientationLandscapeLeft",
                "UIInterfaceOrientationLandscapeRight",
            ]),
        );
    }

    for (key, value) in &app.info_plist {
        d.insert(key.clone(), toml_to_plist(value));
    }
    d
}

fn toml_to_plist(value: &toml::Value) -> Value {
    match value {
        toml::Value::String(s) => Value::String(s.clone()),
        toml::Value::Integer(i) => Value::Integer((*i).into()),
        toml::Value::Float(f) => Value::Real(*f),
        toml::Value::Boolean(b) => Value::Boolean(*b),
        toml::Value::Datetime(dt) => Value::String(dt.to_string()),
        toml::Value::Array(items) => Value::Array(items.iter().map(toml_to_plist).collect()),
        toml::Value::Table(table) => {
            let mut d = Dictionary::new();
            for (k, v) in table {
                d.insert(k.clone(), toml_to_plist(v));
            }
            Value::Dictionary(d)
        }
    }
}

/// Writes Info.plist and PkgInfo and copies resources. Run after linking.
pub fn assemble(project: &Project, sdk: &Sdk, config: BuildConfig, dry_run: bool) -> Result<()> {
    let platform = project.manifest.app.platform;
    let layout = layout(platform, &project.bundle_dir(config));
    let resources = collect_resources(project)?;

    println!("  > write {}", layout.info_plist.display());
    for (src, rel) in &resources {
        println!(
            "  > copy {} -> {}",
            src.display(),
            layout.resources_dir.join(rel).display()
        );
    }
    if dry_run {
        return Ok(());
    }

    fs::create_dir_all(&layout.resources_dir)?;
    Value::Dictionary(info_plist(project, sdk))
        .to_file_binary(&layout.info_plist)
        .with_context(|| format!("could not write {}", layout.info_plist.display()))?;
    fs::write(layout.contents.join("PkgInfo"), b"APPL????")?;
    for (src, rel) in resources {
        let dest = layout.resources_dir.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src, &dest)
            .with_context(|| format!("could not copy {} to {}", src.display(), dest.display()))?;
    }
    Ok(())
}

/// Resource files paired with their path inside the bundle's resources folder.
fn collect_resources(project: &Project) -> Result<Vec<(PathBuf, PathBuf)>> {
    let mut out = Vec::new();
    for entry in &project.manifest.build.resources {
        let path = project.resolve(entry);
        if path.is_file() {
            check_resource(&path)?;
            let name = path.file_name().context("resource has no file name")?;
            out.push((path.clone(), PathBuf::from(name)));
        } else if path.is_dir() {
            check_resource(&path)?;
            for item in WalkDir::new(&path).sort_by_file_name() {
                let item = item?;
                if item.file_type().is_file() {
                    check_resource(item.path())?;
                    let rel = item.path().strip_prefix(&path)?.to_path_buf();
                    out.push((item.into_path(), rel));
                }
            }
        } else {
            bail!("build.resources entry {} does not exist", path.display());
        }
    }
    Ok(out)
}

/// Formats that need Apple's macOS-only compilers.
const NEEDS_MAC: &[(&str, &str)] = &[
    ("xcassets", "actool"),
    ("storyboard", "ibtool"),
    ("xib", "ibtool"),
];

fn check_resource(path: &Path) -> Result<()> {
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let ext = ext.to_ascii_lowercase();
        if let Some((_, tool)) = NEEDS_MAC.iter().find(|(e, _)| *e == ext) {
            bail!(
                "{} needs Apple's `{tool}`, which only runs on macOS. For now use plain image \
                 files and build the UI in code (see docs/PLAN.md).",
                path.display()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::inspect;
    use crate::testutil::{IPAD_MANIFEST, MAC_MANIFEST, fake_sdk, project};

    #[test]
    fn ipad_info_plist() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = inspect(&fake_sdk(tmp.path(), "iphoneos", "18.2")).unwrap();
        let proj = project(&tmp.path().join("app"), IPAD_MANIFEST, &[]);
        let d = info_plist(&proj, &sdk);
        assert_eq!(d.get("CFBundleExecutable").unwrap().as_string(), Some("HelloIPad"));
        assert_eq!(d.get("MinimumOSVersion").unwrap().as_string(), Some("16.0"));
        assert_eq!(d.get("DTSDKName").unwrap().as_string(), Some("iphoneos18.2"));
        let families = d.get("UIDeviceFamily").unwrap().as_array().unwrap();
        assert_eq!(families.len(), 1);
        assert_eq!(families[0].as_signed_integer(), Some(2));
        assert!(d.get("LSMinimumSystemVersion").is_none());
    }

    #[test]
    fn mac_info_plist_and_overrides() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = inspect(&fake_sdk(tmp.path(), "macosx", "15.0")).unwrap();
        let manifest = format!(
            "{MAC_MANIFEST}\n[app.info_plist]\nNSHumanReadableCopyright = \"(c) me\"\nNSHighResolutionCapable = false\n"
        );
        let proj = project(&tmp.path().join("app"), &manifest, &[]);
        let d = info_plist(&proj, &sdk);
        assert_eq!(d.get("LSMinimumSystemVersion").unwrap().as_string(), Some("13.0"));
        assert!(d.get("UIDeviceFamily").is_none());
        assert_eq!(
            d.get("NSHumanReadableCopyright").unwrap().as_string(),
            Some("(c) me")
        );
        assert_eq!(d.get("NSHighResolutionCapable").unwrap().as_boolean(), Some(false));
    }

    #[test]
    fn mac_layout_uses_contents() {
        let l = layout(Platform::Macos, Path::new("X.app"));
        assert_eq!(l.executable_dir, Path::new("X.app").join("Contents").join("MacOS"));
        let l = layout(Platform::Ipados, Path::new("X.app"));
        assert_eq!(l.executable_dir, Path::new("X.app"));
    }

    #[test]
    fn assemble_writes_bundle_and_rejects_storyboards() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = inspect(&fake_sdk(tmp.path(), "iphoneos", "18.2")).unwrap();
        let manifest = IPAD_MANIFEST.replace(
            "frameworks = [\"UIKit\", \"Foundation\"]",
            "frameworks = [\"UIKit\"]\nresources = [\"Resources\"]",
        );
        let proj = project(
            &tmp.path().join("app"),
            &manifest,
            &[("Resources/logo.png", "png"), ("Resources/sounds/ding.wav", "wav")],
        );
        assemble(&proj, &sdk, BuildConfig::Debug, false).unwrap();
        let bundle = proj.bundle_dir(BuildConfig::Debug);
        assert!(bundle.join("Info.plist").is_file());
        assert!(bundle.join("logo.png").is_file());
        assert!(bundle.join("sounds").join("ding.wav").is_file());

        let bad = project(
            &tmp.path().join("bad"),
            &manifest,
            &[("Resources/Main.storyboard", "")],
        );
        let err = assemble(&bad, &sdk, BuildConfig::Debug, false).unwrap_err();
        assert!(err.to_string().contains("ibtool"), "{err}");
    }
}

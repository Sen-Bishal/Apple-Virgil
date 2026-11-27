//! Helpers shared by unit tests.

use std::fs;
use std::path::{Path, PathBuf};

use crate::manifest::{Manifest, Project};

/// Creates a minimal folder that [`crate::sdk::inspect`] accepts.
pub fn fake_sdk(parent: &Path, platform_name: &str, version: &str) -> PathBuf {
    let dir_name = if platform_name == "macosx" {
        "MacOSX.sdk"
    } else {
        "iPhoneOS.sdk"
    };
    let path = parent.join(dir_name);
    fs::create_dir_all(path.join("usr/include")).unwrap();
    fs::create_dir_all(path.join("System/Library/Frameworks")).unwrap();
    let settings = serde_json::json!({
        "CanonicalName": format!("{platform_name}{version}"),
        "Version": version,
        "DefaultProperties": { "PLATFORM_NAME": platform_name },
    });
    fs::write(path.join("SDKSettings.json"), settings.to_string()).unwrap();
    path
}

/// Writes `files` (relative path, contents) under `root` and loads `manifest` as a project there.
pub fn project(root: &Path, manifest: &str, files: &[(&str, &str)]) -> Project {
    for (rel, contents) in files {
        let path = root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
    Project {
        root: root.to_path_buf(),
        manifest: Manifest::parse(manifest).unwrap(),
    }
}

pub const IPAD_MANIFEST: &str = r#"
[app]
name = "HelloIPad"
bundle_id = "com.example.helloipad"
platform = "ipados"

[build]
frameworks = ["UIKit", "Foundation"]

[signing]
p12 = "signing/dev.p12"
profile = "signing/dev.mobileprovision"
"#;

pub const MAC_MANIFEST: &str = r#"
[app]
name = "HelloMac"
bundle_id = "com.example.hellomac"
platform = "macos"

[build]
frameworks = ["Cocoa"]
"#;

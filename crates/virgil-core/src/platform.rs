//! Apple platforms and the names each one uses in SDKs, triples and Info.plist.

use std::fmt;

use serde::{Deserialize, Serialize};

/// The Apple platform an app targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    /// iPhone and iPad (a universal app).
    Ios,
    /// iPad only.
    Ipados,
    /// Mac.
    Macos,
}

impl Platform {
    pub fn is_mac(self) -> bool {
        self == Platform::Macos
    }

    /// `PLATFORM_NAME` of the SDK this platform builds against, as written in `SDKSettings.json`.
    pub fn sdk_platform_name(self) -> &'static str {
        match self {
            Platform::Ios | Platform::Ipados => "iphoneos",
            Platform::Macos => "macosx",
        }
    }

    /// Folder name of the SDK inside Xcode, e.g. `iPhoneOS.sdk`.
    pub fn sdk_dir_name(self) -> &'static str {
        match self {
            Platform::Ios | Platform::Ipados => "iPhoneOS.sdk",
            Platform::Macos => "MacOSX.sdk",
        }
    }

    /// Value for `CFBundleSupportedPlatforms`.
    pub fn bundle_platform(self) -> &'static str {
        match self {
            Platform::Ios | Platform::Ipados => "iPhoneOS",
            Platform::Macos => "MacOSX",
        }
    }

    pub fn default_min_os(self) -> &'static str {
        match self {
            Platform::Ios | Platform::Ipados => "16.0",
            Platform::Macos => "13.0",
        }
    }

    /// LLVM target triple, e.g. `arm64-apple-ios16.0`.
    pub fn target_triple(self, arch: &str, min_os: &str) -> String {
        let os = match self {
            Platform::Ios | Platform::Ipados => "ios",
            Platform::Macos => "macos",
        };
        format!("{arch}-apple-{os}{min_os}")
    }

    /// `UIDeviceFamily` values: 1 = iPhone, 2 = iPad. Empty for macOS.
    pub fn device_families(self) -> &'static [i64] {
        match self {
            Platform::Ios => &[1, 2],
            Platform::Ipados => &[2],
            Platform::Macos => &[],
        }
    }

    /// File extension of the distributable package.
    pub fn package_extension(self) -> &'static str {
        if self.is_mac() { "zip" } else { "ipa" }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Platform::Ios => "iOS",
            Platform::Ipados => "iPadOS",
            Platform::Macos => "macOS",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn triples() {
        assert_eq!(
            Platform::Ipados.target_triple("arm64", "16.0"),
            "arm64-apple-ios16.0"
        );
        assert_eq!(
            Platform::Macos.target_triple("x86_64", "13.0"),
            "x86_64-apple-macos13.0"
        );
    }
}

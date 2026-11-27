//! apple-virgil core: build, bundle, sign and install Apple-platform apps from Windows.
//!
//! virgil does not replace Apple's compilers. It drives open tools that already run on
//! Windows, in this order:
//!
//! 1. [`compile`]: clang compiles C / Objective-C for an Apple target, ld64.lld links it.
//! 2. [`bundle`]: writes the `.app` folder layout and `Info.plist`, copies resources.
//! 3. [`sign`]: embeds the provisioning profile and signs with `rcodesign`.
//! 4. [`package`]: zips the signed bundle into an `.ipa` (iOS / iPadOS) or `.zip` (macOS).
//! 5. [`device`]: installs the `.ipa` on a connected device with `ideviceinstaller`.
//!
//! [`xip`] gets the Apple SDKs out of an `Xcode.xip` download, so no Mac is needed.

pub mod bundle;
pub mod compile;
pub mod device;
pub mod manifest;
pub mod package;
pub mod platform;
pub mod process;
pub mod profile;
pub mod sdk;
pub mod sign;
pub mod toolchain;
pub mod xip;

#[cfg(test)]
pub(crate) mod testutil;

# Plan

**Goal:** someone with a Windows PC, an iPad and an Apple Developer account can build an app,
install it on the iPad, and keep iterating, without touching a Mac. macOS apps build with the
same pipeline, but can't be tested without a Mac.

Before anything ships, read the SDK license note in [README.md](../README.md#read-this-first-the-apple-sdk-license).

## M0: Scaffold (done)

- Cargo workspace: `virgil-core` (library) and `virgil` (command-line tool).
- `virgil.toml` manifest, SDK registry, tool discovery, `virgil doctor`.
- build → sign → package → install pipeline for C, Objective-C and C++, with `--dry-run`.
- Provisioning profile parsing, with entitlements taken from the profile.
- `.ipa` packaging with Unix permission bits. Windows files have none, and the zip crate marks
  entries as made on DOS unless told otherwise, which makes unzip tools ignore the bits.
- Unit tests for every stage.

## M1: First app on a real iPad (next)

**Done when:** `virgil deploy -p examples/hello-ipad` on a Windows PC installs the app on an
iPad, and it opens showing "Hello from Windows".

1. Install LLVM, rcodesign and libimobiledevice until `virgil doctor` shows everything found.
2. Get `iPhoneOS.sdk` with `virgil sdk extract Xcode.xip`, or copy it from a Mac
   (README, "Getting an SDK").
3. `virgil build`: confirm that clang on Windows links Darwin targets through `--ld-path` and
   produces a valid arm64 Mach-O (`llvm-objdump --macho --private-headers`).
   *Checked without an SDK (LLVM 23.1.6, rcodesign 0.29.0):* a `-nostdlib` C program links into
   an arm64 iOS executable (`LC_BUILD_VERSION platform ios`, `minos 16.0`), and rcodesign
   signs it ad-hoc. Still to check: linking against a real SDK's libSystem and UIKit.
4. Make the signing files (README, "Signing"), run `virgil sign`, and check the result with
   `rcodesign print-signature-info`.
5. `virgil package` and `virgil install`. Fix whatever the device's installer rejects: missing
   Info.plist keys, entitlements, permissions.
6. Turn what was learned into an end-to-end test that runs when an SDK is present.

**Known risks**

- **compiler-rt builtins.** `@available` checks call `___isPlatformVersionAtLeast` from
  `libclang_rt.ios.a`, which LLVM for Windows doesn't include. Hello world doesn't use
  `@available`; real apps will need us to build or ship that library (osxcross has a script).
- **.p12 format.** OpenSSL 3 encrypts `.p12` files with newer algorithms by default. If
  rcodesign can't read one, export it again with `-legacy`.
- **Older libimobiledevice builds** expect `ideviceinstaller -i <file>` instead of
  `ideviceinstaller install <file>`.

## M2: SDKs without a Mac (mostly done)

`virgil sdk extract Xcode.xip` is in `crates/virgil-core/src/xip/`:

- Own small readers for xar (outer archive), pbzx (xz chunks, decompressed in parallel batches
  of up to 8) and cpio (odc and newc formats), streaming the archive once.
- Keeps only `Platforms/{iPhoneOS,MacOSX}.platform/Developer/SDKs/*.sdk`, named by version
  (e.g. `iPhoneOS18.2.sdk`), and registers them.
- Symlinks become hard links (files) and junctions (folders), which need no admin rights or
  Developer Mode. Links that leave the SDK are skipped and reported.
- Skips file names Windows can't store (`:`, `CON`, trailing dots) and reports them.
- Tested with synthetic archives in unit tests, and end to end with a fake `.xip` built by
  Python's liblzma using real 16 MiB chunks.

Still to do:

- **Run it on a real Xcode.xip** and check that clang compiles against the result. Then
  measure time and memory.
- Verify the `.xip` signature (we currently trust the file).
- Build or ship the Darwin compiler-rt builtins from the M1 risks.

## M3: Swift and SwiftUI

- Use the Swift toolchain for Windows with the Darwin SDK:
  `swiftc -target arm64-apple-ios16.0 -sdk <sdk>`, linking against the Swift runtime stubs in
  the SDK (the runtime itself ships with the OS).
- Mixed Swift and Objective-C targets (bridging headers).
- Study xtool, which does this today on Linux and through WSL, and decide whether it can work
  natively on Windows.
- SwiftPM packages as dependencies. Evaluate Apple's open-source swift-build as the build
  engine instead of growing our own.

## M4: Real-world apps

- Incremental builds (clang `-MD` dependency files) and parallel compiles.
- App icons and launch screens without asset catalogs (Info.plist keys plus PNG files).
- Embedding and signing frameworks and dylibs under `Frameworks/`.
- Localized `.strings` files.
- Universal macOS binaries (arm64 + x86_64). LLVM for Windows doesn't include `llvm-lipo`, so
  either build it or write the merge ourselves (a fat Mach-O is a small header plus slices).
- `virgil init` to start a new project.

## M5: Xcode project import

- Read `project.pbxproj` and map its targets, sources, build settings and frameworks to
  `virgil.toml`, or drive the build from it directly.
- Decide where the line is, since storyboards, xibs and asset catalogs still can't be compiled
  (see Gaps).

## M6: Distribution and debugging

- macOS: notarization (`rcodesign notary-submit`) and DMG images.
- iOS: App Store uploads; support for free Apple accounts.
- Debugging on a device: mount the developer disk image, start debugserver, attach lldb.
- Editor integration, such as a VS Code extension built on `virgil-core`.

## Gaps with no plan yet

- **Storyboards, xibs and asset catalogs** are compiled by Apple's closed-source `ibtool` and
  `actool`, which only run on macOS. There's no mature open replacement.
- **The iOS Simulator** and **running macOS apps** both need macOS.
- **Metal shaders:** Apple publishes Metal developer tools for Windows. Check whether they can
  compile `.metal` files to `.metallib` for these targets.

## Prior art

- **xtool**: SwiftPM-based iOS builds on Linux and on Windows through WSL, using the user's own
  Xcode.xip. The closest project to this one.
- **osxcross**: macOS cross-compiler toolchain for Linux; SDK packaging, compiler-rt.
- **Theos**: long-running iOS build system for Linux and WSL.
- **apple-platform-rs**: rcodesign, plus crates for xar, DMG and bundles.
- **swift-build**: Xcode's build engine, open-sourced by Apple in 2025.
- **libimobiledevice**: talking to iPhones and iPads over USB.

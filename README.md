# apple-virgil

Build, sign and install iPadOS, iOS and macOS apps from a Windows PC.

> **Status: prototype.** The full pipeline is wired up for C and Objective-C apps, and SDKs
> can be extracted straight from an Xcode.xip download. Everything is covered by unit tests,
> but nothing has run on a real device yet, and extraction hasn't been tried on a real
> Xcode.xip. See [docs/PLAN.md](docs/PLAN.md).

## How it works

virgil doesn't replace Apple's compilers. It runs open tools that already work on Windows and
does the Apple-specific work between them.

| Command | What happens | Tool it runs |
|---|---|---|
| `virgil build` | Compiles C / Objective-C for an Apple target, links it, writes the `.app` folder and its Info.plist | clang, ld64.lld |
| `virgil sign` | Embeds the provisioning profile, writes entitlements, signs | rcodesign |
| `virgil package` | Zips the app into an `.ipa` (iOS, iPadOS) or `.zip` (macOS), with Unix permissions set | built in |
| `virgil install` | Installs the `.ipa` on a USB-connected iPhone or iPad | ideviceinstaller |
| `virgil deploy` | All four, in order | |

Add `--dry-run` to print the commands without running anything, and `--release` for an
optimized build in `build\release`.

## Read this first: the Apple SDK license

Every Apple app is built against Apple's SDK: the headers and library stubs that come with
Xcode. Apple's *Xcode and Apple SDKs Agreement* only allows using it on Apple-branded
computers. So:

- virgil does not ship the SDK, and must not. Each user supplies their own copy.
- Using the SDK on a Windows PC is probably outside that license. Read the agreement
  yourself, and get legal advice before you distribute virgil or build a business on it.

## Setup

1. **Rust**, to build virgil: `cargo build --release` gives `target\release\virgil.exe`.
2. **LLVM**, for clang and ld64.lld: `winget install LLVM.LLVM`.
3. **rcodesign**, for signing: `cargo install apple-codesign`.
4. **libimobiledevice for Windows** (`ideviceinstaller`, `idevice_id`), plus Apple's USB
   drivers, which come with the Apple Devices app from the Microsoft Store or with iTunes.
5. Run `virgil doctor` to see what's found and what's missing.

You can point virgil at any tool with an environment variable: `VIRGIL_CLANG`,
`VIRGIL_LD64_LLD`, `VIRGIL_RCODESIGN`, `VIRGIL_IDEVICEINSTALLER`, `VIRGIL_IDEVICE_ID`.
virgil keeps its SDK list in `%LOCALAPPDATA%\apple-virgil`; set `VIRGIL_HOME` to use another
folder.

## Getting an SDK

### From Xcode.xip (no Mac needed)

1. Sign in at developer.apple.com/download/all with your Apple ID and download Xcode as an
   `.xip` file. The license note above applies to what's inside it.
2. Extract the iOS and macOS SDKs and register them:
   ```powershell
   virgil sdk extract $HOME\Downloads\Xcode.xip --dest C:\SDKs
   ```

This streams through the whole archive once (it unpacks to many GB, but only the SDKs are
written to disk), decompressing on all CPU cores. Windows only allows real symlinks with
Developer Mode or admin rights, so virgil recreates the SDK's symlinks as hard links (files)
and junctions (folders), which need neither. Junctions store absolute paths, so don't move an
extracted SDK; extract it again instead. Running the same extraction again replaces the
folders it made earlier, but never a folder it didn't make.

### From a Mac

Copy the SDK from a Mac that has Xcode. The SDK contains symlinks, so archive it with `-h` to
follow them:

```sh
# on the Mac
cd "$(xcode-select -p)/Platforms/iPhoneOS.platform/Developer/SDKs"
tar -chzf ~/iPhoneOS.sdk.tar.gz iPhoneOS.sdk
```

```powershell
# on Windows (tar is built in). Keep the path short: some SDK paths are long.
mkdir C:\SDKs
tar -xzf iPhoneOS.sdk.tar.gz -C C:\SDKs
virgil sdk add C:\SDKs\iPhoneOS.sdk
```

For macOS apps, do the same with `MacOSX.platform` and `MacOSX.sdk`.

## Signing (iOS and iPadOS)

An app only installs on a real iPhone or iPad if it's signed with a development certificate
and a provisioning profile that lists that device. The portal steps below need a paid Apple
Developer Program membership.

1. Make a private key and a certificate signing request. Git for Windows includes OpenSSL at
   `C:\Program Files\Git\usr\bin\openssl.exe`:
   ```
   openssl req -new -newkey rsa:2048 -nodes -keyout dev.key -out dev.csr -subj "/CN=Your Name"
   ```
2. On developer.apple.com, under Certificates, create an **Apple Development** certificate from
   `dev.csr` and download it (`development.cer`).
3. Combine the certificate and key into a `.p12`, and put the password you choose on the first
   line of `p12-password.txt`:
   ```
   openssl x509 -inform der -in development.cer -out dev.pem
   openssl pkcs12 -export -inkey dev.key -in dev.pem -out dev.p12
   ```
   If rcodesign can't read the file, export it again with `-legacy` added.
4. Register your iPad under Devices. `virgil devices` prints its UDID.
5. Create an App ID (for example `com.yourname.helloipad`, or a wildcard `*`) and an
   **iOS App Development** provisioning profile that includes your certificate and your iPad.
   Download it as `dev.mobileprovision`.
6. Put `dev.p12`, `p12-password.txt` and `dev.mobileprovision` in the project's `signing\`
   folder (git-ignored), and set `bundle_id` in `virgil.toml` to match the App ID.

virgil copies the profile into the app as `embedded.mobileprovision` and signs with the
profile's entitlements, unless you give it your own `entitlements` file.

macOS apps without a `[signing]` section get an ad-hoc signature, which is enough to run them
on your own Apple-silicon Mac.

## virgil.toml

```toml
[app]
name = "HelloIPad"                  # bundle and executable name
bundle_id = "com.example.helloipad"
platform = "ipados"                 # ios (iPhone + iPad) | ipados (iPad only) | macos
min_os = "16.0"                     # default 16.0 for iOS/iPadOS, 13.0 for macOS
version = "1.0"                     # CFBundleShortVersionString
build_number = "1"                  # CFBundleVersion
display_name = "Hello"              # optional, name under the icon

[app.info_plist]                    # optional extra Info.plist keys; they win over generated ones
UIStatusBarHidden = true

[build]
sources = ["src"]                   # files or folders: .c .m .mm .cpp .cc .cxx
resources = ["Resources"]           # files, or folders whose contents go into the bundle
frameworks = ["UIKit", "Foundation"]
libraries = ["z"]                   # becomes -lz
cflags = ["-Wall"]
ldflags = []
arch = "arm64"

[signing]
p12 = "signing/dev.p12"
p12_password_file = "signing/p12-password.txt"   # optional; otherwise rcodesign asks
profile = "signing/dev.mobileprovision"          # required for iOS and iPadOS
entitlements = "App.entitlements"                # optional; default comes from the profile
```

## Try it

```powershell
cargo run -p virgil -- doctor
cargo run -p virgil -- build -p examples\hello-ipad --dry-run
cargo run -p virgil -- deploy -p examples\hello-ipad
```

## What doesn't work yet

- Swift and SwiftUI (milestone M3).
- Storyboards, xibs and asset catalogs. They're compiled by Apple's `ibtool` and `actool`,
  which only run on macOS. Build the UI in code and use plain image files.
- The iOS Simulator, and running macOS apps: both need a Mac.
- App Store uploads and notarization (milestone M6).

## Repository layout

```
crates/virgil-core   library: manifest, SDKs, tools, compile, bundle, sign, package, device,
                     and xip/ (xar, pbzx and cpio readers for Xcode.xip)
crates/virgil-cli    the `virgil` command
examples/hello-ipad  Objective-C iPad app
examples/hello-mac   Objective-C Mac app
docs/PLAN.md         milestones, risks and prior art
```

Run the tests with `cargo test` and the linter with `cargo clippy --all-targets`.

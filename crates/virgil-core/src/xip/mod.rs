//! Pulling Apple SDKs out of `Xcode.xip`, without a Mac.
//!
//! An `.xip` is a xar archive whose `Content` file is a pbzx stream (xz-compressed chunks)
//! wrapping a cpio archive of `Xcode.app`. virgil streams through all of it once and keeps only
//! `Platforms/<Platform>.platform/Developer/SDKs/<Name>.sdk`.

pub mod cpio;
pub mod links;
pub mod pbzx;
pub mod xar;

use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context, Result, ensure};

use crate::sdk;

/// SDK platforms extracted unless told otherwise.
pub const DEFAULT_PLATFORMS: &[&str] = &["iPhoneOS", "MacOSX"];

/// Marks an SDK folder virgil extracted, so a later extraction may replace it.
const MARKER: &str = ".virgil-extracted";
const STAGING: &str = ".virgil-staging";

#[derive(Debug, Clone)]
pub struct Extracted {
    pub path: PathBuf,
    pub links: links::Report,
    /// Files whose names Windows can't store (for example ones containing `:`).
    pub skipped_files: Vec<String>,
}

/// Extracts the SDKs for `platforms` from `xip` into versioned folders under `dest`, such as
/// `dest\iPhoneOS18.2.sdk`. `progress` gets (compressed bytes read, total).
pub fn extract_sdks(
    xip: &Path,
    dest: &Path,
    platforms: &[&str],
    progress: &mut dyn FnMut(u64, u64),
) -> Result<Vec<Extracted>> {
    let archive = xar::Archive::open(xip)?;
    let content = archive
        .find("Content")
        .context("this .xip has no `Content` file; is it an Xcode download?")?;
    ensure!(
        content.encoding == "application/octet-stream",
        "this .xip stores its content as `{}`, which virgil can't read yet",
        content.encoding
    );
    let total = content.length;
    let read = Rc::new(Cell::new(0u64));
    let stored = Counting {
        inner: archive.open_stored(content)?,
        count: read.clone(),
    };
    let payload = pbzx::PbzxReader::new(stored).context("could not read the .xip payload")?;
    let mut cpio = cpio::Reader::new(payload);

    let dest = std::path::absolute(dest)?;
    let staging = dest.join(STAGING);
    if staging.exists() {
        fs::remove_dir_all(&staging)
            .with_context(|| format!("could not clear {}", staging.display()))?;
    }
    fs::create_dir_all(&staging)
        .with_context(|| format!("could not create {}", staging.display()))?;

    let mut sdks: Vec<String> = Vec::new();
    let mut symlinks: Vec<(String, PathBuf, String)> = Vec::new();
    let mut skipped: Vec<(String, String)> = Vec::new();
    let mut hard_links = HardLinks::default();
    let mut reported = 0;

    while let Some(entry) = cpio
        .next_entry()
        .context("could not read the .xip payload")?
    {
        if read.get() >= reported + total / 200 {
            reported = read.get();
            progress(reported, total);
        }
        let Some((platform, sdk_name, rest)) = sdk_path(&entry.path) else {
            continue;
        };
        if !platforms.iter().any(|p| p.eq_ignore_ascii_case(platform)) {
            continue;
        }
        let kind = entry.kind();
        if rest.is_empty() {
            // The `.sdk` folder itself. Versioned names such as `iPhoneOS18.2.sdk` are
            // symlinks to it and are skipped.
            if kind == cpio::Kind::Dir && !sdks.iter().any(|s| s == sdk_name) {
                sdks.push(sdk_name.to_string());
                fs::create_dir_all(staging.join(sdk_name))?;
            }
            continue;
        }
        if !sdks.iter().any(|s| s == sdk_name) {
            sdks.push(sdk_name.to_string());
        }
        if let Some(bad) = rest.iter().find(|p| !windows_safe(p)) {
            skipped.push((sdk_name.to_string(), format!("{} (`{bad}`)", rest.join("/"))));
            continue;
        }
        // AppleDouble files hold Mac metadata, not SDK content.
        if rest.last().is_some_and(|name| name.starts_with("._")) {
            continue;
        }
        let rel: PathBuf = rest.iter().collect();
        let target = staging.join(sdk_name).join(&rel);
        match kind {
            cpio::Kind::Dir => fs::create_dir_all(&target)?,
            cpio::Kind::File => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                let key = (entry.dev, entry.ino);
                let shared = entry.nlink > 1;
                if shared && entry.size == 0 {
                    if let Some(source) = hard_links.seen.get(&key) {
                        link_or_copy(source, &target)?;
                    } else {
                        // Some cpio writers put the data on the last link only.
                        File::create(&target)?;
                        hard_links.waiting.entry(key).or_default().push(target);
                    }
                    continue;
                }
                let mut out = BufWriter::with_capacity(
                    256 * 1024,
                    File::create(&target)
                        .with_context(|| format!("could not create {}", target.display()))?,
                );
                cpio.copy_data(&mut out)?;
                out.into_inner().map_err(|e| e.into_error())?;
                if shared {
                    for waiting in hard_links.waiting.remove(&key).unwrap_or_default() {
                        fs::remove_file(&waiting)?;
                        link_or_copy(&target, &waiting)?;
                    }
                    hard_links.seen.insert(key, target);
                }
            }
            cpio::Kind::Symlink => {
                let link_target = String::from_utf8_lossy(&cpio.read_data()?).into_owned();
                symlinks.push((sdk_name.to_string(), rel, link_target));
            }
            cpio::Kind::Other => {}
        }
    }
    progress(total, total);
    ensure!(
        !sdks.is_empty(),
        "no {} SDK found in {}",
        platforms.join(" or "),
        xip.display()
    );

    // Give each SDK its versioned name, then recreate its symlinks. Links come last because
    // junctions store absolute paths.
    let mut out = Vec::new();
    for name in sdks {
        let staged = staging.join(&name);
        let version = sdk::read_version(&staged)
            .with_context(|| format!("extracted {name}, but couldn't read its version"))?;
        let final_path = dest.join(format!("{}{version}.sdk", base_name(&name)));
        if final_path.exists() {
            ensure!(
                final_path.join(MARKER).exists(),
                "{} already exists and wasn't extracted by virgil; move it or pick another --dest",
                final_path.display()
            );
            fs::remove_dir_all(&final_path)
                .with_context(|| format!("could not replace {}", final_path.display()))?;
        }
        fs::rename(&staged, &final_path)
            .with_context(|| format!("could not move the SDK to {}", final_path.display()))?;

        let links: Vec<(PathBuf, String)> = symlinks
            .iter()
            .filter(|(sdk, ..)| *sdk == name)
            .map(|(_, rel, target)| (rel.clone(), target.clone()))
            .collect();
        let report = links::materialize(&final_path, &links)?;
        fs::write(final_path.join(MARKER), b"")?;
        out.push(Extracted {
            path: final_path,
            links: report,
            skipped_files: skipped
                .iter()
                .filter(|(sdk, _)| *sdk == name)
                .map(|(_, path)| path.clone())
                .collect(),
        });
    }
    fs::remove_dir_all(&staging).ok();
    Ok(out)
}

/// Splits `.../Platforms/iPhoneOS.platform/Developer/SDKs/iPhoneOS.sdk/usr/include/x.h` into
/// (`iPhoneOS`, `iPhoneOS.sdk`, [`usr`, `include`, `x.h`]).
fn sdk_path(path: &str) -> Option<(&str, &str, Vec<&str>)> {
    let parts: Vec<&str> = path
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let i = parts.windows(5).position(|w| {
        w[0] == "Platforms"
            && w[1].ends_with(".platform")
            && w[2] == "Developer"
            && w[3] == "SDKs"
            && w[4].ends_with(".sdk")
    })?;
    let rest = parts[i + 5..].to_vec();
    if rest.contains(&"..") {
        return None;
    }
    Some((parts[i + 1].strip_suffix(".platform")?, parts[i + 4], rest))
}

/// `iPhoneOS.sdk` and `iPhoneOS18.2.sdk` both become `iPhoneOS`.
fn base_name(sdk_dir: &str) -> &str {
    sdk_dir
        .trim_end_matches(".sdk")
        .trim_end_matches(|c: char| c.is_ascii_digit() || c == '.')
}

/// False for names Windows can't store as a plain file: reserved characters (`:` would even
/// create an alternate data stream), trailing dots or spaces, and device names like `CON`.
fn windows_safe(name: &str) -> bool {
    const RESERVED: &[&str] = &["CON", "PRN", "AUX", "NUL"];
    if name.is_empty()
        || name.ends_with(['.', ' '])
        || name
            .chars()
            .any(|c| c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*'))
    {
        return false;
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let numbered = (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.len() == 4
        && stem.as_bytes()[3].is_ascii_digit();
    !(RESERVED.contains(&stem.as_str()) || numbered)
}

#[derive(Default)]
struct HardLinks {
    seen: HashMap<(u64, u64), PathBuf>,
    waiting: HashMap<(u64, u64), Vec<PathBuf>>,
}

fn link_or_copy(source: &Path, target: &Path) -> Result<()> {
    if fs::hard_link(source, target).is_err() {
        fs::copy(source, target)
            .with_context(|| format!("could not copy {} to {}", source.display(), target.display()))?;
    }
    Ok(())
}

/// Counts bytes read through it, for progress reporting.
struct Counting<R> {
    inner: R,
    count: Rc<Cell<u64>>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.count.set(self.count.get() + n as u64);
        Ok(n)
    }
}

/// Builders for small synthetic archives used in tests.
#[cfg(test)]
pub(crate) mod fixture {
    use std::io::Write;

    pub enum Item {
        Dir(String),
        File(String, Vec<u8>),
        Link(String, String),
        /// A file sharing an inode with other entries (a hard link).
        Shared(String, Vec<u8>, u64),
    }

    /// An odc cpio archive.
    pub fn cpio_odc(items: &[Item]) -> Vec<u8> {
        let mut out = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let ino = 1000 + i as u64;
            match item {
                Item::Dir(p) => odc_entry(&mut out, p, 0o040755, ino, 2, b""),
                Item::File(p, d) => odc_entry(&mut out, p, 0o100644, ino, 1, d),
                Item::Link(p, t) => odc_entry(&mut out, p, 0o120755, ino, 1, t.as_bytes()),
                Item::Shared(p, d, shared_ino) => odc_entry(&mut out, p, 0o100644, *shared_ino, 2, d),
            }
        }
        odc_entry(&mut out, "TRAILER!!!", 0, 0, 1, b"");
        out
    }

    fn odc_entry(out: &mut Vec<u8>, path: &str, mode: u32, ino: u64, nlink: u64, data: &[u8]) {
        write!(
            out,
            "070707{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:06o}{:011o}{:06o}{:011o}",
            0,
            ino,
            mode,
            0,
            0,
            nlink,
            0,
            0,
            path.len() + 1,
            data.len()
        )
        .unwrap();
        out.extend_from_slice(path.as_bytes());
        out.push(0);
        out.extend_from_slice(data);
    }

    /// A pbzx stream with `chunk`-byte chunks; every other chunk is stored without xz.
    pub fn pbzx(data: &[u8], chunk: usize) -> Vec<u8> {
        let mut out = b"pbzx".to_vec();
        out.extend_from_slice(&(1u64 << 24).to_be_bytes());
        let chunks: Vec<&[u8]> = data.chunks(chunk).collect();
        for (i, c) in chunks.iter().enumerate() {
            let body = if i % 2 == 1 { c.to_vec() } else { xz(c) };
            let flags: u64 = if i + 1 < chunks.len() { 1 << 24 } else { 0 };
            out.extend_from_slice(&flags.to_be_bytes());
            out.extend_from_slice(&(body.len() as u64).to_be_bytes());
            out.extend_from_slice(&body);
        }
        out
    }

    fn xz(data: &[u8]) -> Vec<u8> {
        let mut w =
            lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::with_preset(1)).unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }

    /// A xar archive holding `files` stored without encoding, laid out like a real `.xip`.
    pub fn xar(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut toc = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><xar><toc><checksum style="sha1"><offset>0</offset><size>20</size></checksum>"#,
        );
        let mut heap = vec![0u8; 20]; // real archives start the heap with the TOC checksum
        for (i, (name, data)) in files.iter().enumerate() {
            toc += &format!(
                r#"<file id="{}"><name>{name}</name><type>file</type><data><length>{}</length><offset>{}</offset><size>{}</size><encoding style="application/octet-stream"/></data><ea><name>com.apple.x</name><offset>0</offset><size>1</size></ea></file>"#,
                i + 1,
                data.len(),
                heap.len(),
                data.len()
            );
            heap.extend_from_slice(data);
        }
        toc += "</toc></xar>";
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(toc.as_bytes()).unwrap();
        let toc_z = z.finish().unwrap();

        let mut out = b"xar!".to_vec();
        out.extend_from_slice(&28u16.to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&(toc_z.len() as u64).to_be_bytes());
        out.extend_from_slice(&(toc.len() as u64).to_be_bytes());
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(&toc_z);
        out.extend_from_slice(&heap);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{self, Item};
    use super::*;

    const SDKS: &str = "./Xcode.app/Contents/Developer/Platforms/iPhoneOS.platform/Developer/SDKs";

    fn fake_xcode_xip(dir: &Path) -> PathBuf {
        let p = |rest: &str| format!("{SDKS}/{rest}");
        let settings = r#"{"CanonicalName":"iphoneos18.2","Version":"18.2","DefaultProperties":{"PLATFORM_NAME":"iphoneos"}}"#;
        let fw = "iPhoneOS.sdk/System/Library/Frameworks/Foo.framework";
        let items = vec![
            Item::Dir("./Xcode.app".into()),
            Item::File("./Xcode.app/Contents/MacOS/Xcode".into(), b"binary".to_vec()),
            Item::Dir(p("iPhoneOS.sdk")),
            Item::Link(p("iPhoneOS18.2.sdk"), "iPhoneOS.sdk".into()),
            Item::File(p("iPhoneOS.sdk/SDKSettings.json"), settings.into()),
            // Links before their targets: archive order isn't guaranteed.
            Item::Link(p(&format!("{fw}/Headers")), "Versions/Current/Headers".into()),
            Item::Link(p(&format!("{fw}/Versions/Current")), "A".into()),
            Item::File(p(&format!("{fw}/Versions/A/Headers/foo.h")), b"int foo(void);".to_vec()),
            Item::File(p("iPhoneOS.sdk/usr/include/stdio.h"), b"// stdio".to_vec()),
            Item::File(p("iPhoneOS.sdk/usr/lib/libz.1.tbd"), b"tbd".to_vec()),
            Item::Link(p("iPhoneOS.sdk/usr/lib/libz.tbd"), "libz.1.tbd".into()),
            Item::Link(p("iPhoneOS.sdk/usr/lib/escape.tbd"), "../../../../outside".into()),
            Item::File(p("iPhoneOS.sdk/usr/share/bad:name.txt"), b"x".to_vec()),
            Item::File(p("iPhoneOS.sdk/usr/share/._stdio.h"), b"appledouble".to_vec()),
            // Hard links where only the last entry carries the data.
            Item::Shared(p("iPhoneOS.sdk/usr/lib/a.dylib"), vec![], 77),
            Item::Shared(p("iPhoneOS.sdk/usr/lib/b.dylib"), b"shared".to_vec(), 77),
            Item::File(
                "./Xcode.app/Contents/Developer/Platforms/WatchOS.platform/Developer/SDKs/WatchOS.sdk/SDKSettings.json".into(),
                b"{}".to_vec(),
            ),
        ];
        let content = fixture::pbzx(&fixture::cpio_odc(&items), 300);
        let xip = dir.join("Xcode.xip");
        fs::write(&xip, fixture::xar(&[("Metadata", b"<plist/>"), ("Content", &content)])).unwrap();
        xip
    }

    #[test]
    fn extracts_sdks_from_a_xip() {
        let tmp = tempfile::tempdir().unwrap();
        let xip = fake_xcode_xip(tmp.path());
        let dest = tmp.path().join("sdks");
        let mut calls = 0;
        let out = extract_sdks(&xip, &dest, DEFAULT_PLATFORMS, &mut |_, _| calls += 1).unwrap();

        assert_eq!(out.len(), 1);
        let sdk_dir = &out[0].path;
        assert!(sdk_dir.ends_with("iPhoneOS18.2.sdk"), "{}", sdk_dir.display());
        assert_eq!(sdk::inspect(sdk_dir).unwrap().version, "18.2");
        let read = |rel: &str| fs::read_to_string(sdk_dir.join(rel)).unwrap();
        assert_eq!(read("usr/lib/libz.tbd"), "tbd");
        assert_eq!(read("System/Library/Frameworks/Foo.framework/Headers/foo.h"), "int foo(void);");
        assert_eq!(read("usr/lib/a.dylib"), "shared");
        assert_eq!(read("usr/lib/b.dylib"), "shared");
        assert!(!sdk_dir.join("usr/share/._stdio.h").exists());
        assert_eq!(out[0].skipped_files.len(), 1, "{:?}", out[0].skipped_files);
        assert_eq!(out[0].links.skipped.len(), 1, "{:?}", out[0].links.skipped);
        assert!(!dest.join("WatchOS.sdk").exists() && !dest.join(STAGING).exists());
        assert!(calls > 0);

        // A second run replaces what the first one made.
        extract_sdks(&xip, &dest, DEFAULT_PLATFORMS, &mut |_, _| {}).unwrap();
        assert_eq!(read("usr/include/stdio.h"), "// stdio");
    }

    #[test]
    fn will_not_replace_a_folder_it_did_not_make() {
        let tmp = tempfile::tempdir().unwrap();
        let xip = fake_xcode_xip(tmp.path());
        let dest = tmp.path().join("sdks");
        fs::create_dir_all(dest.join("iPhoneOS18.2.sdk")).unwrap();
        let err = extract_sdks(&xip, &dest, DEFAULT_PLATFORMS, &mut |_, _| {}).unwrap_err();
        assert!(err.to_string().contains("wasn't extracted by virgil"), "{err}");
    }

    #[test]
    fn rejects_xip_without_sdks() {
        let tmp = tempfile::tempdir().unwrap();
        let content = fixture::pbzx(&fixture::cpio_odc(&[Item::Dir("./Other.app".into())]), 300);
        let xip = tmp.path().join("Other.xip");
        fs::write(&xip, fixture::xar(&[("Content", &content)])).unwrap();
        let err = extract_sdks(&xip, &tmp.path().join("out"), DEFAULT_PLATFORMS, &mut |_, _| {})
            .unwrap_err();
        assert!(err.to_string().contains("no iPhoneOS or MacOSX SDK"), "{err}");
    }

    #[test]
    fn path_helpers() {
        let (platform, sdk, rest) =
            sdk_path("./Xcode.app/Contents/Developer/Platforms/MacOSX.platform/Developer/SDKs/MacOSX.sdk/usr/lib/x.tbd")
                .unwrap();
        assert_eq!((platform, sdk, rest), ("MacOSX", "MacOSX.sdk", vec!["usr", "lib", "x.tbd"]));
        assert!(sdk_path("./Xcode.app/Contents/MacOS/Xcode").is_none());
        assert_eq!(base_name("iPhoneOS18.2.sdk"), "iPhoneOS");
        assert_eq!(base_name("MacOSX.sdk"), "MacOSX");
        assert!(windows_safe("stdio.h"));
        assert!(!windows_safe("a:b"));
        assert!(!windows_safe("aux.h"));
        assert!(!windows_safe("COM1"));
        assert!(windows_safe("COMMON.h"));
        assert!(!windows_safe("trailing."));
    }
}

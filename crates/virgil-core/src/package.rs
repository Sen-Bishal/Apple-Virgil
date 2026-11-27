//! Zipping a signed bundle into an `.ipa` (iOS / iPadOS) or `.zip` (macOS).
//!
//! Windows files have no Unix permission bits, so they are set here: devices refuse apps whose
//! executable isn't marked executable.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use walkdir::WalkDir;
use zip::write::{SimpleFileOptions, ZipWriter};
use zip::{CompressionMethod, System};

use crate::bundle;
use crate::manifest::{BuildConfig, Project};

pub fn package(project: &Project, config: BuildConfig, dry_run: bool) -> Result<PathBuf> {
    let platform = project.manifest.app.platform;
    let bundle_dir = project.bundle_dir(config);
    let out = project.package_path(config);
    println!("  > zip {} -> {}", bundle_dir.display(), out.display());
    if dry_run {
        return Ok(out);
    }
    ensure!(
        bundle_dir.is_dir(),
        "{} doesn't exist yet; run `virgil build` and `virgil sign` first",
        bundle_dir.display()
    );

    let app_name = bundle_dir
        .file_name()
        .context("bad bundle path")?
        .to_string_lossy()
        .into_owned();
    let prefix = if platform.is_mac() {
        app_name
    } else {
        format!("Payload/{app_name}")
    };
    let main_exe = bundle::layout(platform, &bundle_dir)
        .executable_dir
        .join(project.name());
    let main_exe_rel = to_zip_path(main_exe.strip_prefix(&bundle_dir)?);
    zip_dir(&bundle_dir, &prefix, &main_exe_rel, &out)?;
    Ok(out)
}

/// Zips the contents of `src` under `prefix/` in the archive at `out`.
pub fn zip_dir(src: &Path, prefix: &str, main_exe_rel: &str, out: &Path) -> Result<()> {
    let file = File::create(out).with_context(|| format!("could not create {}", out.display()))?;
    let mut zip = ZipWriter::new(file);
    // Mark entries as made on Unix. Otherwise the crate records the host (DOS on Windows) and
    // unzip tools, the device's installer included, ignore the permission bits.
    let options = |mode: u32| {
        SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            .system(System::Unix)
            .unix_permissions(mode)
    };

    let mut parent = String::new();
    for part in prefix.split('/') {
        parent.push_str(part);
        parent.push('/');
        zip.add_directory(parent.clone(), options(0o755))?;
    }
    for entry in WalkDir::new(src).min_depth(1).sort_by_file_name() {
        let entry = entry?;
        let rel = to_zip_path(entry.path().strip_prefix(src)?);
        let name = format!("{prefix}/{rel}");
        let kind = entry.file_type();
        if kind.is_dir() {
            zip.add_directory(format!("{name}/"), options(0o755))?;
        } else if kind.is_file() {
            let mode = if is_executable(&rel, main_exe_rel) { 0o755 } else { 0o644 };
            zip.start_file(name, options(mode))?;
            io::copy(&mut File::open(entry.path())?, &mut zip)?;
        } else {
            bail!(
                "{} is a symlink; bundles built on Windows should not contain symlinks",
                entry.path().display()
            );
        }
    }
    zip.finish()?;
    Ok(())
}

fn to_zip_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The main executable, dylibs, anything in `Contents/MacOS/`, and framework binaries
/// (`Frameworks/Foo.framework/Foo`).
fn is_executable(rel: &str, main_exe_rel: &str) -> bool {
    if rel == main_exe_rel || rel.ends_with(".dylib") || rel.starts_with("Contents/MacOS/") {
        return true;
    }
    let Some((parent, file)) = rel.rsplit_once('/') else {
        return false;
    };
    let dir = parent.rsplit('/').next().unwrap_or(parent);
    dir.strip_suffix(".framework") == Some(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::{IPAD_MANIFEST, MAC_MANIFEST, project};
    use std::fs;
    use zip::ZipArchive;

    fn modes(archive: &Path) -> Vec<(String, u32)> {
        let mut zip = ZipArchive::new(File::open(archive).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| {
                let f = zip.by_index(i).unwrap();
                (f.name().unwrap().to_string(), f.unix_mode().unwrap() & 0o777)
            })
            .collect()
    }

    #[test]
    fn ipa_has_payload_and_executable_bits() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = project(&tmp.path().join("app"), IPAD_MANIFEST, &[]);
        let bundle = proj.bundle_dir(BuildConfig::Debug);
        fs::create_dir_all(bundle.join("Frameworks/Foo.framework")).unwrap();
        fs::write(bundle.join("HelloIPad"), b"\xcf\xfa\xed\xfe").unwrap();
        fs::write(bundle.join("Info.plist"), b"plist").unwrap();
        fs::write(bundle.join("Frameworks/Foo.framework/Foo"), b"bin").unwrap();

        let out = package(&proj, BuildConfig::Debug, false).unwrap();
        assert!(out.ends_with("HelloIPad.ipa"));
        let entries = modes(&out);
        let mode = |name: &str| entries.iter().find(|(n, _)| n == name).map(|(_, m)| *m);
        assert_eq!(mode("Payload/"), Some(0o755));
        assert_eq!(mode("Payload/HelloIPad.app/HelloIPad"), Some(0o755));
        assert_eq!(mode("Payload/HelloIPad.app/Info.plist"), Some(0o644));
        assert_eq!(mode("Payload/HelloIPad.app/Frameworks/Foo.framework/Foo"), Some(0o755));
    }

    #[test]
    fn mac_zip_has_app_at_root() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = project(&tmp.path().join("app"), MAC_MANIFEST, &[]);
        let bundle = proj.bundle_dir(BuildConfig::Release);
        fs::create_dir_all(bundle.join("Contents/MacOS")).unwrap();
        fs::write(bundle.join("Contents/MacOS/HelloMac"), b"bin").unwrap();
        let out = package(&proj, BuildConfig::Release, false).unwrap();
        assert!(out.ends_with("HelloMac.zip"));
        let entries = modes(&out);
        assert!(entries.contains(&("HelloMac.app/Contents/MacOS/HelloMac".into(), 0o755)));
    }
}

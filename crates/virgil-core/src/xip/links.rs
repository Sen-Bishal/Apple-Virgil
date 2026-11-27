//! Recreating an SDK's symlinks in a form Windows allows without admin rights.
//!
//! Real symlinks on Windows need Developer Mode or admin rights, so a link to a file becomes a
//! hard link and a link to a folder becomes a junction. If either fails, the target is copied.
//! Junctions store absolute paths, so an extracted SDK shouldn't be moved afterwards.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use walkdir::WalkDir;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Report {
    pub file_links: usize,
    pub dir_links: usize,
    pub copies: usize,
    /// Links that couldn't be recreated, with the reason.
    pub skipped: Vec<String>,
}

/// Creates each `(link path relative to root, symlink target text)` inside `root`.
pub fn materialize(root: &Path, links: &[(PathBuf, String)]) -> Result<Report> {
    let mut report = Report::default();
    let mut pending: Vec<(PathBuf, PathBuf, &str)> = Vec::new();
    for (rel, target) in links {
        match resolve(root, rel, target) {
            Some(resolved) => pending.push((root.join(rel), resolved, target.as_str())),
            None => report
                .skipped
                .push(format!("{} -> {target} (points outside the SDK)", rel.display())),
        }
    }

    // A link may point through another link that isn't made yet, so go round until no more
    // can be made.
    loop {
        let before = pending.len();
        let mut waiting = Vec::new();
        for (link, target, text) in pending {
            match fs::metadata(&target) {
                Ok(meta) => create(&link, &target, meta.is_dir(), &mut report)?,
                Err(_) => waiting.push((link, target, text)),
            }
        }
        pending = waiting;
        if pending.is_empty() || pending.len() == before {
            break;
        }
    }
    for (link, _, text) in pending {
        let rel = link.strip_prefix(root).unwrap_or(&link);
        report
            .skipped
            .push(format!("{} -> {text} (target missing)", rel.display()));
    }
    Ok(report)
}

/// Resolves `target` against the link's folder, refusing anything that leaves `root`.
fn resolve(root: &Path, rel: &Path, target: &str) -> Option<PathBuf> {
    if target.starts_with('/') {
        return None;
    }
    let mut parts: Vec<String> = rel
        .parent()
        .map(|p| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            name => parts.push(name.to_string()),
        }
    }
    Some(parts.iter().fold(root.to_path_buf(), |path, p| path.join(p)))
}

fn create(link: &Path, target: &Path, is_dir: bool, report: &mut Report) -> Result<()> {
    if fs::symlink_metadata(link).is_ok() {
        return Ok(()); // Something already sits at this path.
    }
    if let Some(parent) = link.parent() {
        fs::create_dir_all(parent)?;
    }
    if is_dir {
        if dir_link(target, link).is_ok() {
            report.dir_links += 1;
        } else {
            copy_dir(target, link)?;
            report.copies += 1;
        }
    } else if fs::hard_link(target, link).is_ok() {
        report.file_links += 1;
    } else {
        fs::copy(target, link)
            .with_context(|| format!("could not copy {} to {}", target.display(), link.display()))?;
        report.copies += 1;
    }
    Ok(())
}

#[cfg(windows)]
fn dir_link(target: &Path, link: &Path) -> io::Result<()> {
    junction::create(target, link)
}

#[cfg(not(windows))]
fn dir_link(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

fn copy_dir(from: &Path, to: &Path) -> Result<()> {
    for entry in WalkDir::new(from).follow_links(true) {
        let entry = entry?;
        let dest = to.join(entry.path().strip_prefix(from)?);
        if entry.file_type().is_dir() {
            fs::create_dir_all(&dest)?;
        } else {
            fs::copy(entry.path(), &dest)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_files_and_folders_through_other_links() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("F.framework/Versions/A/Headers")).unwrap();
        fs::write(root.join("F.framework/Versions/A/Headers/f.h"), "int f;").unwrap();
        fs::write(root.join("F.framework/Versions/A/F.tbd"), "tbd").unwrap();

        let links = vec![
            // Listed before `Current` exists, so it needs a second pass.
            (PathBuf::from("F.framework/Headers"), "Versions/Current/Headers".to_string()),
            (PathBuf::from("F.framework/F.tbd"), "Versions/Current/F.tbd".to_string()),
            (PathBuf::from("F.framework/Versions/Current"), "A".to_string()),
            (PathBuf::from("F.framework/escape"), "../../../etc".to_string()),
            (PathBuf::from("F.framework/abs"), "/usr/lib".to_string()),
            (PathBuf::from("F.framework/dangling"), "Nope".to_string()),
        ];
        let report = materialize(root, &links).unwrap();

        assert_eq!(fs::read_to_string(root.join("F.framework/Headers/f.h")).unwrap(), "int f;");
        assert_eq!(fs::read_to_string(root.join("F.framework/F.tbd")).unwrap(), "tbd");
        // Junctions and hard links need no special rights, so nothing should fall back to a copy.
        assert_eq!((report.file_links, report.dir_links, report.copies), (1, 2, 0));
        assert_eq!(report.skipped.len(), 3, "{:?}", report.skipped);
    }
}

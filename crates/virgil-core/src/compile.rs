//! Compiling and linking with clang and ld64.lld.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use walkdir::WalkDir;

use crate::bundle;
use crate::manifest::{BuildConfig, Project};
use crate::process::{Step, run_all};
use crate::sdk::{Sdk, version_key};
use crate::toolchain::{ToolId, Toolchain};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lang {
    C,
    ObjC,
    Cxx,
    ObjCxx,
}

impl Lang {
    fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        Some(match ext.as_str() {
            "c" => Lang::C,
            "m" => Lang::ObjC,
            "mm" => Lang::ObjCxx,
            "cc" | "cpp" | "cxx" => Lang::Cxx,
            _ => return None,
        })
    }

    fn is_objc(self) -> bool {
        matches!(self, Lang::ObjC | Lang::ObjCxx)
    }

    fn is_cxx(self) -> bool {
        matches!(self, Lang::Cxx | Lang::ObjCxx)
    }
}

/// Every command needed to produce the app's executable.
#[derive(Debug, Clone)]
pub struct BuildPlan {
    pub obj_dir: PathBuf,
    pub bundle_dir: PathBuf,
    pub executable: PathBuf,
    pub compile: Vec<Step>,
    pub link: Step,
}

/// Works out the compile and link commands. With `dry_run`, missing tools are allowed.
pub fn plan(
    project: &Project,
    sdk: &Sdk,
    tools: &Toolchain,
    config: BuildConfig,
    dry_run: bool,
) -> Result<BuildPlan> {
    let m = &project.manifest;
    let platform = m.app.platform;
    ensure!(
        sdk.supports(platform),
        "SDK {} is a `{}` SDK, but this app targets {platform}",
        sdk.canonical_name,
        sdk.platform_name
    );
    let min_os = m.min_os();
    ensure!(
        version_key(&sdk.version) >= version_key(min_os),
        "SDK {} is older than app.min_os ({min_os})",
        sdk.canonical_name
    );

    let clang = tools.program(ToolId::Clang, dry_run)?;
    let ld = tools.program(ToolId::Ld64Lld, dry_run)?;

    let sources = collect_sources(project)?;
    let obj_dir = project.build_dir(config).join("obj");
    let bundle_dir = project.bundle_dir(config);
    let executable = bundle::layout(platform, &bundle_dir)
        .executable_dir
        .join(project.name());

    let common: Vec<String> = vec![
        "-target".into(),
        platform.target_triple(&m.build.arch, min_os),
        "-isysroot".into(),
        sdk.path.display().to_string(),
    ];
    let optimize: &[&str] = match config {
        BuildConfig::Debug => &["-O0", "-g", "-DDEBUG=1"],
        BuildConfig::Release => &["-O2", "-DNDEBUG"],
    };

    let mut compile = Vec::new();
    let mut objects = Vec::new();
    let mut uses_cxx = false;
    for (src, lang) in &sources {
        let rel = src.strip_prefix(&project.root).unwrap_or(src);
        let obj = obj_dir.join(object_name(rel));
        uses_cxx |= lang.is_cxx();
        let mut step = Step::new(&clang).args(&common).args(optimize.iter().copied());
        if lang.is_objc() {
            step = step.arg("-fobjc-arc");
        }
        step = step
            .args(&m.build.cflags)
            .arg("-c")
            .arg(src)
            .arg("-o")
            .arg(&obj);
        compile.push(step);
        objects.push(obj);
    }

    // clang drives the link so it adds -lSystem, -platform_version and the SDK root for us.
    // `-fuse-ld=lld` tells it the linker is lld; `--ld-path` says exactly which binary to run.
    let mut link = Step::new(&clang)
        .args(&common)
        .arg("-fuse-ld=lld")
        .arg(format!("--ld-path={}", ld.display()));
    if config == BuildConfig::Debug {
        link = link.arg("-g");
    }
    link = link.args(&objects);
    for framework in &m.build.frameworks {
        link = link.arg("-framework").arg(framework);
    }
    for lib in &m.build.libraries {
        link = link.arg(format!("-l{lib}"));
    }
    if uses_cxx {
        link = link.arg("-lc++");
    }
    link = link.args(&m.build.ldflags).arg("-o").arg(&executable);

    Ok(BuildPlan {
        obj_dir,
        bundle_dir,
        executable,
        compile,
        link,
    })
}

/// Runs the plan. A real build starts from an empty bundle so no stale signature survives.
pub fn execute(plan: &BuildPlan, dry_run: bool) -> Result<()> {
    if !dry_run {
        if plan.bundle_dir.exists() {
            fs::remove_dir_all(&plan.bundle_dir)
                .with_context(|| format!("could not clear {}", plan.bundle_dir.display()))?;
        }
        fs::create_dir_all(&plan.obj_dir)?;
        if let Some(dir) = plan.executable.parent() {
            fs::create_dir_all(dir)?;
        }
    }
    run_all(plan.compile.iter().chain(std::iter::once(&plan.link)), dry_run)
}

fn collect_sources(project: &Project) -> Result<Vec<(PathBuf, Lang)>> {
    let mut found = BTreeSet::new();
    for entry in &project.manifest.build.sources {
        let path = project.resolve(entry);
        if path.is_file() {
            check_source(&path)?;
            ensure!(
                Lang::from_path(&path).is_some(),
                "{} is not a C, C++, Objective-C or Objective-C++ file",
                path.display()
            );
            found.insert(path);
        } else if path.is_dir() {
            for item in WalkDir::new(&path).sort_by_file_name() {
                let item = item?;
                if !item.file_type().is_file() {
                    continue;
                }
                check_source(item.path())?;
                if Lang::from_path(item.path()).is_some() {
                    found.insert(item.into_path());
                }
            }
        } else {
            bail!("build.sources entry {} does not exist", path.display());
        }
    }
    ensure!(!found.is_empty(), "no source files found in build.sources");
    Ok(found
        .into_iter()
        .map(|p| {
            let lang = Lang::from_path(&p).expect("filtered above");
            (p, lang)
        })
        .collect())
}

fn check_source(path: &Path) -> Result<()> {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("swift")) {
        bail!(
            "{}: Swift isn't supported yet (milestone M3 in docs/PLAN.md). \
             Use C or Objective-C for now.",
            path.display()
        );
    }
    Ok(())
}

/// `src/ui/main.m` becomes `src_ui_main.m.o`, so files with the same name don't collide.
fn object_name(rel: &Path) -> String {
    let joined: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    format!("{}.o", joined.join("_"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk::inspect;
    use crate::testutil::{IPAD_MANIFEST, fake_sdk, project};

    fn tools() -> Toolchain {
        Toolchain::from_paths([
            (ToolId::Clang, PathBuf::from("clang")),
            (ToolId::Ld64Lld, PathBuf::from("ld64.lld")),
        ])
    }

    #[test]
    fn plans_objc_ipad_build() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = inspect(&fake_sdk(&tmp.path().join("sdk"), "iphoneos", "18.2")).unwrap();
        let proj = project(
            &tmp.path().join("app"),
            IPAD_MANIFEST,
            &[("src/main.m", ""), ("src/util.c", ""), ("src/notes.txt", "")],
        );
        let plan = plan(&proj, &sdk, &tools(), BuildConfig::Debug, false).unwrap();

        assert_eq!(plan.compile.len(), 2, "only .m and .c files are compiled");
        let main_m = plan.compile[0].args_lossy();
        assert!(main_m.windows(2).any(|w| w == ["-target", "arm64-apple-ios16.0"]));
        assert!(main_m.contains(&"-fobjc-arc".to_string()));
        assert!(main_m.iter().any(|a| a.ends_with("src_main.m.o")));
        let util_c = plan.compile[1].args_lossy();
        assert!(!util_c.contains(&"-fobjc-arc".to_string()));

        let link = plan.link.args_lossy();
        assert!(link.contains(&"-fuse-ld=lld".to_string()));
        assert!(link.contains(&"--ld-path=ld64.lld".to_string()));
        assert!(link.windows(2).any(|w| w == ["-framework", "UIKit"]));
        assert!(!link.contains(&"-lc++".to_string()));
        assert_eq!(plan.executable, proj.bundle_dir(BuildConfig::Debug).join("HelloIPad"));
    }

    #[test]
    fn links_libcxx_for_cpp_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = inspect(&fake_sdk(&tmp.path().join("sdk"), "iphoneos", "18.2")).unwrap();
        let proj = project(&tmp.path().join("app"), IPAD_MANIFEST, &[("src/engine.cpp", "")]);
        let plan = plan(&proj, &sdk, &tools(), BuildConfig::Release, false).unwrap();
        assert!(plan.link.args_lossy().contains(&"-lc++".to_string()));
        assert!(plan.compile[0].args_lossy().contains(&"-O2".to_string()));
    }

    #[test]
    fn rejects_wrong_sdk_and_swift() {
        let tmp = tempfile::tempdir().unwrap();
        let mac_sdk = inspect(&fake_sdk(&tmp.path().join("sdk"), "macosx", "15.0")).unwrap();
        let proj = project(&tmp.path().join("app"), IPAD_MANIFEST, &[("src/main.m", "")]);
        assert!(plan(&proj, &mac_sdk, &tools(), BuildConfig::Debug, false).is_err());

        let ios_sdk = inspect(&fake_sdk(&tmp.path().join("sdk2"), "iphoneos", "18.2")).unwrap();
        let swift = project(&tmp.path().join("swift"), IPAD_MANIFEST, &[("src/App.swift", "")]);
        let err = plan(&swift, &ios_sdk, &tools(), BuildConfig::Debug, false).unwrap_err();
        assert!(err.to_string().contains("Swift"), "{err}");
    }

    #[test]
    fn missing_tools_only_ok_in_dry_run() {
        let tmp = tempfile::tempdir().unwrap();
        let sdk = inspect(&fake_sdk(&tmp.path().join("sdk"), "iphoneos", "18.2")).unwrap();
        let proj = project(&tmp.path().join("app"), IPAD_MANIFEST, &[("src/main.m", "")]);
        let none = Toolchain::from_paths([]);
        assert!(plan(&proj, &sdk, &none, BuildConfig::Debug, false).is_err());
        assert!(plan(&proj, &sdk, &none, BuildConfig::Debug, true).is_ok());
    }
}

//! Code signing with rcodesign.
//!
//! iOS and iPadOS apps need a development certificate (.p12) and a provisioning profile.
//! macOS apps without a `[signing]` section get an ad-hoc signature, which is enough to run
//! them on your own Apple-silicon Mac.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, bail, ensure};
use plist::Value;

use crate::bundle;
use crate::manifest::{BuildConfig, Project};
use crate::process::{Step, run_all};
use crate::profile::ProvisioningProfile;
use crate::toolchain::{ToolId, Toolchain};

const IOS_SIGNING_HELP: &str = "iOS and iPadOS apps must be signed with a development \
certificate and provisioning profile. Add them to virgil.toml:

  [signing]
  p12 = \"signing/dev.p12\"
  p12_password_file = \"signing/p12-password.txt\"
  profile = \"signing/dev.mobileprovision\"

See \"Signing\" in README.md for how to get them.";

/// Where the entitlements to sign with come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntitlementsSource {
    /// A plist file the user wrote.
    File(PathBuf),
    /// Derived from the provisioning profile.
    Profile(PathBuf),
}

#[derive(Debug, Clone)]
pub struct SignPlan {
    pub bundle_id: String,
    /// Profile to copy into the bundle, and where it goes.
    pub profile: Option<(PathBuf, PathBuf)>,
    pub entitlements: Option<EntitlementsSource>,
    pub entitlements_path: PathBuf,
    pub ad_hoc: bool,
    pub step: Step,
}

pub fn plan(project: &Project, tools: &Toolchain, config: BuildConfig, dry_run: bool) -> Result<SignPlan> {
    let m = &project.manifest;
    let platform = m.app.platform;
    let signing = &m.signing;
    let build_dir = project.build_dir(config);
    let bundle_dir = project.bundle_dir(config);
    ensure!(
        dry_run || bundle_dir.is_dir(),
        "{} doesn't exist yet; run `virgil build` first",
        bundle_dir.display()
    );

    let p12 = signing.p12.as_deref().map(|p| project.resolve(p));
    let profile = signing.profile.as_deref().map(|p| project.resolve(p));
    if !platform.is_mac() && (p12.is_none() || profile.is_none()) {
        bail!(IOS_SIGNING_HELP);
    }
    for path in p12.iter().chain(profile.iter()) {
        ensure!(dry_run || path.is_file(), "{} not found", path.display());
    }

    let profile_dest = if platform.is_mac() {
        bundle::layout(platform, &bundle_dir)
            .contents
            .join("embedded.provisionprofile")
    } else {
        bundle_dir.join("embedded.mobileprovision")
    };
    let entitlements = match (&signing.entitlements, &profile) {
        (Some(file), _) => Some(EntitlementsSource::File(project.resolve(file))),
        (None, Some(profile)) => Some(EntitlementsSource::Profile(profile.clone())),
        (None, None) => None,
    };
    let entitlements_path = project.entitlements_path(config);

    // rcodesign runs inside the build folder so the paths below can be relative. It splits
    // `-e` values on the first ':' (to allow `scope:path`), so `C:\...` would break.
    let mut step = Step::new(tools.program(ToolId::Rcodesign, dry_run)?)
        .current_dir(&build_dir)
        .arg("sign");
    if let Some(p12) = &p12 {
        step = step.arg("--p12-file").arg(p12);
        if let Some(pw) = &signing.p12_password_file {
            step = step.arg("--p12-password-file").arg(project.resolve(pw));
        }
    }
    if entitlements.is_some() {
        let name = entitlements_path.file_name().context("bad entitlements path")?;
        step = step.arg("-e").arg(name);
    }
    step = step.arg(bundle_dir.file_name().context("bad bundle path")?);

    Ok(SignPlan {
        bundle_id: m.app.bundle_id.clone(),
        profile: profile.map(|src| (src, profile_dest)),
        entitlements,
        entitlements_path,
        ad_hoc: p12.is_none(),
        step,
    })
}

pub fn execute(plan: &SignPlan, dry_run: bool) -> Result<()> {
    if let Some((src, dest)) = &plan.profile {
        println!("  > copy {} -> {}", src.display(), dest.display());
        if !dry_run {
            ProvisioningProfile::load(src)?.check_usable(&plan.bundle_id)?;
            fs::copy(src, dest).with_context(|| format!("could not copy {}", src.display()))?;
        }
    }
    if let Some(source) = &plan.entitlements {
        println!("  > write {}", plan.entitlements_path.display());
        if !dry_run {
            let dict = match source {
                EntitlementsSource::File(path) => Value::from_file(path)
                    .with_context(|| format!("could not read {}", path.display()))?
                    .into_dictionary()
                    .with_context(|| format!("{} is not a plist dictionary", path.display()))?,
                EntitlementsSource::Profile(path) => {
                    ProvisioningProfile::load(path)?.entitlements_for(&plan.bundle_id)
                }
            };
            Value::Dictionary(dict)
                .to_file_xml(&plan.entitlements_path)
                .with_context(|| format!("could not write {}", plan.entitlements_path.display()))?;
        }
    }
    run_all([&plan.step], dry_run)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::tests::fake_profile_bytes;
    use crate::testutil::{IPAD_MANIFEST, MAC_MANIFEST, project};

    fn tools() -> Toolchain {
        Toolchain::from_paths([(ToolId::Rcodesign, PathBuf::from("rcodesign"))])
    }

    #[test]
    fn ipad_plan_uses_relative_paths_for_rcodesign() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = project(&tmp.path().join("app"), IPAD_MANIFEST, &[]);
        let plan = plan(&proj, &tools(), BuildConfig::Debug, true).unwrap();
        let args = plan.step.args_lossy();
        assert_eq!(args[0], "sign");
        assert!(args.windows(2).any(|w| w[0] == "--p12-file" && w[1].ends_with("dev.p12")));
        assert!(args.windows(2).any(|w| w == ["-e", "HelloIPad.entitlements"]));
        assert_eq!(args.last().unwrap(), "HelloIPad.app");
        assert_eq!(plan.step.cwd.as_deref(), Some(proj.build_dir(BuildConfig::Debug).as_path()));
        assert!(!plan.ad_hoc);
        let (_, dest) = plan.profile.unwrap();
        assert!(dest.ends_with("HelloIPad.app/embedded.mobileprovision"));
    }

    #[test]
    fn ipad_without_signing_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = IPAD_MANIFEST.split("[signing]").next().unwrap();
        let proj = project(&tmp.path().join("app"), manifest, &[]);
        let err = plan(&proj, &tools(), BuildConfig::Debug, true).unwrap_err();
        assert!(err.to_string().contains("[signing]"), "{err}");
    }

    #[test]
    fn mac_without_signing_is_ad_hoc() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = project(&tmp.path().join("app"), MAC_MANIFEST, &[]);
        let plan = plan(&proj, &tools(), BuildConfig::Debug, true).unwrap();
        assert!(plan.ad_hoc);
        assert_eq!(plan.step.args_lossy(), ["sign", "HelloMac.app"]);
    }

    #[test]
    fn execute_writes_profile_and_entitlements() {
        let tmp = tempfile::tempdir().unwrap();
        let proj = project(
            &tmp.path().join("app"),
            IPAD_MANIFEST,
            &[("signing/dev.p12", "not a real p12")],
        );
        fs::write(
            proj.root.join("signing/dev.mobileprovision"),
            fake_profile_bytes("ABCDE12345.*", false),
        )
        .unwrap();
        fs::create_dir_all(proj.bundle_dir(BuildConfig::Debug)).unwrap();

        let mut plan = plan(&proj, &tools(), BuildConfig::Debug, false).unwrap();
        // Swap rcodesign for a command that exists everywhere, so only virgil's own work runs.
        plan.step = if cfg!(windows) {
            Step::new("cmd").args(["/C", "exit 0"])
        } else {
            Step::new("true")
        };
        execute(&plan, false).unwrap();

        assert!(proj.bundle_dir(BuildConfig::Debug).join("embedded.mobileprovision").is_file());
        let ent = Value::from_file(proj.entitlements_path(BuildConfig::Debug))
            .unwrap()
            .into_dictionary()
            .unwrap();
        assert_eq!(
            ent.get("application-identifier").unwrap().as_string(),
            Some("ABCDE12345.com.example.helloipad")
        );
    }
}

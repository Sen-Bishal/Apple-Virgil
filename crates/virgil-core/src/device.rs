//! Talking to connected iPhones and iPads through libimobiledevice.

use std::path::Path;

use anyhow::Result;

use crate::process::Step;
use crate::toolchain::{ToolId, Toolchain};

/// UDIDs of connected devices (`idevice_id -l`).
pub fn list_devices(tools: &Toolchain) -> Result<Vec<String>> {
    let out = Step::new(tools.require(ToolId::IdeviceId)?)
        .arg("-l")
        .output()?;
    Ok(out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(String::from)
        .collect())
}

/// `ideviceinstaller [-u UDID] install <package>`. Without a UDID the first device is used.
///
/// Older ideviceinstaller builds only understand `-i <file>`; if install prints a usage
/// message, update libimobiledevice.
pub fn install_step(
    tools: &Toolchain,
    package: &Path,
    udid: Option<&str>,
    dry_run: bool,
) -> Result<Step> {
    let mut step = Step::new(tools.program(ToolId::IdeviceInstaller, dry_run)?);
    if let Some(udid) = udid {
        step = step.arg("-u").arg(udid);
    }
    Ok(step.arg("install").arg(package))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn install_command() {
        let tools = Toolchain::from_paths([]);
        let step = install_step(&tools, Path::new("App.ipa"), Some("abc"), true).unwrap();
        assert_eq!(step.program, PathBuf::from("ideviceinstaller"));
        assert_eq!(step.args_lossy(), ["-u", "abc", "install", "App.ipa"]);
    }
}

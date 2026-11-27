//! Finding the external tools virgil drives.
//!
//! Each tool is looked up in this order: an environment variable override (e.g. `VIRGIL_CLANG`),
//! `PATH`, then a few well-known install folders.

use std::env::consts::EXE_SUFFIX;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ToolId {
    Clang,
    Ld64Lld,
    Rcodesign,
    IdeviceInstaller,
    IdeviceId,
}

impl ToolId {
    pub const ALL: [ToolId; 5] = [
        ToolId::Clang,
        ToolId::Ld64Lld,
        ToolId::Rcodesign,
        ToolId::IdeviceInstaller,
        ToolId::IdeviceId,
    ];

    /// Program name without the `.exe` suffix.
    pub fn exe(self) -> &'static str {
        match self {
            ToolId::Clang => "clang",
            ToolId::Ld64Lld => "ld64.lld",
            ToolId::Rcodesign => "rcodesign",
            ToolId::IdeviceInstaller => "ideviceinstaller",
            ToolId::IdeviceId => "idevice_id",
        }
    }

    /// Environment variable that overrides where the tool is.
    pub fn env_var(self) -> &'static str {
        match self {
            ToolId::Clang => "VIRGIL_CLANG",
            ToolId::Ld64Lld => "VIRGIL_LD64_LLD",
            ToolId::Rcodesign => "VIRGIL_RCODESIGN",
            ToolId::IdeviceInstaller => "VIRGIL_IDEVICEINSTALLER",
            ToolId::IdeviceId => "VIRGIL_IDEVICE_ID",
        }
    }

    pub fn purpose(self) -> &'static str {
        match self {
            ToolId::Clang => "compiles C and Objective-C for Apple targets",
            ToolId::Ld64Lld => "links Apple (Mach-O) binaries",
            ToolId::Rcodesign => "signs apps",
            ToolId::IdeviceInstaller => "installs apps on a connected iPhone or iPad",
            ToolId::IdeviceId => "lists connected iPhones and iPads",
        }
    }

    pub fn install_hint(self) -> &'static str {
        match self {
            ToolId::Clang => {
                "Install LLVM for Windows: `winget install LLVM.LLVM` (adds C:\\Program Files\\LLVM\\bin)."
            }
            ToolId::Ld64Lld => {
                "Comes with LLVM for Windows. If only lld.exe is there, copy it to ld64.lld.exe: \
                 lld picks its mode from its file name."
            }
            ToolId::Rcodesign => {
                "`cargo install apple-codesign`, or download a release from \
                 github.com/indygreg/apple-platform-rs/releases."
            }
            ToolId::IdeviceInstaller | ToolId::IdeviceId => {
                "Install libimobiledevice for Windows, plus Apple's device drivers \
                 (the Apple Devices app from the Microsoft Store, or iTunes)."
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Toolchain {
    tools: Vec<(ToolId, Option<PathBuf>)>,
}

impl Toolchain {
    /// Looks for every tool on this machine.
    pub fn discover() -> Self {
        Self {
            tools: ToolId::ALL.iter().map(|&id| (id, locate(id))).collect(),
        }
    }

    /// A toolchain with explicit paths; anything not listed counts as missing.
    pub fn from_paths(paths: impl IntoIterator<Item = (ToolId, PathBuf)>) -> Self {
        let paths: Vec<_> = paths.into_iter().collect();
        Self {
            tools: ToolId::ALL
                .iter()
                .map(|&id| {
                    let found = paths.iter().find(|(p, _)| *p == id).map(|(_, path)| path.clone());
                    (id, found)
                })
                .collect(),
        }
    }

    pub fn get(&self, id: ToolId) -> Option<&Path> {
        self.tools
            .iter()
            .find(|(t, _)| *t == id)
            .and_then(|(_, p)| p.as_deref())
    }

    pub fn require(&self, id: ToolId) -> Result<PathBuf> {
        self.get(id).map(Path::to_path_buf).ok_or_else(|| {
            anyhow!(
                "`{}` was not found (it {}).\n  {}\n  Or point {} at it.",
                id.exe(),
                id.purpose(),
                id.install_hint(),
                id.env_var()
            )
        })
    }

    /// Like [`Toolchain::require`], but with `allow_missing` falls back to the bare program
    /// name so a dry run can still show the commands.
    pub fn program(&self, id: ToolId, allow_missing: bool) -> Result<PathBuf> {
        match self.get(id) {
            Some(path) => Ok(path.to_path_buf()),
            None if allow_missing => Ok(PathBuf::from(id.exe())),
            None => self.require(id),
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (ToolId, Option<&Path>)> + '_ {
        self.tools.iter().map(|(id, p)| (*id, p.as_deref()))
    }
}

fn locate(id: ToolId) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os(id.env_var()) {
        let path = PathBuf::from(path);
        return path.is_file().then_some(path);
    }
    let file = format!("{}{EXE_SUFFIX}", id.exe());
    if let Ok(path) = which::which(&file) {
        return Some(path);
    }
    extra_dirs(id)
        .into_iter()
        .map(|dir| dir.join(&file))
        .find(|p| p.is_file())
}

fn extra_dirs(id: ToolId) -> Vec<PathBuf> {
    let mut out = Vec::new();
    match id {
        ToolId::Clang | ToolId::Ld64Lld => {
            if let Some(home) = std::env::var_os("LLVM_HOME") {
                out.push(PathBuf::from(home).join("bin"));
            }
            if cfg!(windows) {
                out.push(PathBuf::from(r"C:\Program Files\LLVM\bin"));
            }
        }
        ToolId::Rcodesign => {
            if let Some(home) = dirs::home_dir() {
                out.push(home.join(".cargo").join("bin"));
            }
        }
        ToolId::IdeviceInstaller | ToolId::IdeviceId => {}
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn program_falls_back_only_when_allowed() {
        let tools = Toolchain::from_paths([(ToolId::Clang, PathBuf::from("/opt/llvm/clang"))]);
        assert_eq!(
            tools.program(ToolId::Clang, false).unwrap(),
            PathBuf::from("/opt/llvm/clang")
        );
        assert_eq!(
            tools.program(ToolId::Ld64Lld, true).unwrap(),
            PathBuf::from("ld64.lld")
        );
        let err = tools.program(ToolId::Ld64Lld, false).unwrap_err();
        assert!(err.to_string().contains("VIRGIL_LD64_LLD"), "{err}");
    }
}

//! External commands as data, so every step can be printed (`--dry-run`) or run.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

/// One external command that a pipeline stage runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
}

impl Step {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            args: Vec::new(),
            cwd: None,
        }
    }

    pub fn arg(mut self, arg: impl Into<OsString>) -> Self {
        self.args.push(arg.into());
        self
    }

    pub fn args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn current_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.cwd = Some(dir.into());
        self
    }

    /// The arguments as UTF-8 strings (lossy), handy for tests and logs.
    pub fn args_lossy(&self) -> Vec<String> {
        self.args
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect()
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(&self.program);
        cmd.args(&self.args);
        if let Some(dir) = &self.cwd {
            cmd.current_dir(dir);
        }
        cmd
    }

    /// Runs the step with inherited stdin/stdout/stderr and fails on a non-zero exit.
    pub fn run(&self) -> Result<()> {
        let status = self
            .command()
            .status()
            .with_context(|| format!("could not start `{}`", self.program.display()))?;
        if !status.success() {
            bail!("`{}` failed ({status})\n  command: {self}", self.program_name());
        }
        Ok(())
    }

    /// Runs the step and returns what it printed to stdout.
    pub fn output(&self) -> Result<String> {
        let out = self
            .command()
            .output()
            .with_context(|| format!("could not start `{}`", self.program.display()))?;
        if !out.status.success() {
            bail!(
                "`{}` failed ({})\n  command: {self}\n{}",
                self.program_name(),
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    fn program_name(&self) -> String {
        self.program
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.program.display().to_string())
    }
}

impl fmt::Display for Step {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(dir) = &self.cwd {
            write!(f, "(in {}) ", dir.display())?;
        }
        write!(f, "{}", quote(self.program.as_os_str()))?;
        for arg in &self.args {
            write!(f, " {}", quote(arg))?;
        }
        Ok(())
    }
}

fn quote(s: &OsStr) -> String {
    let s = s.to_string_lossy();
    if s.is_empty() || s.contains([' ', '\t', '"']) {
        format!("\"{}\"", s.replace('"', "\\\""))
    } else {
        s.into_owned()
    }
}

/// Prints each step, then runs it unless `dry_run` is set.
pub fn run_all<'a>(steps: impl IntoIterator<Item = &'a Step>, dry_run: bool) -> Result<()> {
    for step in steps {
        println!("  > {step}");
        if !dry_run {
            step.run()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_quotes_args_with_spaces() {
        let step = Step::new("clang")
            .arg("-isysroot")
            .arg(r"C:\My SDKs\iPhoneOS.sdk");
        assert_eq!(step.to_string(), r#"clang -isysroot "C:\My SDKs\iPhoneOS.sdk""#);
    }
}

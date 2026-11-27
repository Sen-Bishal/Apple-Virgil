//! `virgil`: build, sign and install macOS and iPadOS apps from Windows.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use virgil_core::manifest::{BuildConfig, Project};
use virgil_core::sdk::{self, Registry, Sdk};
use virgil_core::toolchain::Toolchain;
use virgil_core::{bundle, compile, device, package, process, sign, xip};

#[derive(Parser)]
#[command(
    name = "virgil",
    version,
    about = "Build, sign and install macOS and iPadOS apps from Windows"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check which tools and SDKs are set up
    Doctor,
    /// Add and list Apple SDKs
    #[command(subcommand)]
    Sdk(SdkCommand),
    /// List connected iPhones and iPads
    Devices,
    /// Compile the app and assemble its .app bundle
    Build(ProjectArgs),
    /// Sign the .app bundle
    Sign(ProjectArgs),
    /// Zip the signed .app into an .ipa (iOS, iPadOS) or .zip (macOS)
    Package(ProjectArgs),
    /// Install the .ipa on a connected iPhone or iPad
    Install(InstallArgs),
    /// Build, sign, package and install in one go
    Deploy(InstallArgs),
}

#[derive(Subcommand)]
enum SdkCommand {
    /// Register an SDK folder, e.g. C:\SDKs\iPhoneOS.sdk
    Add { path: PathBuf },
    /// List registered SDKs
    List,
    /// Extract the iOS and macOS SDKs from an Xcode.xip download and register them
    Extract {
        xip: PathBuf,
        /// Where to put the SDKs (default: %LOCALAPPDATA%\apple-virgil\sdks). A short path
        /// such as C:\SDKs avoids Windows path-length trouble.
        #[arg(long)]
        dest: Option<PathBuf>,
    },
}

#[derive(Args)]
struct ProjectArgs {
    /// Project folder, or the path to its virgil.toml
    #[arg(short, long, default_value = ".")]
    project: PathBuf,
    /// Optimized build, written to build/release
    #[arg(long)]
    release: bool,
    /// Print the commands without running them
    #[arg(long)]
    dry_run: bool,
}

#[derive(Args)]
struct InstallArgs {
    #[command(flatten)]
    project: ProjectArgs,
    /// UDID of the device to install on (default: the first one connected)
    #[arg(long)]
    udid: Option<String>,
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Doctor => doctor(),
        Command::Sdk(cmd) => sdk_command(cmd),
        Command::Devices => devices(),
        Command::Build(args) => Session::new(&args)?.build(),
        Command::Sign(args) => Session::new(&args)?.sign(),
        Command::Package(args) => Session::new(&args)?.package(),
        Command::Install(args) => Session::new(&args.project)?.install(args.udid.as_deref()),
        Command::Deploy(args) => {
            let session = Session::new(&args.project)?;
            session.build()?;
            session.sign()?;
            session.package()?;
            if session.project.manifest.app.platform.is_mac() {
                println!("\nmacOS apps can't be installed from Windows; copy the .zip to a Mac.");
                Ok(())
            } else {
                session.install(args.udid.as_deref())
            }
        }
    }
}

fn doctor() -> Result<()> {
    let tools = Toolchain::discover();
    println!("Tools");
    for (id, path) in tools.iter() {
        match path {
            Some(path) => println!("  [ok]      {:<17} {}", id.exe(), path.display()),
            None => println!(
                "  [missing] {:<17} {}\n            {}",
                id.exe(),
                id.purpose(),
                id.install_hint()
            ),
        }
    }

    let registry_path = Registry::default_path()?;
    let registry = Registry::load_from(&registry_path)?;
    println!("\nSDKs (registry: {})", registry_path.display());
    if registry.sdks.is_empty() {
        println!(
            "  none yet. Run `virgil sdk add <path-to-iPhoneOS.sdk>` (see \"Getting an SDK\" in README.md)."
        );
    }
    for sdk in &registry.sdks {
        let status = if sdk.path.is_dir() { "[ok]     " } else { "[missing]" };
        println!("  {status} {:<17} {}", sdk.canonical_name, sdk.path.display());
    }
    Ok(())
}

fn sdk_command(cmd: SdkCommand) -> Result<()> {
    let registry_path = Registry::default_path()?;
    let mut registry = Registry::load_from(&registry_path)?;
    match cmd {
        SdkCommand::Add { path } => {
            let sdk = sdk::inspect(&path)?;
            println!(
                "added {} ({} {}) at {}",
                sdk.canonical_name,
                sdk.platform_name,
                sdk.version,
                sdk.path.display()
            );
            registry.add(sdk);
            registry.save_to(&registry_path)?;
        }
        SdkCommand::List => {
            if registry.sdks.is_empty() {
                println!("no SDKs registered");
            }
            for sdk in &registry.sdks {
                println!("{:<17} {}", sdk.canonical_name, sdk.path.display());
            }
        }
        SdkCommand::Extract { xip, dest } => {
            let dest = match dest {
                Some(d) => d,
                None => Registry::home_dir()?.join("sdks"),
            };
            println!("Extracting SDKs from {}", xip.display());
            println!("  into {}", dest.display());
            println!("  This reads all of Xcode (many GB once unpacked), so it takes a few minutes.");
            let started = Instant::now();
            let mut last_percent = None;
            let extracted = xip::extract_sdks(&xip, &dest, xip::DEFAULT_PLATFORMS, &mut |done, total| {
                let percent = done * 100 / total.max(1);
                if last_percent != Some(percent) {
                    last_percent = Some(percent);
                    print!("\r  {percent:>3}% of {}", size(total));
                    io::stdout().flush().ok();
                }
            })?;
            println!();
            for item in &extracted {
                let sdk = sdk::inspect(&item.path)?;
                let links = &item.links;
                println!("  {} {} -> {}", sdk.canonical_name, sdk.version, sdk.path.display());
                println!(
                    "    links: {} file, {} folder, {} copied",
                    links.file_links, links.dir_links, links.copies
                );
                if let Some(first) = links.skipped.first() {
                    println!("    skipped {} link(s), e.g. {first}", links.skipped.len());
                }
                if let Some(first) = item.skipped_files.first() {
                    println!(
                        "    skipped {} file(s) Windows can't name, e.g. {first}",
                        item.skipped_files.len()
                    );
                }
                registry.add(sdk);
            }
            registry.save_to(&registry_path)?;
            println!(
                "Registered {} SDK(s) in {:.0?}. Don't move these folders: their folder links \
                 store absolute paths. Extract again instead.",
                extracted.len(),
                started.elapsed()
            );
        }
    }
    Ok(())
}

fn devices() -> Result<()> {
    let udids = device::list_devices(&Toolchain::discover())?;
    if udids.is_empty() {
        println!(
            "no devices found. Connect your iPad by USB, unlock it and tap \"Trust\" when asked."
        );
    }
    for udid in udids {
        println!("{udid}");
    }
    Ok(())
}

/// Everything a pipeline command needs: the project, tools and options.
struct Session {
    project: Project,
    tools: Toolchain,
    config: BuildConfig,
    dry_run: bool,
}

impl Session {
    fn new(args: &ProjectArgs) -> Result<Self> {
        Ok(Self {
            project: Project::load(&args.project)?,
            tools: Toolchain::discover(),
            config: if args.release {
                BuildConfig::Release
            } else {
                BuildConfig::Debug
            },
            dry_run: args.dry_run,
        })
    }

    fn sdk(&self) -> Result<Sdk> {
        let platform = self.project.manifest.app.platform;
        let registry = Registry::load_from(&Registry::default_path()?)?;
        registry.find(platform).cloned().with_context(|| {
            format!(
                "no SDK for {platform} is registered. Run `virgil sdk add <path-to-{}>`.",
                platform.sdk_dir_name()
            )
        })
    }

    fn heading(&self, verb: &str) {
        let suffix = if self.dry_run { " (dry run)" } else { "" };
        println!(
            "{verb} {} [{}]{suffix}",
            self.project.name(),
            self.config.dir_name()
        );
    }

    fn build(&self) -> Result<()> {
        let sdk = self.sdk()?;
        self.heading("Building");
        let plan = compile::plan(&self.project, &sdk, &self.tools, self.config, self.dry_run)?;
        compile::execute(&plan, self.dry_run)?;
        bundle::assemble(&self.project, &sdk, self.config, self.dry_run)?;
        done(&plan.bundle_dir, self.dry_run);
        Ok(())
    }

    fn sign(&self) -> Result<()> {
        self.heading("Signing");
        let plan = sign::plan(&self.project, &self.tools, self.config, self.dry_run)?;
        if plan.ad_hoc {
            println!("  (no certificate set: ad-hoc signature)");
        }
        sign::execute(&plan, self.dry_run)?;
        done(&self.project.bundle_dir(self.config), self.dry_run);
        Ok(())
    }

    fn package(&self) -> Result<()> {
        self.heading("Packaging");
        let out = package::package(&self.project, self.config, self.dry_run)?;
        done(&out, self.dry_run);
        Ok(())
    }

    fn install(&self, udid: Option<&str>) -> Result<()> {
        if self.project.manifest.app.platform.is_mac() {
            bail!("macOS apps can't be installed from Windows; copy the .zip to a Mac");
        }
        self.heading("Installing");
        let package = self.project.package_path(self.config);
        if !self.dry_run && !package.is_file() {
            bail!(
                "{} doesn't exist yet; run `virgil package` first",
                package.display()
            );
        }
        let step = device::install_step(&self.tools, &package, udid, self.dry_run)?;
        process::run_all([&step], self.dry_run)?;
        if !self.dry_run {
            println!("installed {}", self.project.manifest.app.bundle_id);
        }
        Ok(())
    }
}

fn size(bytes: u64) -> String {
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / 1e9)
    } else {
        format!("{:.0} MB", bytes as f64 / 1e6)
    }
}

fn done(path: &Path, dry_run: bool) {
    if !dry_run {
        println!("  -> {}", path.display());
    }
    println!();
}

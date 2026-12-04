use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "Vellum project tasks")]
struct Arguments {
    #[command(subcommand)]
    task: Task,
}

#[derive(Subcommand)]
enum Task {
    /// Build and install Vellum, its manual, and shell completions
    Install {
        /// Installation prefix (default: ~/.local)
        #[arg(long)]
        root: Option<PathBuf>,
    },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Task::Install { root } = Arguments::parse().task;
    let root = root.map_or_else(default_root, Ok)?;
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or("xtask is not inside the Vellum workspace")?;
    let generated = GeneratedDir::new()?;
    let status = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["install", "--locked", "--path"])
        .arg(workspace)
        .arg("--root")
        .arg(&root)
        .env("VELLUM_GEN_DIR", &generated.0)
        .status()?;
    if !status.success() {
        return Err(format!("cargo install failed with {status}").into());
    }

    let man_dir = generated.0.join("man");
    let completions_dir = generated.0.join("completions");

    for entry in fs::read_dir(man_dir)? {
        let source = entry?.path();
        let section = source
            .extension()
            .and_then(|extension| extension.to_str())
            .ok_or("manual page has no section")?;
        install(
            &source,
            &root
                .join("share/man")
                .join(format!("man{section}"))
                .join(file_name(&source)?),
        )?;
    }

    for (source, destination) in [
        (
            "vellum.bash",
            "share/bash-completion/completions/vellum.bash",
        ),
        ("vellum.elv", "share/elvish/lib/vellum.elv"),
        ("vellum.fish", "share/fish/vendor_completions.d/vellum.fish"),
        ("vellum.nu", "share/nushell/vendor/autoload/vellum.nu"),
        ("_vellum.ps1", "share/powershell/vellum.Completion.ps1"),
        ("_vellum", "share/zsh/site-functions/_vellum"),
    ] {
        install(&completions_dir.join(source), &root.join(destination))?;
    }
    println!(
        "Installed Vellum and its documentation to {}",
        root.display()
    );
    Ok(())
}

fn default_root() -> Result<PathBuf, Box<dyn std::error::Error>> {
    Ok(PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join(".local"))
}

fn file_name(path: &Path) -> Result<&std::ffi::OsStr, Box<dyn std::error::Error>> {
    path.file_name()
        .ok_or_else(|| format!("{} has no file name", path.display()).into())
}

fn install(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(
        destination
            .parent()
            .ok_or(std::io::ErrorKind::InvalidInput)?,
    )?;
    std::fs::copy(source, destination)?;
    Ok(())
}

struct GeneratedDir(PathBuf);

impl GeneratedDir {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = env::temp_dir().join(format!("vellum-gen-{}-{nonce}", std::process::id()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for GeneratedDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

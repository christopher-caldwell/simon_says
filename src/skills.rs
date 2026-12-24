use anyhow::{ensure, Context, Result};
use clap::{Subcommand, ValueEnum};
use std::{
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

const SKILL: &[u8] = include_bytes!("../skills/simon-says/SKILL.md");

#[derive(Subcommand)]
pub enum Action {
    /// Install the user skill without overwriting custom instructions.
    Install { target: Target },
    /// Remove only an unchanged Simon skill.
    Uninstall { target: Target },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Target {
    Claude,
    Codex,
    Both,
}

impl Action {
    pub fn run(self) -> Result<()> {
        let home = PathBuf::from(env::var_os("HOME").context("HOME is unset")?);
        ensure!(home.is_absolute(), "HOME must be an absolute path");
        let (target, install) = match self {
            Self::Install { target } => (target, true),
            Self::Uninstall { target } => (target, false),
        };
        let roots: &[&str] = match target {
            Target::Claude => &[".claude"],
            Target::Codex => &[".agents"],
            Target::Both => &[".claude", ".agents"],
        };

        // Check both destinations for conflicts before changing either.
        let mut changes = Vec::new();
        for root in roots {
            let dir = home.join(root).join("skills/simon-says");
            let path = dir.join("SKILL.md");
            let exists = installed(&dir, &path)
                .with_context(|| format!("cannot manage {}", path.display()))?;
            if exists == install {
                println!("Unchanged {}", path.display());
            } else {
                changes.push((dir, path));
            }
        }
        for (dir, path) in changes {
            if install {
                fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
                fs::File::create_new(&path)
                    .and_then(|mut f| f.write_all(SKILL))
                    .with_context(|| format!("installing {}", path.display()))?;
                println!("Installed {}", path.display());
            } else {
                fs::remove_file(&path).with_context(|| format!("removing {}", path.display()))?;
                match fs::remove_dir(&dir) {
                    Ok(()) => (),
                    Err(e) if e.kind() == ErrorKind::DirectoryNotEmpty => (),
                    Err(e) => return Err(e).with_context(|| format!("removing {}", dir.display())),
                }
                println!("Removed {}", path.display());
            }
        }
        Ok(())
    }
}

fn installed(dir: &Path, path: &Path) -> Result<bool> {
    match fs::symlink_metadata(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
        Ok(meta) => ensure!(meta.is_dir(), "expected a real skill directory"),
    }
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
        Ok(meta) => ensure!(meta.is_file(), "expected a regular SKILL.md file"),
    }
    ensure!(
        fs::read(path)? == SKILL,
        "existing skill differs from the bundled skill. Leaving it untouched"
    );
    Ok(true)
}

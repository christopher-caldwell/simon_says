//! Ship the same workspace UI to the browser and local host adapters.
use anyhow::{Context, Result};
use std::{env, fs, os::unix::process::CommandExt, path::PathBuf, process::Command};

#[derive(clap::Args)]
pub struct Ui {
    /// Workspace root or saved run directories. Defaults to the current directory.
    #[arg(value_name = "PATH")]
    runs: Vec<PathBuf>,
    /// Print the private local URL without opening the browser.
    #[arg(long)]
    no_open: bool,
    /// Extract the v1 host adapter modules and assets into a new private directory.
    #[arg(long, hide = true, conflicts_with_all = ["runs", "no_open"])]
    export_v1: Option<PathBuf>,
}

impl Ui {
    pub fn run(self) -> Result<()> {
        if let Some(dir) = self.export_v1 {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&dir)?;
            fs::create_dir(dir.join("panel_web"))?;
            macro_rules! bundle {
                ($($file:literal),*) => {
                    $(fs::write(dir.join($file), include_bytes!(concat!("../ui/", $file)))?;)*
                }
            }
            bundle!(
                "viewer.py",
                "launches.py",
                "workspace_view.py",
                "records.py",
                "fanout_view.py",
                "progress.py",
                "ui_server.py",
                "panel_web/index.html",
                "panel_web/app.js",
                "panel_web/app.css",
                "panel_web/graph.js",
                "panel_web/map.js",
                "panel_web/map.css",
                "panel_web/fan.js",
                "panel_web/fan.css"
            );
            return Ok(());
        }
        let error = Command::new("python3")
            .args(["-I", "-B", "-c", include_str!("../ui/standalone.py")])
            .arg(env::current_exe()?)
            .arg(if self.no_open { "print" } else { "open" })
            .args(self.runs)
            .exec();
        Err(error).context("simon-says ui needs Python 3.11 or later on PATH")
    }
}

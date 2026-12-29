//! Command-line tools for Rintawa creators.
mod archive;
mod catalog;
mod item;
mod preview;
mod project;
mod submit;

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use std::{fs, path::PathBuf};

#[derive(Parser)]
#[command(version, about = "Build Rintawa packages and publish Hub catalogs")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Handle a single local project request on stdin and write a JSON reply.
    Project,
    /// Pack an RTW directory containing rtw.toml. Never runs build scripts.
    Build {
        #[arg(default_value = ".")]
        directory: PathBuf,
        #[arg(short, long)]
        out: PathBuf,
    },
    /// Create, preview and publish community content.
    #[command(subcommand)]
    Hub(Hub),
}

#[derive(Subcommand)]
enum Hub {
    /// Register your GitHub account ID locally for a first contribution.
    Claim,
    /// Create a theme or wrap an existing RTW.
    New {
        /// Publisher and slug, e.g. luna/twilight.
        id: String,
        #[arg(long)]
        from: Option<PathBuf>,
    },
    /// Validate one item or the whole catalog. No code is executed.
    Check {
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Compare with a trusted base checkout and guard ownership.
        #[arg(long)]
        base: Option<PathBuf>,
        #[arg(long, requires = "base")]
        actor: Option<u64>,
        #[arg(long, requires = "actor")]
        login: Option<String>,
    },
    /// Export an offline gallery with full size previews and permissions.
    Preview {
        #[arg(default_value = ".")]
        path: PathBuf,
        #[arg(short, long, default_value = "preview.html")]
        out: PathBuf,
    },
    /// Write a new catalog directory. Local builds are unsigned by default.
    Build {
        #[arg(default_value = ".")]
        root: PathBuf,
        #[arg(short, long, default_value = "dist")]
        out: PathBuf,
        /// Monotonic release sequence.
        #[arg(long)]
        sequence: Option<u64>,
        /// Previous published index, pages and catalog.json from its trusted revision.
        #[arg(long, requires_all = ["sequence", "previous_sequence"])]
        previous: Option<PathBuf>,
        /// Exact sequence of the previous published index.
        #[arg(long, requires = "previous")]
        previous_sequence: Option<u64>,
        /// Read the Ed25519 PKCS#8 PEM signing key from stdin.
        #[arg(long, requires = "sequence")]
        sign: bool,
    },
    /// Authenticate an exported catalog using an independently trusted public key.
    Verify {
        #[arg(default_value = "dist")]
        path: PathBuf,
        #[arg(long)]
        key: PathBuf,
        #[arg(long)]
        source: String,
        #[arg(long, default_value = "main")]
        channel: String,
        #[arg(long, default_value_t = 1)]
        minimum: u64,
    },
    /// Check a single-item branch and prepare a GitHub pull request.
    Submit {
        path: PathBuf,
        /// Push the current branch to origin and open a PR via gh.
        #[arg(long)]
        publish: bool,
        #[arg(long, default_value = "martrtr/rtw-hub")]
        repo: String,
    },
}

fn main() -> Result<()> {
    if std::env::args_os().len() == 1 && std::env::var_os("RINTAWA_ACTION_CORE").is_some() {
        project::serve();
        return Ok(());
    }
    let cmd = match Cli::parse().command {
        Command::Project => {
            project::serve();
            return Ok(());
        }
        Command::Build { directory, out } => {
            archive::build(&directory, &out)?;
            println!("Built {}", out.display());
            return Ok(());
        }
        Command::Hub(cmd) => cmd,
    };
    match cmd {
        Hub::Claim => catalog::claim(),
        Hub::New { id, from } => item::create(&id, from.as_deref()),
        Hub::Verify {
            path,
            key,
            source,
            channel,
            minimum,
        } => catalog::verify(&path, &key, &source, &channel, minimum),
        Hub::Build {
            root,
            out,
            sequence,
            previous,
            previous_sequence,
            sign,
        } => {
            ensure!(
                !out.try_exists()?,
                "{} exists. Choose a new --out directory",
                out.display()
            );
            let parent = out
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(std::path::Path::new("."));
            let stage = tempfile::tempdir_in(parent)?;
            let mut snapshot = catalog::collect(&root, stage.path(), false)?;
            if let (Some(previous), Some(previous_sequence), Some(sequence)) =
                (previous, previous_sequence, sequence)
            {
                snapshot.inherit_history(&root, sequence, &previous, previous_sequence)?;
            }
            snapshot.write(stage.path(), sequence.unwrap_or(0), sign)?;
            fs::rename(stage.path(), &out)
                .with_context(|| format!("publishing {}", out.display()))?;
            println!("{} items in {}", snapshot.items.len(), out.display());
            Ok(())
        }
        Hub::Check {
            path,
            base,
            actor,
            login,
        } => {
            let temp = tempfile::tempdir()?;
            let snapshot = catalog::collect(&path, temp.path(), base.is_none())?;
            if let Some(base) = base {
                let old = tempfile::tempdir()?;
                let previous = catalog::collect(&base, old.path(), false)?;
                snapshot.review(&previous, actor, login)?;
            }
            for row in &snapshot.items {
                println!(
                    "{}  {}  {}  {}",
                    row.id, row.card.version, row.content, row.file.digest
                );
                for component in &row.components {
                    println!(
                        "  {}  {}  {}",
                        component.id,
                        component.target,
                        serde_json::to_string(&component.permissions)?
                    );
                }
            }
            println!("Checked {} items", snapshot.items.len());
            Ok(())
        }
        Hub::Preview { path, out } => {
            let temp = tempfile::tempdir()?;
            let snapshot = catalog::collect(&path, temp.path(), true)?;
            preview::render(&snapshot, temp.path(), &out)?;
            println!("Open {} in a browser", out.display());
            Ok(())
        }
        Hub::Submit {
            path,
            publish,
            repo,
        } => submit::run(&path, &repo, publish),
    }
}

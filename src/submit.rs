//! Explicit GitHub handoff. Never stage files, create a commit or force-push.
use crate::{catalog, item::slug};
use anyhow::{Context, Result, ensure};
use std::{path::Path, process::Command};

fn git(args: &[&str]) -> Result<String> {
    let output = Command::new("git").args(args).output()?;
    ensure!(
        output.status.success(),
        "git {} failed: {}",
        args[0],
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

pub fn run(dir: &Path, repo: &str, publish: bool) -> Result<()> {
    let temp = tempfile::tempdir()?;
    let snapshot = catalog::collect(dir, temp.path(), true)?;
    ensure!(
        snapshot.items.len() == 1 && dir.join("hub.json").is_file(),
        "choose one item directory"
    );
    let row = &snapshot.items[0];
    let prefix = format!("items/{}/", row.id);
    let title = format!("{} v{}", row.id, row.card.version);
    let notes = format!(
        "{}\n\n{} · {}\n\n{}",
        row.card.summary,
        row.content,
        row.file.digest,
        row.card.changes.join("\n")
    );
    ensure!(
        repo.split_once('/')
            .is_some_and(|(a, b)| slug(a) && slug(b)),
        "expected owner/repo"
    );
    println!("{title}\n{notes}");
    if !publish {
        println!(
            "Commit {prefix} and any first claim in catalog.json on a topic branch of your fork. Run again with --publish to push it and open a PR to {repo}."
        );
        return Ok(());
    }
    ensure!(
        git(&["rev-parse", "--show-prefix"])?.is_empty(),
        "run from the repository root"
    );
    ensure!(
        Path::new(&prefix).canonicalize()? == dir.canonicalize()?,
        "item is outside this checkout"
    );
    ensure!(
        git(&["status", "--porcelain", "--untracked-files=all"])?.is_empty(),
        "commit your changes first"
    );
    let branch = git(&["branch", "--show-current"])?;
    ensure!(
        !matches!(branch.as_str(), "" | "main" | "dev" | "master"),
        "create a topic branch"
    );
    let login = Command::new("gh")
        .args(["api", "user", "--jq", ".login"])
        .output()
        .context("install GitHub CLI")?;
    ensure!(login.status.success(), "sign in with gh auth login");
    let owner = String::from_utf8(login.stdout)?.trim().to_string();
    let remote = git(&["remote", "get-url", "--push", "--all", "origin"])?;
    let fork = format!("{owner}/{}", repo.split_once('/').unwrap().1);
    let clean = remote.trim_end_matches(".git");
    ensure!(
        clean.eq_ignore_ascii_case(&format!("https://github.com/{fork}"))
            || clean.eq_ignore_ascii_case(&format!("git@github.com:{fork}")),
        "origin must be your GitHub fork"
    );
    git(&[
        "fetch",
        "--no-tags",
        &format!("https://github.com/{repo}.git"),
        "refs/heads/main",
    ])?;
    let changed = git(&["diff", "--name-only", "--no-renames", "FETCH_HEAD...HEAD"])?;
    ensure!(
        changed.lines().any(|p| p.starts_with(&prefix))
            && changed
                .lines()
                .all(|p| p == "catalog.json" || p.starts_with(&prefix)),
        "submit exactly one item per branch"
    );
    let reference = format!("HEAD:refs/heads/{branch}");
    git(&["push", "origin", &reference])?;
    let head = format!("{owner}:{branch}");
    let status = Command::new("gh")
        .args([
            "pr", "create", "--repo", repo, "--base", "main", "--head", &head, "--title", &title,
            "--body", &notes,
        ])
        .status()?;
    ensure!(
        status.success(),
        "branch pushed but PR creation failed. Check for an existing PR first"
    );
    Ok(())
}

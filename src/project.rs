//! Single-request JSON interface for local development tools.
use crate::{archive, item};
use anyhow::{Context, Result, ensure};
use rintawa_artifacts::ArtifactDigest;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Deserialize)]
#[serde(tag = "method", rename_all = "kebab-case", deny_unknown_fields)]
enum Request {
    Discover {
        path: PathBuf,
    },
    Scan {
        paths: Vec<PathBuf>,
    },
    Build {
        path: PathBuf,
    },
    Card {
        root: PathBuf,
        id: String,
    },
    Save {
        root: PathBuf,
        id: String,
        digest: ArtifactDigest,
        card: item::Card,
        previous: Option<String>,
    },
    Publish {
        root: PathBuf,
        id: String,
        digest: ArtifactDigest,
        previous: String,
    },
}

pub fn serve() {
    let result = (|| -> Result<Value> {
        let mut bytes = Vec::new();
        std::io::stdin().take(16385).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= 16384, "request too large");
        run(serde_json::from_slice(&bytes)?)
    })();
    let reply = result
        .unwrap_or_else(
            |e| json!({"error":format!("{e:#}").chars().take(3200).collect::<String>()}),
        )
        .to_string();
    if reply.len() > 16384 {
        println!("{}", json!({"error":"response too large"}))
    } else {
        println!("{reply}")
    }
}
fn folder(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_absolute() && path.is_dir(),
        "choose an absolute directory path"
    );
    Ok(path.canonicalize()?)
}
fn trusted(path: &Path) -> Result<()> {
    ensure!(
        folder(path)? == path,
        "directory changed, reconnect the project"
    );
    Ok(())
}
fn discover(path: &Path) -> Result<Value> {
    let root = folder(path)?;
    let mut projects = vec![];
    let mut add = |dir: &Path| -> Result<()> {
        if !dir.symlink_metadata()?.is_dir() {
            return Ok(());
        }
        let recipe = dir.join("rtwkit.toml").is_file();
        if recipe || dir.join("rtw.toml").is_file() {
            ensure!(projects.len() < 80, "choose a smaller directory");
            projects.push(json!({"path":dir,"recipe":recipe}));
        }
        Ok(())
    };
    add(&root)?;
    let children = root.join("packages");
    let base = if children.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        children
    } else {
        root
    };
    for entry in fs::read_dir(base)?.take(2048) {
        add(&entry?.path())?;
    }
    ensure!(!projects.is_empty(), "no rtw.toml or rtwkit.toml found");
    projects.sort_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
    Ok(json!({"projects":projects}))
}
fn scan(
    dir: &Path,
    depth: u8,
    hash: &mut DefaultHasher,
    left: &mut usize,
    recipe: bool,
) -> Result<()> {
    ensure!(depth < 64, "project too deep");
    let mut files = vec![];
    for entry in fs::read_dir(dir)? {
        ensure!(*left > 0, "project too large");
        *left -= 1;
        files.push(entry?.path());
    }
    files.sort();
    for path in files {
        if !recipe && hidden(&path) {
            continue;
        }
        let m = path.symlink_metadata()?;
        if m.is_dir() {
            let name = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if name == ".git"
                || recipe && matches!(name, "node_modules" | "build" | "target" | "dist" | ".vite")
            {
                continue;
            }
            scan(&path, depth + 1, hash, left, recipe)?;
        } else {
            path.hash(hash);
            m.len().hash(hash);
            m.modified()?.hash(hash);
        }
    }
    Ok(())
}
fn stamp(path: &Path) -> Result<String> {
    trusted(path)?;
    let mut hash = DefaultHasher::new();
    let mut left = 50000;
    let recipe = path.join("rtwkit.toml").is_file();
    scan(path, 0, &mut hash, &mut left, recipe)?;
    if recipe
        && let Some(root) = path
            .parent()
            .filter(|p| p.ends_with("packages"))
            .and_then(Path::parent)
    {
        for name in [
            "web",
            "wit",
            "crates",
            "scripts",
            "Cargo.toml",
            "Cargo.lock",
            "package.json",
            "package-lock.json",
            "tsconfig.json",
        ] {
            let shared = root.join(name);
            if shared.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                scan(&shared, 0, &mut hash, &mut left, true)?;
            } else if shared.is_file() {
                shared.metadata()?.modified()?.hash(&mut hash)
            }
        }
    }
    Ok(format!("{:016x}", hash.finish()))
}
fn command(cmd: &mut Command) -> Result<String> {
    let mut file = tempfile::tempfile()?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x08000000);
    }
    let status = cmd
        .env_remove("RINTAWA_ACTION_CORE")
        .env_remove("RINTAWA_ACTION_HOME")
        .stdin(Stdio::null())
        .stdout(file.try_clone()?)
        .stderr(file.try_clone()?)
        .status()
        .with_context(|| format!("starting {}", cmd.get_program().to_string_lossy()))?;
    let offset = file.metadata()?.len().saturating_sub(3000);
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(3000).read_to_end(&mut bytes)?;
    let log = String::from_utf8_lossy(&bytes);
    ensure!(status.success(), "{status}\n{log}");
    Ok(log.into_owned())
}
#[derive(Deserialize)]
struct Recipe {
    build: Build,
}
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Build {
    command: Vec<String>,
    artifact_root: PathBuf,
}
fn hidden(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|n| n.as_encoded_bytes().starts_with(b"."))
}

// A checkout may itself be the package. Never include .git, .env or editor state.
fn stage_package(source: &Path, dest: &Path, depth: u8) -> Result<()> {
    ensure!(depth < 64, "project too deep");
    fs::create_dir(dest)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        if hidden(&entry.path()) {
            continue;
        }
        let target = dest.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            stage_package(&entry.path(), &target, depth + 1)?;
        } else {
            ensure!(kind.is_file(), "package must contain regular files only");
            if fs::hard_link(entry.path(), &target).is_err() {
                fs::copy(entry.path(), target)?;
            }
        }
    }
    Ok(())
}
// The Host takes the staging lock before importing anything. Retry that
// refusal only, never the project's build command or a selection.
fn import_archive(mut install: impl FnMut() -> Result<String>) -> Result<String> {
    let mut delays = [80, 160, 320, 640, 1280].into_iter();
    loop {
        match install() {
            Err(error)
                if error.to_string().lines().any(|line| {
                    line == "Error: invalid World template: World staging is busy; retry explicitly"
                }) =>
            {
                let Some(ms) = delays.next() else {
                    return Err(error);
                };
                std::thread::sleep(std::time::Duration::from_millis(ms));
            }
            result => return result,
        }
    }
}

fn build(dir: &Path) -> Result<Value> {
    let before = stamp(dir)?;
    let tmp = tempfile::tempdir()?;
    ensure!(
        !tmp.path().canonicalize()?.starts_with(dir),
        "select a project folder outside the temporary output"
    );
    let source = if dir.join("rtwkit.toml").try_exists()? {
        let Recipe { build } = toml::from_str(std::str::from_utf8(&item::read(
            &dir.join("rtwkit.toml"),
            65536,
        )?)?)?;
        let (exe, args) = build
            .command
            .split_first()
            .context("missing project build command")?;
        command(Command::new(exe).args(args).current_dir(dir))?;
        let path = dir.join(build.artifact_root).canonicalize()?;
        ensure!(path.starts_with(dir), "output must stay inside the project");
        path
    } else {
        let package = tmp.path().join("source");
        stage_package(dir, &package, 0)?;
        package
    };
    let out = tmp.path().join("package.rtw");
    archive::build(&source, &out)?;
    let digest = ArtifactDigest::sha256(&item::read(&out, item::MAX_RTW)?);
    let after = stamp(dir)?;
    if before != after {
        return Ok(json!({"stale":true}));
    }
    let mut install = Command::new(env::var_os("RINTAWA_ACTION_CORE").context("missing Core")?);
    install
        .arg("--home")
        .arg(home()?)
        .arg("package-install")
        .arg(&out);
    let result = import_archive(|| command(&mut install))?;
    ensure!(
        result.lines().any(|s| s == format!("digest = {digest}")),
        "unexpected import result: {result}"
    );
    Ok(json!({"digest":digest,"stamp":after}))
}
fn home() -> Result<PathBuf> {
    Ok(env::var_os("RINTAWA_ACTION_HOME")
        .context("missing Home")?
        .into())
}
fn run(req: Request) -> Result<Value> {
    match req {
        Request::Discover { path } => discover(&path),
        Request::Scan { paths } => {
            ensure!(paths.len() <= 16, "too many projects");
            Ok(json!({"stamps":paths.iter().map(|path|stamp(path).ok()).collect::<Vec<_>>()}))
        }
        Request::Build { path } => build(&path),
        Request::Card { root, id } => card(&item_path(&root, &id)?),
        Request::Save {
            root,
            id,
            digest,
            card,
            previous,
        } => save(&item_path(&root, &id)?, id, digest, card, previous),
        Request::Publish {
            root,
            id,
            digest,
            previous,
        } => {
            let path = item_path(&root, &id)?;
            let current = card(&path)?;
            ensure!(
                current["previous"] == previous
                    && current["card"]["package"]["digest"] == json!(digest),
                "reload the card and check the build"
            );
            let log = command(
                Command::new(env::current_exe()?)
                    .current_dir(root)
                    .args(["hub", "submit"])
                    .arg(path)
                    .arg("--publish"),
            )?;
            Ok(json!({"published":log}))
        }
    }
}
fn item_path(root: &Path, id: &str) -> Result<PathBuf> {
    let mut path = folder(root)?;
    let (author, name) = id
        .split_once('/')
        .filter(|(a, b)| item::slug(a) && item::slug(b))
        .context("expected publisher/item")?;
    for part in ["items", author, name] {
        path.push(part);
        match path.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_dir(), "expected real directory"),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(path)
}
fn card(path: &Path) -> Result<Value> {
    if !path.try_exists()? {
        return Ok(json!({"previous":null,"card":null}));
    }
    let bytes = item::read(&path.join("hub.json"), 32768)?;
    let data: Value = serde_json::from_slice(&bytes)?;
    Ok(json!({"previous":ArtifactDigest::sha256(&bytes),"card":data}))
}
fn save(
    path: &Path,
    id: String,
    digest: ArtifactDigest,
    fields: item::Card,
    previous: Option<String>,
) -> Result<Value> {
    let current = card(path)?;
    ensure!(
        current["previous"] == json!(previous),
        "card changed, reload first"
    );
    let mut data = current["card"].clone();
    ensure!(previous.is_none() || data.is_object(), "invalid listing");
    let pkg = home()?
        .join("artifacts/sha256")
        .join(format!("{}.rtw", digest.hex()));
    let bytes = item::read(&pkg, item::MAX_RTW)?;
    ensure!(
        ArtifactDigest::sha256(&bytes) == digest,
        "stored package changed"
    );
    let parent = path.parent().context("missing item parent")?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::tempdir_in(parent)?;
    let output = tempfile::tempdir()?;
    let prior = previous
        .as_ref()
        .map(|_| item::process(path, id.clone(), output.path()))
        .transpose()?;
    let file = if prior.is_some() {
        let name = data["package"]["file"]
            .as_str()
            .context("only file-based items can be edited")?
            .to_owned();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let f = entry.file_name();
            if f != "hub.json" && f != name.as_str() {
                ensure!(entry.file_type()?.is_file(), "invalid preview");
                fs::copy(entry.path(), stage.path().join(f))?;
            }
        }
        name
    } else {
        data = json!({"format":1,"previews":[]});
        "package.rtw".into()
    };
    data.as_object_mut().context("invalid card")?.extend(
        serde_json::to_value(fields)?
            .as_object()
            .context("invalid fields")?
            .clone(),
    );
    data["package"] = json!({"file":file,"digest":digest});
    fs::write(stage.path().join(&file), bytes)?;
    fs::write(
        stage.path().join("hub.json"),
        format!("{}\n", serde_json::to_string_pretty(&data)?),
    )?;
    let next = item::process(stage.path(), id, output.path())?;
    if let Some(old) = prior {
        ensure!(
            old.content == next.content && old.subject == next.subject,
            "extension ID or content type changed, create a separate item"
        );
    }
    ensure!(card(path)? == current, "card changed, reload first");
    if previous.is_some() {
        // Never swap the whole directory: previews and unrelated user files stay in place.
        let original = path.join(&file);
        let temp = tempfile::tempdir_in(parent)?;
        let backup = temp.path().join("original");
        let old_digest = &current["card"]["package"]["digest"];
        ensure!(
            json!(ArtifactDigest::sha256(&item::read(
                &original,
                item::MAX_RTW
            )?)) == *old_digest,
            "package changed on disk"
        );
        fs::rename(&original, &backup)?;
        if let Err(err) = fs::rename(stage.path().join(&file), &original)
            .and_then(|()| fs::rename(stage.path().join("hub.json"), path.join("hub.json")))
        {
            if fs::rename(&backup, &original).is_err() {
                anyhow::bail!("restore original package from {}", temp.keep().display());
            }
            return Err(err.into());
        }
    } else {
        fs::rename(stage.path(), path)?;
    }
    card(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discover_and_watch_without_executing_recipes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().canonicalize()?;
        let path = root.join("packages/probe");
        fs::create_dir_all(path.join("build"))?;
        fs::write(path.join("rtwkit.toml"), "invalid")?;
        assert_eq!(discover(&root)?["projects"][0]["path"], json!(path));
        let first = stamp(&path)?;
        fs::write(path.join("build/output"), "generated")?;
        assert_eq!(stamp(&path)?, first);
        fs::write(path.join("new.ts"), "new file")?;
        assert_ne!(stamp(&path)?, first);
        fs::remove_file(path.join("new.ts"))?;
        assert_eq!(stamp(&path)?, first);
        assert!(item_path(&root, "../escape").is_err());
        assert!(build(&path).is_err());
        Ok(())
    }

    #[test]
    fn only_staging_contention_retries_the_import() -> Result<()> {
        let mut attempts = 0;
        let response = import_archive(|| {
            attempts += 1;
            if attempts == 1 {
                anyhow::bail!(
                    "exit status: 1\nError: invalid World template: World staging is busy; retry explicitly\n"
                );
            }
            Ok("digest".to_string())
        })?;
        assert_eq!(response, "digest");
        assert_eq!(attempts, 2);
        let mut attempts = 0;
        assert!(
            import_archive(|| {
                attempts += 1;
                anyhow::bail!("Error: invalid World template: invalid archive")
            })
            .is_err()
        );
        assert_eq!(attempts, 1);
        Ok(())
    }

    #[test]
    fn ready_packages_exclude_private_checkout_files() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("repo");
        fs::create_dir_all(dir.join(".git"))?;
        fs::write(dir.join(".git/config"), "private")?;
        fs::write(dir.join(".env"), "private")?;
        fs::write(dir.join("rtw.toml"), "package")?;
        let stage = temp.path().join("stage");
        stage_package(&dir, &stage, 0)?;
        assert!(stage.join("rtw.toml").exists());
        assert!(!stage.join(".env").exists());
        assert!(!stage.join(".git").exists());
        Ok(())
    }
}

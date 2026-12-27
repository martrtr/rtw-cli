//! RTW packaging and integrity checks shared by local builds and catalogue review.
use std::{io, path::Path};

use anyhow::{Context, Result, ensure};
use rintawa_artifacts::{ArtifactPath, RtwArchive, RtwLimits, pack_directory};
use rintawa_sdk::manifest::ExtensionManifest;

pub fn inspect(file: &Path, limits: RtwLimits) -> Result<RtwArchive> {
    ensure!(
        file.symlink_metadata()?.is_file(),
        "expected regular file {}",
        file.display()
    );
    let mut archive = RtwArchive::open(file, limits)?;
    // Opening checks the ZIP directory. Stream every payload as well to verify CRCs.
    let paths: Vec<_> = archive.entries().map(|e| e.path.clone()).collect();
    for path in paths {
        archive
            .copy_to(&path, &mut io::sink(), limits.max_entry_bytes)
            .with_context(|| format!("reading {path}"))?;
    }
    Ok(archive)
}

pub fn extension(archive: &mut RtwArchive) -> Result<ExtensionManifest> {
    let entry = archive.manifest().entry.clone();
    let data = archive.read_with_limit(&entry, 1024 * 1024)?;
    let manifest: ExtensionManifest = toml::from_str(std::str::from_utf8(&data)?)
        .with_context(|| format!("invalid extension descriptor {entry}"))?;
    manifest.validate()?;
    let base = entry.as_str().rsplit_once('/').map_or("", |(base, _)| base);
    for component in &manifest.components {
        if let Some(path) = &component.entry {
            let path = ArtifactPath::parse(path)?;
            let full = if base.is_empty() {
                path
            } else {
                ArtifactPath::parse(format!("{base}/{path}"))?
            };
            ensure!(archive.contains(&full), "missing component file {full}");
        }
    }
    Ok(manifest)
}

pub fn contracts(archive: &mut RtwArchive) -> Result<Option<crate::item::Contracts>> {
    let path = archive
        .entries()
        .find(|e| e.path.as_str() == "contracts.json")
        .map(|e| e.path.clone());
    path.map(|path| crate::item::Contracts::parse(&archive.read_with_limit(&path, 8192)?))
        .transpose()
}

pub fn build(source: &Path, out: &Path) -> Result<()> {
    let parent = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    ensure!(
        !parent.canonicalize()?.starts_with(source.canonicalize()?),
        "output must be outside the source directory"
    );
    let temporary = tempfile::tempdir_in(parent)?;
    let staged = temporary.path().join("package.rtw");
    let limits = RtwLimits::default();
    pack_directory(source, &staged, limits)?;
    let mut rtw = inspect(&staged, limits)?;
    if rtw.manifest().content.to_string() == "rintawa.extension@1" {
        extension(&mut rtw)?;
        contracts(&mut rtw)?;
    }
    drop(rtw);
    tempfile::TempPath::try_from_path(staged)?
        .persist_noclobber(out)
        .with_context(|| {
            format!(
                "could not create {} (existing files are never overwritten)",
                out.display()
            )
        })?;
    Ok(())
}

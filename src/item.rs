//! Turn one reviewed source directory into a content-addressed listing.
use crate::archive;
use anyhow::{Context, Result, bail, ensure};
use image::{ImageFormat, ImageReader};
use rintawa_artifacts::{ArtifactDigest, RtwLimits, pack_directory};
use rintawa_sdk::manifest::ComponentDescriptor;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::{Cursor, Read},
    path::Path,
};

pub const PAGE: usize = 120 * 1024;
pub const MAX_RTW: u64 = 256 * 1024 * 1024;
pub const THEME: &str = "rintawa.ui.theme@1";
pub const EXTENSION: &str = "rintawa.extension@1";

pub fn slug(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.as_bytes()[0].is_ascii_alphanumeric()
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    let meta = path
        .symlink_metadata()
        .with_context(|| format!("reading {}", path.display()))?;
    ensure!(
        meta.is_file() && meta.len() <= max,
        "{} must be a regular file up to {max} bytes",
        path.display()
    );
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(max + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 == meta.len(), "file changed during read");
    Ok(bytes)
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Blob {
    pub digest: ArtifactDigest,
    pub bytes: u64,
    pub file: String,
}
impl Blob {
    pub fn save(dir: &Path, bytes: &[u8], ext: &str) -> Result<Self> {
        let digest = ArtifactDigest::sha256(bytes);
        let file = format!("{}.{ext}", digest.hex());
        fs::write(dir.join(&file), bytes)?;
        Ok(Self {
            digest,
            bytes: bytes.len() as u64,
            file,
        })
    }

    pub fn load(&self, dir: &Path, ext: &str, max: u64) -> Result<Vec<u8>> {
        ensure!(
            self.file == format!("{}.{ext}", self.digest.hex()),
            "unexpected filename for {}",
            self.digest
        );
        let data = read(&dir.join(&self.file), max)?;
        ensure!(
            data.len() as u64 == self.bytes && ArtifactDigest::sha256(&data) == self.digest,
            "damaged object {}",
            self.file
        );
        Ok(data)
    }
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Card {
    pub name: String,
    pub version: Version,
    pub summary: String,
    pub license: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub changes: Vec<String>,
}
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum Package {
    Directory {
        directory: String,
    },
    File {
        file: String,
        digest: ArtifactDigest,
    },
}
#[derive(Deserialize)]
struct Input {
    format: u8,
    #[serde(flatten)]
    card: Card,
    #[serde(default)]
    previews: Vec<String>,
    package: Package,
    #[serde(default)]
    platform: Option<String>,
    #[serde(flatten)]
    unknown: BTreeMap<String, serde_json::Value>,
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    pub id: String,
    pub card: Card,
    pub content: String,
    pub platform: String,
    pub subject: Option<String>,
    pub components: Vec<ComponentDescriptor>,
    pub previews: Vec<Blob>,
    pub palette: Option<Theme>,
    pub file: Blob,
}
#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Theme {
    pub mode: String,
    pub palette: BTreeMap<String, String>,
}

fn text(s: &str, limit: usize) -> bool {
    !s.trim().is_empty() && s.len() <= limit && !s.chars().any(char::is_control)
}

fn validate_theme(bytes: &[u8]) -> Result<Theme> {
    let theme: Theme = serde_json::from_slice(bytes)?;
    ensure!(
        matches!(theme.mode.as_str(), "light" | "dark"),
        "unknown theme mode"
    );
    ensure!(
        (1..=96).contains(&theme.palette.len()),
        "expected 1 to 96 palette tokens"
    );
    for (name, value) in &theme.palette {
        ensure!(
            slug(name)
                && name.as_bytes()[0].is_ascii_lowercase()
                && value.starts_with('#')
                && matches!(value.len(), 7 | 9)
                && value[1..].bytes().all(|b| b.is_ascii_hexdigit()),
            "invalid palette token {name}. Use #RRGGBB or #RRGGBBAA"
        );
    }
    Ok(theme)
}

fn image(dir: &Path, path: &str, out: &Path) -> Result<Blob> {
    ensure!(
        path.ends_with(".webp") || path.ends_with(".png"),
        "expected PNG or WebP"
    );
    let bytes = read(&dir.join(path), 4 * 1024 * 1024)?;
    let mut decoder = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(3840);
    limits.max_image_height = Some(3840);
    limits.max_alloc = Some(64 * 1024 * 1024);
    decoder.limits(limits);
    let ext = if path.ends_with(".png") {
        "png"
    } else {
        "webp"
    };
    ensure!(
        decoder.format() == ImageFormat::from_extension(ext),
        "preview file type mismatch"
    );
    decoder.decode()?;
    Blob::save(out, &bytes, ext)
}

fn local(path: &str) -> bool {
    path.len() <= 96
        && !path.starts_with('.')
        && !path.starts_with('-')
        && !path.is_empty()
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

pub fn process(dir: &Path, id: String, out: &Path) -> Result<Listing> {
    let input: Input = serde_json::from_slice(&read(&dir.join("hub.json"), 32 * 1024)?)?;
    ensure!(
        input.format == 1 && input.unknown.is_empty(),
        "expected format 1, unexpected fields {:?}",
        input.unknown.keys()
    );
    let card = input.card;
    ensure!(
        text(&card.name, 128) && text(&card.license, 96) && text(&card.summary, 512),
        "check name, license and summary"
    );
    ensure!(
        card.tags.len() <= 12
            && card.tags.iter().all(|v| slug(v))
            && card.changes.len() <= 24
            && card.changes.iter().all(|v| text(v, 512)),
        "invalid tags or release notes"
    );
    ensure!(
        input.previews.len() <= 8 && input.previews.iter().all(|name| local(name)),
        "expected up to 8 preview filenames"
    );
    let platform = input.platform.unwrap_or_else(|| "any".into());
    ensure!(
        slug(&platform.replace('_', "-")) && !platform.starts_with('_'),
        "invalid platform"
    );
    let limits = RtwLimits {
        max_archive_bytes: MAX_RTW,
        max_uncompressed_bytes: 1024 * 1024 * 1024,
        max_entry_bytes: MAX_RTW,
        ..RtwLimits::default()
    };
    let temp = tempfile::tempdir()?;
    let dest = temp.path().join("item.rtw");
    let source = match &input.package {
        Package::Directory { directory } => directory,
        Package::File { file, .. } => file,
    };
    ensure!(
        local(source) && source != "hub.json",
        "expected a local package name"
    );
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("non-UTF8 file"))?;
        ensure!(
            name == "hub.json" || name == *source || input.previews.contains(&name),
            "unlisted file {name}"
        );
    }
    let path = dir.join(source);
    match input.package {
        Package::Directory { .. } => {
            ensure!(
                path.symlink_metadata()?.is_dir(),
                "package must be a real directory"
            );
            pack_directory(path, &dest, limits)?;
        }
        Package::File { digest, .. } => {
            let bytes = read(&path, MAX_RTW)?;
            ensure!(
                ArtifactDigest::sha256(&bytes) == digest,
                "RTW digest mismatch"
            );
            fs::write(&dest, bytes)?;
        }
    }
    let mut archive = archive::inspect(&dest, limits)?;
    let content = archive.manifest().content.to_string();
    let mut components = vec![];
    let mut subject = None;
    let mut palette = None;
    match content.as_str() {
        EXTENSION => {
            let m = archive::extension(&mut archive)?;
            ensure!(
                m.version == card.version.to_string(),
                "extension version differs from hub.json"
            );
            ensure!(!m.components.is_empty(), "empty extension");
            subject = Some(m.id.as_str().to_owned());
            components = m.components;
        }
        THEME => {
            let entry = archive.manifest().entry.clone();
            ensure!(
                entry.as_str() == "theme.json" && archive.entry_count() == 2 && platform == "any",
                "a theme contains only rtw.toml and theme.json and is portable"
            );
            palette = Some(validate_theme(&archive.read_with_limit(&entry, 16384)?)?);
        }
        _ => {}
    }
    let previews = input
        .previews
        .iter()
        .map(|name| image(dir, name, out))
        .collect::<Result<_>>()?;
    let file = Blob::save(out, &read(&dest, MAX_RTW)?, "rtw")?;
    Ok(Listing {
        id,
        card,
        content,
        platform,
        subject,
        components,
        previews,
        palette,
        file,
    })
}

pub fn create(id: &str, from: Option<&Path>) -> Result<()> {
    let Some((author, name)) = id.split_once('/').filter(|(a, n)| slug(a) && slug(n)) else {
        bail!("expected publisher/item using lowercase letters, digits or hyphens")
    };
    let base = Path::new("items").join(author);
    for path in [Path::new("items"), base.as_path()] {
        if !path.try_exists()? {
            fs::create_dir(path)?;
        }
        ensure!(
            path.symlink_metadata()?.is_dir(),
            "expected regular directory"
        );
    }
    let dest = base.join(name);
    ensure!(!dest.try_exists()?, "{id} already exists");
    let temp = tempfile::tempdir_in(&base)?;
    let dir = temp.path();
    let mut card = serde_json::json!({"format":1,"name":name.replace('-', " "),"version":"1.0.0","summary":"A midnight palette with warm highlights.","license":"CC-BY-4.0","tags":["dark"],"previews":[],"changes":["First release"]});
    if let Some(path) = from {
        let bytes = read(path, MAX_RTW)?;
        let file = dir.join("package.rtw");
        fs::write(&file, &bytes)?;
        let mut archive = archive::inspect(
            &file,
            RtwLimits {
                max_uncompressed_bytes: 1024 * 1024 * 1024,
                ..RtwLimits::default()
            },
        )?;
        if archive.manifest().content.to_string() == EXTENSION {
            let m = archive::extension(&mut archive)?;
            card["version"] = m.version.into();
            card["name"] = m.name.into();
        }
        card["tags"] = serde_json::json!([]);
        card["summary"] = "".into();
        card["license"] = "".into();
        card["package"] =
            serde_json::json!({"file":"package.rtw","digest":ArtifactDigest::sha256(&bytes)});
    } else {
        let package = dir.join("package");
        fs::create_dir(&package)?;
        fs::write(
            package.join("rtw.toml"),
            "format = 1\ncontent = \"rintawa.ui.theme@1\"\nentry = \"theme.json\"\n",
        )?;
        fs::write(
            package.join("theme.json"),
            "{\n  \"mode\": \"dark\",\n  \"palette\": {\n    \"background\": \"#181623\",\n    \"surface\": \"#252338\",\n    \"text\": \"#f5f1ff\",\n    \"accent\": \"#ffbe94\"\n  }\n}\n",
        )?;
        card["package"] = serde_json::json!({"directory":"package"});
    }
    fs::write(
        dir.join("hub.json"),
        format!("{}\n", serde_json::to_string_pretty(&card)?),
    )?;
    fs::rename(dir, &dest)?;
    println!(
        "Edit {}/hub.json, then run rtw hub check {}",
        dest.display(),
        dest.display()
    );
    Ok(())
}

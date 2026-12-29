//! Turn one reviewed source directory into a content-addressed listing.
use crate::archive;
use anyhow::{Context, Result, bail, ensure};
use image::{ImageFormat, ImageReader};
use rintawa_artifacts::{ArtifactDigest, ArtifactPath, ContentType, RtwLimits, pack_directory};
use rintawa_sdk::manifest::ComponentDescriptor;
use semver::Version;
use serde::{Deserialize, Deserializer, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, Read},
    path::Path,
};

pub const PAGE: usize = 120 * 1024;
pub const MAX_RTW: u64 = 256 * 1024 * 1024;
pub const HISTORY_LIMIT: usize = 5;
pub const VERSION_BYTES: usize = 128;
// Leave room at submission time for the signed history added during publication.
const HISTORY_BYTES: usize = 2 * 1024;
pub const THEME: &str = "rintawa.ui.theme@1";
pub const EXTENSION: &str = "rintawa.extension@1";
pub const WORLD_TEMPLATE: &str = "rintawa.world-template@1";

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum WorldExtension {
    Build {
        subject: String,
        digest: ArtifactDigest,
    },
}

fn world_extension_declarations<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<Option<Vec<WorldExtension>>, D::Error> {
    Vec::deserialize(deserializer).map(Some)
}

// Read only the fields needed for discovery. The template loader still owns
// creation and permissions. Untagged struct variants require JSON objects.
#[derive(Deserialize)]
#[serde(untagged)]
enum TemplateMembership {
    World {
        format: u32,
        components: Vec<TemplateSlot>,
        #[serde(default)]
        artifacts: Vec<TemplateArtifact>,
    },
}
#[derive(Deserialize)]
#[serde(untagged)]
enum TemplateSlot {
    Slot {
        artifact: ArtifactDigest,
        enabled: bool,
        #[serde(rename = "packageId")]
        package_id: Option<String>,
    },
}
#[derive(Deserialize)]
#[serde(untagged)]
enum TemplateArtifact {
    Embedded {
        digest: ArtifactDigest,
        path: ArtifactPath,
    },
}

// An incomplete set is unknown. Never infer membership from loose archives,
// disabled slots, Host requirements or a packageId hint alone.
fn template_extensions(
    archive: &mut rintawa_artifacts::RtwArchive,
    scratch: &Path,
    limits: RtwLimits,
) -> Option<Vec<WorldExtension>> {
    let path = archive.manifest().entry.clone();
    if path.as_str() != "template.json" {
        return None;
    }
    let TemplateMembership::World {
        format: 1,
        components,
        artifacts,
    } = serde_json::from_slice(&archive.read_with_limit(&path, 1024 * 1024).ok()?).ok()?
    else {
        return None;
    };
    if components.len() > 128 {
        return None;
    }
    let mut paths = BTreeMap::new();
    for TemplateArtifact::Embedded { digest, path } in artifacts {
        if paths.insert(digest, path).is_some() {
            return None;
        }
    }
    let mut found = BTreeMap::new();
    for TemplateSlot::Slot {
        artifact,
        enabled,
        package_id,
    } in components
    {
        if !enabled {
            continue;
        }
        if !found.contains_key(&artifact) {
            let bytes = archive
                .read_with_limit(paths.get(&artifact)?, MAX_RTW)
                .ok()?;
            if ArtifactDigest::sha256(&bytes) != artifact {
                return None;
            }
            fs::write(scratch, bytes).ok()?;
            let mut nested = rintawa_artifacts::RtwArchive::open(scratch, limits).ok()?;
            if nested.manifest().content.to_string() != EXTENSION {
                return None;
            }
            let subject = archive::extension(&mut nested).ok()?.id.as_str().to_owned();
            if !text(&subject, 128) {
                return None;
            }
            found.insert(artifact.clone(), subject);
        }
        if package_id.is_some() && package_id.as_ref() != found.get(&artifact) {
            return None;
        }
    }
    Some(
        found
            .into_iter()
            .map(|(digest, subject)| WorldExtension::Build { subject, digest })
            .collect(),
    )
}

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

    pub fn check(&self, ext: &str, max: u64) -> Result<()> {
        ensure!(
            self.file == format!("{}.{ext}", self.digest.hex()),
            "unexpected filename for {}",
            self.digest
        );
        ensure!(
            (1..=max).contains(&self.bytes),
            "invalid size for {}",
            self.file
        );
        Ok(())
    }

    pub fn load(&self, dir: &Path, ext: &str, max: u64) -> Result<Vec<u8>> {
        self.check(ext, max)?;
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
    avatar: Option<String>,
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
    #[serde(
        default,
        deserialize_with = "Contracts::deserialize_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub contracts: Option<Contracts>,
    #[serde(
        default,
        deserialize_with = "world_extension_declarations",
        skip_serializing_if = "Option::is_none",
        rename = "worldExtensions"
    )]
    pub world_extensions: Option<Vec<WorldExtension>>,
    pub previews: Vec<Blob>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<Avatar>,
    pub palette: Option<Theme>,
    pub file: Blob,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<HistoricalBuild>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct HistoricalBuild {
    pub version: Version,
    pub file: Blob,
    #[serde(
        default,
        deserialize_with = "Contracts::deserialize_optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub contracts: Option<Contracts>,
}

impl Listing {
    pub fn check(&self) -> Result<()> {
        ensure!(
            self.id
                .split_once('/')
                .is_some_and(|(owner, name)| slug(owner) && slug(name))
                && !self.card.name.is_empty()
                && ContentType::parse(&self.content).is_ok()
                && (self.content == EXTENSION) == self.subject.is_some()
                && valid_platform(&self.platform)
                && self.previews.len() <= 8,
            "invalid listing {}",
            self.id
        );
        self.file.check("rtw", MAX_RTW)?;
        if let Some(avatar) = &self.avatar {
            avatar.image.check_media(true)?;
        }
        for preview in &self.previews {
            preview.check_media(false)?;
        }
        self.check_contracts(self.contracts.as_ref())?;
        if let Some(extensions) = &self.world_extensions {
            let mut seen = BTreeSet::new();
            ensure!(
                self.content == WORLD_TEMPLATE
                    && extensions.len() <= 128
                    && extensions
                        .iter()
                        .all(
                            |WorldExtension::Build { subject, digest }| text(subject, 128)
                                && seen.insert(digest)
                        ),
                "invalid World extension index for {}",
                self.id
            );
        }
        ensure!(
            self.history.len() <= HISTORY_LIMIT,
            "too much history for {}",
            self.id
        );
        let mut digests = BTreeSet::from([&self.file.digest]);
        for prior in &self.history {
            ensure!(
                prior.version.to_string().len() <= VERSION_BYTES
                    && digests.insert(&prior.file.digest),
                "invalid historical build for {}",
                self.id
            );
            prior.file.check("rtw", MAX_RTW)?;
            self.check_contracts(prior.contracts.as_ref())?;
        }
        self.check_budgets(0)
    }

    fn check_contracts(&self, contracts: Option<&Contracts>) -> Result<()> {
        if let Some(contracts) = contracts {
            ensure!(self.content == EXTENSION, "contracts require an extension");
            contracts.check()?;
        }
        Ok(())
    }

    pub fn check_budgets(&self, history_headroom: usize) -> Result<()> {
        ensure!(
            serde_json::to_vec(self)?.len() + history_headroom + 2 <= PAGE,
            "{} exceeds the page budget",
            self.id
        );
        // The Hub client excludes these two fields from its listing budget.
        let mut client_row = serde_json::to_value(self)?;
        let fields = client_row.as_object_mut().unwrap();
        fields.remove("components");
        fields.remove("palette");
        ensure!(
            serde_json::to_vec(&client_row)?.len() + history_headroom <= 48 * 1024,
            "{} exceeds the client listing budget",
            self.id
        );
        Ok(())
    }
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

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Avatar {
    pub image: Blob,
    pub pixelated: bool,
}

const ICON: u64 = 256 * 1024;
const PICTURE: u64 = 4 * 1024 * 1024;
const CLIP: u64 = 8 * 1024 * 1024;

fn extension(name: &str) -> Result<&str> {
    name.rsplit_once('.')
        .map(|(_, ext)| ext)
        .context("missing media extension")
}

fn limit(ext: &str, avatar: bool) -> Result<u64> {
    match ext {
        "png" | "webp" | "gif" | "jpeg" => Ok(if avatar { ICON } else { PICTURE }),
        "webm" | "mp4" if !avatar => Ok(CLIP),
        _ => bail!("unsupported Hub media type"),
    }
}

impl Blob {
    fn check_media(&self, avatar: bool) -> Result<()> {
        let ext = extension(&self.file)?;
        self.check(ext, limit(ext, avatar)?)
    }

    pub fn media(&self, dir: &Path, avatar: bool) -> Result<(&str, Vec<u8>)> {
        let ext = extension(&self.file)?;
        Ok((ext, self.load(dir, ext, limit(ext, avatar)?)?))
    }
}

fn raster(bytes: &[u8], edge: u32) -> Result<&'static str> {
    let mut decoder = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let ext = match decoder.format() {
        Some(ImageFormat::Png) => "png",
        Some(ImageFormat::WebP) => "webp",
        Some(ImageFormat::Gif) => "gif",
        Some(ImageFormat::Jpeg) => "jpeg",
        _ => bail!("expected PNG, WebP, GIF or JPEG"),
    };
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(edge);
    limits.max_image_height = Some(edge);
    limits.max_alloc = Some(64 * 1024 * 1024);
    decoder.limits(limits);
    decoder.decode()?;
    Ok(ext)
}

fn media(dir: &Path, name: &str, out: &Path, avatar: bool) -> Result<Blob> {
    ensure!(local(name), "expected a local media filename");
    let suffix = extension(name)?.to_ascii_lowercase();
    let ext = match suffix.as_str() {
        "jpg" => "jpeg",
        ext => ext,
    };
    let bytes = read(&dir.join(name), limit(ext, avatar)?)?;
    // Check the container without invoking an external decoder on PR input.
    let valid = match ext {
        "mp4" => {
            bytes.get(4..8) == Some(b"ftyp")
                && bytes.windows(4).any(|b| b == b"moov")
                && bytes.windows(4).any(|b| b == b"mdat")
        }
        "webm" => {
            bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])
                && bytes[..bytes.len().min(4096)]
                    .windows(4)
                    .any(|b| b == b"webm")
                && bytes.windows(4).any(|b| b == [0x18, 0x53, 0x80, 0x67])
        }
        _ => raster(&bytes, if avatar { 1024 } else { 3840 })? == ext,
    };
    ensure!(valid, "media file type mismatch");
    Blob::save(out, &bytes, ext)
}

fn embedded_icon(
    archive: &mut rintawa_artifacts::RtwArchive,
    out: &Path,
) -> Result<Option<Avatar>> {
    use rintawa_artifacts::ArtifactPath;
    let path = ArtifactPath::parse("package-presentation.json")?;
    if !archive.contains(&path) {
        return Ok(None);
    }
    let data: serde_json::Value =
        serde_json::from_slice(&archive.read_with_limit(&path, 16 * 1024)?)?;
    let Some(name) = data["icon"]["path"].as_str() else {
        return Ok(None);
    };
    let bytes = archive.read_with_limit(&ArtifactPath::parse(name)?, ICON)?;
    let image = Blob::save(out, &bytes, raster(&bytes, 1024)?)?;
    Ok(Some(Avatar {
        image,
        pixelated: data["icon"]["rendering"] == "pixelated",
    }))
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

fn valid_platform(value: &str) -> bool {
    !value.starts_with('_') && slug(&value.replace('_', "-"))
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
        card.version.to_string().len() <= VERSION_BYTES,
        "version exceeds {VERSION_BYTES} bytes"
    );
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
    ensure!(valid_platform(&platform), "invalid platform");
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
            name == "hub.json"
                || name == *source
                || input.previews.contains(&name)
                || input.avatar.as_ref() == Some(&name),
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
    let mut contracts = None;
    let mut world_extensions = None;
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
            contracts = archive::contracts(&mut archive)?;
        }
        WORLD_TEMPLATE => {
            world_extensions =
                template_extensions(&mut archive, &temp.path().join("extension.rtw"), limits);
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
    let avatar = match input.avatar {
        Some(name) => Some(Avatar {
            image: media(dir, &name, out, true)?,
            pixelated: false,
        }),
        None => embedded_icon(&mut archive, out)?,
    };
    let previews = input
        .previews
        .iter()
        .map(|name| media(dir, name, out, false))
        .collect::<Result<_>>()?;
    let file = Blob::save(out, &read(&dest, MAX_RTW)?, "rtw")?;
    let mut listing = Listing {
        id,
        card,
        content,
        platform,
        subject,
        components,
        contracts,
        world_extensions,
        previews,
        avatar,
        palette,
        file,
        history: vec![],
    };
    if listing.world_extensions.is_some() && listing.check_budgets(HISTORY_BYTES).is_err() {
        listing.world_extensions = None;
    }
    listing
        .check_budgets(HISTORY_BYTES)
        .context("reserving room for published history")?;
    Ok(listing)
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
            archive::contracts(&mut archive)?;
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

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(untagged, deny_unknown_fields)]
pub enum Contracts {
    Declaration {
        #[serde(default)]
        provides: Vec<String>,
        #[serde(default)]
        requires: Vec<String>,
    },
}

impl Contracts {
    fn deserialize_optional<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Option<Self>, D::Error> {
        Self::deserialize(deserializer).map(Some)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let value: Self = serde_json::from_slice(bytes).context("invalid contracts.json")?;
        value.check()?;
        Ok(value)
    }

    fn check(&self) -> Result<()> {
        let mut seen = BTreeSet::new();
        let Self::Declaration { provides, requires } = self;
        for token in provides.iter().chain(requires) {
            let valid = token.split_once('@').is_some_and(|(name, version)| {
                name.len() <= 128
                    && !name.is_empty()
                    && name
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                    && version
                        .parse::<u32>()
                        .is_ok_and(|n| n > 0 && n.to_string() == version)
            });
            ensure!(
                valid && seen.insert(token),
                "invalid or duplicate contract {token}"
            );
        }
        ensure!(seen.len() <= 64, "too many contracts");
        Ok(())
    }
}

#[test]
fn history_headroom_covers_maximum_wire_entries() {
    let history: Vec<_> = (0..HISTORY_LIMIT)
        .map(|n| HistoricalBuild {
            version: format!("1.2.3+{}", "a".repeat(VERSION_BYTES - "1.2.3+".len()))
                .parse()
                .unwrap(),
            file: Blob {
                digest: ArtifactDigest::sha256(&[n as u8]),
                file: format!("{n:064x}.rtw"),
                bytes: MAX_RTW,
            },
            contracts: None,
        })
        .collect();
    let empty = serde_json::json!({"current":true});
    let complete = serde_json::json!({"current":true,"history":history});
    assert!(complete.to_string().len() - empty.to_string().len() <= HISTORY_BYTES);
}

#[test]
fn world_extension_index_is_only_for_templates_and_has_exact_unique_builds() {
    let file = |n: u8| {
        let digest = ArtifactDigest::sha256(&[n]);
        serde_json::json!({"digest":digest,"file":format!("{}.rtw",digest.hex()),"bytes":1})
    };
    let row = serde_json::json!({
        "id":"lin/world", "content":WORLD_TEMPLATE, "subject":null,"platform":"any",
        "card":{"name":"World","version":"1.0.0","summary":"","license":"MIT"},
        "components":[],"previews":[],"palette":null,"file":file(0),"worldExtensions":[]
    });
    let check = |value: serde_json::Value| {
        serde_json::from_value::<Listing>(value).is_ok_and(|item| item.check().is_ok())
    };
    assert!(check(row.clone()));
    let mut row = row;
    row["worldExtensions"] = serde_json::json!([{"subject":"lin.ext","digest":file(1)["digest"]}]);
    assert!(check(row.clone()));
    let first = row["worldExtensions"][0].clone();
    row["worldExtensions"].as_array_mut().unwrap().push(first);
    assert!(!check(row.clone()));
    row["worldExtensions"] = serde_json::json!([{"subject":" ","digest":file(1)["digest"]}]);
    assert!(!check(row.clone()));
    row["worldExtensions"] =
        serde_json::json!([{"subject":"lin.ext","digest":file(1)["digest"],"extra":true}]);
    assert!(!check(row.clone()));
    row["worldExtensions"] = serde_json::Value::Null;
    assert!(!check(row.clone()));
    row["worldExtensions"] = serde_json::json!([["lin.ext", file(1)["digest"]]]);
    assert!(!check(row.clone()));
    row["worldExtensions"] = serde_json::json!([]);
    row["content"] = serde_json::json!(EXTENSION);
    row["subject"] = serde_json::json!("lin.ext");
    assert!(!check(row));
}

#[test]
fn versioned_contracts_are_unambiguous() {
    assert!(Contracts::parse(br#"{"provides":["actor@2"],"requires":["actor@1"]}"#).is_ok());
    for invalid in [
        r#"[]"#,
        r#"[[],[]]"#,
        r#"{"requires":[],"requires":[]}"#,
        r#"{"requires":["actor"]}"#,
        r#"{"provides":["actor@0"]}"#,
        r#"{"requires":["actor@01"]}"#,
        r#"{"requires":["actor@1"],"provides":["actor@1"]}"#,
        r#"{"depends":[]}"#,
    ] {
        assert!(Contracts::parse(invalid.as_bytes()).is_err());
    }
}

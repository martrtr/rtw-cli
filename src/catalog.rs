//! Deterministic catalogs. Only the root is signed. It commits to every byte below it.
use crate::item::{
    self, Blob, HISTORY_LIMIT, HistoricalBuild, Listing, MAX_RTW, PAGE, VERSION_BYTES, read, slug,
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, SigningKey, VerifyingKey, pkcs8::DecodePrivateKey};
use rintawa_artifacts::ArtifactDigest;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    ops::Range,
    path::{Path, PathBuf},
};
use zeroize::Zeroizing;

#[derive(Serialize, Deserialize, PartialEq, Clone)]
#[serde(deny_unknown_fields)]
struct Config {
    source: String,
    channel: String,
    publishers: BTreeMap<String, u64>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    withdrawn: BTreeSet<ArtifactDigest>,
}
impl Config {
    fn load(root: &Path) -> Result<Self> {
        let path = root.join("catalog.json");
        let config: Self = serde_json::from_slice(&read(&path, 16 * 1024)?)
            .with_context(|| format!("reading {}", path.display()))?;
        ensure!(
            slug(&config.source)
                && slug(&config.channel)
                && config
                    .publishers
                    .iter()
                    .all(|(name, id)| slug(name) && *id != 0),
            "invalid catalog.json"
        );
        Ok(config)
    }
}
pub struct Catalog {
    config: Option<Config>,
    pub items: Vec<Listing>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Index {
    format: u8,
    source: String,
    channel: String,
    sequence: u64,
    count: usize,
    pages: Vec<Blob>,
}

const MAX_ITEMS: usize = 10_000;
const MAX_PAGE_BYTES: u64 = 8 * 1024 * 1024;

fn row_size(item: &Listing) -> Result<usize> {
    Ok(serde_json::to_vec(item)?.len() + 1)
}

fn page_ranges(sizes: &[usize]) -> Vec<Range<usize>> {
    let mut pages = vec![];
    let mut start = 0;
    let mut used = 2;
    for (index, size) in sizes.iter().enumerate() {
        if used + size > PAGE && index > start {
            pages.push(start..index);
            start = index;
            used = 2;
        }
        used += size;
    }
    if start != sizes.len() {
        pages.push(start..sizes.len());
    }
    pages
}

impl Index {
    fn check(&self) -> Result<()> {
        ensure!(
            (1..=MAX_ITEMS).contains(&self.count)
                && !self.pages.is_empty()
                && self.pages.len() <= self.count,
            "invalid catalog count or number of pages"
        );
        let mut digests = BTreeSet::new();
        let mut bytes = 0;
        for page in &self.pages {
            page.check("json", PAGE as u64)?;
            ensure!(digests.insert(&page.digest), "duplicate catalog page");
            bytes += page.bytes;
        }
        ensure!(bytes <= MAX_PAGE_BYTES, "catalog exceeds total page budget");
        Ok(())
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    manifest: String,
    signature: Option<String>,
}

fn folders(path: &Path) -> Result<Vec<PathBuf>> {
    ensure!(
        path.symlink_metadata()?.is_dir(),
        "{} must be a real directory",
        path.display()
    );
    let mut entries = vec![];
    for row in fs::read_dir(path)? {
        let row = row?;
        ensure!(
            row.file_type()?.is_dir() && row.file_name().to_str().is_some_and(slug),
            "expected a lowercase directory without symlinks at {}",
            row.path().display()
        );
        entries.push(row.path());
    }
    entries.sort();
    Ok(entries)
}

fn id(dir: &Path) -> Result<String> {
    let name = |p: &Path| {
        p.file_name()
            .and_then(|n| n.to_str())
            .filter(|s| slug(s))
            .map(String::from)
            .context("expected items/publisher/slug")
    };
    Ok(format!(
        "{}/{}",
        name(dir.parent().context("missing publisher")?)?,
        name(dir)?
    ))
}

pub fn collect(root: &Path, out: &Path, single: bool) -> Result<Catalog> {
    ensure!(root.symlink_metadata()?.is_dir(), "expected a directory");
    if single && root.join("hub.json").try_exists()? {
        let path = root.canonicalize()?;
        return Ok(Catalog {
            config: None,
            items: vec![item::process(&path, id(&path)?, out)?],
        });
    }
    let config = if root.join("catalog.json").try_exists()? {
        Some(Config::load(root)?)
    } else {
        None
    };
    let mut items = vec![];
    for publisher in folders(&root.join("items")).context("expected items/<publisher>/<slug>")? {
        for dir in folders(&publisher)? {
            let name = id(&dir)?;
            let row = item::process(&dir, name, out).with_context(|| dir.display().to_string())?;
            ensure!(
                !config
                    .as_ref()
                    .is_some_and(|cfg| cfg.withdrawn.contains(&row.file.digest)),
                "{} uses withdrawn build {}",
                row.id,
                row.file.digest
            );
            items.push(row);
        }
    }
    ensure!(!items.is_empty(), "no items");
    let mut subjects = BTreeSet::new();
    for row in &items {
        if let Some(subject) = &row.subject {
            ensure!(
                subjects.insert((subject, &row.platform)),
                "duplicate extension {subject} on {}",
                row.platform
            );
        }
    }
    Ok(Catalog { config, items })
}

impl Catalog {
    pub fn inherit_history(
        &mut self,
        root: &Path,
        sequence: u64,
        previous: &Path,
        previous_sequence: u64,
    ) -> Result<()> {
        ensure!(
            previous_sequence > 0 && previous_sequence < sequence,
            "previous sequence must be positive and lower than the new sequence"
        );
        ensure!(
            previous.symlink_metadata()?.is_dir(),
            "expected a real previous directory"
        );
        let config = self
            .config
            .as_ref()
            .context("history requires catalog.json")?;
        let prior = Config::load(previous)?;
        ensure!(
            prior.source == config.source && prior.channel == config.channel,
            "previous catalog.json belongs to another source or channel"
        );
        let index = authenticated_index(
            previous,
            &root.join("hub.pub"),
            &config.source,
            &config.channel,
        )?;
        ensure!(
            index.sequence == previous_sequence,
            "previous catalog sequence mismatch"
        );
        let mut published = load_listings(previous, &index)?;
        for item in &mut self.items {
            let Some(before) = published.remove(&item.id) else {
                continue;
            };
            let owner = item.id.split_once('/').unwrap().0;
            if !config
                .publishers
                .get(owner)
                .is_some_and(|id| prior.publishers.get(owner) == Some(id))
                || item.subject != before.subject
                || item.content != before.content
                || item.platform != before.platform
            {
                continue;
            }
            let mut digests = BTreeSet::from([item.file.digest.clone()]);
            // Older publishers could sign a current version too long for history.
            let previously_current = (before.card.version.to_string().len() <= VERSION_BYTES)
                .then_some(HistoricalBuild {
                    version: before.card.version,
                    file: before.file,
                    contracts: before.contracts,
                });
            item.history = previously_current
                .into_iter()
                .chain(before.history)
                .filter(|build| {
                    !config.withdrawn.contains(&build.file.digest)
                        && digests.insert(build.file.digest.clone())
                })
                .take(HISTORY_LIMIT)
                .collect();
        }
        Ok(())
    }

    fn fit_optional_metadata(&mut self) -> Result<()> {
        for item in &mut self.items {
            for index in (0..item.history.len()).rev() {
                if item.history[index].contracts.is_some() {
                    if item.check_budgets(0).is_ok() {
                        break;
                    }
                    item.history[index].contracts = None;
                }
            }
        }

        let mut sizes: Vec<_> = self.items.iter().map(row_size).collect::<Result<_>>()?;
        let mut row_bytes: usize = sizes.iter().sum();
        let limit = MAX_PAGE_BYTES as usize;
        if row_bytes + page_ranges(&sizes).len() <= limit {
            return Ok(());
        }

        // JSON uses one delimiter byte per row plus one extra byte per page.
        // Shrinking rows cannot increase the number of greedily packed pages.
        // Drop older historical declarations before current template indexes.
        for rank in (0..HISTORY_LIMIT).rev().map(Some).chain([None]) {
            for (index, item) in self.items.iter_mut().enumerate() {
                let removed = match rank {
                    Some(rank) => item
                        .history
                        .get_mut(rank)
                        .and_then(|build| build.contracts.take())
                        .is_some(),
                    None => item.world_extensions.take().is_some(),
                };
                if removed {
                    let size = row_size(item)?;
                    row_bytes -= sizes[index] - size;
                    sizes[index] = size;
                    if row_bytes < limit && row_bytes + page_ranges(&sizes).len() <= limit {
                        return Ok(());
                    }
                }
            }
        }
        Ok(())
    }

    pub fn review(&self, old: &Self, actor: Option<u64>, login: Option<String>) -> Result<()> {
        let mut trusted = old
            .config
            .as_ref()
            .context("missing base catalog.json")?
            .clone();
        let config = self.config.as_ref().context("missing catalog.json")?;
        if let (Some(id), Some(login)) = (actor, login) {
            let login = login.to_ascii_lowercase();
            if self
                .items
                .iter()
                .any(|v| v.id.starts_with(&format!("{login}/")))
            {
                trusted.publishers.entry(login).or_insert(id);
            }
        }
        ensure!(
            config == &trusted,
            "catalog ownership or settings changed. A first claim must match the PR author's login and numeric ID"
        );
        let prior: BTreeMap<_, _> = old.items.iter().map(|v| (&v.id, v)).collect();
        let current: BTreeSet<_> = self.items.iter().map(|v| &v.id).collect();
        ensure!(
            prior.keys().all(|id| current.contains(id)),
            "item removed or renamed. Maintainer review required"
        );
        for row in &self.items {
            if let Some(before) = prior.get(&row.id) {
                if *before == row {
                    continue;
                }
                ensure!(
                    row.content == before.content
                        && row.subject == before.subject
                        && row.platform == before.platform,
                    "{} identity changed",
                    row.id
                );
                ensure!(
                    row.card.version >= before.card.version,
                    "{} version regressed",
                    row.id
                );
                if row.file.digest != before.file.digest {
                    ensure!(
                        !row.card.changes.is_empty() && row.card.changes != before.card.changes,
                        "{} needs new release notes",
                        row.id
                    );
                }
                if row.contracts != before.contracts {
                    println!("Review changed contracts for {}", row.id);
                }
                if row.components != before.components {
                    println!("Review changed components and permissions for {}", row.id);
                }
            }
            if let Some(actor) = actor {
                let owner = row.id.split_once('/').unwrap().0;
                ensure!(
                    config.publishers.get(owner) == Some(&actor),
                    "{} requires authorization from the namespace owner",
                    row.id
                );
            }
        }
        Ok(())
    }

    pub fn write(&mut self, out: &Path, sequence: u64, sign: bool) -> Result<()> {
        self.fit_optional_metadata()?;
        let sizes: Vec<_> = self
            .items
            .iter()
            .map(|item| {
                item.check()?;
                row_size(item)
            })
            .collect::<Result<_>>()?;
        let pages = page_ranges(&sizes)
            .into_iter()
            .map(|rows| Blob::save(out, &serde_json::to_vec(&self.items[rows])?, "json"))
            .collect::<Result<_>>()?;
        let root = Index {
            format: 1,
            source: self.config.as_ref().map_or("local", |c| &c.source).into(),
            channel: self.config.as_ref().map_or("main", |c| &c.channel).into(),
            sequence,
            count: self.items.len(),
            pages,
        };
        root.check()?;
        let manifest = serde_json::to_vec(&root)?;
        let signature = if sign {
            let cfg = self
                .config
                .as_ref()
                .context("signed catalogs require catalog.json")?;
            ensure!(sequence > 0, "expected a positive sequence");
            for row in &self.items {
                ensure!(
                    cfg.publishers
                        .contains_key(row.id.split_once('/').unwrap().0),
                    "unclaimed publisher for {}",
                    row.id
                );
            }
            let mut secret = Zeroizing::new(String::new());
            std::io::stdin().take(4096).read_to_string(&mut secret)?;
            let key = SigningKey::from_pkcs8_pem(&secret)
                .context("expected an Ed25519 PKCS#8 PEM on stdin")?;
            use ed25519_dalek::Signer;
            Some(STANDARD.encode(key.sign(&manifest).to_bytes()))
        } else {
            None
        };
        let bytes = serde_json::to_vec(&Envelope {
            manifest: STANDARD.encode(manifest),
            signature,
        })?;
        ensure!(bytes.len() <= PAGE, "index exceeds metadata budget");
        fs::write(out.join("index.json"), bytes)?;
        Ok(())
    }
}

fn authenticated_index(dir: &Path, key: &Path, source: &str, channel: &str) -> Result<Index> {
    let envelope: Envelope = serde_json::from_slice(&read(&dir.join("index.json"), PAGE as u64)?)?;
    let Some(encoded) = envelope.signature else {
        bail!("unsigned preview")
    };
    let pk = STANDARD.decode(std::str::from_utf8(&read(key, 128)?)?.trim())?;
    let key = VerifyingKey::try_from(pk.as_slice())?;
    let manifest = STANDARD.decode(envelope.manifest)?;
    key.verify_strict(
        &manifest,
        &Signature::from_slice(&STANDARD.decode(encoded)?)?,
    )?;
    let root: Index = serde_json::from_slice(&manifest)?;
    ensure!(
        root.format == 1 && root.sequence > 0 && root.source == source && root.channel == channel,
        "unexpected catalog, channel or invalid sequence"
    );
    root.check()?;
    Ok(root)
}

fn load_listings(dir: &Path, index: &Index) -> Result<BTreeMap<String, Listing>> {
    let mut items = BTreeMap::new();
    for page in &index.pages {
        let rows: Vec<Listing> = serde_json::from_slice(&page.load(dir, "json", PAGE as u64)?)?;
        ensure!(
            !rows.is_empty() && items.len() + rows.len() <= index.count,
            "item count mismatch"
        );
        for row in rows {
            row.check()?;
            ensure!(
                items.insert(row.id.clone(), row).is_none(),
                "duplicate item"
            );
        }
    }
    ensure!(items.len() == index.count, "item count mismatch");
    Ok(items)
}

#[test]
fn full_catalog_omits_whole_world_indexes_even_without_history() {
    use serde_json::json;
    let extensions: Vec<_> = (0..128)
        .map(|i| json!({"subject":"x".repeat(128),"digest":format!("sha256:{i:064x}")}))
        .collect();
    let hash = "a".repeat(64);
    let row = json!({"content":item::WORLD_TEMPLATE, "platform":"any","components":[], "previews":[],
        "card":{"name":"World","version":"1.0.0","summary":"Discover","license":"MIT"},
        "file":{"digest":format!("sha256:{hash}"),"file":format!("{hash}.rtw"),"bytes":1},
        "worldExtensions":extensions});
    let mut catalog = Catalog {
        config: None,
        items: (0..310)
            .map(|i| {
                let mut row = row.clone();
                row["id"] = json!(format!("lin/world-{i}"));
                serde_json::from_value(row).unwrap()
            })
            .collect(),
    };
    let output = tempfile::tempdir().unwrap();
    catalog.write(output.path(), 0, false).unwrap();
    let retained: Vec<_> = catalog
        .items
        .iter()
        .filter_map(|row| row.world_extensions.as_ref())
        .collect();
    assert!((1..310).contains(&retained.len()));
    assert!(retained.iter().all(|index| index.len() == 128));
}

#[test]
fn history_contracts_fit_listing_and_catalog_budgets() {
    use serde_json::json;

    let version = format!("1.0.0+{}", "a".repeat(VERSION_BYTES - "1.0.0+".len()));
    let contracts = json!({"provides": (0..64)
        .map(|token| format!("{}{token:02}@1", "x".repeat(116)))
        .collect::<Vec<_>>(), "requires": []});
    let file = |n: usize| {
        let hash = format!("{n:064x}");
        json!({"digest":format!("sha256:{hash}"),"bytes":1,"file":format!("{hash}.rtw")})
    };
    let history: Vec<_> = (0..HISTORY_LIMIT)
        .map(|index| json!({"version":version,"file":file(index),"contracts":contracts}))
        .collect();
    let row = json!({
        "id":"lin/example", "content":item::EXTENSION, "subject":"example.ext", "platform":"any",
        "card":{"name":"Example","version":version,"summary":"a".repeat(240),"license":"MIT"},
        "components":[], "contracts":contracts, "previews":[], "file":file(HISTORY_LIMIT),
        "history":history
    });
    let mut listing = Catalog {
        config: None,
        items: vec![serde_json::from_value(row.clone()).unwrap()],
    };
    assert!(listing.items[0].check().is_err());
    listing.fit_optional_metadata().unwrap();
    let item = &listing.items[0];
    item.check().unwrap();
    assert!(item.history[HISTORY_LIMIT - 2].contracts.is_some());
    assert!(item.history[HISTORY_LIMIT - 1].contracts.is_none());

    let mut catalog = Catalog {
        config: None,
        items: (0..240)
            .map(|index| {
                let mut row = row.clone();
                row["id"] = json!(format!("lin/example-{index}"));
                serde_json::from_value(row).unwrap()
            })
            .collect(),
    };
    catalog.fit_optional_metadata().unwrap();
    let mut retained = 0;
    for item in &catalog.items {
        assert_eq!(serde_json::to_value(&item.contracts).unwrap(), contracts);
        assert_eq!(item.history.len(), HISTORY_LIMIT);
        for (index, build) in item.history.iter().enumerate() {
            assert_eq!(serde_json::to_value(&build.file).unwrap(), file(index));
            assert_eq!(build.version.to_string(), version);
            if let Some(value) = &build.contracts {
                assert_eq!(serde_json::to_value(value).unwrap(), contracts);
            }
        }
        assert!(item.history[HISTORY_LIMIT - 3].contracts.is_some());
        retained += usize::from(item.history[HISTORY_LIMIT - 2].contracts.is_some());
    }
    assert!((1..catalog.items.len()).contains(&retained));
    let output = tempfile::tempdir().unwrap();
    catalog.write(output.path(), 0, false).unwrap();
}

pub fn verify(dir: &Path, key: &Path, source: &str, channel: &str, minimum: u64) -> Result<()> {
    let root = authenticated_index(dir, key, source, channel)?;
    ensure!(root.sequence >= minimum, "stale catalog sequence");
    let items = load_listings(dir, &root)?;
    for row in items.values() {
        row.file.load(dir, "rtw", MAX_RTW)?;
        for build in &row.history {
            build.file.load(dir, "rtw", MAX_RTW)?;
        }
        if let Some(avatar) = &row.avatar {
            avatar.image.media(dir, true)?;
        }
        for picture in &row.previews {
            picture.media(dir, false)?;
        }
    }
    println!(
        "Verified {} items in {source}/{channel} #{}",
        items.len(),
        root.sequence
    );
    Ok(())
}

pub fn claim() -> Result<()> {
    #[derive(Deserialize)]
    struct User {
        login: String,
        id: u64,
    }
    let resp = std::process::Command::new("gh")
        .args(["api", "user"])
        .output()
        .context("install GitHub CLI")?;
    ensure!(resp.status.success(), "sign in with gh auth login");
    let user: User = serde_json::from_slice(&resp.stdout)?;
    let login = user.login.to_ascii_lowercase();
    ensure!(slug(&login), "unsupported GitHub login");
    let path = Path::new("catalog.json");
    let mut cfg = Config::load(Path::new("."))?;
    if let Some(existing) = cfg.publishers.get(&login) {
        ensure!(*existing == user.id, "publisher already claimed");
    } else {
        cfg.publishers.insert(login.clone(), user.id);
        let mut file = tempfile::NamedTempFile::new_in(".")?;
        use std::io::Write;
        writeln!(file, "{}", serde_json::to_string_pretty(&cfg)?)?;
        file.persist(path)?;
    }
    println!("Publisher {login} · GitHub ID {}", user.id);
    Ok(())
}

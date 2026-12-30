//! Exercise the same CLI entrypoints as authors and CI with disposable keys.
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey, pkcs8::EncodePrivateKey};
use rintawa_artifacts::{ArtifactDigest, RtwLimits, pack_directory};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn run(root: &Path, args: &[&str], success: bool) {
    let signing = args.contains(&"--sign").then(test_key);
    if let Some(key) = &signing {
        fs::write(
            root.join("public"),
            STANDARD.encode(key.verifying_key().as_bytes()),
        )
        .unwrap();
    }
    let mut child = Command::new(env!("CARGO_BIN_EXE_rtw"))
        .current_dir(root)
        .arg("hub")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    if let Some(key) = signing {
        let pem = key.to_pkcs8_pem(Default::default()).unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(pem.as_bytes())
            .unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert_eq!(
        output.status.success(),
        success,
        "{args:?}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}
fn test_key() -> SigningKey {
    SigningKey::from_bytes(&[7; 32])
}

fn run_words(root: &Path, args: &str, success: bool) {
    run(root, &args.split_whitespace().collect::<Vec<_>>(), success);
}
fn config(root: &Path, owners: Value) {
    fs::write(
        root.join("catalog.json"),
        json!({"source":"example","channel":"main","publishers":owners}).to_string(),
    )
    .unwrap();
}
fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    config(tmp.path(), json!({"lin":123}));
    run(tmp.path(), &["new", "lin/moon"], true);
    tmp
}
const CARD: &str = "items/lin/moon/hub.json";
fn edit(root: &Path, key: &str, value: Value) {
    let path = root.join(CARD);
    let mut data: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    data[key] = value;
    fs::write(path, data.to_string()).unwrap();
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn index(dir: &Path) -> Value {
    serde_json::from_slice(
        &STANDARD
            .decode(
                read_json(&dir.join("index.json"))["manifest"]
                    .as_str()
                    .unwrap(),
            )
            .unwrap(),
    )
    .unwrap()
}

fn only_listing(dir: &Path) -> Value {
    let index = index(dir);
    assert_eq!(index["count"], 1);
    read_json(&dir.join(index["pages"][0]["file"].as_str().unwrap()))[0].clone()
}

fn sign_index(dir: &Path, manifest: &Value) {
    let bytes = serde_json::to_vec(manifest).unwrap();
    let signature = test_key().sign(&bytes);
    fs::write(
        dir.join("index.json"),
        json!({"manifest":STANDARD.encode(bytes),"signature":STANDARD.encode(signature.to_bytes())})
            .to_string(),
    )
    .unwrap();
}

fn sign_listing(dir: &Path, index: &Value, row: Value) {
    let bytes = serde_json::to_vec(&[row]).unwrap();
    let digest = ArtifactDigest::sha256(&bytes);
    let file = format!("{}.json", digest.hex());
    fs::write(dir.join(&file), &bytes).unwrap();
    let mut manifest = index.clone();
    manifest["pages"][0] = json!({"digest":digest,"file":file,"bytes":bytes.len()});
    sign_index(dir, &manifest);
}

fn build_theme(root: &Path, revision: u32, version: &str) {
    edit(root, "version", json!(version));
    fs::write(
        root.join("items/lin/moon/package/theme.json"),
        json!({"mode":"dark","palette":{"accent":format!("#{revision:06x}")}}).to_string(),
    )
    .unwrap();
}

fn save_previous_config(root: &Path, dir: &Path) {
    fs::copy(root.join("catalog.json"), dir.join("catalog.json")).unwrap();
}

fn set_withdrawn(root: &Path, digests: Value) {
    let path = root.join("catalog.json");
    let mut config = read_json(&path);
    config["withdrawn"] = digests;
    fs::write(path, config.to_string()).unwrap();
}

fn write_extension(package: &Path) {
    fs::write(
        package.join("rtw.toml"),
        "format = 1\ncontent = 'rintawa.extension@1'\nentry = 'descriptor.toml'\n",
    )
    .unwrap();
    fs::write(
        package.join("descriptor.toml"),
        "id = 'example.preview'\nname = 'Example'\nversion = '1.0.0'\nsdk = '^0.0'\n\
        [[components]]\nid = 'ui'\nkind = 'ui'\ntarget = 'rintawa.runtime.web-bundle@2'\nentry = 'ui.toml'\n",
    )
    .unwrap();
    fs::write(package.join("ui.toml"), "").unwrap();
}

#[test]
fn world_template_index_uses_verified_enabled_embedded_builds() {
    let tmp = fixture();
    let root = tmp.path();
    let ext = root.join("extension");
    fs::create_dir(&ext).unwrap();
    write_extension(&ext);
    let descriptor = fs::read_to_string(ext.join("descriptor.toml")).unwrap();
    let write_manifest = |permission: &str| {
        fs::write(
            ext.join("descriptor.toml"),
            format!(
                "{descriptor}[[components]]\nid = 'backend'\nkind = 'runtime'\ntarget = 'rintawa.runtime.wasm-component@1'\nentry = 'backend.wasm'\n\
                [components.permissions]\nruntime = ['{permission}']\n"
            ),
        )
        .unwrap();
    };
    // File access is a supported runtime permission on a nested WASM build.
    // A stale SDK must not erase the template membership because it cannot
    // parse that otherwise valid manifest.
    write_manifest("file-access");
    fs::write(ext.join("backend.wasm"), b"\0asm\x0d\0\x01\0").unwrap();
    let package = root.join("items/lin/moon/package");
    fs::create_dir(package.join("extensions")).unwrap();
    let embedded = package.join("extensions/preview.rtw");
    pack_directory(&ext, &embedded, RtwLimits::default()).unwrap();
    let digest = ArtifactDigest::sha256(&fs::read(&embedded).unwrap());
    fs::remove_file(package.join("theme.json")).unwrap();
    fs::write(
        package.join("rtw.toml"),
        "format = 1\ncontent = 'rintawa.world-template@1'\nentry = 'template.json'\n",
    )
    .unwrap();
    let descriptor = |format, components: Value, artifacts: Value| {
        json!({
            "format":format,"name":"Example World","components":components,
            "artifacts":artifacts
        })
    };
    let enabled = json!({"artifact":digest,"enabled":true,"packageId":"example.preview"});
    let disabled = json!({"artifact":digest,"enabled":false,"packageId":"example.preview"});
    let artifacts = json!([{"digest":digest,"path":"extensions/preview.rtw"}]);
    let check = |sequence: u8, value: Value, expected: Option<Value>| {
        fs::write(package.join("template.json"), value.to_string()).unwrap();
        let output = format!("snapshot-{sequence}");
        run_words(
            root,
            &format!("build --sequence {sequence} --sign --out {output}"),
            true,
        );
        let row = only_listing(&root.join(output));
        assert_eq!(row.get("worldExtensions").cloned(), expected);
    };
    check(
        1,
        descriptor(
            1,
            json!([enabled.clone(), enabled.clone(), disabled]),
            artifacts.clone(),
        ),
        Some(json!([{"subject":"example.preview","digest":digest}])),
    );
    check(
        2,
        descriptor(1, json!([disabled]), artifacts.clone()),
        Some(json!([])),
    );
    check(3, descriptor(1, json!([enabled.clone()]), json!([])), None);
    check(
        4,
        descriptor(
            1,
            json!([enabled.clone()]),
            json!([{"digest":ArtifactDigest::sha256(b"wrong"),"path":"extensions/preview.rtw"}]),
        ),
        None,
    );
    check(5, descriptor(2, json!([enabled]), artifacts.clone()), None);
    let wrong = ArtifactDigest::sha256(b"other");
    check(
        6,
        descriptor(
            1,
            json!([{"artifact":wrong,"enabled":true}]),
            json!([{"digest":wrong,"path":"extensions/preview.rtw"}]),
        ),
        None,
    );
    check(
        7,
        descriptor(
            1,
            json!([enabled,{"artifact":wrong,"enabled":true}]),
            artifacts.clone(),
        ),
        None,
    );
    check(
        8,
        descriptor(
            1,
            json!([{"artifact":digest,"packageId":"different","enabled":true}]),
            artifacts,
        ),
        None,
    );
    check(9, json!({"format":1,"components":[]}), Some(json!([])));
    write_manifest("unknown-permission");
    fs::remove_file(&embedded).unwrap();
    pack_directory(&ext, &embedded, RtwLimits::default()).unwrap();
    let unknown = ArtifactDigest::sha256(&fs::read(&embedded).unwrap());
    check(
        10,
        descriptor(
            1,
            json!([{"artifact":unknown,"enabled":true,"packageId":"example.preview"}]),
            json!([{"digest":unknown,"path":"extensions/preview.rtw"}]),
        ),
        None,
    );
}

#[test]
fn signed_extension_history_preserves_each_exact_declaration() {
    let tmp = fixture();
    let root = tmp.path();
    let package = root.join("items/lin/moon/package");
    fs::remove_file(package.join("theme.json")).unwrap();
    write_extension(&package);
    edit(root, "version", json!("1.0.0"));

    let mut history = Vec::new();
    let declaration = package.join("contracts.json");
    for (position, contracts) in [
        Some(json!({"provides":["actor@1"],"requires":["story@2"]})),
        None,
        Some(json!({"provides":[],"requires":[]})),
        Some(json!({"provides":["actor@2"],"requires":[]})),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some(contracts) = &contracts {
            fs::write(&declaration, contracts.to_string()).unwrap();
        } else {
            fs::remove_file(&declaration).unwrap();
        }
        let sequence = position + 1;
        let current = format!("snapshot-{sequence}");
        let mut args = format!("build --sequence {sequence} --sign --out {current}");
        if sequence > 1 {
            args.push_str(&format!(
                " --previous snapshot-{position} --previous-sequence {position}"
            ));
        }
        run_words(root, &args, true);
        let dir = root.join(&current);
        let row = only_listing(&dir);
        assert_eq!(row.get("contracts"), contracts.as_ref());
        if sequence == 1 {
            fs::copy(root.join("public"), root.join("hub.pub")).unwrap();
            assert!(row.get("history").is_none());
        } else {
            assert_eq!(row["history"], json!(history));
        }
        let mut build = json!({"version":"1.0.0","file":row["file"]});
        if let Some(contracts) = contracts {
            build["contracts"] = contracts;
        }
        history.insert(0, build);
        save_previous_config(root, &dir);
    }

    let dir = root.join("snapshot-4");
    let index = index(&dir);
    let row = only_listing(&dir);
    for contracts in [
        Value::Null,
        json!([]),
        json!([[], []]),
        json!({"depends":[]}),
        json!({"requires":["actor@01"]}),
        json!({"provides":["actor@1"],"requires":["actor@1"]}),
    ] {
        let mut invalid_current = row.clone();
        invalid_current["contracts"] = contracts.clone();
        let mut invalid_history = row.clone();
        invalid_history["history"][0]["contracts"] = contracts;
        for invalid in [invalid_current, invalid_history] {
            sign_listing(&dir, &index, invalid);
            run_words(
                root,
                "build --sequence 5 --previous snapshot-4 --previous-sequence 4",
                false,
            );
        }
    }
}

#[test]
fn signed_history_keeps_five_exact_builds_and_withdraws_globally() {
    let tmp = fixture();
    let root = tmp.path();
    let mut builds: Vec<Value> = Vec::new();
    let objects = root.join("objects");
    fs::create_dir(&objects).unwrap();
    for sequence in 1..=7 {
        let version = if sequence <= 3 { "1.0.0" } else { "1.1.0" };
        build_theme(root, sequence, version);
        let current = format!("snapshot-{sequence}");
        let mut args = format!("build --sequence {sequence} --sign --out {current}");
        if sequence > 1 {
            let previous = sequence - 1;
            args.push_str(&format!(
                " --previous snapshot-{previous} --previous-sequence {previous}"
            ));
        }
        run_words(root, &args, true);
        // The next build never reads a previous RTW or media object.
        let dir = root.join(&current);
        let row = only_listing(&dir);
        if sequence == 1 {
            assert!(row.get("history").is_none());
            fs::copy(root.join("public"), root.join("hub.pub")).unwrap();
        } else {
            assert_eq!(
                row["history"],
                json!(builds.iter().rev().take(5).collect::<Vec<_>>())
            );
        }
        builds.push(json!({"version": version, "file": row["file"]}));
        let file = row["file"]["file"].as_str().unwrap();
        fs::rename(dir.join(file), objects.join(file)).unwrap();
        save_previous_config(root, &dir);
    }

    // Republishing the same current bytes must not insert them in history.
    // A withdrawn digest is removed wherever it appears.
    let withdrawn = &builds[4]["file"]["digest"];
    set_withdrawn(root, json!([withdrawn]));
    run_words(
        root,
        "build --sequence 8 --previous snapshot-7 --previous-sequence 7 --sign",
        true,
    );
    let dir = root.join("dist");
    let row = only_listing(&dir);
    assert_eq!(row["file"], builds[6]["file"]);
    assert_eq!(
        row["history"],
        json!([builds[5], builds[3], builds[2], builds[1]])
    );
    let verify = |success| {
        run_words(
            root,
            "verify --source example --key hub.pub --minimum 8",
            success,
        )
    };
    verify(false);
    for historical in row["history"].as_array().unwrap() {
        let file = historical["file"]["file"].as_str().unwrap();
        fs::copy(objects.join(file), dir.join(file)).unwrap();
    }
    verify(true);
    let history_file = row["history"][0]["file"]["file"].as_str().unwrap();
    fs::write(dir.join(history_file), b"damaged").unwrap();
    verify(false);

    set_withdrawn(root, json!([row["file"]["digest"]]));
    run(root, &["build", "--out", "fresh"], false);
    assert!(!root.join("fresh").exists());
}

#[test]
fn history_requires_the_authentic_previous_index_and_pages() {
    let tmp = fixture();
    let root = tmp.path();
    run_words(root, "build --sequence 2 --sign --out prior", true);
    fs::copy(root.join("public"), root.join("hub.pub")).unwrap();
    let prior = root.join("prior");
    save_previous_config(root, &prior);
    for args in [
        "build --sequence 3 --previous prior",
        "build --sequence 3 --previous-sequence 2",
        "build --previous prior --previous-sequence 2",
        "build --sequence 2 --previous prior --previous-sequence 2",
        "build --sequence 3 --previous prior --previous-sequence 1",
    ] {
        run_words(root, args, false);
    }
    let inherit = "build --sequence 3 --previous prior --previous-sequence 2";
    let check = |success| run_words(root, inherit, success);
    build_theme(root, 42, "1.0.0");
    let key = root.join("hub.pub");
    fs::write(
        &key,
        STANDARD.encode(SigningKey::from_bytes(&[8; 32]).verifying_key().as_bytes()),
    )
    .unwrap();
    check(false);
    fs::copy(root.join("public"), &key).unwrap();

    let path = prior.join("index.json");
    let envelope = read_json(&path);
    let mut unsigned = envelope.clone();
    unsigned["signature"] = Value::Null;
    fs::write(&path, unsigned.to_string()).unwrap();
    check(false);
    fs::write(&path, envelope.to_string()).unwrap();

    let index = index(&prior);
    let page = prior.join(index["pages"][0]["file"].as_str().unwrap());
    let original = fs::read(&page).unwrap();
    fs::remove_file(&page).unwrap();
    check(false);
    fs::write(&page, b"tampered").unwrap();
    check(false);
    fs::write(&page, &original).unwrap();

    for (name, value) in [
        ("count", json!(2)),
        ("source", json!("other")),
        ("channel", json!("test")),
    ] {
        let mut invalid = index.clone();
        invalid[name] = value;
        sign_index(&prior, &invalid);
        check(false);
    }

    let row = serde_json::from_slice::<Value>(&original).unwrap()[0].clone();
    let long_version = format!("1.0.0-{}", "a".repeat(128));
    for history in [
        json!([{"version":"1.0.0","file":row["file"]}]),
        json!(
            (0..6)
                .map(|i| history_entry(&format!("{i:064x}"), "1.0.0"))
                .collect::<Vec<_>>()
        ),
        json!([history_entry(&"a".repeat(64), &long_version)]),
        json!([{"version":"1.0.0","file":history_entry(&"a".repeat(64), "1.0.0")["file"],"contracts":{}}]),
    ] {
        let mut invalid = row.clone();
        invalid["history"] = history;
        sign_listing(&prior, &index, invalid);
        check(false);
    }
    let mut invalid = row.clone();
    invalid["card"]["summary"] = json!("a".repeat(48 * 1024));
    sign_listing(&prior, &index, invalid);
    check(false);

    let mut legacy = row;
    legacy["card"]["version"] = json!(long_version);
    sign_listing(&prior, &index, legacy);
    run_words(root, &format!("{inherit} --out skipped-legacy"), true);
    assert!(
        only_listing(&root.join("skipped-legacy"))
            .get("history")
            .is_none()
    );

    fs::write(&path, envelope.to_string()).unwrap();
    check(true);
    assert!(only_listing(&root.join("dist"))["history"].is_array());
    edit(root, "version", json!(long_version));
    run(root, &["check"], false);
}

fn history_entry(hash: &str, version: &str) -> Value {
    json!({"version":version,"file":{"digest":format!("sha256:{hash}"),"file":format!("{hash}.rtw"),"bytes":1}})
}

#[test]
fn history_clears_on_ownership_or_identity_change_and_cannot_be_submitted() {
    let tmp = fixture();
    let root = tmp.path();
    run_words(root, "build --sequence 1 --sign --out prior", true);
    fs::copy(root.join("public"), root.join("hub.pub")).unwrap();
    let prior = root.join("prior");
    save_previous_config(root, &prior);
    let build = |out: &str| {
        run_words(
            root,
            &format!("build --sequence 2 --previous prior --previous-sequence 1 --out {out}"),
            true,
        );
        assert!(only_listing(&root.join(out)).get("history").is_none());
    };
    build_theme(root, 99, "2.0.0");
    config(root, json!({"lin":999}));
    build("new-owner");
    config(root, json!({}));
    build("unclaimed");
    config(root, json!({"lin":123}));
    fs::write(
        root.join("items/lin/moon/package/rtw.toml"),
        "format=1\ncontent='example.book@1'\nentry='theme.json'",
    )
    .unwrap();
    build("new-content");
    fs::rename(root.join("items/lin/moon"), root.join("items/lin/sun")).unwrap();
    build("new-listing");

    let base = fixture();
    let changed = fixture();
    set_withdrawn(
        changed.path(),
        json!([format!("sha256:{}", "a".repeat(64))]),
    );
    run(
        changed.path(),
        &[
            "check",
            "--base",
            base.path().to_str().unwrap(),
            "--actor",
            "123",
            "--login",
            "lin",
        ],
        false,
    );
    edit(changed.path(), "history", json!([]));
    run(changed.path(), &["check"], false);
}

#[test]
fn signed_pagination_and_tamper_detection() {
    let tmp = fixture();
    let root = tmp.path();
    for i in 0..14 {
        let dir = root.join(format!("items/lin/t{i}"));
        fs::create_dir_all(dir.join("package")).unwrap();
        for path in ["hub.json", "package/rtw.toml", "package/theme.json"] {
            fs::copy(root.join("items/lin/moon").join(path), dir.join(path)).unwrap();
        }
        let path = dir.join("hub.json");
        let mut card: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        card["changes"] = json!(vec!["A".repeat(472); 22]);
        fs::write(path, card.to_string()).unwrap();
    }
    run(root, &["build", "--sign", "--sequence", "5"], true);
    let index = root.join("dist/index.json");
    let data = fs::read(&index).unwrap();
    let envelope: Value = serde_json::from_slice(&data).unwrap();
    let manifest = STANDARD
        .decode(envelope["manifest"].as_str().unwrap())
        .unwrap();
    let doc: Value = serde_json::from_slice(&manifest).unwrap();
    assert!(doc["pages"].as_array().unwrap().len() > 1);
    let check = |source: &str, n: &str, ok: bool| {
        run(
            root,
            &[
                "verify",
                "--key",
                "public",
                "--source",
                source,
                "--minimum",
                n,
            ],
            ok,
        )
    };
    check("example", "5", true);
    check("another", "5", false);
    check("example", "6", false);
    for file in fs::read_dir(root.join("dist")).unwrap() {
        let file = file.unwrap().path();
        let bytes = fs::read(&file).unwrap();
        fs::write(&file, b"modified").unwrap();
        check("example", "1", false);
        fs::write(file, bytes).unwrap();
    }
    let mut spoof = envelope;
    spoof["manifest"] = json!(STANDARD.encode(b"{}"));
    fs::write(index, spoof.to_string()).unwrap();
    check("example", "1", false);
}

#[test]
fn review_uses_the_base_owners_and_rejects_renames() {
    let base = fixture();
    let next = fixture();
    let root = next.path();
    let review = |who: &str, ok| {
        run(
            root,
            &[
                "check",
                "--base",
                base.path().to_str().unwrap(),
                "--actor",
                who,
                "--login",
                "lin",
            ],
            ok,
        )
    };
    edit(root, "name", json!("Moonlight"));
    review("123", true);
    review("789", false);
    config(root, json!({"lin":789}));
    review("789", false);
    config(root, json!({"lin":123}));
    fs::rename(root.join("items/lin/moon"), root.join("items/lin/sun")).unwrap();
    review("123", false);
}

#[test]
fn unknown_content_remains_inert_and_prebuilt_bytes_are_pinned() {
    let tmp = fixture();
    let root = tmp.path();
    let package = root.join("items/lin/moon/package");
    fs::write(
        package.join("rtw.toml"),
        "format=1\ncontent='example.geography@2'\nentry='theme.json'",
    )
    .unwrap();
    run(root, &["build"], true);
    let file = fs::read_dir(root.join("dist"))
        .unwrap()
        .flatten()
        .find(|f| f.path().extension().unwrap() == "rtw")
        .unwrap()
        .path();
    run(
        root,
        &["new", "lin/map", "--from", file.to_str().unwrap()],
        true,
    );
    let path = root.join("items/lin/map/hub.json");
    let mut card: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    card["license"] = json!("MIT");
    card["summary"] = json!("A region");
    fs::write(path, card.to_string()).unwrap();
    run(root, &["check"], true);
    fs::write(root.join("items/lin/map/package.rtw"), b"changed").unwrap();
    run(root, &["check"], false);
}

#[test]
fn no_path_escape_scripts_or_implicit_submission() {
    let tmp = fixture();
    let root = tmp.path();
    run(root, &["new", "lin/../escape"], false);
    edit(root, "summary", json!("<script>alert(1)</script>"));
    run(root, &["preview"], true);
    assert!(
        !fs::read_to_string(root.join("preview.html"))
            .unwrap()
            .contains("<script>")
    );
    run(root, &["submit", "items/lin/moon"], true);
    edit(root, "previews", json!(["../../other.png"]));
    run(root, &["check"], false);
    edit(root, "previews", json!([]));
    edit(root, "unexpected", json!(42));
    run(root, &["check"], false);
    edit(root, "package", json!({"directory":".."}));
    run(root, &["check"], false);
}

#[test]
fn reject_css_and_hidden_payloads_in_data_only_themes() {
    let tmp = fixture();
    let root = tmp.path();
    let dir = root.join("items/lin/moon/package");
    fs::write(dir.join("hidden"), "payload").unwrap();
    run(root, &["check"], false);
    fs::remove_file(dir.join("hidden")).unwrap();
    fs::write(
        dir.join("theme.json"),
        json!({"mode":"dark","palette":{"accent":"url(https://example.org)"}}).to_string(),
    )
    .unwrap();
    run(root, &["check"], false);
}

#[test]
fn hub_media_are_local_typed_and_content_addressed() {
    let tmp = fixture();
    let root = tmp.path();
    let dir = root.join("items/lin/moon");
    let avatar = dir.join("avatar.png");
    image::RgbaImage::new(4, 4).save(&avatar).unwrap();
    edit(root, "avatar", json!("../avatar.png"));
    run(root, &["check"], false);
    edit(root, "avatar", json!("avatar.png"));
    let still = image::DynamicImage::ImageRgb8(image::RgbImage::new(4, 4));
    for name in ["screen.PNG", "screen.webp", "screen.gif", "screen.JPG"] {
        still.save(dir.join(name)).unwrap();
    }
    fs::write(
        dir.join("clip.mp4"),
        include_bytes!("fixtures/hub-preview.mp4"),
    )
    .unwrap();
    let clip = dir.join("clip.webm");
    edit(root, "previews", json!(["clip.webm"]));
    fs::write(&clip, b"not a video").unwrap();
    run(root, &["check"], false);
    fs::write(
        &clip,
        b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm\x18\x53\x80\x67\x80",
    )
    .unwrap();
    let media = [
        "screen.PNG",
        "screen.webp",
        "screen.gif",
        "screen.JPG",
        "clip.mp4",
        "clip.webm",
    ];
    edit(root, "previews", json!(media));
    run(root, &["check"], true);
    run(root, &["preview"], true);
    let html = fs::read_to_string(root.join("preview.html")).unwrap();
    assert!(html.contains("class=\"avatar\""));
    for mime in [
        "image/png",
        "image/webp",
        "image/gif",
        "image/jpeg",
        "video/mp4",
        "video/webm",
    ] {
        assert!(html.contains(&format!("data:{mime};base64,")), "{mime}");
    }
    run(root, &["build", "--sign", "--sequence", "1"], true);
    let verify = [
        "verify",
        "--key",
        "public",
        "--source",
        "example",
        "--minimum",
        "1",
    ];
    run(root, &verify, true);
    let media = fs::read_dir(root.join("dist"))
        .unwrap()
        .map(|f| f.unwrap().path())
        .find(|f| f.extension().unwrap() == "webm")
        .unwrap();
    fs::copy(dir.join("screen.gif"), dir.join("wrong.jpeg")).unwrap();
    edit(root, "previews", json!(["wrong.jpeg"]));
    run(root, &["check"], false);
    edit(root, "previews", json!([]));
    fs::write(media, b"modified").unwrap();
    run(root, &verify, false);
    edit(root, "avatar", json!("clip.webm"));
    fs::remove_file(avatar).unwrap();
    run(root, &["check"], false);
}

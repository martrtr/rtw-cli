//! Exercise the same CLI entrypoints as authors and CI with disposable keys.
use base64::{Engine, engine::general_purpose::STANDARD};
use ed25519_dalek::{SigningKey, pkcs8::EncodePrivateKey};
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

fn run(root: &Path, args: &[&str], success: bool) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rtw"))
        .current_dir(root)
        .arg("hub")
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    if args.contains(&"--sign") {
        let key = SigningKey::from_bytes(&[7; 32]);
        fs::write(
            root.join("public"),
            STANDARD.encode(key.verifying_key().as_bytes()),
        )
        .unwrap();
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

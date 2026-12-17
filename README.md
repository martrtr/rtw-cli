# rtw

Build a Rintawa package, preview its Hub listing and run the checks used by [RTW Hub](https://github.com/martrtr/rtw-hub). The tool uses Rintawa's archive library and extension SDK. No running Rintawa instance is required.

## Install

With Rust 1.98 or later, run

```sh
cargo install --locked --git https://github.com/martrtr/rtw-cli rtw-cli
rtw --help
```

## Start with a theme

In a working copy of a Hub or an empty directory, try

```sh
rtw hub new luna/twilight
rtw hub check items/luna/twilight
rtw hub preview items/luna/twilight
rtw hub build --out dist
```

Open `preview.html` in a browser. It works offline. Edit the colors in `package/theme.json` and the listing in `hub.json`. Choose a new output path with `--out` for each preview and build. A local catalog can be unsigned. Verification always requires a signed index and a trusted public key.

For a prebuilt extension, World template or other RTW, use

```sh
rtw build ./package --out ./my-package.rtw
rtw hub new luna/my-package --from ./my-package.rtw
```

The first command packs a directory with a root `rtw.toml`. Build any necessary binaries independently first. The second command copies an existing archive, computes its SHA-256 and creates a draft. Fill in the license and summary before checking it. The SDK validates extension descriptors and component entry paths. Content-specific behavior belongs to the owner of each format.

## Submit to GitHub

Use a topic branch on a fork. See the [author guide](https://github.com/martrtr/rtw-hub#contribute) for publisher registration, previews and release notes.

```sh
rtw hub claim
rtw hub check
rtw hub submit items/luna/twilight
```

`claim` reads your authenticated GitHub login and numeric ID with `gh`, then records the claim in the local catalog. Replace `luna` with your lowercase namespace. `submit` shows the proposal locally. After committing your changes, add `--publish` to push the topic branch to your fork and open a pull request. The command checks the current checkout and changed paths. Inspect the branch history before sharing it. The CLI never stages, commits or force-pushes.

## Host a catalog

Set the source, channel and publisher map in `catalog.json`. See [the reference catalog](https://github.com/martrtr/rtw-hub/blob/main/catalog.json). Use a dedicated Ed25519 key. Keep private keys outside the repository. Give readers the raw 32-byte public key encoded in standard Base64 over a trusted channel.

```sh
rtw hub build --sequence 1 --sign --out release < /secure/path/hub.pem
rtw hub verify release --source my-hub --channel main --minimum 1 --key hub.pub
```

The signing input is an unencrypted PKCS#8 PEM supplied on standard input. Use increasing sequence numbers. Referenced files must be available before exposing the signed root. The verifier checks the pinned key, source, channel, sequence floor, page and object lengths, hashes, entry count and duplicate IDs. It reads a local snapshot and stores no trust decisions.

Run `cargo test --locked` to test the CLI. Licensed under GPL-3.0-only.

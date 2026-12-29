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

Hub listings for World templates can publish `worldExtensions`, a search index of enabled embedded extension builds. Each entry contains the extension manifest ID in `subject` and its exact archive SHA-256 in `digest`. The CLI derives the complete set from the template archive and verifies each embedded extension. If it cannot verify the set or fit it in the signed catalog, it omits the index. An empty array means the template enables no extensions. This index describes a template's declared components. Installation and World creation still check the archive and the current environment.

## Local project tools

`rtw project` accepts one JSON object on stdin and writes one JSON reply
(up to 16 KiB each). Errors have an `error` string. Binding the absolute
`rtw` executable as a Rintawa native program selects this mode without
arguments. **Grant this only to trusted development tools.** They can run
project commands as your OS user and publish via your authenticated GitHub CLI.

- `{"method":"discover","path":"/absolute/repository"}` lists canonical
  project paths at the root and under `packages/` or one level below the root.
- `{"method":"scan","paths":["/absolute/project"]}` returns ordered file
  metadata stamps. A null stamp means that folder could not be scanned.
- `{"method":"build","path":"/absolute/project"}` packs a ready RTW
  directory or runs the existing `rtwkit.toml` build command from that folder
  before packing its artifact root. Requires `RINTAWA_ACTION_CORE` and
  `RINTAWA_ACTION_HOME`. Imports into the library and returns a digest
  and stamp, or `stale: true` when files changed during the build.
- `card` reads a Hub checkout by absolute `root` and `id` (publisher/item).
  `save` takes the same fields, a library `digest`, the `previous` card hash
  (null to create) and a `card` with name, version, license, summary, tags
  and changes. It validates the listing before writing. `publish` requires
  root, id, previous and digest and runs `hub submit --publish`.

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

To retain up to five published builds per listing, pass the previous signed index,
its digest-named JSON pages, and `catalog.json` from its published revision in one
directory. The builder checks the index against the current catalog's `hub.pub`
and the exact previous sequence.

```sh
rtw hub build --sequence 2 --previous previous --previous-sequence 1 --out release
```

The previous RTW and media files are unnecessary for building. Keep historical
RTW files available alongside the new objects before publishing the index.
Offline `hub verify` requires all referenced objects, including historical RTWs.
Listing versions use SemVer and may be at most 128 bytes.
Maintainers can withdraw an exact build by adding its `sha256:…` digest to
`withdrawn` in `catalog.json`. Withdrawn builds cannot appear in active listings
or carry forward in history.

Run `cargo test --locked` to test the CLI. Licensed under GPL-3.0-only.

## Extension dependencies

An extension may include `contracts.json` at the root of its RTW. The CLI
checks the file and includes its contents in the signed Hub entry.

```json
{"provides":["example.story@1"],"requires":["rintawa.character@2"]}
```

Both arrays are optional. Use exact contract IDs and positive integer versions.
Declare only required capabilities and ones the extension actually registers.
Use at most 64 distinct entries and 8192 bytes. Packages can suggest providers
within the selected scope. Users review the builds and permissions before activation.

Historical extension builds can carry the declaration published for that exact
digest. An absent declaration means its dependencies are unknown. The builder
can omit older historical declarations to fit catalog size limits while keeping
the build references. Upgrade the CLI and Packages together before publishing
snapshots with historical declarations.

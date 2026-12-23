# Panel Peeper

A comic book reader and library manager for Windows, Linux, Android and iOS, written in Rust with [egui](https://github.com/emilk/egui).

## Features

**Reader**
- CBZ/ZIP, CBR/RAR, PDF, image-based EPUB, and plain folders of images
- Single page, dual page, and dual page with the cover on its own
- Right-to-left reading for manga
- 3D page curl that follows your mouse or finger, plus slide or no animation
- Pinch, Ctrl+scroll or double-tap to zoom; drag to pan; "Fit page" and "Fit width"
- Pages are decoded at the window's real size, so they stay sharp in fullscreen
- Reading bars hide while you read: tap the centre, press Esc or right-click to show them. The top bar has back, the title, "Page n of m", Panel by panel and the options; the bottom bar has the page slider and the previous and next issue.
- After the last page, an end-of-issue card offers Mark read, the next issue and Back to series
- The reader's options and Settings > Reader are the same controls
- Paper sound on every page turn (Page sound in the reader's options)
- Reading spot: optional light over the pages (Beach: sun and passing clouds; Meadow: shade with swaying sun spots; Woods: golden light and sun shafts) with optional ambient sound synthesized live (surf, wind, rustling leaves, birds)
- Keyboard: arrows, PgUp/PgDn, Space, Home/End, F11 for fullscreen, Esc to go back

**Navigation**
- Four destinations: Library, Discover, Pulls and More (Settings, Storage, Full screen, About with the version), as a side rail on wide windows and a tab bar on phones
- Every screen has the same app bar: back, title, search, options and the Activity button
- Activity lists every download and network copy with progress, Cancel, Retry, Import file… and Read. The queue is saved, so a restart resumes it.
- One status per issue everywhere: On device, On network, Queued, Downloading, Failed, Not downloaded or Upcoming, with one state button (Read, Download, Cancel, Retry, Want)

**Library**
- Import files or whole folders, or rescan your library folder
- Network folders: add a Windows/SMB share, a WebDAV server or an FTP server in Settings. Its comics join the library and are read straight from the server, or downloaded to keep a copy on the device.
- Reads `ComicInfo.xml` metadata and falls back to parsing file names (`Series (Year) #N`)
- Metadata editor, which can also write `ComicInfo.xml` back into a CBZ
- Read/unread state and per-comic progress
- Comics and Lists tabs. Comics opens on home rows (Continue reading, Next up, Recently added) and a series grid; each series has its own page with Pull, Edit and Link
- Filter by Unread / Reading / Read and On device / On network, search, and sort by series, title, date added, last read, progress, year or publisher
- View by Series, Writers, Artists, Publishers, Genres, Years or as a flat issue grid
- Covers everywhere, star ratings, notes, and creator credits for comics linked to Metron
- Storage page (More > Storage): how much each series and issue takes up, largest first, with Delete for an issue, a series or everything read, and Clear cache
- Everything works offline

**Discover and download**
- Sources: [GetComics](https://getcomics.org/) (through its WordPress API), weebcentral (manga) and Metron, sorted newest, oldest, by title or best match
- One search box asks the site and the tracker at once: matching series (Metron for comics, AniList for manga) show first with Pull, then the site's results
- One-click downloads go straight into the library. Packs are unpacked into separate issues.
- A post opens like a series page: how many are on device, "Download n not downloaded", Pull, and one row per issue; other file hosts (captchas, wait pages) are in each row's menu and open in your browser

**Pull list and tracking** (metadata from [Metron](https://metron.cloud/))
- Tabs: This week (new for your pulls, unread from your pulls, coming soon), Releases, My pulls and Wants
- Weekly releases (Sunday to Saturday), with your pulls and wanted issues shown first; browse back and forward by week
- Pull a series from Discover, a post or a series page to follow it. New issues of pulled series and wanted issues can download automatically from GetComics, checked every 6 hours.
- Series pages show "n of m on device", Pull, Auto-download and "Download n not downloaded", then every issue with filters (Not downloaded, On device, Read, Wanted, Upcoming). A selected issue opens in a side panel (a full page on phones) with Want, Add to list, Own a copy, Mark read, creators and the synopsis.
- Want list, 1–5 star ratings and notes for series, issues and library comics
- Custom lists (reading orders, favourites) of library comics and Metron issues, with manual ordering
- Link a library series to Metron from its details panel so owned issues are recognized

To use it, create a free account at metron.cloud and paste your API token into Settings.

**Manga** (metadata from [AniList](https://anilist.co/), no account needed)
- Search a manga site in Discover to find series on AniList. Pull, want, rate and list volumes like comics; manga open right-to-left.
- Volumes download from [weebcentral](https://weebcentral.com/) as one CBZ each. Chapters are grouped into volumes using [MangaDex](https://mangadex.org/)'s chapter list; where MangaDex has gaps, the chapters are split evenly across the missing volumes, so volume boundaries there can be off by a few chapters.
- Chapters newer than the last volume can be downloaded one CBZ each from the series page.
- Pulled manga are rechecked every 6 hours; a volume that becomes downloadable shows up as a new release that week.

**Touch**
- Touch mode turns on automatically and enlarges hit targets
- Tap zones, swipe or drag to turn pages, pinch zoom, and long-press for context menus

## Download

Prebuilt Windows, Linux and Android builds are on the [Releases](https://github.com/ctmusall/PanelPeeper/releases) page. On Windows, `PanelPeeper-windows-x64-setup.exe` installs it with Start menu and optional desktop shortcuts, PDF support included, and an optional "Open with" entry for comic files. It installs for the current user without asking for admin rights. The `.zip` is the portable version.

On Linux, unpack `PanelPeeper-linux-x64.tar.gz` and run `PanelPeeper/install.sh`. It installs for the current user without root: the app (with `libpdfium.so` for PDFs) in `~/.local/share/panelpeeper-app`, a `PanelPeeper` command in `~/.local/bin`, and an applications-menu entry with the icon that also offers Panel Peeper for opening comic files. `install.sh --uninstall` removes it again, and both keep your library. Or skip the installer and run `PanelPeeper/PanelPeeper` straight from the folder.

On Android (11 or newer, arm64), install `PanelPeeper-android-arm64.apk` after allowing installs from your browser or file manager. Phones and upright tablets get a bottom tab bar; landscape tablets get the side menu.

## Building

Requires Rust 1.88 or newer (edition 2024, let-chains) and a C/C++ compiler. SQLite and unrar are compiled from source.

```sh
cargo build --release
```

The binary is `target/release/PanelPeeper` (`.exe` on Windows).

### Windows installer

`build-windows.ps1` builds the release, downloads `pdfium.dll`, and packages both with [Inno Setup 6](https://jrsoftware.org/isinfo.php) (`winget install JRSoftware.InnoSetup`) into `dist\windows\PanelPeeper-setup-x64.exe`. The installer script is `installer/PanelPeeper.iss`. The app icon is `assets/icon.ico`, embedded into the exe at build time, and `assets/make-icon.ps1` regenerates it.

### Linux

Building natively works the same way: install `build-essential` and Rust, then run `cargo build --release`. Running it needs an X11 or Wayland session and Vulkan or OpenGL drivers.

On Windows you can build the Linux binary through WSL:

```powershell
.\build-linux.ps1            # uses the "Debian" distro by default
.\build-linux.ps1 -Distro Ubuntu
```

The output goes to `dist/linux/PanelPeeper`.

### Android

```powershell
rustup target add aarch64-linux-android
cargo install cargo-ndk
.\build-android.ps1
```

Needs the Android NDK (`ANDROID_NDK_HOME`), the Android SDK with platform 35 (`ANDROID_HOME`), JDK 17+ and Gradle 8.9+ on `PATH`. The output is `dist/android/PanelPeeper.apk` (arm64, Android 11+). The script also downloads `libpdfium.so` for PDF support. `-Abis x86_64` builds for the Android emulator instead. On Windows the Rust part builds in WSL (`-Distro`, default Debian), which needs the Android targets, cargo-ndk and a Linux NDK there. Without `ANDROID_KEYSTORE` (plus `ANDROID_KEYSTORE_PASSWORD` and `ANDROID_KEY_ALIAS`) the APK is signed with the debug key.

### iOS

iOS builds need macOS. CI builds an unsigned `PanelPeeper-ios-arm64.ipa` (iOS 15+); install it with [AltStore](https://altstore.io/) or [Sideloadly](https://sideloadly.io/), which sign it with your Apple ID. PDFs are not supported on iOS yet.

### PDF support

PDF rendering uses [pdfium](https://pdfium.googlesource.com/pdfium/). Download a prebuilt library from [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries) and put `pdfium.dll` (Windows) or `libpdfium.so` (Linux) next to the executable. Without it, PDFs show an error and everything else works. Settings shows whether the library was found.

## Releasing

Releases are built on a Windows PC and published with `gh`; GitHub Actions is not needed.

1. Set `version` in `Cargo.toml`, run `cargo build` (updates `Cargo.lock`), and commit on `main`.
2. Run `.\release.ps1`. It runs the tests, builds the Windows installer and zip, the signed Android APK and the Linux archive (both in WSL) into `dist/release`, then tags `vX.Y.Z`, pushes, and creates the GitHub release. `-NoPublish` only builds.

It needs everything the build scripts above need, `libasound2-dev` and `pkg-config` in WSL, and the Android release key (`panelpeeper-release.jks` in `%USERPROFILE%\PanelPeeper-signing`, alias `panelpeeper`). It asks for the key's password unless `ANDROID_KEYSTORE_PASSWORD` is set. Every release must be signed with this key, or installed copies can't update to it; never commit the key.

Installed copies find the release in Settings > Updates (and look at startup). While the repository is private they need a GitHub token that can read it, entered under "GitHub token" on that card, which links to GitHub's token page and lists what to tick. The release files must keep their names, which the app looks for (`ASSET` in `src/update.rs`).

## Usage

- `PanelPeeper path/to/comic.cbz` adds the file to the library and opens it. This also works as the target of "Open with".
- Data (library database and cover cache): `%APPDATA%\PanelPeeper` on Windows, `$XDG_DATA_HOME/PanelPeeper` or `~/.local/share/PanelPeeper` on Linux.
- Downloads go to `~/Comics` (`%USERPROFILE%\Comics` on Windows). You can change this in Settings.
- Android: the library is `/storage/emulated/0/Comics`. Grant "All files access" from Settings, copy comics into that folder, then tap "Rescan folders".
- iOS: the library is the app's Documents folder (Files app > On My iPhone > Panel Peeper). Copy comics there, then tap "Rescan folders".
- Network folders (Settings > Network folders) take `\\server\share\folder` or `smb://server/share/folder`, `https://server/webdav/folder`, or `ftp://server/folder`, with an optional user name and password. CBZ and EPUB on SMB and WebDAV stream page by page. RAR, PDF and anything on FTP are copied to a cache (up to 2 GB, in the data folder) when opened. "Download" on a comic copies it into `<library folder>/<network folder name>/`, and "Remove download" deletes that copy. Passwords are stored unencrypted in the library database.
- Mobile builds have no file pickers or "Show in folder". On Android, downloads keep going after you switch apps or turn the screen off, with a "Downloading comics" notification while they run. The 6-hour pull checks still run only while the app is open, and on iOS downloads do too.

## Development

```sh
cargo test
cargo clippy --all-targets
```

| Path | Contents |
|---|---|
| `src/main.rs` | Desktop and iOS entry point |
| `src/lib.rs` | App shell, views, settings, background message handling, download worker, Android entry point (`android_main`) |
| `src/android.rs`, `android/`, `ios/` | Android glue (data folder, storage permission, soft keyboard, TLS roots), Gradle project, iOS `Info.plist` |
| `src/reader/` | Reader view; `curl.rs` holds the page-curl geometry |
| `src/formats/` | Archive formats (CBZ, CBR, PDF, EPUB, folders) |
| `src/library.rs` | Library home, series grid and series page, comic details, metadata editor |
| `src/lists.rs` | Library's Lists tab: custom lists and reading orders |
| `src/status.rs` | One status per issue: the matcher from issues to library comics, file and read status |
| `src/theme.rs`, `src/widgets.rs`, `src/sortbar.rs` | Palette and type scale; cover cards, list rows, state buttons, confirm and empty states; the app bar, options and sort controls |
| `src/db.rs` | SQLite schema, migrations and queries |
| `src/meta.rs` | `ComicInfo.xml` reading and writing, and file-name parsing |
| `src/sources/` | Online sources (`Source` trait): GetComics, weebcentral and MangaDex (manga), Metron; and the shared downloader |
| `src/metron.rs`, `src/anilist.rs` | Comic (Metron) and manga (AniList) databases; manga use negative ids in the tracker tables |
| `src/browse.rs` | Discover (site listing and search with the tracker series strip) and the post page |
| `src/pulls.rs` | Pulls tabs, the Series page, matching site series to the tracker, auto-download |
| `src/downloads.rs` | Activity list and the saved download queue |

CI (`.github/workflows/build.yml`) builds and tests every push on Windows and Linux. To publish a release, bump `version` in `Cargo.toml`, then tag and push: `git tag v0.2.0 && git push origin v0.2.0`.

To add another site, implement the `Source` trait in `src/sources/` and register it in `sources::all()`.

## Disclaimer

Panel Peeper is a reader and library tool. You are responsible for making sure you have the right to download and read the content you use with it.

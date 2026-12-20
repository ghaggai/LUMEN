# Lumen

<p align="center"><img src="branding/lumen-icon.png" alt="Lumen" width="120"/></p>

## Try it on your Mac

One command downloads, builds, installs to `~/Applications` and launches Lumen. It installs Node.js (Homebrew) and Rust (rustup) first if you don't have them, and the first build takes several minutes:

```sh
curl -fsSL https://raw.githubusercontent.com/ghaggai/LUMEN/main/scripts/try-lumen.sh | bash
```

Run it again any time to update. The script is `scripts/try-lumen.sh`; read it first if you like. The logo source is in `branding/`.

Lumen is a local-first macOS photo catalogue designed to unify images from Apple Photos and ordinary folders without moving or duplicating original files.

## Product principles

- Catalogue originals in place. Never silently move, rename, edit, or delete them.
- Keep the catalogue and thumbnail cache local.
- Work without requiring a cloud account.
- Make external folder libraries discoverable in one gallery.
- Keep the Apple Photos integration explicit and permission-based.

## Current implementation status

This repository is the initial application scaffold, not a release-ready photo manager.

Implemented in the starter:
- Favorites (heart on any photo, `L` in the viewer), albums, multi-select with Shift-click ranges, and a review-only Duplicates view for byte-identical files.
- Search by name, date ("December 2022", "2024-06") or camera; a date scrubber on the right edge; "On this day" memories.
- Camera, lens, exposure and GPS details (with a map link). Lumen rescans on launch and watches your folders, so new photos appear on their own.
- Full-window viewer with previous/next, zoom and pan, a details panel, and "Show in Finder".
- People: faces are found and recognised on your Mac with a pretrained ArcFace model (downloaded once, about 130 MB, for personal use), and scene labels come from Apple Vision (name, merge, hide, "This isn't them"). Search by content ("beach", "dog", "puppy") or by a person's name. "Suggested for you" builds albums from what is in your photos (Beaches, Dogs, ...) and from trips and events, and you can save any as a real album. Analysis runs in the background, newest first, and needs the Xcode Command Line Tools.
- Places: photos with GPS are named offline (nothing is sent anywhere) and shown on a world map and as place cards; search by town or country.
- Export copies, move to the Trash (always asks first), slideshow (`Space`), and non-destructive edits (rotate, brightness, contrast, color) with "Save a copy". Originals are never changed. A Settings page covers layout, picture size, storage and background analysis.
- Tauri 2 desktop shell with React and TypeScript.
- SQLite catalogue schema for sources, assets, metadata, thumbnails, albums, favourites, tags, people, face detections, edits, scan jobs, and scan errors.
- Recursive folder indexing that does not follow symbolic links.
- Basic file metadata, dimensions where supported, EXIF capture time, and SHA-256 fingerprinting.
- Thumbnail generation for still-image formats supported by the current Rust image features.
- Gallery with grid and list views, infinite scroll and filename search (⌘K).
- Adding, rescanning and removing source folders.
- HEIC/HEIF thumbnails on macOS, using the built-in `sips` tool.
- Video thumbnails, durations and in-app playback. MP4/MOV/M4V play in Lumen; other formats (MKV, AVI) open in your default player. Thumbnails use macOS QuickLook, or `ffmpeg` if installed (needed on other platforms and for MKV/AVI).

Not yet implemented or fully validated:
- Apple Photos / PhotoKit integration.
- macOS security-scoped bookmarks and reliable removable-volume handling.
- Background indexing, progress reporting, and cancellation.
- Broad RAW support, video thumbnails and playback.
- Full build and runtime validation on macOS.

## Stack

- Tauri 2
- React + TypeScript + Vite
- Rust
- SQLite

## Development prerequisites

- macOS with the Tauri prerequisites installed
- Node.js 20+
- Rust stable toolchain

## Run locally

```bash
npm install
npm run tauri dev
```

## Safety model

Indexing is intended to be read-only. Removing a source from Lumen removes its catalogue relationship, not the files in that source. The current scaffold must be tested on representative libraries and external drives before being trusted with a large photo collection.

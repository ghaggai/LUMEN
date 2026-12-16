# Native macOS bridge

The PhotoKit and Vision bridge will live here as a Swift package / Xcode target integrated with the Tauri application.

Required production interfaces:
- Request and persist PhotoKit authorisation.
- Enumerate PHAsset records and PHAssetCollection albums.
- Observe PHPhotoLibraryChangeObserver updates.
- Resolve original or rendered asset representations through PHImageManager.
- Use Vision for face rectangles, classification and OCR.
- Persist security-scoped bookmarks for user-selected folders and mounted volumes.

Do not treat this placeholder as an implemented PhotoKit connector. The Rust folder connector is the first implementation target.
# Changelog

## v0.3.0

### Added

- Search for text inside screenshots in **Recent Snips**. OCR is opt-in, runs locally with Windows OCR, and saves no recognized text to disk.
- Undo a crop with `Ctrl+Z` or redo it with `Ctrl+Y`.

### Fixed

- Auto-save now creates files exclusively. If two captures share a filename, the second gets a new name instead of overwriting the first.
- Fullscreen capture no longer presents a partial fallback image as the entire virtual desktop.

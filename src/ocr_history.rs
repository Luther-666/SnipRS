//! Opt-in OCR for the current Recent Snips list. The worker never touches editor state.
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};

use crate::{error::SnipError, image_buf::ImageBuf, ocr, storage::RecentSnip};

pub const WM_RECENT_OCR: u32 = WM_APP + 12;
const LIMIT: usize = 100;

// A canceled request may still be inside Windows OCR. Never run two decoders at once.
static WORKER: Mutex<()> = Mutex::new(());

enum Update {
    Row(Option<String>),
    EngineUnavailable,
}

fn classify(result: Result<String, SnipError>) -> Update {
    match result {
        Ok(text) => Update::Row(Some(normalize(&text))),
        Err(SnipError::WinRt(
            "OcrEngine::TryCreateFromUserProfileLanguages" | "OcrEngine::MaxImageDimension",
            _,
        )) => Update::EngineUnavailable,
        Err(_) => Update::Row(None),
    }
}

/// A channel belongs to exactly one immutable list snapshot. Dropping it revokes
/// the notification target, so even a late OCR result cannot reach a new list.
struct Scan {
    target: Arc<Mutex<Option<usize>>>,
    rx: Receiver<Update>,
}

impl Drop for Scan {
    fn drop(&mut self) {
        *self.target.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl Scan {
    fn start(hwnd: HWND, paths: Vec<PathBuf>) -> std::io::Result<Self> {
        let target = Arc::new(Mutex::new(Some(hwnd.0 as usize)));
        let owner = Arc::clone(&target);
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("sniprs-recent-ocr".into())
            .spawn(move || {
                let _slot = WORKER.lock().unwrap_or_else(|e| e.into_inner());
                let canceled = || owner.lock().unwrap_or_else(|e| e.into_inner()).is_none();
                if canceled() {
                    return;
                }
                // SAFETY: Fresh worker thread. Balance successful initialization below.
                let ready = unsafe { RoInitialize(RO_INIT_MULTITHREADED).is_ok() };
                for path in paths {
                    if canceled() {
                        break;
                    }
                    let event = if ready {
                        match ImageBuf::load_from_path(&path) {
                            Ok(_) if canceled() => break,
                            Ok(img) => classify(ocr::recognize_text(&img)),
                            Err(_) => Update::Row(None),
                        }
                    } else {
                        Update::EngineUnavailable
                    };
                    let terminal = matches!(event, Update::EngineUnavailable);
                    // The lock is never held during I/O or OCR. Closing the editor
                    // revokes the HWND under this same lock before it can be reused.
                    let guard = owner.lock().unwrap_or_else(|e| e.into_inner());
                    let Some(raw) = *guard else { break };
                    if tx.send(event).is_err() {
                        break;
                    }
                    // SAFETY: Post only a wake-up; no pointers, image or text in the message.
                    unsafe {
                        let _ = PostMessageW(HWND(raw as _), WM_RECENT_OCR, WPARAM(0), LPARAM(0));
                    }
                    if terminal {
                        break;
                    }
                }
                if ready {
                    // SAFETY: Paired with RoInitialize on this thread.
                    unsafe { RoUninitialize() };
                }
            })?;
        Ok(Self { target, rx })
    }
}

fn normalize(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn matching_indices(rows: &[Option<String>], needle: &str) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.as_ref().is_some_and(|s| s.contains(needle)))
        .map(|(i, _)| i)
        .collect()
}

#[derive(Default)]
pub struct RecentOcr {
    enabled: bool,
    scan: Option<Scan>,
    total: usize,
    // In-memory only, only for the active nonempty search. None means a failed file.
    rows: Vec<Option<String>>,
    needle: String,
    matches: Vec<usize>,
}

impl RecentOcr {
    pub fn toggle(&mut self) {
        self.enabled = !self.enabled;
        self.reset();
    }

    /// Invalidate the snapshot on refresh, hide, or destruction. Never join the worker here.
    pub fn reset(&mut self) {
        *self = Self {
            enabled: self.enabled,
            ..Self::default()
        };
    }

    pub fn sync(&mut self, hwnd: HWND, recent: bool, snips: &[RecentSnip], query: &str) {
        if !self.enabled || !recent || query.trim().is_empty() || snips.is_empty() {
            if self.total != 0 {
                self.reset();
            }
            return;
        }

        let total = snips.len().min(LIMIT);
        if self.total != total {
            self.reset();
            self.total = total;
            let paths = snips[..total].iter().map(|s| s.path.clone()).collect();
            self.scan = Scan::start(hwnd, paths).ok();
            if self.scan.is_none() {
                self.rows.resize(total, None);
            }
        }

        let old_count = self.rows.len();
        if let Some(scan) = &self.scan {
            while self.rows.len() < total {
                match scan.rx.try_recv() {
                    Ok(Update::Row(row)) => self.rows.push(row),
                    Err(TryRecvError::Empty) => break,
                    Ok(Update::EngineUnavailable) | Err(TryRecvError::Disconnected) => {
                        self.rows.resize(total, None);
                        break;
                    }
                }
            }
            if self.rows.len() == total {
                self.scan = None;
            }
        }
        // The query never goes to the worker. Reuse recognized text while typing,
        // and apply only the current query, including to newly arrived results.
        let needle = normalize(query);
        if self.needle != needle || self.rows.len() != old_count {
            self.matches = matching_indices(&self.rows, &needle);
            self.needle = needle;
        }
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled
    }

    pub(super) fn indices(&self, snips: &[RecentSnip], query: &str) -> Vec<usize> {
        if self.enabled && !query.trim().is_empty() {
            self.matches.clone()
        } else {
            super::filter_recent_indices(snips, query)
        }
    }

    pub(super) fn searching(&self) -> bool {
        self.scan.is_some()
    }

    pub(super) fn all_failed(&self) -> bool {
        self.total != 0 && self.rows.len() == self.total && self.rows.iter().all(Option::is_none)
    }

    pub(super) fn status(&self) -> String {
        if self.total == 0 {
            return "Search text (OCR) · Ctrl+Shift+F: filename".into();
        }
        let checked = self.rows.len();
        let found = self.matches.len();
        let failed = self.rows.iter().filter(|r| r.is_none()).count();
        let state = if self.searching() { "Scanning" } else { "Done" };
        let mut label = format!("OCR: {state} {checked}/{} · {found} matches", self.total);
        if failed > 0 {
            label.push_str(&format!(" · {failed} failed"));
        }
        label
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_unicode_case_and_wrapped_lines() {
        assert_eq!(normalize("  ÉCOLE\r\n   Prix\tRp  9  "), "école prix rp 9");
        assert_eq!(normalize(" \n\t "), "");
    }

    #[test]
    fn keeps_original_row_indices_and_ignores_failed_or_blank_results() {
        let rows = vec![
            None,
            Some(normalize("Invoice\r\nPAID")),
            Some(String::new()),
            Some(normalize("invoice pending")),
            Some(normalize("Invoice paid today")),
        ];
        assert_eq!(
            matching_indices(&rows, &normalize(" Invoice   paid ")),
            vec![1, 4]
        );
        assert_eq!(matching_indices(&rows, "pending"), vec![3]);
        assert!(matching_indices(&rows, "absent").is_empty());
    }

    #[test]
    fn only_engine_setup_failures_stop_the_batch() {
        for context in [
            "OcrEngine::TryCreateFromUserProfileLanguages",
            "OcrEngine::MaxImageDimension",
        ] {
            assert!(matches!(
                classify(Err(SnipError::WinRt(context, String::new()))),
                Update::EngineUnavailable
            ));
        }
        for error in [
            SnipError::WinRt("OcrEngine::RecognizeAsync", String::new()),
            SnipError::Decode(String::new()),
            SnipError::InvalidArg("oversize".into()),
        ] {
            assert!(matches!(classify(Err(error)), Update::Row(None)));
        }
    }

    #[test]
    fn terminal_event_finishes_without_waiting_for_disconnect() {
        let snips = vec![
            RecentSnip {
                path: "unused.png".into(),
                file_name: "unused.png".into(),
                size_bytes: 0,
                modified_secs: 0,
                modified_label: String::new(),
            };
            LIMIT
        ];
        let (tx, rx) = mpsc::channel();
        let mut search = RecentOcr {
            enabled: true,
            total: LIMIT,
            scan: Some(Scan {
                target: Arc::new(Mutex::new(None)),
                rx,
            }),
            ..RecentOcr::default()
        };
        tx.send(Update::EngineUnavailable).unwrap();
        search.sync(HWND::default(), true, &snips, "receipt");
        assert!(!search.searching());
        assert!(search.all_failed());
        assert!(search.indices(&snips, "receipt").is_empty());
        assert!(tx.send(Update::Row(None)).is_err());
    }

    #[test]
    fn filename_is_default_and_blank_search_never_starts_a_worker() {
        let snips = [RecentSnip {
            path: "receipt.png".into(),
            file_name: "receipt.png".into(),
            size_bytes: 123,
            modified_secs: 0,
            modified_label: String::new(),
        }];
        let mut search = RecentOcr::default();
        search.sync(HWND::default(), true, &snips, "RECEIPT");
        assert_eq!(search.indices(&snips, "RECEIPT"), vec![0]);
        assert!(!search.searching());
        search.toggle();
        search.sync(HWND::default(), true, &snips, " \t ");
        assert_eq!(search.indices(&snips, " "), vec![0]);
        assert_eq!(search.total, 0);
        assert!(!search.searching());
        search.sync(HWND::default(), false, &snips, "secret");
        assert_eq!(search.total, 0);
    }
}

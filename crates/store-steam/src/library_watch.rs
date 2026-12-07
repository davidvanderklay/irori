//! Filtering and directory selection for watching Steam's local library files.

use std::collections::HashSet;
use std::path::PathBuf;

use notify::EventKind;
use notify::event::{AccessKind, AccessMode};

use crate::scan;

/// Classification of a filesystem event inside Steam's watched folders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WatchChange {
    /// A `.acf` app manifest changed: rescan installed games.
    Manifest,
    /// A `.vdf` library list (`libraryfolders.vdf`) or a Steam root folder
    /// child (`steamapps` / `config`) changed: re-arm watched directories and
    /// rescan installed games.
    LibraryList,
}

/// Classify a `notify::Event` to decide whether Steam's library should be
/// rescanned and whether watched directories need re-arming.
///
/// Accepts `Create`, `Modify`, `Remove`, and `Access(Close(Write))` (Linux
/// `IN_CLOSE_WRITE`), while rejecting read/open/non-write access events.
pub(crate) fn classify_watch_event(event: &notify::Event) -> Option<WatchChange> {
    let is_write = matches!(
        event.kind,
        EventKind::Create(_)
            | EventKind::Modify(_)
            | EventKind::Remove(_)
            | EventKind::Access(AccessKind::Close(AccessMode::Write))
    );
    if !is_write {
        return None;
    }

    let mut matched_manifest = false;
    for path in &event.paths {
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            if ext.eq_ignore_ascii_case("vdf") {
                return Some(WatchChange::LibraryList);
            }
            if ext.eq_ignore_ascii_case("acf") {
                matched_manifest = true;
            }
        } else if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && (name.eq_ignore_ascii_case("steamapps") || name.eq_ignore_ascii_case("config"))
        {
            return Some(WatchChange::LibraryList);
        }
    }
    matched_manifest.then_some(WatchChange::Manifest)
}

/// Whether `event` can affect the set of locally installed Steam games or
/// Steam's library folder configuration.
#[cfg(test)]
pub(crate) fn is_relevant_watch_event(event: &notify::Event) -> bool {
    classify_watch_event(event).is_some()
}

/// Directories to watch non-recursively for `installs`:
/// - `<library>/steamapps` for every known Steam library,
/// - `<steam_dir>/config` (for `config/libraryfolders.vdf`),
/// - `<steam_dir>` itself while `steamapps` or `config` does not exist yet so
///   the first Steam install is caught and re-armed automatically.
pub(crate) fn watch_folders(installs: &[PathBuf]) -> Vec<PathBuf> {
    let mut raw = Vec::new();
    for library in scan::libraries(installs) {
        raw.push(library.join("steamapps"));
    }
    for steam_dir in installs {
        let config = steam_dir.join("config");
        let steamapps = steam_dir.join("steamapps");
        if config.is_dir() {
            raw.push(config);
        }
        if steam_dir.is_dir() && (!steamapps.is_dir() || !steam_dir.join("config").is_dir()) {
            raw.push(steam_dir.clone());
        }
    }
    let mut seen = HashSet::new();
    let mut folders: Vec<PathBuf> = raw
        .into_iter()
        .filter(|p| p.is_dir())
        .filter(|p| seen.insert(std::fs::canonicalize(p).unwrap_or_else(|_| p.clone())))
        .collect();
    folders.sort();
    folders
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::{CreateKind, DataChange, ModifyKind, RemoveKind, RenameMode};

    fn ev(kind: EventKind, paths: &[&str]) -> notify::Event {
        let mut event = notify::Event::new(kind);
        for p in paths {
            event = event.add_path(PathBuf::from(p));
        }
        event
    }

    #[test]
    fn relevant_event_filter_accepts_writes_and_close_write_and_rejects_reads() {
        let acf = "/steam/steamapps/appmanifest_400.acf";
        let upper_acf = "/steam/steamapps/APPMANIFEST_400.ACF";
        let vdf = "/steam/config/libraryfolders.vdf";
        let upper_vdf = "/steam/config/LIBRARYFOLDERS.VDF";
        let txt = "/steam/steamapps/notes.txt";

        assert_eq!(
            classify_watch_event(&ev(EventKind::Create(CreateKind::File), &[acf])),
            Some(WatchChange::Manifest)
        );
        assert_eq!(
            classify_watch_event(&ev(
                EventKind::Modify(ModifyKind::Data(DataChange::Content)),
                &[acf]
            )),
            Some(WatchChange::Manifest)
        );
        assert_eq!(
            classify_watch_event(&ev(EventKind::Remove(RemoveKind::File), &[acf])),
            Some(WatchChange::Manifest)
        );
        // Linux inotify IN_CLOSE_WRITE maps to Access(Close(Write)).
        assert_eq!(
            classify_watch_event(&ev(
                EventKind::Access(AccessKind::Close(AccessMode::Write)),
                &[acf]
            )),
            Some(WatchChange::Manifest)
        );
        assert_eq!(
            classify_watch_event(&ev(
                EventKind::Access(AccessKind::Close(AccessMode::Write)),
                &[upper_acf]
            )),
            Some(WatchChange::Manifest)
        );
        assert_eq!(
            classify_watch_event(&ev(
                EventKind::Access(AccessKind::Close(AccessMode::Write)),
                &[vdf]
            )),
            Some(WatchChange::LibraryList)
        );
        assert_eq!(
            classify_watch_event(&ev(
                EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
                &["/steam/config/tmp.tmp", upper_vdf]
            )),
            Some(WatchChange::LibraryList)
        );

        // Non-write access events are rejected.
        for rejected_kind in [
            EventKind::Access(AccessKind::Open(AccessMode::Any)),
            EventKind::Access(AccessKind::Open(AccessMode::Read)),
            EventKind::Access(AccessKind::Read),
            EventKind::Access(AccessKind::Close(AccessMode::Read)),
            EventKind::Access(AccessKind::Close(AccessMode::Any)),
            EventKind::Access(AccessKind::Any),
            EventKind::Other,
        ] {
            assert!(
                !is_relevant_watch_event(&ev(rejected_kind, &[acf])),
                "expected {rejected_kind:?} on .acf to be ignored"
            );
            assert!(
                !is_relevant_watch_event(&ev(rejected_kind, &[vdf])),
                "expected {rejected_kind:?} on .vdf to be ignored"
            );
        }

        // Unrelated file extensions are rejected even on write events.
        assert!(!is_relevant_watch_event(&ev(
            EventKind::Create(CreateKind::File),
            &[txt]
        )));
        assert!(!is_relevant_watch_event(&ev(
            EventKind::Access(AccessKind::Close(AccessMode::Write)),
            &["/steam/steamapps/downloading/400/data.bin"]
        )));

        // Creating steamapps/ or config/ under a watched Steam root triggers re-arm.
        assert_eq!(
            classify_watch_event(&ev(
                EventKind::Create(CreateKind::Folder),
                &["/steam/steamapps"]
            )),
            Some(WatchChange::LibraryList)
        );
        assert_eq!(
            classify_watch_event(&ev(
                EventKind::Create(CreateKind::Folder),
                &["/steam/config"]
            )),
            Some(WatchChange::LibraryList)
        );
    }

    #[test]
    fn watch_folders_includes_config_steamapps_and_root_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let steam = dir.path().join("Steam");
        std::fs::create_dir_all(&steam).unwrap();

        // Before steamapps/ or config/ exist, watch the Steam root directory.
        assert_eq!(
            watch_folders(std::slice::from_ref(&steam)),
            vec![steam.clone()]
        );

        // Once both steamapps/ and config/ exist, watch both and stop watching root.
        std::fs::create_dir_all(steam.join("steamapps")).unwrap();
        std::fs::create_dir_all(steam.join("config")).unwrap();
        let mut expected = vec![steam.join("config"), steam.join("steamapps")];
        expected.sort();
        assert_eq!(watch_folders(std::slice::from_ref(&steam)), expected);

        // Adding a second library in config/libraryfolders.vdf adds its steamapps/.
        let second = dir.path().join("SecondLib");
        std::fs::create_dir_all(second.join("steamapps")).unwrap();
        let escaped = |p: &std::path::Path| p.to_string_lossy().replace('\\', "\\\\");
        std::fs::write(
            steam.join("config/libraryfolders.vdf"),
            format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} }}",
                escaped(&steam),
                escaped(&second)
            ),
        )
        .unwrap();
        let mut expected = vec![
            steam.join("config"),
            steam.join("steamapps"),
            second.join("steamapps"),
        ];
        expected.sort();
        assert_eq!(watch_folders(std::slice::from_ref(&steam)), expected);
    }
}

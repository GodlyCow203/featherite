//! Keeps decompiled text on disk, up to a total size.

use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{classes::Family, hash};

pub struct Cache {
    folder: PathBuf,
    limit: u64,
}

impl Cache {
    pub fn new(folder: PathBuf, limit: u64) -> Self {
        Self { folder, limit }
    }

    /// Changes whenever the library on disk does. `None` if a file is gone.
    pub fn key(&self, family: &Family, tool: &str) -> Option<String> {
        let mut text = format!("{tool}\n{}\n", family.top);
        for path in &family.origins {
            let meta = fs::metadata(path).ok()?;
            let time = meta.modified().ok()?.duration_since(UNIX_EPOCH).unwrap_or_default();
            text += &format!("{path:?} {} {}\n", meta.len(), time.as_nanos());
        }
        Some(hash::hex(text.as_bytes()))
    }

    fn file(&self, key: &str) -> PathBuf {
        self.folder.join(format!("{key}.java"))
    }

    pub fn get(&self, key: &str) -> Option<String> {
        let path = self.file(key);
        let text = fs::read_to_string(&path).ok()?;
        // Files that are still in use are the last ones to be removed.
        if let Ok(file) = File::options().append(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(text)
    }

    /// A full disk or a read-only folder only costs time later on, so errors
    /// are ignored.
    pub fn put(&self, key: &str, text: &str) {
        if text.len() as u64 > self.limit || fs::create_dir_all(&self.folder).is_err() {
            return;
        }
        let part = self.folder.join(format!("{key}.{}.part", std::process::id()));
        if fs::write(&part, text).and_then(|()| fs::rename(&part, self.file(key))).is_err() {
            let _ = fs::remove_file(&part);
        }
        self.shrink(&self.file(key));
    }

    fn shrink(&self, newest: &Path) {
        let Ok(entries) = fs::read_dir(&self.folder) else { return };
        let mut files: Vec<_> = entries
            .flatten()
            .filter_map(|e| {
                let meta = e.metadata().ok().filter(fs::Metadata::is_file)?;
                Some((meta.modified().ok()?, meta.len(), e.path()))
            })
            .filter(|(_, _, path)| path != newest)
            .collect();
        let own = fs::metadata(newest).map_or(0, |m| m.len());
        let mut total = own + files.iter().map(|f| f.1).sum::<u64>();
        files.sort_unstable();
        for (_, size, path) in files {
            if total <= self.limit {
                break;
            }
            if fs::remove_file(path).is_ok() {
                total -= size;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::Folder;
    use std::time::Duration;

    fn family(path: &Path) -> Family {
        Family { top: "a/B".into(), files: Vec::new(), origins: vec![path.to_owned()] }
    }

    #[test]
    fn a_changed_library_has_a_new_key() {
        let folder = Folder::new("cache").unwrap();
        let cache = Cache::new(folder.path().join("c"), 100);
        let jar = folder.path().join("a.jar");
        fs::write(&jar, "one").unwrap();
        let first = cache.key(&family(&jar), "1").unwrap();
        assert_eq!(cache.key(&family(&jar), "1").unwrap(), first);
        assert_ne!(cache.key(&family(&jar), "2").unwrap(), first);
        let later = SystemTime::now() + Duration::from_secs(5);
        File::options().append(true).open(&jar).unwrap().set_modified(later).unwrap();
        assert_ne!(cache.key(&family(&jar), "1").unwrap(), first);
        fs::remove_file(&jar).unwrap();
        assert_eq!(cache.key(&family(&jar), "1"), None);
    }

    #[test]
    fn the_oldest_files_go_first() {
        let folder = Folder::new("cache").unwrap();
        let cache = Cache::new(folder.path().join("c"), 10);
        let age = |key: &str, seconds| {
            let file = File::options().append(true).open(cache.file(key)).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(seconds)).unwrap();
        };
        cache.put("a", "aaaa");
        cache.put("b", "bbbb");
        age("a", 200);
        age("b", 100);
        assert_eq!(cache.get("a").unwrap(), "aaaa");
        cache.put("c", "cccc");
        assert_eq!(cache.get("b"), None);
        assert!(cache.get("a").is_some() && cache.get("c").is_some());
        cache.put("big", "more than ten bytes");
        assert_eq!(cache.get("big"), None);
    }
}

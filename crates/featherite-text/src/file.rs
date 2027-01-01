use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use crate::Buffer;

impl Buffer {
    /// Fails for files that are not UTF-8 instead of damaging them on save.
    pub fn open(path: &Path) -> io::Result<Self> {
        Ok(Self::new(&fs::read_to_string(path)?))
    }

    /// Writes to a temporary file first and then swaps it in, so a crash or
    /// a full disk can't leave a half-written source file behind.
    pub fn save(&mut self, path: &Path) -> io::Result<()> {
        // Resolve links, or the rename would replace the link itself.
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let name = target
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a file path"))?;
        let tmp = target.with_file_name(format!(
            ".{}.{}.featherite-tmp",
            name.to_string_lossy(),
            std::process::id()
        ));
        let result = self.write_then_rename(&tmp, &target);
        if result.is_err() {
            let _ = fs::remove_file(&tmp);
        } else {
            self.mark_saved();
        }
        result
    }

    fn write_then_rename(&self, tmp: &Path, target: &Path) -> io::Result<()> {
        let mut file = fs::File::create(tmp)?;
        file.write_all(self.to_disk_string().as_bytes())?;
        if let Ok(meta) = fs::metadata(target) {
            file.set_permissions(meta.permissions())?;
        }
        file.sync_all()?;
        fs::rename(tmp, target)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("featherite-{name}-{}", std::process::id()));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn save_replaces_content_and_leaves_no_temp_file() {
        let d = dir("save");
        let path = d.join("A.java");
        fs::write(&path, "a\r\n").unwrap();
        let mut b = Buffer::open(&path).unwrap();
        b.replace(1..1, "b");
        b.save(&path).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "ab\r\n");
        assert!(!b.is_modified());
        assert_eq!(fs::read_dir(&d).unwrap().count(), 1);
        fs::remove_dir_all(d).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn save_keeps_links_and_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let d = dir("link");
        let (real, link) = (d.join("real.sh"), d.join("link.sh"));
        fs::write(&real, "x").unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o750)).unwrap();
        symlink(&real, &link).unwrap();
        let mut b = Buffer::open(&link).unwrap();
        b.replace(0..1, "y");
        b.save(&link).unwrap();
        assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(fs::read_to_string(&real).unwrap(), "y");
        assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o750);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn binary_files_are_refused() {
        let d = dir("binary");
        let path = d.join("x.class");
        fs::write(&path, [0xca, 0xfe, 0xba, 0xbe]).unwrap();
        assert!(Buffer::open(&path).is_err());
        fs::remove_dir_all(d).unwrap();
    }
}

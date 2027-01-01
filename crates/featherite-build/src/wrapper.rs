//! The official Gradle wrapper. New projects get it, and projects without one
//! are built with a copy outside of them, so nobody has to install Gradle.

use std::{
    env, fs,
    hash::{DefaultHasher, Hash, Hasher},
    io,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
};

const PROPERTIES: &str = "gradle/wrapper/gradle-wrapper.properties";

/// Adds the wrapper to a project.
pub fn add(folder: &Path) -> io::Result<()> {
    write(&folder.join(PROPERTIES), include_bytes!("../assets/gradle-wrapper/gradle-wrapper.properties"))?;
    add_programs(folder)
}

fn add_programs(folder: &Path) -> io::Result<()> {
    let jar = include_bytes!("../assets/gradle-wrapper/gradle-wrapper.jar");
    write(&folder.join("gradle/wrapper/gradle-wrapper.jar"), jar)?;
    write(&folder.join("gradlew.bat"), include_bytes!("../assets/gradle-wrapper/gradlew.bat"))?;
    write(&folder.join("gradlew"), include_bytes!("../assets/gradle-wrapper/gradlew"))
}

/// Several Gradle runs can start at once, so a file is never half written.
fn write(path: &Path, content: &[u8]) -> io::Result<()> {
    if fs::read(path).is_ok_and(|old| old == content) {
        return Ok(());
    }
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let new = folder.join(format!(".new-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
    fs::write(&new, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = if path.extension().is_none() { 0o755 } else { 0o644 };
        fs::set_permissions(&new, fs::Permissions::from_mode(mode))?;
    }
    fs::rename(new, path)?;
    Ok(())
}

/// A wrapper for a project that has none, in Featherite's own folder. It
/// starts the version that the project names.
pub(crate) fn outside(root: &Path) -> io::Result<PathBuf> {
    if cfg!(test) {
        return outside_in(&env::temp_dir().join("featherite-wrapper-tests"), root);
    }
    let cache = env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let cache = cache.or_else(|| Some(env::home_dir()?.join(".cache")));
    let cache = cache.ok_or_else(|| io::Error::other("no home folder"))?;
    outside_in(&cache.join("featherite/gradle"), root)
}

fn outside_in(cache: &Path, root: &Path) -> io::Result<PathBuf> {
    let mut hash = DefaultHasher::new();
    root.hash(&mut hash);
    let folder = cache.join(format!("{:016x}", hash.finish()));
    match fs::read(root.join(PROPERTIES)) {
        Ok(own) => {
            write(&folder.join(PROPERTIES), &own)?;
            add_programs(&folder)?;
        }
        Err(_) => add(&folder)?,
    }
    Ok(folder.join(if cfg!(windows) { "gradlew.bat" } else { "gradlew" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_version_of_the_project_is_kept() {
        let temp = crate::temp::Folder::new("wrapper").unwrap();
        let root = temp.path().join("project");
        fs::create_dir_all(root.join("gradle/wrapper")).unwrap();
        fs::write(root.join(PROPERTIES), "distributionUrl=x").unwrap();
        let cache = temp.path().join("cache");
        let script = outside_in(&cache, &root).unwrap();
        let folder = script.parent().unwrap();
        assert_eq!(fs::read_to_string(folder.join(PROPERTIES)).unwrap(), "distributionUrl=x");
        assert!(folder.join("gradle/wrapper/gradle-wrapper.jar").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&script).unwrap().permissions().mode() & 0o111, 0o111);
        }
        assert!(!root.join("gradlew").exists(), "nothing is added to the project");
        // A changed version is noticed, and another project has its own.
        fs::write(root.join(PROPERTIES), "distributionUrl=y").unwrap();
        outside_in(&cache, &root).unwrap();
        assert_eq!(fs::read_to_string(folder.join(PROPERTIES)).unwrap(), "distributionUrl=y");
        let other = outside_in(&cache, &temp.path().join("other")).unwrap();
        assert_ne!(other, script);
        let properties = fs::read_to_string(other.parent().unwrap().join(PROPERTIES)).unwrap();
        assert!(properties.contains("gradle-9"), "{properties}");
    }
}

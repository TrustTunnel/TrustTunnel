use std::fs;
use std::io::{self, Write};
use std::path::Path;
use tempfile::NamedTempFile;
use trusttunnel::utils::open_locked_file;

pub fn write_secret_file(path: &Path, contents: &str) -> io::Result<()> {
    let existing = if existing_regular_file(path)?.is_some() {
        Some(open_locked_file(path, true)?)
    } else {
        None
    };
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    // NamedTempFile creates a new inode with mode 0600, even when replacing a public file.
    let mut staged = NamedTempFile::new_in(dir)?;
    #[cfg(unix)]
    if let Some(file) = &existing {
        use std::os::unix::fs::MetadataExt;
        if file.metadata()?.uid() != staged.as_file().metadata()?.uid() {
            return Err(io::Error::other(format!(
                "Refusing to change owner of '{}'",
                path.display()
            )));
        }
    }
    staged.write_all(contents.as_bytes())?;
    staged.as_file().sync_all()?;
    if existing.is_some() {
        staged.persist(path)?;
    } else {
        staged.persist_noclobber(path)?;
    }
    Ok(())
}

pub fn existing_regular_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(_) => Err(io::Error::other(format!(
            "Refusing to replace non-regular file '{}'",
            path.display()
        ))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, PermissionsExt};

    #[test]
    fn new_and_replaced_secrets_are_private() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("users.toml");
        write_secret_file(&path, "original").unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let old = fs::File::open(&path).unwrap();

        write_secret_file(&path, "new").unwrap();
        assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(io::read_to_string(old).unwrap(), "original");
    }

    #[test]
    fn refuses_symlinks_without_touching_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("managed");
        let link = dir.path().join("key.pem");
        symlink(&target, &link).unwrap();
        assert!(write_secret_file(&link, "private").is_err());
        assert!(!target.exists());
        fs::write(&target, "original").unwrap();
        assert!(write_secret_file(&link, "private").is_err());
        assert!(link.is_symlink());
        assert_eq!(fs::read_to_string(target).unwrap(), "original");
    }

    #[test]
    fn write_failure_leaves_existing_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rules.toml");
        fs::write(&path, "original").unwrap();
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();
        let can_create = NamedTempFile::new_in(dir.path()).is_ok();
        let result = write_secret_file(&path, "new");
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
        if can_create {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        }
    }
}

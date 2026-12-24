use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use std::fs::File;
use std::io;
use std::io::{BufReader, ErrorKind, Read};

pub fn hex_dump(buf: &[u8]) -> String {
    buf.iter()
        .fold(String::with_capacity(2 * buf.len()), |str, b| {
            str + format!("{:02x}", b).as_str()
        })
}

pub fn hex_dump_uppercase(buf: &[u8]) -> String {
    buf.iter()
        .fold(String::with_capacity(2 * buf.len()), |str, b| {
            str + format!("{:02X}", b).as_str()
        })
}

/// Can hold either of the options
pub enum Either<L, R> {
    Left(L),
    Right(R),
}

impl<L, R> Either<L, R> {
    pub fn with_left(l: L) -> Self {
        Self::Left(l)
    }

    pub fn with_right(r: R) -> Self {
        Self::Right(r)
    }

    /// Apply the function to the object in case it contains the [`Self::Left`] option.
    /// Otherwise, do nothing.
    pub fn map_left<F, T>(self, f: F) -> Either<T, R>
    where
        F: FnOnce(L) -> T,
    {
        match self {
            Self::Left(x) => Either::<T, R>::Left(f(x)),
            Self::Right(x) => Either::<T, R>::Right(x),
        }
    }

    /// Apply the function to the object in case it contains the [`Self::Right`] option.
    /// Otherwise, do nothing.
    pub fn map_right<F, T>(self, f: F) -> Either<L, T>
    where
        F: FnOnce(R) -> T,
    {
        match self {
            Self::Left(x) => Either::<L, T>::Left(x),
            Self::Right(x) => Either::<L, T>::Right(f(x)),
        }
    }

    /// Apply the functions to the object accordingly to a contained option.
    pub fn map<FL, FR, T>(self, left: FL, right: FR) -> T
    where
        FL: FnOnce(L) -> T,
        FR: FnOnce(R) -> T,
    {
        match self {
            Self::Left(x) => left(x),
            Self::Right(x) => right(x),
        }
    }
}

pub fn load_certs(filename: &str) -> io::Result<Vec<CertificateDer<'static>>> {
    let mut reader = BufReader::new(File::open(filename)?);
    let mut pem_data = String::new();
    reader.read_to_string(&mut pem_data).map_err(|e| {
        io::Error::new(
            ErrorKind::InvalidInput,
            format!("Failed to read file: {}", e),
        )
    })?;

    CertificateDer::pem_slice_iter(pem_data.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| io::Error::new(ErrorKind::InvalidInput, format!("Invalid cert: {}", e)))
        .map(|certs| certs.into_iter().map(|c| c.into_owned()).collect())
}

#[cfg(unix)]
fn permission_warning(file: &File, path: &str) -> Option<String> {
    use std::os::unix::fs::PermissionsExt;

    let mode = match file.metadata() {
        Ok(meta) => meta.permissions().mode() & 0o777,
        Err(e) => return Some(format!("could not check permissions on '{path}': {e}")),
    };
    (mode & 0o066 != 0).then(|| format!(
        "insecure permissions {mode:04o} on '{path}': group or other users have read or write access. \
         Recommended permissions: 0600."
    ))
}

/// Keep warnings on stderr so they never become part of an exported client config.
pub fn warn_if_insecure_permissions(file: &File, path: &str) {
    #[cfg(unix)]
    if let Some(message) = permission_warning(file, path) {
        eprintln!("Warning: {message}");
    }
    #[cfg(not(unix))]
    let _ = (file, path);
}

pub fn read_secret_file(path: &str) -> io::Result<String> {
    let file = File::open(path)?;
    warn_if_insecure_permissions(&file, path);
    io::read_to_string(file)
}

/// Lock the file currently at `path`, retrying if the wizard replaced it while we waited.
pub fn open_locked_file(path: &std::path::Path, write: bool) -> io::Result<File> {
    loop {
        let file = File::options().read(true).write(write).open(path)?;
        if write {
            file.lock()?;
        } else {
            file.lock_shared()?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;

            let locked = file.metadata()?;
            let current = path.metadata()?;
            if (locked.dev(), locked.ino()) != (current.dev(), current.ino()) {
                continue;
            }
        }
        return Ok(file);
    }
}

pub fn load_private_key(filename: &str) -> io::Result<PrivateKeyDer<'static>> {
    parse_private_key(&std::fs::read_to_string(filename)?)
}

pub(crate) fn parse_private_key(pem_data: &str) -> io::Result<PrivateKeyDer<'static>> {
    PrivateKeyDer::from_pem_slice(pem_data.as_bytes())
        .map_err(|e| io::Error::new(ErrorKind::InvalidInput, format!("Invalid key: {}", e)))
        .map(|key| key.clone_key())
}

pub trait IterJoin {
    type Output;

    /// Like [`Iterator::fold`] but drops the trailing separator
    fn join(self, sep: impl AsRef<str>) -> Self::Output;
}

impl<I, T> IterJoin for I
where
    I: Iterator<Item = T>,
    T: AsRef<str>,
{
    type Output = String;

    fn join(self, sep: impl AsRef<str>) -> Self::Output {
        let mut ret = self.fold(String::new(), |acc, x| acc + x.as_ref() + sep.as_ref());
        if ret.len() > sep.as_ref().len() {
            ret.replace_range((ret.len() - sep.as_ref().len()).., "");
        }

        ret
    }
}

pub trait ToTomlComment {
    /// Prepend each line of string with "# " turning
    /// the whole string it into TOML comment.
    fn to_toml_comment(&self) -> String;
}

impl ToTomlComment for &str {
    fn to_toml_comment(&self) -> String {
        self.lines().map(|x| format!("# {x}")).join("\n")
    }
}

impl ToTomlComment for String {
    fn to_toml_comment(&self) -> String {
        self.as_str().to_toml_comment()
    }
}

#[cfg(test)]
pub(crate) fn make_test_cert_key_file() -> tempfile::NamedTempFile {
    use std::io::Write;

    let mut file = tempfile::NamedTempFile::new().unwrap();
    file.write_all(
        b"-----BEGIN CERTIFICATE-----\nAA==\n-----END CERTIFICATE-----\n\
          -----BEGIN PRIVATE KEY-----\nAA==\n-----END PRIVATE KEY-----\n",
    )
    .unwrap();
    file.flush().unwrap();
    file
}

#[cfg(test)]
mod tests {
    use crate::utils::IterJoin;

    #[cfg(unix)]
    #[test]
    fn permission_warnings_use_the_open_file_and_never_change_it() {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;

        let file = tempfile::tempfile().unwrap();
        for mode in [0o400, 0o600, 0o640, 0o620, 0o604, 0o602, 0o644, 0o666] {
            file.set_permissions(Permissions::from_mode(mode)).unwrap();
            let warning = super::permission_warning(&file, "custom.pem");
            if mode == 0o400 || mode == 0o600 {
                assert!(warning.is_none());
            } else {
                let warning = warning.unwrap();
                assert!(warning.contains("custom.pem"));
                assert!(warning.contains(&format!("{mode:04o}")));
                assert!(warning.contains("0600"));
            }
            assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, mode);
        }
    }

    #[cfg(unix)]
    #[test]
    fn waiting_writer_locks_replacement_not_stale_inode() {
        use std::fs::{self, File};
        use std::io::Write;
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rules.toml");
        let old = File::create(&path).unwrap();
        old.lock().unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = mpsc::channel();
            let path = &path;
            let writer = scope.spawn(move || {
                tx.send(()).unwrap();
                let mut file = super::open_locked_file(path, true).unwrap();
                file.write_all(b"updated").unwrap();
                tx.send(()).unwrap();
            });
            rx.recv().unwrap();
            let premature = rx.recv_timeout(Duration::from_millis(100));
            tempfile::NamedTempFile::new_in(dir.path())
                .unwrap()
                .persist(path)
                .unwrap();
            drop(old);
            assert!(matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)));
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
            writer.join().unwrap();
            assert_eq!(fs::read(path).unwrap(), b"updated");
        });
    }

    #[test]
    fn iter_join() {
        assert_eq!("a.b.c", ["a", "b", "c"].iter().join("."));
        assert_eq!("a", std::iter::once("a").join("x"));
        assert_eq!("", std::iter::empty::<&str>().join("x"));
    }
}

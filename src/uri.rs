use std::{ops::Deref, str::FromStr};

use serde::{de::Error, Deserialize, Serialize};

const SCHEME_FILE: &fluent_uri::component::Scheme =
    fluent_uri::component::Scheme::new("file").unwrap();

/// Newtype struct around `fluent_uri::Uri<String>` with serialization implementations that use `as_str()` and 'from_str()' respectively.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Uri(fluent_uri::Uri<String>);

impl Uri {
    pub fn from_file_path<P: AsRef<std::path::Path>>(path: P) -> Result<Self, ()> {
        use fluent_uri::{
            encoding::{encoder, EString},
            Uri,
        };
        use std::path::{Component, Prefix};

        let path = path.as_ref();

        if !path.is_absolute() {
            return Err(());
        }

        let mut escaped_path = EString::new();
        let mut components = path.components();
        let mut host = None;

        match components.next() {
            Some(Component::Prefix(prefix)) => match prefix.kind() {
                Prefix::Disk(disk) | Prefix::VerbatimDisk(disk) => {
                    escaped_path.push('/');
                    escaped_path.push(disk as char);
                    escaped_path.push(':');
                }
                Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                    let server = {
                        // FIXME: Let `fluent-uri do this`
                        // Host must be encoded in punycode if there are any non-ascii codepoints.
                        let server = idna::domain_to_ascii_cow(
                            server.as_encoded_bytes(),
                            idna::AsciiDenyList::URL,
                        )
                        .map_err(|_| ())?;

                        let mut domain = EString::new();
                        domain.encode::<encoder::RegName>(server.as_bytes());
                        domain
                    };
                    host = Some(server);

                    escaped_path.push('/');
                    escaped_path.encode::<encoder::Path>(share.as_encoded_bytes());
                }
                _ => return Err(()),
            },
            Some(Component::RootDir) => {
                if cfg!(windows) {
                    return Err(());
                }
            }
            _ => return Err(()),
        }

        for component in components {
            if component == Component::RootDir {
                continue;
            }

            escaped_path.push('/');
            escaped_path.encode::<encoder::Path>(component.as_os_str().as_encoded_bytes());
        }

        let uri = if let Some(host) = host {
            Uri::builder()
                .scheme(&SCHEME_FILE)
                .authority_with(|b| b.host(host.as_estr()))
                .path(escaped_path.as_estr())
                .build()
        } else {
            Uri::builder()
                .scheme(&SCHEME_FILE)
                .path(escaped_path.as_estr())
                .build()
        };

        uri.map(Self).map_err(|_| ())
    }

    pub fn to_file_path(&self) -> Result<std::path::PathBuf, ()> {
        use fluent_uri::component::Host;

        let mut segments = self.path().segments_if_absolute().ok_or(())?;
        let host = match self.authority().map(|authority| authority.host_parsed()) {
            Some(host) if cfg!(windows) && self.scheme() == SCHEME_FILE => Some(host),
            Some(Host::RegName(name)) if name.decode().as_bytes() == b"localhost" => None,
            None => None,
            _ => return Err(()),
        };

        let mut string = match host {
            Some(host)
                if cfg!(target_os = "windows")
                    && !matches!(host, Host::RegName(name) if name.is_empty()) =>
            {
                let mut unc_prefix = String::from(r"\\");

                match host {
                    Host::Ipv4(addr) => unc_prefix.push_str(addr.to_string().as_str()),
                    Host::Ipv6(addr) => unc_prefix.push_str(addr.to_string().as_str()),
                    Host::RegName(estr) => unc_prefix
                        .push_str(std::str::from_utf8(estr.decode().as_bytes()).map_err(|_| ())?),
                    _ => return Err(()),
                }

                unc_prefix
            }
            _ => {
                if matches!(host, Some(Host::RegName(name)) if !name.is_empty()) {
                    return Err(());
                }

                if cfg!(target_os = "windows") {
                    let first = segments.next().ok_or(())?.decode();
                    let first = first.as_bytes();

                    if !(first.len() == 2 && first[0].is_ascii_alphabetic() && first[1] == b':') {
                        return Err(());
                    }

                    let mut prefix = String::with_capacity(2);
                    prefix.push(first[0] as char);
                    prefix.push(':');
                    prefix
                } else if cfg!(target_os = "redox") {
                    "file:".to_owned()
                } else {
                    String::new()
                }
            }
        };

        for segment in segments {
            string.push(std::path::MAIN_SEPARATOR);
            string.push_str(std::str::from_utf8(segment.decode().as_bytes()).map_err(|_| ())?);
        }

        let path = std::path::PathBuf::from(string);
        debug_assert!(
            path.is_absolute(),
            "to_file_path() failed to produce an absolute Path"
        );

        Ok(path)
    }
}

impl Serialize for Uri {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        self.as_str().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Uri {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let string = String::deserialize(deserializer)?;
        fluent_uri::Uri::<String>::from_str(&string)
            .map(Uri)
            .map_err(|error| Error::custom(error.to_string()))
    }
}

impl Ord for Uri {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl PartialOrd for Uri {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl FromStr for Uri {
    type Err = fluent_uri::error::ParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        fluent_uri::Uri::from_str(s).map(Self)
    }
}

impl Deref for Uri {
    type Target = fluent_uri::Uri<String>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

// Tests copied from https://github.com/servo/rust-url/blob/adb866009ea37c4c938a204323db883e0be31582/url/tests/unit.rs
#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    #[cfg(any(unix, windows, target_os = "redox", target_os = "wasi"))]
    macro_rules! assert_from_file_path {
        ($path: expr) => {
            assert_from_file_path!($path, $path)
        };
        ($path: expr, $url_path: expr) => {{
            let url = Uri::from_file_path(Path::new($path)).unwrap();
            assert_eq!(url.authority().map(|authority| authority.host()), None);
            assert_eq!(url.path(), $url_path);
            assert_eq!(url.to_file_path(), Ok(PathBuf::from($path)));
        }};
    }

    #[test]
    #[cfg(any(unix, windows))]
    fn new_file_paths() {
        if cfg!(unix) {
            assert_eq!(Uri::from_file_path(Path::new("relative")), Err(()));
            assert_eq!(Uri::from_file_path(Path::new("../relative")), Err(()));
        }
        if cfg!(windows) {
            assert_eq!(Uri::from_file_path(Path::new("relative")), Err(()));
            assert_eq!(Uri::from_file_path(Path::new(r"..\relative")), Err(()));
            assert_eq!(Uri::from_file_path(Path::new(r"\drive-relative")), Err(()));
            assert_eq!(Uri::from_file_path(Path::new(r"\\ucn\")), Err(()));
        }

        if cfg!(unix) {
            assert_from_file_path!("/");
            assert_from_file_path!("/foo/bar");
            assert_from_file_path!("/foo/ba\0r", "/foo/ba%00r");
            assert_from_file_path!("/foo/ba%00r", "/foo/ba%2500r");
            assert_from_file_path!("/foo/ba\\r", "/foo/ba%5Cr");
            assert_from_file_path!("/foo/bar bar", "/foo/bar%20bar");
        }
    }

    #[test]
    #[cfg(all(unix))]
    fn new_path_bad_utf8() {
        use std::ffi::OsStr;
        use std::os::unix::prelude::*;

        let url = Uri::from_file_path(Path::new(OsStr::from_bytes(b"/foo/ba\x80r"))).unwrap();
        let os_str = OsStr::from_bytes(b"/foo/ba\x80r");
        assert_eq!(url.to_file_path(), Ok(PathBuf::from(os_str)));
    }

    #[test]
    #[cfg(all(windows))]
    fn new_path_windows_fun() {
        assert_from_file_path!(r"C:\foo\bar", "/C:/foo/bar");
        assert_from_file_path!(r"C:\foo\bar bar", "/C:/foo/bar%20bar");
        assert_from_file_path!("C:\\foo\\ba\0r", "/C:/foo/ba%00r");

        // Invalid UTF-8
        assert!(Uri::from_str("file:///C:/foo/ba%80r")
            .unwrap()
            .to_file_path()
            .is_err());

        // test windows canonicalized path
        let path = PathBuf::from(r"\\?\C:\foo\bar");
        assert!(Uri::from_file_path(path).is_ok());

        // Percent-encoded drive letter
        let url = Uri::from_str("file:///C%3A/foo/bar").unwrap();
        assert_eq!(url.to_file_path(), Ok(PathBuf::from(r"C:\foo\bar")));
    }

    #[test]
    #[cfg(windows)]
    fn test_windows_unc_path() {
        use std::net::Ipv4Addr;

        let url = Uri::from_file_path(Path::new(r"\\host\share\path\file.txt")).unwrap();
        assert_eq!(url.as_str(), "file://host/share/path/file.txt");

        let url = Uri::from_file_path(Path::new(r"\\höst\share\path\file.txt")).unwrap();
        assert_eq!(url.as_str(), "file://xn--hst-sna/share/path/file.txt");

        let url = Uri::from_file_path(Path::new(r"\\192.168.0.1\share\path\file.txt")).unwrap();
        assert!(matches!(
            url.authority().map(|authority| authority.host_parsed()),
            Some(fluent_uri::component::Host::Ipv4(addr)) if addr == Ipv4Addr::new(192, 168, 0, 1)
        ));

        let path = url.to_file_path().unwrap();
        assert_eq!(path.to_str(), Some(r"\\192.168.0.1\share\path\file.txt"));

        // Another way to write these:
        let url = Uri::from_file_path(Path::new(r"\\?\UNC\host\share\path\file.txt")).unwrap();
        assert_eq!(url.as_str(), "file://host/share/path/file.txt");

        // Paths starting with "\\.\" (Local Device Paths) are intentionally not supported.
        let url = Uri::from_file_path(Path::new(r"\\.\some\path\file.txt"));
        assert!(url.is_err());
    }

    /// https://github.com/servo/rust-url/issues/505
    #[test]
    #[cfg(all(windows))]
    fn test_url_from_file_path() {
        use std::path::PathBuf;

        let p = PathBuf::from("c:///");
        let u = Uri::from_file_path(p).unwrap();
        let path = u.to_file_path().unwrap();
        assert_eq!("C:\\", path.to_str().unwrap());
    }

    /// https://github.com/servo/rust-url/issues/505
    #[cfg(any(unix, target_os = "redox", target_os = "wasi"))]
    #[cfg(not(windows))]
    #[test]
    fn test_url_from_file_path() {
        use std::path::PathBuf;

        let p = PathBuf::from("/c:/");
        let u = Uri::from_file_path(p).unwrap();
        let path = u.to_file_path().unwrap();
        assert_eq!("/c:/", path.to_str().unwrap());
    }
}

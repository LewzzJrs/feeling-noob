use serde::{Deserialize, Serialize};

pub const CHECK_INTERVAL_SECONDS: u64 = 24 * 60 * 60;
pub const MAX_PACKAGE_BYTES: u64 = 500 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(u32, u32, u32);

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| {
            part.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| part.parse().ok())
                .flatten()
        });
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateInfo {
    pub version: String,
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

impl UpdateInfo {
    pub fn read(bytes: &[u8]) -> Result<Self, String> {
        let text = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let info: Self = serde_json::from_slice(text)
            .map_err(|_| "the update information cannot be read".to_owned())?;
        let plain_name = info
            .file
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        let valid = Version::parse(&info.version).is_some()
            && plain_name
            && info.file.len() > 4
            && info.file.ends_with(".zip")
            && !info.file.starts_with(['.', '-'])
            && (1..=MAX_PACKAGE_BYTES).contains(&info.size)
            && is_sha256(&info.sha256);
        if valid {
            Ok(info)
        } else {
            Err("the update information is not valid".to_owned())
        }
    }

    pub fn is_newer_than(&self, current: &str) -> bool {
        match (Version::parse(&self.version), Version::parse(current)) {
            (Some(new), Some(current)) => new > current,
            _ => false,
        }
    }
}

pub fn is_sha256(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn check_is_due(last: u64, now: u64) -> bool {
    last > now || now - last >= CHECK_INTERVAL_SECONDS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(version: &str, file: &str, size: u64, sha256: &str) -> Result<UpdateInfo, String> {
        let text = format!(
            r#"{{"version":"{version}","file":"{file}","size":{size},"sha256":"{sha256}","later":1}}"#
        );
        UpdateInfo::read(text.as_bytes())
    }

    #[test]
    fn versions_compare_as_numbers() {
        let v = |text| Version::parse(text).unwrap();
        assert!(v("0.10.0") > v("0.9.9"));
        assert!(v("1.0.0") > v("0.99.99"));
        for bad in [
            "", "1", "1.2", "1.2.3.4", "1.2.x", "v1.2.3", "1.+2.3", "1..3",
        ] {
            assert_eq!(Version::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn only_a_higher_version_is_an_update() {
        let hash = "a".repeat(64);
        let new = info("0.2.0", "app-0.2.0.zip", 10, &hash).unwrap();
        assert!(new.is_newer_than("0.1.9"));
        assert!(!new.is_newer_than("0.2.0"));
        assert!(!new.is_newer_than("0.3.0"));
        assert!(!new.is_newer_than("unknown"));
    }

    #[test]
    fn unsafe_update_information_is_refused() {
        let hash = "0".repeat(64);
        assert!(info("0.2.0", "a.zip", 1, &hash).is_ok());
        for file in [
            "../a.zip",
            "a/b.zip",
            "a\\\\b.zip",
            "a.exe",
            "-o.zip",
            ".zip",
            "a b.zip",
        ] {
            assert!(info("0.2.0", file, 1, &hash).is_err(), "{file}");
        }
        assert!(info("two", "a.zip", 1, &hash).is_err());
        assert!(info("0.2.0", "a.zip", 0, &hash).is_err());
        assert!(info("0.2.0", "a.zip", MAX_PACKAGE_BYTES + 1, &hash).is_err());
        assert!(info("0.2.0", "a.zip", 1, "abc").is_err());
        assert!(UpdateInfo::read(b"<html>").is_err());
    }

    #[test]
    fn a_byte_order_mark_is_accepted() {
        let info = info("0.2.0", "a.zip", 1, &"0".repeat(64)).unwrap();
        let mut bytes = b"\xef\xbb\xbf".to_vec();
        bytes.extend(serde_json::to_vec(&info).unwrap());
        assert_eq!(UpdateInfo::read(&bytes), Ok(info));
    }

    #[test]
    fn checks_run_once_a_day() {
        assert!(check_is_due(0, CHECK_INTERVAL_SECONDS));
        assert!(!check_is_due(1000, 1000 + CHECK_INTERVAL_SECONDS - 1));
        assert!(check_is_due(1000, 1000 + CHECK_INTERVAL_SECONDS));
        assert!(check_is_due(2000, 1000));
    }
}

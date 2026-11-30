//! Qt detection through `qmake -query` (taken over from the template project).

use std::collections::HashMap;
use std::env;
use std::path::PathBuf;

use crate::error::Error;
use crate::util::{exe, probe, which};

/// Minimum Qt version (spec §14.4: Qt 6.12 LTS).
pub(crate) const MIN_QT: (u32, u32) = (6, 12);

pub(crate) struct Qt {
    pub(crate) qmake: PathBuf,
    pub(crate) version: String,
    query: HashMap<String, String>,
}

impl Qt {
    pub(crate) fn get(&self, key: &str) -> Option<PathBuf> {
        self.query.get(key).filter(|v| !v.is_empty()).map(PathBuf::from)
    }

    /// A deployment tool shipped with Qt (host tools first), else from `PATH`.
    pub(crate) fn tool(&self, names: &[&str]) -> Option<PathBuf> {
        let dirs = ["QT_HOST_BINS", "QT_INSTALL_BINS", "QT_HOST_LIBEXECS", "QT_INSTALL_LIBEXECS"];
        for d in dirs.iter().filter_map(|k| self.get(k)) {
            for n in names {
                let p = d.join(exe(n));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
        names.iter().find_map(|n| which(n))
    }

    pub(crate) fn version_tuple(&self) -> (u32, u32) {
        let mut it = self.version.split('.').map(|s| s.parse().unwrap_or(0));
        (it.next().unwrap_or(0), it.next().unwrap_or(0))
    }
}

fn parse_query(s: &str) -> HashMap<String, String> {
    s.lines().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect()
}

/// The Qt 6 selected by `QMAKE`, else the first `qmake6` / `qmake` in `PATH` that is Qt 6.
pub(crate) fn find() -> Result<Qt, Error> {
    let candidates: Vec<PathBuf> = match env::var_os("QMAKE") {
        Some(q) => vec![PathBuf::from(q)],
        None => ["qmake6", "qmake"].iter().filter_map(|n| which(n)).collect(),
    };
    for qmake in candidates {
        let Some(out) = probe(&qmake, &["-query"]) else { continue };
        let query = parse_query(&out);
        let version = query.get("QT_VERSION").cloned().unwrap_or_default();
        if version.starts_with("6.") {
            return Ok(Qt { qmake, version, query });
        }
    }
    Err(Error::QtNotFound { min: MIN_QT })
}

/// Like [`find`], but also requires at least [`MIN_QT`].
pub(crate) fn require() -> Result<Qt, Error> {
    let qt = find()?;
    if qt.version_tuple() < MIN_QT {
        return Err(Error::QtTooOld { found: qt.version.clone(), qmake: qt.qmake.display().to_string(), min: MIN_QT });
    }
    Ok(qt)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qmake_query_output() {
        let q = parse_query("QT_VERSION:6.12.0\nQT_INSTALL_LIBS:/opt/Qt/6.12.0/gcc_64/lib\nQT_HOST_BINS:C:/Qt/bin\n");
        assert_eq!(q["QT_VERSION"], "6.12.0");
        assert_eq!(q["QT_INSTALL_LIBS"], "/opt/Qt/6.12.0/gcc_64/lib");
        assert_eq!(q["QT_HOST_BINS"], "C:/Qt/bin");
        let qt = Qt { qmake: PathBuf::from("qmake"), version: q["QT_VERSION"].clone(), query: q };
        assert_eq!(qt.version_tuple(), (6, 12));
        assert!(qt.version_tuple() >= MIN_QT);
    }
}

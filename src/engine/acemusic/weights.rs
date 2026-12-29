//! What the weights folder looked like when it was last checked, so a later start of the service
//! can tell that nothing in it changed.

use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Every file under a weights folder, with its size and the time it was written.
#[derive(Debug, PartialEq, Eq)]
pub struct WeightsSeen(Vec<(PathBuf, u64, SystemTime)>);

impl WeightsSeen {
    pub fn read(folder: &Path) -> io::Result<Self> {
        let mut files = Vec::new();
        let mut folders = vec![folder.to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder)? {
                let path = entry?.path();
                let metadata = std::fs::metadata(&path)?;
                if metadata.is_dir() {
                    folders.push(path);
                } else {
                    files.push((path, metadata.len(), metadata.modified()?));
                }
            }
        }
        files.sort();
        Ok(Self(files))
    }
}

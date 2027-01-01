//! Walkdir-style directory scanner with support for lazy per-level lists and global ignorable lists.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct FsEntry {
    pub name: String,
    pub path: PathBuf, // absolute or relative path
    pub is_dir: bool,
    pub is_file: bool,
}

pub fn is_ignored(name: &str) -> bool {
    name == ".git" || name == "node_modules" || name == "__pycache__" || name == ".arena" || name == ".state"
}

pub fn list_dir(dir_path: &Path) -> Result<Vec<FsEntry>, std::io::Error> {
    let mut results = Vec::new();
    if !dir_path.is_dir() {
        return Ok(results);
    }
    for entry in fs::read_dir(dir_path)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if is_ignored(&name) {
            continue;
        }
        let path = entry.path();
        let file_type = entry.file_type()?;
        let metadata = entry.metadata().ok(); // follows symlinks when possible
        let is_dir = file_type.is_dir() || metadata.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        let is_file = file_type.is_file() || metadata.as_ref().map(|m| m.is_file()).unwrap_or(false);
        results.push(FsEntry {
            name,
            path,
            is_dir,
            is_file,
        });
    }
    // Sort directories first, then files alphabetically
    results.sort_by(|a, b| {
        if a.is_dir && !b.is_dir {
            std::cmp::Ordering::Less
        } else if !a.is_dir && b.is_dir {
            std::cmp::Ordering::Greater
        } else {
            a.name.to_lowercase().cmp(&b.name.to_lowercase())
        }
    });
    Ok(results)
}

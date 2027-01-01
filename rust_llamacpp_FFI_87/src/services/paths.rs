use std::path::PathBuf;

/// Create a file symlink at `link` pointing to `target`. Cross-platform: uses
/// `symlink_file` on Windows (requires Developer Mode or elevation) and
/// `symlink` on Unix. Returns `true` on success.
pub fn create_file_symlink(target: &PathBuf, link: &PathBuf) -> bool {
	#[cfg(windows)]
	{
		std::os::windows::fs::symlink_file(target, link).is_ok()
	}
	#[cfg(not(windows))]
	{
		std::os::unix::fs::symlink(target, link).is_ok()
	}
}

/// Pull folder / file paths out of arbitrary clipboard text. Accepts a mix of:
///   D:\LLM
///   "D:\LLM\1.gguf"
///   "D:\LLM\2.gguf"
///   D:\LLM\3.gguf
/// i.e. one path per whitespace-separated token, optionally wrapped in quotes.
/// Quoted segments (which may themselves contain spaces) are captured whole.
/// The regex matches either a double-quoted string or a non-whitespace token;
/// every candidate is then kept only if it actually looks like a filesystem
/// path (has a separator or a drive prefix).
pub fn extract_paths_from_text(text: &str) -> Vec<PathBuf> {
	let re = regex::Regex::new(r#""([^"]+)"|(\S+)"#).unwrap();
	let drive = regex::Regex::new(r"^[A-Za-z]:").unwrap();
	let mut out = Vec::new();
	for cap in re.captures_iter(text) {
		let raw = cap
			.get(1)
			.or_else(|| cap.get(2))
			.map(|m| m.as_str())
			.unwrap_or("")
			.trim();
		if raw.is_empty() {
			continue;
		}
		if raw.contains('\\') || raw.contains('/') || drive.is_match(raw) {
			out.push(PathBuf::from(raw));
		}
	}
	out
}

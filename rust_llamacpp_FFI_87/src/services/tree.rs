use std::path::PathBuf;

/// Resolve the shared parent directory of `paths` (the longest common prefix of
/// their components). Returns an empty `PathBuf` when `paths` is empty.
pub fn find_common_parent(paths: &[PathBuf]) -> PathBuf {
	if paths.is_empty() {
		return PathBuf::new();
	}
	let mut common: Vec<std::path::Component> = paths[0].components().collect();
	for path in &paths[1..] {
		let components: Vec<std::path::Component> = path.components().collect();
		common.truncate(components.len().min(common.len()));
		for (i, comp) in components.iter().enumerate() {
			if i >= common.len() || common[i] != *comp {
				common.truncate(i);
				break;
			}
		}
	}
	let mut result = PathBuf::new();
	for c in common {
		result.push(c.as_os_str());
	}
	result
}

#[derive(Default, Clone)]
pub struct TreeNode {
	pub children: std::collections::BTreeMap<String, TreeNode>,
}

impl TreeNode {
	pub fn is_leaf(&self) -> bool {
		self.children.is_empty()
	}
}

pub fn build_tree(rel_paths: &[String]) -> TreeNode {
	let mut root = TreeNode::default();
	for rel in rel_paths {
		let parts: Vec<&str> = rel.split('/').collect();
		let mut current = &mut root;
		for part in parts {
			current = current
				.children
				.entry(part.to_string())
				.or_insert_with(TreeNode::default);
		}
	}
	root
}

pub fn render_tree(node: &TreeNode, prefix: &str, _is_last: bool) -> String {
	let mut result = String::new();
	let entries: Vec<_> = node.children.iter().collect();
	let len = entries.len();
	for (i, (name, child)) in entries.iter().enumerate() {
		let is_last = i == len - 1;
		let connector = if is_last { "└── " } else { "├── " };
		result.push_str(prefix);
		result.push_str(connector);
		result.push_str(name);
		result.push('\n');
		let next_prefix = if is_last {
			format!("{}    ", prefix)
		} else {
			format!("{}│   ", prefix)
		};
		if !child.is_leaf() {
			result.push_str(&render_tree(child, &next_prefix, is_last));
		}
	}
	result
}

/// Build an ascii tree from the relative path strings *mentioned* in the
/// document — i.e. every fence `path=` value present in the preview buffer.
///
/// This is the buffer-canonical tree (Phase 4): the tree reflects exactly the
/// paths the text currently references, regardless of whether they are backed
/// by a real on-disk file. Paths are normalized to `/` separators, trimmed,
/// de-duplicated and sorted (via `build_tree`'s `BTreeMap`). Unlike the older
/// files-based tree there is no synthetic project-root line — the text carries
/// no project root, only the mentioned paths. Returns `None` when there is
/// nothing to show.
pub fn tree_from_mentioned_paths(rel_paths: &[String]) -> Option<String> {
	let cleaned: Vec<String> = rel_paths
		.iter()
		.map(|p| p.replace('\\', "/").trim().to_string())
		.filter(|p| !p.is_empty())
		.collect();
	if cleaned.is_empty() {
		return None;
	}
	let tree = build_tree(&cleaned);
	let rendered = render_tree(&tree, "", true);
	let trimmed = rendered.trim_end();
	if trimmed.is_empty() {
		None
	} else {
		Some(trimmed.to_string())
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	#[test]
	fn test_tree_from_mentioned_paths_empty() {
		assert_eq!(tree_from_mentioned_paths(&[]), None);
		assert_eq!(
			tree_from_mentioned_paths(&["".to_string(), "   ".to_string()]),
			None
		);
	}

	#[test]
	fn test_tree_from_mentioned_paths_flat() {
		let tree = tree_from_mentioned_paths(&["b.rs".to_string(), "a.rs".to_string()]).unwrap();
		// Sorted alphabetically, no synthetic root line.
		assert_eq!(tree, "├── a.rs\n└── b.rs");
	}

	#[test]
	fn test_tree_from_mentioned_paths_nested_and_deduped() {
		let tree = tree_from_mentioned_paths(&[
			"src/a.rs".to_string(),
			"src/b.rs".to_string(),
			// A backslash-separated duplicate of src/a.rs — normalized + deduped.
			"src\\a.rs".to_string(),
			"README.md".to_string(),
		])
		.unwrap();
		assert_eq!(
			tree,
			"├── README.md\n└── src\n    ├── a.rs\n    └── b.rs"
		);
	}
}

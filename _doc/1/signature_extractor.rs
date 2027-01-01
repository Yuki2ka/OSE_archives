use regex::{Regex, RegexBuilder};
use std::sync::LazyLock;

static RE_WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").unwrap());
static RE_SINGLE_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)//.*$").unwrap());
static RE_BLOCK_COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*[\s\S]*?\*/").unwrap());
static RE_TRIPLE_DQ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""""[\s\S]*?""""#).unwrap());
static RE_TRIPLE_SQ: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"'''[\s\S]*?'''"#).unwrap());
static RE_DECORATOR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"@\w+(?:\(.*?\)|)").unwrap());
static RE_EXPORT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bexport\b").unwrap());
static RE_BRACES: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[^}]*\}").unwrap());
static RE_GENERIC_ANGLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"<[^>]+>").unwrap());
static RE_DECLARE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"declare ").unwrap());
static RE_PUBLIC_PRIVATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(public|private|protected|static|final)\b").unwrap());
static RE_ATTR_UNIFORM_VARYING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(attribute|uniform|varying)\b").unwrap());
static RE_LPAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\(\s*").unwrap());
static RE_RPAREN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*\)\s*").unwrap());
static RE_COMMA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s*,\s*").unwrap());
static RE_JSDOC: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/\*\*[\s\S]*?\*/").unwrap());

pub trait SignatureExtractor {
	fn strip_comments(&self, content: &str) -> String;
	fn clean_signature(&self, sig: &str) -> String;
	fn get_patterns(&self) -> Vec<&'static str> {
		Vec::new()
	}

	fn extract(&self, content: &str) -> (String, usize) {
		let cleaned = self.strip_comments(content);
		let patterns = self.get_patterns();
		if patterns.is_empty() {
			return (String::new(), 0);
		}
		let combined = patterns.join("|");
		let re = RegexBuilder::new(&combined).dot_matches_new_line(true).build().map_err(|e| e.to_string());
		match re {
			Ok(re) => {
				let mut lines = Vec::new();
				for cap in re.find_iter(&cleaned) {
					let mut cs = self.clean_signature(cap.as_str());
					cs = cs.trim_end_matches('{').trim().to_string();
					if !cs.is_empty() {
						lines.push(cs);
					}
				}
				(lines.join("\n"), lines.len())
			}
			Err(_) => (String::new(), 0),
		}
	}
}

pub struct PythonExtractor {
	pub sig_re: Regex,
}

impl PythonExtractor {
	pub fn new() -> Self {
		Self {
			sig_re: RegexBuilder::new(
				r"\bdef\s+\w+\s*\(.*?\)|\bclass\s+\w+(?:\s*\([^)]*\))?"
			)
			.dot_matches_new_line(true)
			.build()
			.unwrap(),
		}
	}
}

impl SignatureExtractor for PythonExtractor {
	fn strip_comments(&self, content: &str) -> String {
		let mut res = RE_TRIPLE_DQ.replace_all(content, "").to_string();
		res = RE_TRIPLE_SQ.replace_all(&res, "").to_string();
		res = Regex::new(r"(?m)#.*$").unwrap().replace_all(&res, "").to_string();
		res
	}

	fn clean_signature(&self, sig: &str) -> String {
		let mut s = RE_DECORATOR.replace_all(sig, "").to_string();
		s = RE_WHITESPACE.replace_all(&s, " ").to_string();
		let s = s.trim().to_string();
		s.trim_end_matches(':').to_string()
	}

	fn get_patterns(&self) -> Vec<&'static str> {
		vec![]
	}

	fn extract(&self, content: &str) -> (String, usize) {
		let cleaned = self.strip_comments(content);
		let mut lines = Vec::new();
		for cap in self.sig_re.find_iter(&cleaned) {
			let mut cs = self.clean_signature(cap.as_str());
			cs = cs.trim_end_matches('{').trim().to_string();
			if !cs.is_empty() {
				lines.push(cs);
			}
		}
		(lines.join("\n"), lines.len())
	}
}

pub struct JSLikeExtractor {
	pub start_re: Regex,
}

impl JSLikeExtractor {
	pub fn new() -> Self {
		let start_re = Regex::new(r"^\s*(export\s+(?:class|function|interface|type|enum|const)\b|class\s+|public\s+|const\s+\w+\s*:|function\s+)").unwrap();
		Self { start_re }
	}

	fn clean_signature_a(&self, sig: &str) -> String {
		let s = RE_EXPORT.replace_all(sig, "").to_string();
		let s = RE_DECLARE.replace_all(&s, "").to_string();
		let s = RE_GENERIC_ANGLE.replace_all(&s, "").to_string();
		let s = RE_WHITESPACE.replace_all(&s, " ").to_string();
		let s = RE_BRACES.replace_all(&s, "").to_string();
		let s = RE_WHITESPACE.replace_all(&s, " ").to_string();
		let s = s.trim_end_matches("&|=:;{ ").trim().to_string();
		if s.contains('`') || s.contains("</span>") || s.contains("LlamaText") || s.contains("/**") {
			if !s.starts_with("export") && !s.starts_with("class") && !s.starts_with("function") && !s.starts_with("public") && !s.starts_with("type") && !s.starts_with("interface") && !s.starts_with("const") {
				return String::new();
			}
		}
		s
	}
}

impl SignatureExtractor for JSLikeExtractor {
	fn strip_comments(&self, content: &str) -> String {
		let mut res = RE_JSDOC.replace_all(content, "").to_string();
		res = RE_BLOCK_COMMENT.replace_all(&res, "").to_string();
		res = RE_SINGLE_COMMENT.replace_all(&res, "").to_string();
		res
	}

	fn clean_signature(&self, sig: &str) -> String {
		self.clean_signature_a(sig)
	}

	fn get_patterns(&self) -> Vec<&'static str> {
		vec![
			r"\bfunction\s+\w+\s*\(.*?\)",
			r"\bconst\s+\w+\s*=\s*\(.*?\)\s*=>",
			r"\bclass\s+\w+",
			r"^\s*(?:async\s+)?\b\w+\s*\(.*?\)\s*\{",
		]
	}

	fn extract(&self, content: &str) -> (String, usize) {
		let content = self.strip_comments(content);
		let lines: Vec<&str> = content.split('\n').collect();
		let mut clean_lines = Vec::new();
		let mut current_sig = String::new();
		let mut brace_count: i32 = 0;
		let mut paren_count: i32 = 0;

		for line in &lines {
			let stripped = line.trim();
			if stripped.is_empty() {
				continue;
			}

			if current_sig.is_empty() {
				if self.start_re.is_match(line) {
					current_sig = stripped.to_string();
				} else {
					continue;
				}
			} else {
				current_sig.push(' ');
				current_sig.push_str(stripped);
			}

			brace_count += stripped.chars().filter(|&c| c == '{').count() as i32 - stripped.chars().filter(|&c| c == '}').count() as i32;
			paren_count += stripped.chars().filter(|&c| c == '(').count() as i32 - stripped.chars().filter(|&c| c == ')').count() as i32;

			let is_complete = if stripped.contains(';') && brace_count <= 0 && paren_count <= 0 {
				true
			} else if brace_count == 0 && paren_count == 0 {
				true
			} else {
				false
			};

			if is_complete || brace_count < 0 || paren_count < 0 {
				let cleaned = self.clean_signature(&current_sig);
				if !cleaned.is_empty()
					&& !cleaned.starts_with("export *")
					&& cleaned != "export type"
					&& cleaned != "export interface"
					&& cleaned != "export class"
				{
					clean_lines.push(cleaned);
				}
				current_sig.clear();
				brace_count = 0;
				paren_count = 0;
			}
		}
		(clean_lines.join("\n"), clean_lines.len())
	}
}

pub struct CLikeExtractor;

impl CLikeExtractor {
	pub fn new() -> Self { Self }
}

impl SignatureExtractor for CLikeExtractor {
	fn strip_comments(&self, content: &str) -> String {
		let mut res = RE_BLOCK_COMMENT.replace_all(content, "").to_string();
		res = RE_SINGLE_COMMENT.replace_all(&res, "").to_string();
		res
	}

	fn clean_signature(&self, sig: &str) -> String {
		let mut s = RE_PUBLIC_PRIVATE.replace_all(sig, "").to_string();
		s = RE_WHITESPACE.replace_all(&s, " ").to_string();
		let s = s.replace(';', "").trim_end_matches('{').trim().to_string();
		s
	}

	fn get_patterns(&self) -> Vec<&'static str> {
		vec![
			r"\bclass\s+\w+",
			r"\b(?:public|private|protected|static|final)\s+.*?\s+\w+\s*\(.*?\)\s*\{?",
			r"\b(?:void|int|float|double|bool|char|long|byte)\s+\w+\s*\(.*?\)\s*\{?",
		]
	}
}

pub struct ShaderExtractor;

impl ShaderExtractor {
	pub fn new() -> Self { Self }
}

impl SignatureExtractor for ShaderExtractor {
	fn strip_comments(&self, content: &str) -> String {
		let mut res = RE_BLOCK_COMMENT.replace_all(content, "").to_string();
		res = RE_SINGLE_COMMENT.replace_all(&res, "").to_string();
		res
	}

	fn clean_signature(&self, sig: &str) -> String {
		let mut s = RE_ATTR_UNIFORM_VARYING.replace_all(sig, "").to_string();
		s = RE_DECORATOR.replace_all(&s, "").to_string();
		s = RE_WHITESPACE.replace_all(&s, " ").to_string();
		s.trim().to_string()
	}

	fn get_patterns(&self) -> Vec<&'static str> {
		vec![
			r"\bstruct\s+\w+",
			r"\bfn\s+\w+\s*\(.*?\)(?:\s*->\s*[\w<>]+)?",
			r"\b(?:void|vec[234]|mat[234]|float|int)\s+\w+\s*\(.*?\)",
			r"\b(?:uniform|var)\s+[^;\{]+",
		]
	}
}

pub struct RustExtractor;

impl RustExtractor {
	pub fn new() -> Self { Self }
}

impl SignatureExtractor for RustExtractor {
	fn strip_comments(&self, content: &str) -> String {
		let mut res = RE_BLOCK_COMMENT.replace_all(content, "").to_string();
		res = RE_SINGLE_COMMENT.replace_all(&res, "").to_string();
		res
	}

	fn clean_signature(&self, sig: &str) -> String {
		let mut s = sig.to_string();
		s = RE_WHITESPACE.replace_all(&s, " ").to_string();
		s = RE_LPAREN.replace_all(&s, "(").to_string();
		s = RE_RPAREN.replace_all(&s, ")").to_string();
		s = RE_COMMA.replace_all(&s, ", ").to_string();
		s = RE_BRACES.replace_all(&s, " ").to_string();
		s.trim().to_string()
	}

	fn get_patterns(&self) -> Vec<&'static str> {
		vec![
			r"\b(?:pub\s+)?fn\s+\w+\s*\(.*?\)(?:\s*->\s*[^{]+)?",
			r"\b(?:pub\s+)?struct\s+\w+(?:\s*\{[^}]*\})?",
			r"\b(?:pub\s+)?enum\s+\w+(?:\s*\{[^}]*\})?",
			r"\b(?:pub\s+)?trait\s+\w+",
			r"\b(?:pub\s+)?impl\s+(?:\w+(?:<[^>]+>)?\s+for\s+)?\w+(?:<[^>]+>)?",
		]
	}
}

pub const SUPPORTED_EXTENSIONS: &[&str] = &[
	"py", "js", "ts", "jsx", "tsx", "html", "htm", "wgsl", "glsl", "vert", "frag",
	"java", "cpp", "c", "h", "go", "rs", "cs", "php"
];

pub fn extract_signatures(content: &str, extension: &str) -> (String, usize) {
	let ext = extension.to_lowercase();
	if !SUPPORTED_EXTENSIONS.contains(&ext.as_str()) {
		return (String::new(), 0);
	}

	match ext.as_str() {
		"py" => PythonExtractor::new().extract(content),
		"js" | "ts" | "jsx" | "tsx" => JSLikeExtractor::new().extract(content),
		"html" | "htm" => extract_from_html(content),
		"wgsl" | "glsl" | "vert" | "frag" => ShaderExtractor::new().extract(content),
		"java" | "cpp" | "c" | "h" | "cs" | "php" => CLikeExtractor::new().extract(content),
		"rs" => RustExtractor::new().extract(content),
		_ => (String::new(), 0),
	}
}

fn extract_from_html(content: &str) -> (String, usize) {
	let script_re = Regex::new(r"(?s)<script\b[^>]*>(.*?)</script>").unwrap();
	let mut js_parts = Vec::new();
	for cap in script_re.captures_iter(content) {
		js_parts.push(cap[1].to_string());
	}
	let js_content = js_parts.join("\n");
	JSLikeExtractor::new().extract(&js_content)
}

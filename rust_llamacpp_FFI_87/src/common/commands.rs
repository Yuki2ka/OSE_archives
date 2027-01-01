//! Interactive command-tree for the agent (and for user-typed `@@command`
//! lines in assistant blocks).
//!
//! A [`CommandNode`] is either a *leaf* (carries a handler that produces text)
//! or a *menu* (carries a prompt and child nodes). The agent keeps a `scope`
//! path (a list of menu names) and resolves the next `@@name` against the
//! deepest node on that path first, then up through its parents — so a command
//! available at a parent menu is also reachable from inside a child menu, while
//! a redefined name in a deeper menu shadows the parent's.
//!
//! There is no `@@back`: `@@commands_root` resets the scope to the root, and
//! `@@commands` lists every command reachable from the current scope (the union
//! of children along the whole scope path).

use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

/// A command handler: given the command's argument string, returns the textual
/// result that is fed back to the model (or shown as the tool output).
pub type Handler = Rc<dyn Fn(&str) -> String>;

/// One node in the command tree.
pub struct CommandNode {
	/// The command name (without the `@@` prefix), e.g. `rand`, `float`.
	pub name: String,
	/// The prompt shown when this node is entered as a menu (the question the
	/// model/user must answer before picking a child). `None` for leaves.
	pub prompt: Option<String>,
	/// Child nodes (leaves and submenus).
	pub children: Vec<CommandNode>,
	/// The handler for a leaf. `None` for menus.
	pub handler: Option<Handler>,
}

impl CommandNode {
	/// An empty root node (no name, no handler).
	pub fn root() -> Self {
		CommandNode {
			name: String::new(),
			prompt: None,
			children: Vec::new(),
			handler: None,
		}
	}
}

/// Builder for [`CommandNode`]. Mirrors the nested `menu { leaf }` structure of
/// the command definition: `menu` descends into a child builder, `leaf` attaches
/// a handler, and `done` returns to the parent builder. Call `build` on the
/// root builder to get the finished tree.
pub struct CommandBuilder {
	node: CommandNode,
	parent: Option<Box<CommandBuilder>>,
}

impl CommandBuilder {
	fn new(node: CommandNode) -> Self {
		CommandBuilder { node, parent: None }
	}

	/// Start building a tree.
	pub fn root() -> Self {
		CommandBuilder::new(CommandNode::root())
	}

	/// Attach a leaf command with a handler.
	pub fn leaf<F: Fn(&str) -> String + 'static>(mut self, name: &str, handler: F) -> Self {
		self.node.children.push(CommandNode {
			name: name.to_string(),
			prompt: None,
			children: Vec::new(),
			handler: Some(Rc::new(handler)),
		});
		self
	}

	/// Attach a pre-built child node (useful for composing sub-trees).
	pub fn with(mut self, child: CommandNode) -> Self {
		self.node.children.push(child);
		self
	}

	/// Descend into a submenu with the given prompt.
	pub fn menu(self, name: &str, prompt: &str) -> CommandBuilder {
		let child = CommandBuilder::new(CommandNode {
			name: name.to_string(),
			prompt: Some(prompt.to_string()),
			children: Vec::new(),
			handler: None,
		});
		let mut child = child;
		child.parent = Some(Box::new(self));
		child
	}

	/// Close the current menu and return to its parent builder.
	pub fn done(mut self) -> CommandBuilder {
		let child = self.node;
		let mut parent = self
			.parent
			.take()
			.expect("done() called on the root builder");
		parent.node.children.push(child);
		*parent
	}

	/// Finish building. Call only on the root builder.
	pub fn build(self) -> CommandNode {
		self.node
	}
}

/// Outcome of resolving a single `@@name` against the current scope.
#[derive(Debug)]
pub enum ResolveOutcome {
	/// `name` matched a menu: the scope was pushed and `prompt` is the question
	/// the model/user should answer before picking a child.
	Entered(String),
	/// `name` matched a leaf: `0` is its produced text.
	Ran(String),
	/// `name` was not found anywhere on the scope path.
	NotFound,
}

/// Build the nodes along the scope path, from the root down to the deepest
/// reached node. Invalid scope segments truncate the chain.
fn scope_chain<'a>(scope: &[String], root: &'a CommandNode) -> Vec<&'a CommandNode> {
	let mut chain = vec![root];
	for seg in scope {
		if let Some(child) = chain.last().unwrap().children.iter().find(|c| &c.name == seg) {
			chain.push(child);
		} else {
			break;
		}
	}
	chain
}

fn collect_names(node: &CommandNode, out: &mut Vec<String>) {
	for c in &node.children {
		out.push(c.name.clone());
	}
}

/// List every command reachable from the current scope: the union of children
/// at the root and at each node along the scope path (so parent commands remain
/// available inside a submenu).
pub fn list_scope(scope: &[String], root: &CommandNode) -> Vec<String> {
	let mut out = Vec::new();
	for node in scope_chain(scope, root) {
		collect_names(node, &mut out);
	}
	out
}

/// Resolve `@@name` against the current scope. Searches deepest-first along the
/// scope path, so a name defined in a deeper menu shadows a parent's, while a
/// parent command is still reachable from inside a child menu. On a menu match
/// the scope is pushed (so subsequent commands resolve inside it); on a leaf
/// match the handler runs.
pub fn resolve(
	scope: &mut Vec<String>,
	root: &CommandNode,
	name: &str,
	args: &str,
) -> ResolveOutcome {
	let chain = scope_chain(scope, root);
	if crate::common::llama_wrapper::verbose_enabled() {
		eprintln!(
			"[resolve] name=`{}` args=`{}` scope_before={:?} chain={:?}",
			name,
			args,
			scope,
			chain.iter().map(|n| n.name.clone()).collect::<Vec<_>>()
		);
	}
	for node in chain.iter().rev() {
		if let Some(child) = node.children.iter().find(|c| c.name == name) {
			if let Some(handler) = &child.handler {
				if crate::common::llama_wrapper::verbose_enabled() {
					eprintln!("[resolve] `{}` -> Ran (leaf)", name);
				}
				return ResolveOutcome::Ran(handler(args));
			} else {
				scope.push(name.to_string());
				if crate::common::llama_wrapper::verbose_enabled() {
					eprintln!("[resolve] `{}` -> Entered (menu), scope_after={:?}", name, scope);
				}
				return ResolveOutcome::Entered(child.prompt.clone().unwrap_or_default());
			}
		}
	}
	if crate::common::llama_wrapper::verbose_enabled() {
		eprintln!("[resolve] `{}` -> NotFound", name);
	}
	ResolveOutcome::NotFound
}

/// Whether `name` is a known command (menu or leaf) anywhere on the current
/// scope path (deepest-first). Used by the live assistant-editor REPL to decide
/// whether a typed `@@name` line is a real command (execute it) or just prose
/// (leave it alone), so ordinary `@@`-prefixed text in an assistant message is
/// never clobbered.
pub fn command_exists(scope: &[String], root: &CommandNode, name: &str) -> bool {
	let chain = scope_chain(scope, root);
	for node in chain.iter().rev() {
		if node.children.iter().any(|c| c.name == name) {
			return true;
		}
	}
	false
}

/// List the direct children (the selectable next commands) of the menu named
/// `name` as found on the current scope path (deepest-first). Returns an empty
/// list if `name` is not a menu or is unknown. Used to show the user/model what
/// options a just-entered menu offers.
pub fn menu_subcommands(scope: &[String], root: &CommandNode, name: &str) -> Vec<String> {
	let chain = scope_chain(scope, root);
	for node in chain.iter().rev() {
		if let Some(child) = node.children.iter().find(|c| c.name == name) {
			return child.children.iter().map(|c| c.name.clone()).collect();
		}
	}
	Vec::new()
}

/// The default command tree used by the editor/agent.
pub fn build_default_tree() -> CommandNode {
	CommandBuilder::root()
		.menu("rand", "what random?")
			.leaf("float", |_| {
				let nanos = SystemTime::now()
					.duration_since(UNIX_EPOCH)
					.map(|d| d.as_nanos())
					.unwrap_or(0);
				let frac = (nanos % 1_000_000_000) as f64 / 1_000_000_000.0;
				format!("{:.6}", frac)
			})
			.menu("color", "format?")
				.leaf("str", |_| "yellow".to_string())
				.leaf("hex", |_| "#aabbcc".to_string())
			.done()
		.done()
		.menu("question", "prefer 1 or 2 or none?")
			.leaf("1", |_| "1".to_string())
			.leaf("2", |_| "2".to_string())
			.menu("none", "why not?")
				.leaf("1", |_| "1".to_string())
				.leaf("2", |_| "2".to_string())
			.done()
		.done()
		.build()
}

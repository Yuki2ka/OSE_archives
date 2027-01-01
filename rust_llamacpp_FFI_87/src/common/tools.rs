//! Tool host interface for the streaming coding agent.
//!
//! The agent runs on a background thread; the actual file operations live on the
//! GPUI main thread (they mutate editor entities). [`ToolHost`] is the bridge:
//! the agent calls these methods from the background thread and they block until
//! the UI performs the action and returns a textual result.

/// Bridge between the agent's background thread and the UI/main thread.
///
/// Implementors run on the main thread and return a textual result that is fed
/// back into the model as the tool's output. `run_action` is invoked by the
/// interactive menu when an `Action` node is chosen (e.g. open/save/close).
pub trait ToolHost {
	/// Execute a menu action (command without arguments prefix) with `args`.
	/// Returns the textual result fed back into the model.
	fn run_action(&self, command: &str, args: &str) -> String;
}

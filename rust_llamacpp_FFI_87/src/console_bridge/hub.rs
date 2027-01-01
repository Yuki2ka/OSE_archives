//! Process-wide fan-out for console output and terminal-originated commands.
use super::protocol::{Envelope, Message};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

#[derive(Default)]
pub struct ConsoleHub {
    outputs: Mutex<Vec<mpsc::Sender<Envelope>>>,
    commands: Mutex<Vec<mpsc::Sender<Envelope>>>,
}
impl ConsoleHub {
    pub fn global() -> &'static Arc<Self> {
        static HUB: OnceLock<Arc<ConsoleHub>> = OnceLock::new();
        HUB.get_or_init(|| Arc::new(ConsoleHub::default()))
    }
    pub fn subscribe_output(&self) -> mpsc::Receiver<Envelope> { self.subscribe(&self.outputs) }
    pub fn subscribe_command(&self) -> mpsc::Receiver<Envelope> { self.subscribe(&self.commands) }
    fn subscribe(&self, list: &Mutex<Vec<mpsc::Sender<Envelope>>>) -> mpsc::Receiver<Envelope> {
        let (tx, rx) = mpsc::channel(); list.lock().expect("console hub lock").push(tx); rx
    }
    pub fn publish_output(&self, message: Message) { self.publish(&self.outputs, Envelope::new(message)); }
    /// Publish a previously validated terminal command envelope. This is the
    /// public command entrypoint so old console entrypoints and new ones agree
    /// on the same type (an Envelope, not a raw Message).
    pub fn publish_command(&self, envelope: Envelope) { self.publish(&self.commands, envelope); }
    pub fn publish_command_envelope(&self, envelope: Envelope) { self.publish_command(envelope); }
    /// True when at least one command sink (normally the GUI bridge) is
    /// subscribed. Plain console chat is forwarded to the GUI only in that
    /// case; otherwise the console keeps its local REPL behavior.
    pub fn has_command_subscribers(&self) -> bool { !self.commands.lock().expect("console hub lock").is_empty() }
    /// True when at least one output sink (console printer / PTY bridge) is subscribed.
    pub fn has_output_subscribers(&self) -> bool { !self.outputs.lock().expect("console hub lock").is_empty() }
    fn publish(&self, list: &Mutex<Vec<mpsc::Sender<Envelope>>>, env: Envelope) {
        let mut sinks = list.lock().expect("console hub lock");
        sinks.retain(|tx| tx.send(env.clone()).is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subscriber_gate_tracks_liveness() {
        // Never touch `global()` here: the gate must work on an isolated hub
        // so tests cannot cross-talk through process-wide state.
        let hub = ConsoleHub::default();
        assert!(!hub.has_command_subscribers());
        assert!(!hub.has_output_subscribers());
        let _cmd_rx = hub.subscribe_command();
        let out_rx = hub.subscribe_output();
        assert!(hub.has_command_subscribers());
        assert!(hub.has_output_subscribers());
        drop(out_rx);
        // Dropped receivers are pruned on the next publish.
        hub.publish_output(Message::ChatFinished { request: "t".into() });
        assert!(!hub.has_output_subscribers());
    }

    #[test]
    fn forwarded_console_chat_reaches_gui_bridge() {
        // The console forwards typed chat as a `ChatSubmit` command envelope;
        // the GUI command bridge must receive exactly that envelope.
        let hub = ConsoleHub::default();
        let rx = hub.subscribe_command();
        hub.publish_command_envelope(Envelope::new(Message::ChatSubmit {
            request: "tty-1".into(),
            text: "hello from terminal".into(),
        }));
        match rx.recv().expect("forwarded envelope").message {
            Message::ChatSubmit { request, text } => {
                assert_eq!(request, "tty-1");
                assert_eq!(text, "hello from terminal");
            }
            other => panic!("expected chat_submit, got {other:?}"),
        }
    }
}

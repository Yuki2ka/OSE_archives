use std::time::Instant;

#[derive(Clone, Debug)]
pub struct EditAction {
    pub start: usize,
    pub removed: String,
    pub inserted: String,
    pub origin: String,
    pub time: Instant,
}

#[derive(Clone, Debug, Default)]
pub struct History {
    pub undo_stack: Vec<EditAction>,
    pub redo_stack: Vec<EditAction>,
}

impl History {
    pub fn new() -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    pub fn record(&mut self, action: EditAction) {
        if let Some(previous) = self.undo_stack.last_mut() {
            if action.time.duration_since(previous.time).as_millis() < 700
                && previous.origin == action.origin
                && previous.removed.is_empty()
                && action.removed.is_empty()
                && previous.start + previous.inserted.len() == action.start
            {
                previous.inserted.push_str(&action.inserted);
                previous.time = action.time;
                self.redo_stack.clear();
                return;
            }

            if action.time.duration_since(previous.time).as_millis() < 700
                && previous.origin == action.origin
                && previous.inserted.is_empty()
                && action.inserted.is_empty()
                && action.start + action.removed.len() == previous.start
            {
                previous.start = action.start;
                previous.removed = format!("{}{}", action.removed, previous.removed);
                previous.time = action.time;
                self.redo_stack.clear();
                return;
            }
        }

        self.undo_stack.push(action);
        if self.undo_stack.len() > 300 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn pop_undo(&mut self) -> Option<EditAction> {
        if let Some(action) = self.undo_stack.pop() {
            self.redo_stack.push(action.clone());
            Some(action)
        } else {
            None
        }
    }

    pub fn pop_redo(&mut self) -> Option<EditAction> {
        if let Some(action) = self.redo_stack.pop() {
            self.undo_stack.push(action.clone());
            Some(action)
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn test_history_merging_insertions() {
        let mut hist = History::new();
        let now = Instant::now();

        hist.record(EditAction {
            start: 10,
            removed: "".to_string(),
            inserted: "a".to_string(),
            origin: "source".to_string(),
            time: now,
        });

        hist.record(EditAction {
            start: 11,
            removed: "".to_string(),
            inserted: "b".to_string(),
            origin: "source".to_string(),
            time: now + Duration::from_millis(100),
        });

        assert_eq!(hist.undo_stack.len(), 1);
        assert_eq!(hist.undo_stack[0].inserted, "ab");
        assert_eq!(hist.undo_stack[0].start, 10);
    }

    #[test]
    fn test_history_merging_deletions() {
        let mut hist = History::new();
        let now = Instant::now();

        // backspace at index 10 removing char 'x'
        hist.record(EditAction {
            start: 10,
            removed: "x".to_string(),
            inserted: "".to_string(),
            origin: "source".to_string(),
            time: now,
        });

        // backspace at index 9 removing char 'y'
        hist.record(EditAction {
            start: 9,
            removed: "y".to_string(),
            inserted: "".to_string(),
            origin: "source".to_string(),
            time: now + Duration::from_millis(150),
        });

        assert_eq!(hist.undo_stack.len(), 1);
        assert_eq!(hist.undo_stack[0].removed, "yx");
        assert_eq!(hist.undo_stack[0].start, 9);
    }
}

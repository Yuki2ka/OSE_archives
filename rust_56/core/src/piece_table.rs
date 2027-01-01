use std::cell::RefCell;

#[allow(dead_code)]
#[derive(Clone, Debug)]
pub struct PieceNode {
    pub source: usize, // 0 for original, 1.. for additions
    pub chunk: usize,  // index into additions array if source != 0
    pub start: usize,
    pub length: usize,
    pub size: usize, // subtree total length
    pub priority: u64,
    pub left: Option<Box<PieceNode>>,
    pub right: Option<Box<PieceNode>>,
}

impl PieceNode {
    pub fn new(source: usize, chunk: usize, start: usize, length: usize) -> Self {
        Self {
            source,
            chunk,
            start,
            length,
            size: length,
            priority: fastrand::u64(..),
            left: None,
            right: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PieceTable {
    pub original: String,
    pub additions: Vec<String>,
    pub root: Option<Box<PieceNode>>,
    pub has_multibyte: bool,
    cached_text: RefCell<Option<String>>,
}

impl PieceTable {
    pub fn new(text: &str) -> Self {
        let mut pt = Self {
            original: text.to_string(),
            additions: Vec::new(),
            root: None,
            has_multibyte: !text.is_ascii(),
            cached_text: RefCell::new(None),
        };
        pt.reset(text);
        pt
    }

    pub fn reset(&mut self, text: &str) {
        self.original = text.to_string();
        self.additions.clear();
        self.has_multibyte = !text.is_ascii();
        self.root = if !text.is_empty() {
            Some(Box::new(PieceNode::new(0, 0, 0, text.len())))
        } else {
            None
        };
        *self.cached_text.borrow_mut() = None;
    }

    pub fn length(&self) -> usize {
        Self::node_size(&self.root)
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.length() == 0
    }

    pub fn node_size(node: &Option<Box<PieceNode>>) -> usize {
        match node {
            Some(n) => n.size,
            None => 0,
        }
    }

    fn update_node(node: &mut PieceNode) {
        node.size = node.length + Self::node_size(&node.left) + Self::node_size(&node.right);
    }

    pub fn merge(
        left_opt: Option<Box<PieceNode>>,
        right_opt: Option<Box<PieceNode>>,
    ) -> Option<Box<PieceNode>> {
        match (left_opt, right_opt) {
            (None, right) => right,
            (left, None) => left,
            (Some(mut left), Some(mut right)) => {
                if left.priority < right.priority {
                    left.right = Self::merge(left.right.take(), Some(right));
                    Self::update_node(&mut left);
                    Some(left)
                } else {
                    right.left = Self::merge(Some(left), right.left.take());
                    Self::update_node(&mut right);
                    Some(right)
                }
            }
        }
    }

    pub fn split(
        node_opt: Option<Box<PieceNode>>,
        index: usize,
    ) -> (Option<Box<PieceNode>>, Option<Box<PieceNode>>) {
        let mut node = match node_opt {
            Some(n) => n,
            None => return (None, None),
        };
        let left_size = Self::node_size(&node.left);
        let piece_end = left_size + node.length;

        if index < left_size {
            let (left, remainder) = Self::split(node.left.take(), index);
            node.left = remainder;
            Self::update_node(&mut node);
            (left, Some(node))
        } else if index > piece_end {
            let (remainder, right) = Self::split(node.right.take(), index - piece_end);
            node.right = remainder;
            Self::update_node(&mut node);
            (Some(node), right)
        } else if index == left_size {
            let left = node.left.take();
            Self::update_node(&mut node);
            (left, Some(node))
        } else if index == piece_end {
            let right = node.right.take();
            Self::update_node(&mut node);
            (Some(node), right)
        } else {
            let cut = index - left_size;
            let left_piece = Box::new(PieceNode::new(node.source, node.chunk, node.start, cut));
            let right_piece = Box::new(PieceNode::new(
                node.source,
                node.chunk,
                node.start + cut,
                node.length - cut,
            ));
            let left_merged = Self::merge(node.left.take(), Some(left_piece));
            let right_merged = Self::merge(Some(right_piece), node.right.take());
            (left_merged, right_merged)
        }
    }

    pub fn snap_down(text: &str, mut index: usize) -> usize {
        let len = text.len();
        if index > len {
            index = len;
        }
        while index > 0 && !text.is_char_boundary(index) {
            index -= 1;
        }
        index
    }

    pub fn snap_up(text: &str, mut index: usize) -> usize {
        let len = text.len();
        while index < len && !text.is_char_boundary(index) {
            index += 1;
        }
        if index > len {
            index = len;
        }
        index
    }

    pub fn clamp_range(&self, mut start: usize, mut end: usize) -> (usize, usize) {
        let len = self.length();
        start = start.min(len);
        end = end.clamp(start, len);

        if !self.has_multibyte {
            return (start, end);
        }

        let full_text = self.to_string();
        if start == end {
            let s = Self::snap_down(&full_text, start);
            (s, s)
        } else {
            let s = Self::snap_down(&full_text, start);
            let e = Self::snap_up(&full_text, end);
            (s, e)
        }
    }

    pub fn replace(&mut self, start: usize, end: usize, text: &str) {
        let (start, end) = self.clamp_range(start, end);

        let (before_and_cut, after) = Self::split(self.root.take(), end);
        let (before, _removed) = Self::split(before_and_cut, start);

        if !text.is_ascii() {
            self.has_multibyte = true;
        }

        let insertion = if !text.is_empty() {
            self.additions.push(text.to_string());
            let chunk = self.additions.len() - 1;
            Some(Box::new(PieceNode::new(1, chunk, 0, text.len())))
        } else {
            None
        };

        self.root = Self::merge(Self::merge(before, insertion), after);
        *self.cached_text.borrow_mut() = None;
    }

    pub fn slice(&self, start: usize, end: usize) -> String {
        let (start, end) = self.clamp_range(start, end);
        let mut output = Vec::new();

        fn visit(
            node_opt: &Option<Box<PieceNode>>,
            offset: usize,
            start: usize,
            end: usize,
            original: &str,
            additions: &[String],
            output: &mut Vec<String>,
        ) {
            if let Some(node) = node_opt {
                let left_size = PieceTable::node_size(&node.left);
                let piece_start = offset + left_size;
                let piece_end = piece_start + node.length;

                if start < piece_start {
                    visit(&node.left, offset, start, end, original, additions, output);
                }
                if end > piece_start && start < piece_end {
                    let local_start = start.saturating_sub(piece_start);
                    let local_end = (end.saturating_sub(piece_start)).min(node.length);
                    let source_str = if node.source == 0 {
                        original
                    } else {
                        &additions[node.chunk]
                    };
                    if node.start + local_end <= source_str.len()
                        && node.start + local_start <= source_str.len()
                    {
                        output.push(
                            source_str[node.start + local_start..node.start + local_end].to_string(),
                        );
                    }
                }
                if end > piece_end {
                    visit(&node.right, piece_end, start, end, original, additions, output);
                }
            }
        }

        visit(
            &self.root,
            0,
            start,
            end,
            &self.original,
            &self.additions,
            &mut output,
        );
        output.concat()
    }

    pub fn to_string(&self) -> String {
        if self.cached_text.borrow().is_none() {
            let mut output = Vec::new();
            fn visit(
                node_opt: &Option<Box<PieceNode>>,
                original: &str,
                additions: &[String],
                output: &mut Vec<String>,
            ) {
                if let Some(node) = node_opt {
                    visit(&node.left, original, additions, output);
                    let source_str = if node.source == 0 {
                        original
                    } else {
                        &additions[node.chunk]
                    };
                    if node.start + node.length <= source_str.len() {
                        output.push(source_str[node.start..node.start + node.length].to_string());
                    }
                    visit(&node.right, original, additions, output);
                }
            }
            visit(&self.root, &self.original, &self.additions, &mut output);
            *self.cached_text.borrow_mut() = Some(output.concat());
        }
        self.cached_text.borrow().as_ref().unwrap().clone()
    }
}

// A suffix-delta Fenwick tree keeps block offsets current without touching every later block.
#[derive(Clone, Debug)]
pub struct PositionShiftIndex {
    pub size: usize,
    pub tree: Vec<isize>,
}

impl PositionShiftIndex {
    pub fn new() -> Self {
        Self {
            size: 0,
            tree: vec![0; 2],
        }
    }

    pub fn reset(&mut self, size: usize) {
        self.size = size;
        self.tree = vec![0; size + 2];
    }

    pub fn add_suffix(&mut self, index: usize, delta: isize) {
        if delta == 0 || index >= self.size {
            return;
        }
        let mut cursor = index + 1;
        while cursor < self.tree.len() {
            self.tree[cursor] += delta;
            cursor += cursor & cursor.wrapping_neg();
        }
    }

    pub fn at(&self, index: usize) -> isize {
        let mut total = 0;
        let mut cursor = index + 1;
        while cursor > 0 && cursor < self.tree.len() {
            total += self.tree[cursor];
            cursor -= cursor & cursor.wrapping_neg();
        }
        total
    }
}

impl Default for PositionShiftIndex {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_piece_table_basic() {
        let mut pt = PieceTable::new("Hello world");
        assert_eq!(pt.to_string(), "Hello world");
        assert_eq!(pt.slice(0, 5), "Hello");
        assert_eq!(pt.slice(6, 11), "world");

        // replace "world" with "rust"
        pt.replace(6, 11, "rust");
        assert_eq!(pt.to_string(), "Hello rust");

        // insert at beginning
        pt.replace(0, 0, "Oh! ");
        assert_eq!(pt.to_string(), "Oh! Hello rust");

        // delete in middle
        pt.replace(4, 10, "");
        assert_eq!(pt.to_string(), "Oh! rust");
    }

    #[test]
    fn test_position_shifts() {
        let mut shifts = PositionShiftIndex::new();
        shifts.reset(5);
        assert_eq!(shifts.at(0), 0);
        assert_eq!(shifts.at(4), 0);

        // shift index 2 and onwards by +10
        shifts.add_suffix(2, 10);
        assert_eq!(shifts.at(0), 0);
        assert_eq!(shifts.at(1), 0);
        assert_eq!(shifts.at(2), 10);
        assert_eq!(shifts.at(3), 10);
        assert_eq!(shifts.at(4), 10);

        // shift index 3 and onwards by -3
        shifts.add_suffix(3, -3);
        assert_eq!(shifts.at(2), 10);
        assert_eq!(shifts.at(3), 7);
        assert_eq!(shifts.at(4), 7);
    }
}

/// One replacement: `removed` was at `at`, and `inserted` is there now.
#[derive(Clone, Debug)]
pub(crate) struct Edit {
    pub at: usize,
    pub removed: String,
    pub inserted: String,
}

#[derive(Default)]
struct Group {
    edits: Vec<Edit>,
    /// Plain typing may still be merged into this group.
    open: bool,
}

#[derive(Default)]
pub(crate) struct History {
    undo: Vec<Group>,
    redo: Vec<Group>,
    /// Depth of `undo` when the file was last saved. None once that state
    /// can no longer be reached.
    saved: Option<usize>,
    depth: usize,
}

impl History {
    pub fn new() -> Self {
        Self { saved: Some(0), ..Self::default() }
    }

    pub fn begin(&mut self) {
        if self.depth == 0 {
            self.drop_redo();
            self.undo.push(Group::default());
        }
        self.depth += 1;
    }

    pub fn end(&mut self) {
        self.depth = self.depth.saturating_sub(1);
        if self.depth == 0 && self.undo.last().is_some_and(|g| g.edits.is_empty()) {
            self.undo.pop();
        }
    }

    pub fn record(&mut self, edit: Edit) {
        if self.depth > 0 {
            self.undo.last_mut().unwrap().edits.push(edit);
            return;
        }
        self.drop_redo();
        let typing = edit.removed.is_empty() && !edit.inserted.contains('\n');
        let at_save_point = self.saved == Some(self.undo.len());
        if typing && !at_save_point {
            if let Some(Group { edits, open: true }) = self.undo.last_mut() {
                let last = edits.last_mut().unwrap();
                let contiguous = last.at + last.inserted.chars().count() == edit.at;
                let new_word = last.inserted.ends_with(char::is_whitespace)
                    && !edit.inserted.starts_with(char::is_whitespace);
                if contiguous && !new_word {
                    last.inserted.push_str(&edit.inserted);
                    return;
                }
            }
        }
        self.undo.push(Group { edits: vec![edit], open: typing });
    }

    /// A save point inside the discarded redo steps is gone for good.
    fn drop_redo(&mut self) {
        if self.saved.is_some_and(|s| s > self.undo.len()) {
            self.saved = None;
        }
        self.redo.clear();
    }

    pub fn undo(&mut self) -> Option<Vec<Edit>> {
        let mut group = self.undo.pop()?;
        group.open = false;
        let edits = group.edits.iter().rev().cloned().collect();
        self.redo.push(group);
        Some(edits)
    }

    pub fn redo(&mut self) -> Option<Vec<Edit>> {
        let group = self.redo.pop()?;
        let edits = group.edits.clone();
        self.undo.push(group);
        Some(edits)
    }

    pub fn mark_saved(&mut self) {
        self.saved = Some(self.undo.len());
    }

    pub fn is_saved(&self) -> bool {
        self.saved == Some(self.undo.len())
    }
}

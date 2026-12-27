//! Paragraph blocks on a [`TextEdit`]: reading the active block, setting and toggling it, and
//! list indentation.

use super::*;

impl TextEdit {
    /// Line index range `first_line..=last_line` covered by the current selection.
    pub(super) fn selected_line_range(&self) -> (usize, usize) {
        let (a, b) = self.range();
        let first = self.line_of_byte(a);
        let last = if b > a && self.text.as_bytes().get(b - 1) == Some(&b'\n') {
            self.line_of_byte(b - 1)
        } else {
            self.line_of_byte(b)
        };
        (first, last.max(first))
    }

    /// The first line is the title of the document: drawn as a [`Block::Heading`] of level 1,
    /// and never a list item, a quote or code. The model has it as a paragraph, so Return in it
    /// starts a paragraph and nothing about it is an undo step. For a multi-line field.
    pub fn set_title_line(&mut self, on: bool) {
        self.title_line = on;
        self.sync_invariants();
    }

    /// Whether the first line is the document's title ([`Self::set_title_line`]).
    pub fn has_title_line(&self) -> bool {
        self.title_line
    }

    /// The selected lines that a block can be set on: all but a title.
    fn selected_block_range(&self) -> Option<(usize, usize)> {
        let (first, last) = self.selected_line_range();
        let first = first.max(usize::from(self.title_line));
        (first <= last).then_some((first, last))
    }

    /// Turns the box of the [`Block::Task`] on `line`, as one undo step that leaves the selection.
    /// Returns whether the line is a task.
    pub fn toggle_task(&mut self, line: usize) -> bool {
        self.sync_invariants();
        let block @ Block::Task { level, done } = self.blocks.get(line) else { return false };
        self.commit_block_change(line, line, block, |_| Block::Task { level, done: !done });
        true
    }

    /// The [`Block`] attribute of the paragraph at the caret or selection.
    pub fn active_block(&self) -> Block {
        if self.blocks.is_empty() {
            return Block::Paragraph;
        }
        let (first, _) = self.selected_line_range();
        self.blocks.get(first)
    }

    /// Alias for [`TextEdit::active_block`]: the [`Block`] attribute of the paragraph at the caret.
    pub fn current_block(&self) -> Block {
        self.active_block()
    }

    /// Whether any paragraph in the current selection is a bullet or numbered list item.
    pub fn selection_in_list(&self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let (first, last) = self.selected_line_range();
        (first..=last).any(|i| self.blocks.get(i).is_list())
    }

    /// Whether at least one list item in the current selection sits above nesting level `0`.
    #[doc(hidden)]
    pub fn can_outdent_list(&self) -> bool {
        if self.secure || self.is_single_line() || self.blocks.is_empty() {
            return false;
        }
        let (first, last) = self.selected_line_range();
        (first..=last).any(|i| self.blocks.get(i).list_level().is_some_and(|l| l > 0))
    }

    fn commit_block_change(&mut self, first: usize, last: usize, block: Block, f: impl FnMut(Block) -> Block) {
        self.break_history_group();
        let before = self.snapshot();
        let was = self.blocks.snapshot_sparse();
        self.blocks.update_range(first, last, f);
        self.blocks.renumber(&was, first, last, last + 1);
        if block == Block::Code {
            self.typing = Typing::Inherited;
        }
        self.sync_invariants();
        self.record_change(before, EditKind::Other);
    }

    /// Set the [`Block`] attribute for all paragraphs in the current selection, unless the field
    /// doesn't [allow](Self::allow_blocks) it.
    pub fn set_block(&mut self, block: Block) {
        if self.secure || self.is_single_line() || !self.allows_block(block) {
            return;
        }
        let block = block.normalize();
        self.sync_invariants();
        let Some((first, last)) = self.selected_block_range() else { return };
        if block == Block::Rule {
            if first == last && self.line_range(first).is_empty() {
                self.break_history_group();
                let before = self.snapshot();
                self.blocks.set(first, Block::Rule);
                self.typing = Typing::Inherited;
                self.sync_invariants();
                self.snap_off_rules(true);
                self.record_change(before, EditKind::Other);
            } else {
                self.insert_rule();
            }
            return;
        }
        self.commit_block_change(first, last, block, |_| block);
    }

    /// Toggle `block` on all paragraphs in the selection: if every selected paragraph already has
    /// the same block kind as `block`, resets them to [`Block::Paragraph`]; otherwise sets `block`
    /// (preserving list nesting level when switching between bullet and numbered lists, switching
    /// heading levels when toggling a different level, or inserting a horizontal rule for
    /// [`Block::Rule`]).
    pub fn toggle_block(&mut self, block: Block) {
        if self.secure || self.is_single_line() || !self.allows_block(block) {
            return;
        }
        let block = block.normalize();
        self.sync_invariants();
        let Some((first, last)) = self.selected_block_range() else { return };
        if (first..=last).all(|i| self.blocks.get(i).same_kind(block)) {
            self.set_block(Block::Paragraph);
        } else if block == Block::Rule {
            self.insert_rule();
        } else {
            self.commit_block_change(first, last, block, |cur| match (cur.list_level(), block) {
                (Some(lvl), Block::Bullet(0)) => Block::Bullet(lvl),
                (Some(lvl), Block::Numbered(0)) => Block::Numbered(lvl),
                (Some(level), Block::Task { level: 0, done }) => Block::Task { level, done },
                _ => block,
            });
        }
    }

    fn step_list_indent(&mut self, delta: i8) -> bool {
        if self.secure || self.is_single_line() {
            return false;
        }
        self.sync_invariants();
        if !self.selection_in_list() {
            return false;
        }
        self.break_history_group();
        let before = self.snapshot();
        let (first, last) = self.selected_line_range();
        self.blocks.update_range(first, last, |cur| match cur.list_level() {
            Some(lvl) => {
                let next = if delta > 0 { (lvl + 1).min(MAX_LIST_LEVEL) } else { lvl.saturating_sub(1) };
                cur.with_level(next)
            }
            None => cur,
        });
        self.sync_invariants();
        self.record_change(before, EditKind::Other);
        true
    }

    /// Increase list nesting level (`Tab`) for list items in the selection, up to [`MAX_LIST_LEVEL`].
    /// Returns `true` if the selection was inside a list item.
    pub fn indent_list(&mut self) -> bool {
        self.step_list_indent(1)
    }

    /// Decrease list nesting level (`Shift+Tab`) for list items in the selection.
    /// Returns `true` if the selection was inside a list item.
    pub fn outdent_list(&mut self) -> bool {
        self.step_list_indent(-1)
    }
}

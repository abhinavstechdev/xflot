use crate::modules::hub::clipboard::{read_text_from_clipboard, write_text_to_clipboard};

#[derive(Debug, Clone)]
pub struct TextEditState {
    pub text: String,
    pub cursor: usize,
    pub anchor: usize,
    pub max_len: usize,
    pub multiline: bool,
    pub ime_comp: String,
    pub ime_cursor: usize,
    undo_stack: Vec<(String, usize, usize)>,
    redo_stack: Vec<(String, usize, usize)>,
}

impl Default for TextEditState {
    fn default() -> Self {
        Self::new("", false, 256)
    }
}

impl TextEditState {
    pub fn new(initial: &str, multiline: bool, max_len: usize) -> Self {
        let len = initial.len();
        Self {
            text: initial.to_string(),
            cursor: len,
            anchor: len,
            max_len: max_len.max(16),
            multiline,
            ime_comp: String::new(),
            ime_cursor: 0,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        }
    }

    /// Synchronizes external string changes (e.g. Clear button or switching selected note)
    /// without losing cursor/undo when `text` already matches.
    pub fn sync_external(&mut self, external: &str, max_len: usize, multiline: bool) {
        self.max_len = max_len.max(16);
        self.multiline = multiline;
        if self.text != external {
            self.text = external.to_string();
            let end = self.text.len();
            self.cursor = end;
            self.anchor = end;
            self.ime_comp.clear();
            self.ime_cursor = 0;
            self.undo_stack.clear();
            self.redo_stack.clear();
        } else {
            self.clamp_bounds();
        }
    }

    fn clamp_bounds(&mut self) {
        self.cursor = clamp_char_boundary(&self.text, self.cursor);
        self.anchor = clamp_char_boundary(&self.text, self.anchor);
    }

    fn push_undo(&mut self) {
        if self.undo_stack.last().map(|(s, ..)| s == &self.text).unwrap_or(false) {
            return;
        }
        self.undo_stack.push((self.text.clone(), self.cursor, self.anchor));
        if self.undo_stack.len() > 64 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn has_selection(&self) -> bool {
        self.cursor != self.anchor
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        if self.cursor == self.anchor {
            None
        } else if self.cursor < self.anchor {
            Some((self.cursor, self.anchor))
        } else {
            Some((self.anchor, self.cursor))
        }
    }

    pub fn selected_text(&self) -> Option<&str> {
        let (a, b) = self.selection_range()?;
        self.text.get(a..b)
    }

    fn delete_selection_internal(&mut self) -> bool {
        let Some((a, b)) = self.selection_range() else {
            return false;
        };
        self.text.replace_range(a..b, "");
        self.cursor = a;
        self.anchor = a;
        true
    }

    pub fn insert_char(&mut self, ch: char) -> bool {
        if ch.is_control() {
            if self.multiline && (ch == '\r' || ch == '\n' || ch == '\t') {
                let inserted = if ch == '\t' { "  " } else { "\n" };
                return self.insert_str(inserted);
            }
            return false;
        }
        let mut buf = [0u8; 4];
        self.insert_str(ch.encode_utf8(&mut buf))
    }

    pub fn insert_str(&mut self, s: &str) -> bool {
        let clean: String = if self.multiline {
            s.replace("\r\n", "\n").replace('\r', "\n")
        } else {
            s.chars().filter(|c| !c.is_control()).collect()
        };
        if clean.is_empty() {
            return false;
        }
        self.push_undo();
        let _ = self.delete_selection_internal();
        let mut insert_slice = clean.as_str();
        let avail = self.max_len.saturating_sub(self.text.len());
        if avail == 0 {
            return false;
        }
        if insert_slice.len() > avail {
            let cut = floor_char_boundary(insert_slice, avail);
            insert_slice = &insert_slice[..cut];
            if insert_slice.is_empty() {
                return false;
            }
        }
        self.text.insert_str(self.cursor, insert_slice);
        self.cursor += insert_slice.len();
        self.anchor = self.cursor;
        true
    }

    pub fn backspace(&mut self, by_word: bool) -> bool {
        if !self.ime_comp.is_empty() {
            return false;
        }
        if self.has_selection() {
            self.push_undo();
            return self.delete_selection_internal();
        }
        if self.cursor == 0 {
            return false;
        }
        self.push_undo();
        let prev = if by_word {
            prev_word_boundary(&self.text, self.cursor)
        } else {
            prev_char_boundary(&self.text, self.cursor)
        };
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.anchor = prev;
        true
    }

    pub fn delete_forward(&mut self, by_word: bool) -> bool {
        if !self.ime_comp.is_empty() {
            return false;
        }
        if self.has_selection() {
            self.push_undo();
            return self.delete_selection_internal();
        }
        if self.cursor >= self.text.len() {
            return false;
        }
        self.push_undo();
        let next = if by_word {
            next_word_boundary(&self.text, self.cursor)
        } else {
            next_char_boundary(&self.text, self.cursor)
        };
        self.text.replace_range(self.cursor..next, "");
        self.anchor = self.cursor;
        true
    }

    pub fn move_left(&mut self, extend: bool, by_word: bool) {
        if !extend && self.has_selection() {
            if let Some((a, _)) = self.selection_range() {
                self.cursor = a;
                self.anchor = a;
                return;
            }
        }
        self.cursor = if by_word {
            prev_word_boundary(&self.text, self.cursor)
        } else {
            prev_char_boundary(&self.text, self.cursor)
        };
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn move_right(&mut self, extend: bool, by_word: bool) {
        if !extend && self.has_selection() {
            if let Some((_, b)) = self.selection_range() {
                self.cursor = b;
                self.anchor = b;
                return;
            }
        }
        self.cursor = if by_word {
            next_word_boundary(&self.text, self.cursor)
        } else {
            next_char_boundary(&self.text, self.cursor)
        };
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn move_home(&mut self, extend: bool) {
        self.cursor = if self.multiline {
            self.text[..self.cursor]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0)
        } else {
            0
        };
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn move_end(&mut self, extend: bool) {
        self.cursor = if self.multiline {
            self.text[self.cursor..]
                .find('\n')
                .map(|rel| self.cursor + rel)
                .unwrap_or(self.text.len())
        } else {
            self.text.len()
        };
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn move_up(&mut self, extend: bool) {
        if !self.multiline {
            self.move_home(extend);
            return;
        }
        let line_start = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let col_chars = self.text[line_start..self.cursor].chars().count();
        if line_start == 0 {
            self.cursor = 0;
        } else {
            let prev_end = line_start - 1;
            let prev_start = self.text[..prev_end]
                .rfind('\n')
                .map(|i| i + 1)
                .unwrap_or(0);
            self.cursor = advance_chars(&self.text, prev_start, prev_end, col_chars);
        }
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn move_down(&mut self, extend: bool) {
        if !self.multiline {
            self.move_end(extend);
            return;
        }
        let line_start = self.text[..self.cursor]
            .rfind('\n')
            .map(|i| i + 1)
            .unwrap_or(0);
        let col_chars = self.text[line_start..self.cursor].chars().count();
        if let Some(rel_nl) = self.text[self.cursor..].find('\n') {
            let next_start = self.cursor + rel_nl + 1;
            let next_end = self.text[next_start..]
                .find('\n')
                .map(|r| next_start + r)
                .unwrap_or(self.text.len());
            self.cursor = advance_chars(&self.text, next_start, next_end, col_chars);
        } else {
            self.cursor = self.text.len();
        }
        if !extend {
            self.anchor = self.cursor;
        }
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.cursor = self.text.len();
    }

    pub fn set_cursor_char_idx(&mut self, char_idx: usize, extend: bool) {
        let byte = advance_chars(&self.text, 0, self.text.len(), char_idx);
        self.cursor = byte;
        if !extend {
            self.anchor = byte;
        }
    }

    pub fn copy(&self) -> bool {
        if let Some(sel) = self.selected_text() {
            !sel.is_empty() && write_text_to_clipboard(sel)
        } else if !self.text.is_empty() && !self.multiline {
            false
        } else {
            false
        }
    }

    pub fn cut(&mut self) -> bool {
        let Some(sel) = self.selected_text().map(|s| s.to_string()) else {
            return false;
        };
        if sel.is_empty() {
            return false;
        }
        let _ = write_text_to_clipboard(&sel);
        self.push_undo();
        self.delete_selection_internal()
    }

    pub fn paste(&mut self) -> bool {
        let Some(clip) = read_text_from_clipboard() else {
            return false;
        };
        self.insert_str(&clip)
    }

    pub fn undo(&mut self) -> bool {
        let Some((prev, c, a)) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push((self.text.clone(), self.cursor, self.anchor));
        self.text = prev;
        self.cursor = c;
        self.anchor = a;
        self.clamp_bounds();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some((next, c, a)) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push((self.text.clone(), self.cursor, self.anchor));
        self.text = next;
        self.cursor = c;
        self.anchor = a;
        self.clamp_bounds();
        true
    }

    pub fn set_ime_composition(&mut self, comp: String, cursor_chars: usize) {
        self.ime_comp = comp;
        self.ime_cursor = cursor_chars;
    }

    pub fn commit_ime_result(&mut self, result: &str) -> bool {
        self.ime_comp.clear();
        self.ime_cursor = 0;
        self.insert_str(result)
    }

    pub fn clear_ime(&mut self) {
        self.ime_comp.clear();
        self.ime_cursor = 0;
    }

    /// Returns `(display_string, caret_byte_pos, selection_byte_range, ime_byte_range)`
    /// for Direct2D rendering.
    pub fn display_snapshot(&self) -> (String, usize, Option<(usize, usize)>, Option<(usize, usize)>) {
        if self.ime_comp.is_empty() {
            return (
                self.text.clone(),
                self.cursor,
                self.selection_range(),
                None,
            );
        }
        let mut out = String::with_capacity(self.text.len() + self.ime_comp.len());
        let a = self.selection_range().map(|(x, _)| x).unwrap_or(self.cursor);
        let b = self.selection_range().map(|(_, y)| y).unwrap_or(self.cursor);
        out.push_str(&self.text[..a]);
        let ime_start = out.len();
        out.push_str(&self.ime_comp);
        let ime_end = out.len();
        let caret = advance_chars(&out, ime_start, ime_end, self.ime_cursor);
        out.push_str(&self.text[b..]);
        (out, caret, None, Some((ime_start, ime_end)))
    }
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn floor_char_boundary(s: &str, idx: usize) -> usize {
    clamp_char_boundary(s, idx)
}

fn prev_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len()).saturating_sub(1);
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn next_char_boundary(s: &str, idx: usize) -> usize {
    if idx >= s.len() {
        return s.len();
    }
    let mut i = idx + 1;
    while i < s.len() && !s.is_char_boundary(i) {
        i += 1;
    }
    i
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    while i > 0 {
        let p = prev_char_boundary(s, i);
        let ch = s[p..i].chars().next().unwrap_or(' ');
        if is_word_char(ch) {
            break;
        }
        i = p;
    }
    while i > 0 {
        let p = prev_char_boundary(s, i);
        let ch = s[p..i].chars().next().unwrap_or(' ');
        if !is_word_char(ch) {
            break;
        }
        i = p;
    }
    i
}

fn next_word_boundary(s: &str, idx: usize) -> usize {
    let mut i = clamp_char_boundary(s, idx);
    while i < s.len() {
        let n = next_char_boundary(s, i);
        let ch = s[i..n].chars().next().unwrap_or(' ');
        if !is_word_char(ch) {
            break;
        }
        i = n;
    }
    while i < s.len() {
        let n = next_char_boundary(s, i);
        let ch = s[i..n].chars().next().unwrap_or(' ');
        if is_word_char(ch) {
            break;
        }
        i = n;
    }
    i
}

fn advance_chars(s: &str, start: usize, end: usize, n_chars: usize) -> usize {
    let slice = &s[start.min(s.len())..end.min(s.len())];
    match slice.char_indices().nth(n_chars) {
        Some((rel, _)) => start + rel,
        None => end.min(s.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_edit_full_selection_unicode_navigation_and_undo_redo() {
        let mut ed = TextEditState::new("", true, 512);
        for ch in "Hello 世界".chars() {
            assert!(ed.insert_char(ch));
        }
        assert_eq!(ed.text, "Hello 世界");

        // Shift+Left selects '界', replacing it with '🌍'
        ed.move_left(true, false);
        assert_eq!(ed.selected_text(), Some("界"));
        assert!(ed.insert_str("🌍"));
        assert_eq!(ed.text, "Hello 世🌍");

        // Home, Shift+WordRight selects "Hello"
        ed.move_home(false);
        ed.move_right(true, true);
        assert!(ed.selected_text().unwrap().starts_with("Hello"));

        // Ctrl+A then Backspace clears, Undo/Redo restores
        ed.select_all();
        assert_eq!(ed.selected_text(), Some("Hello 世🌍"));
        assert!(ed.backspace(false));
        assert_eq!(ed.text, "");
        assert!(ed.undo());
        assert_eq!(ed.text, "Hello 世🌍");
        assert!(ed.redo());
        assert_eq!(ed.text, "");

        // Multiline Up/Down & Delete
        assert!(ed.insert_str("Line1\nLine2"));
        ed.move_up(false);
        ed.move_home(false);
        assert!(ed.delete_forward(false));
        assert_eq!(ed.text, "ine1\nLine2");

        // IME pre-edit composition + result commit
        ed.move_end(false);
        ed.set_ime_composition("にほん".into(), 3);
        let (disp, _, _, ime_rng) = ed.display_snapshot();
        assert!(disp.contains("にほん"));
        assert!(ime_rng.is_some());
        assert!(ed.commit_ime_result("日本"));
        assert!(ed.ime_comp.is_empty());
        assert!(ed.text.contains("日本"));
    }
}

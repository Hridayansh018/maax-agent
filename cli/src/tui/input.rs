//! The text being typed: a small editor with several lines and a history.

#[derive(Default)]
pub struct Editor {
    text: String,
    /// Byte position, always between two characters.
    cursor: usize,
    history: Vec<String>,
    /// Which earlier entry is shown, and what was typed before looking back.
    browsing: Option<(usize, String)>,
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn set(&mut self, text: &str) {
        self.text = text.to_string();
        self.cursor = self.text.len();
    }

    pub fn clear(&mut self) {
        self.set("");
        self.browsing = None;
    }

    /// Takes the text out and remembers it.
    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        self.cursor = 0;
        self.browsing = None;
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        text
    }

    pub fn insert(&mut self, text: &str) {
        let clean: String = text
            .replace("\r\n", "\n")
            .chars()
            .map(|c| if c == '\r' { '\n' } else { c })
            .map(|c| if c == '\t' { ' ' } else { c })
            .filter(|c| !c.is_control() || *c == '\n')
            .collect();
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
    }

    fn before(&self) -> usize {
        let last = self.text[..self.cursor].char_indices().next_back();
        last.map_or(0, |(i, _)| i)
    }

    fn after(&self) -> usize {
        let next = self.text[self.cursor..].chars().next();
        self.cursor + next.map_or(0, char::len_utf8)
    }

    fn word_before(&self) -> usize {
        let head = self.text[..self.cursor].trim_end();
        let space = head.char_indices().rev().find(|(_, c)| c.is_whitespace());
        space.map_or(0, |(i, c)| i + c.len_utf8())
    }

    pub fn left(&mut self) {
        self.cursor = self.before();
    }

    pub fn right(&mut self) {
        self.cursor = self.after();
    }

    pub fn backspace(&mut self) {
        let start = self.before();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    pub fn delete(&mut self) {
        let end = self.after();
        self.text.replace_range(self.cursor..end, "");
    }

    pub fn delete_word(&mut self) {
        let start = self.word_before();
        self.text.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        let next = self.text[self.cursor..].find('\n');
        next.map_or(self.text.len(), |i| self.cursor + i)
    }

    pub fn home(&mut self) {
        self.cursor = self.line_start();
    }

    pub fn end(&mut self) {
        self.cursor = self.line_end();
    }

    /// Goes to the same column of the line that starts at `start`.
    fn go_to_line(&mut self, start: usize) {
        let column = self.text[self.line_start()..self.cursor].chars().count();
        let line = self.text[start..].split('\n').next().unwrap_or("");
        let offset: usize = line.chars().take(column).map(char::len_utf8).sum();
        self.cursor = start + offset;
    }

    /// Up one line, or to the previous entry from the first line.
    pub fn up(&mut self) {
        let start = self.line_start();
        if start > 0 {
            let above = self.text[..start - 1].rfind('\n').map_or(0, |i| i + 1);
            return self.go_to_line(above);
        }
        let (index, typed) = match self.browsing.take() {
            Some((0, typed)) => (0, typed),
            Some((index, typed)) => (index - 1, typed),
            None if self.history.is_empty() => return,
            None => (self.history.len() - 1, self.text.clone()),
        };
        self.set(&self.history[index].clone());
        self.browsing = Some((index, typed));
    }

    pub fn down(&mut self) {
        let end = self.line_end();
        if end < self.text.len() {
            return self.go_to_line(end + 1);
        }
        if let Some((index, typed)) = self.browsing.take() {
            if index + 1 < self.history.len() {
                self.set(&self.history[index + 1].clone());
                self.browsing = Some((index + 1, typed));
            } else {
                self.set(&typed);
            }
        }
    }

    /// The word with an @ that the cursor is at the end of: its start and the rest.
    pub fn mention(&self) -> Option<(usize, &str)> {
        let start = self.word_before();
        let word = self.text[start..self.cursor].strip_prefix('@')?;
        (!word.contains(char::is_whitespace)).then_some((start, word))
    }

    pub fn replace_from(&mut self, start: usize, text: &str) {
        self.text.replace_range(start..self.cursor, text);
        self.cursor = start + text.len();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_any_alphabet() {
        let mut e = Editor::default();
        e.insert("héllo мир");
        e.left();
        e.backspace();
        assert_eq!(e.text(), "héllo мр");
        e.delete_word();
        assert_eq!(e.text(), "héllo р");
        e.home();
        e.right();
        e.delete();
        assert_eq!(e.text(), "hllo р");
        e.insert("\r\n\u{1b}[2Jx");
        assert_eq!(e.text(), "h\n[2Jxllo р");
    }

    #[test]
    fn moves_through_lines_and_history() {
        let mut e = Editor::default();
        for text in ["one", "two"] {
            e.insert(text);
            e.take();
        }
        e.insert("abc\nd");
        e.up();
        assert_eq!(e.cursor(), 1);
        e.up();
        assert_eq!(e.text(), "two");
        e.up();
        e.up();
        assert_eq!(e.text(), "one");
        e.down();
        e.down();
        assert_eq!(e.text(), "abc\nd");
    }

    #[test]
    fn finds_mentions() {
        let mut e = Editor::default();
        e.insert("look at @src/ma");
        assert_eq!(e.mention(), Some((8, "src/ma")));
        e.replace_from(8, "@src/main.rs ");
        assert_eq!(e.text(), "look at @src/main.rs ");
        assert_eq!(e.mention(), None);
    }
}

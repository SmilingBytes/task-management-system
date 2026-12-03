//! Text input and forms: the building blocks of every dialog that asks for
//! something. Pure state; drawing lives in `draw`.

use ratatui::crossterm::event::KeyCode;

use super::keymap::Key;

/// A single-line text editor. The cursor is a character index.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextInput {
    chars: Vec<char>,
    cursor: usize,
}

impl TextInput {
    pub fn new(value: &str) -> TextInput {
        let chars: Vec<char> = value.chars().collect();
        TextInput { cursor: chars.len(), chars }
    }

    pub fn value(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn set(&mut self, value: &str) {
        *self = TextInput::new(value);
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.chars.is_empty()
    }

    /// Applies an editing key. Returns false when the key is not an editing key.
    pub fn handle(&mut self, key: Key) -> bool {
        match (key.code, key.ctrl) {
            (KeyCode::Char(c), false) if !key.alt => {
                self.chars.insert(self.cursor, c);
                self.cursor += 1;
            }
            (KeyCode::Backspace, _) | (KeyCode::Char('h'), true) => {
                if self.cursor > 0 {
                    self.cursor -= 1;
                    self.chars.remove(self.cursor);
                }
            }
            (KeyCode::Delete, _) => {
                if self.cursor < self.chars.len() {
                    self.chars.remove(self.cursor);
                }
            }
            (KeyCode::Left, _) => self.cursor = self.cursor.saturating_sub(1),
            (KeyCode::Right, _) => self.cursor = (self.cursor + 1).min(self.chars.len()),
            (KeyCode::Home, _) => self.cursor = 0,
            (KeyCode::End, _) => self.cursor = self.chars.len(),
            (KeyCode::Char('u'), true) => {
                self.chars.drain(..self.cursor);
                self.cursor = 0;
            }
            (KeyCode::Char('w'), true) => {
                let mut start = self.cursor;
                while start > 0 && self.chars[start - 1].is_whitespace() {
                    start -= 1;
                }
                while start > 0 && !self.chars[start - 1].is_whitespace() {
                    start -= 1;
                }
                self.chars.drain(start..self.cursor);
                self.cursor = start;
            }
            _ => return false,
        }
        true
    }
}

/// What a form field holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldKind {
    /// Free text. `multiline` fields can also be opened in `$EDITOR`.
    Text { input: TextInput, multiline: bool },
    /// One of a fixed list of `(value, label)` options.
    Choice { options: Vec<(String, String)>, index: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    pub key: String,
    pub label: String,
    pub kind: FieldKind,
    /// Shown under the form while this field has the focus.
    pub hint: String,
    /// Not drawn and skipped by tab.
    pub hidden: bool,
}

impl Field {
    pub fn text(key: &str, label: &str, value: &str) -> Field {
        let kind = FieldKind::Text { input: TextInput::new(value), multiline: false };
        Field { key: key.into(), label: label.into(), kind, hint: String::new(), hidden: false }
    }

    pub fn long(key: &str, label: &str, value: &str) -> Field {
        let kind = FieldKind::Text { input: TextInput::new(value), multiline: true };
        Field { key: key.into(), label: label.into(), kind, hint: String::new(), hidden: false }
    }

    /// A choice among `options`; `current` selects the starting value.
    pub fn choice(key: &str, label: &str, options: Vec<(String, String)>, current: &str) -> Field {
        let index = options.iter().position(|(v, _)| v == current).unwrap_or(0);
        Field {
            key: key.into(),
            label: label.into(),
            kind: FieldKind::Choice { options, index },
            hint: String::new(),
            hidden: false,
        }
    }

    /// A choice whose labels are the values themselves.
    pub fn pick(key: &str, label: &str, values: &[&str], current: &str) -> Field {
        Field::choice(key, label, values.iter().map(|v| (v.to_string(), v.to_string())).collect(), current)
    }

    pub fn hint(mut self, hint: &str) -> Field {
        self.hint = hint.to_string();
        self
    }

    pub fn value(&self) -> String {
        match &self.kind {
            FieldKind::Text { input, .. } => input.value(),
            FieldKind::Choice { options, index } => options.get(*index).map(|(v, _)| v.clone()).unwrap_or_default(),
        }
    }

    /// The text shown for this field.
    pub fn display(&self) -> String {
        match &self.kind {
            FieldKind::Text { input, .. } => input.value().replace('\n', " ⏎ "),
            FieldKind::Choice { options, index } => options.get(*index).map(|(_, l)| l.clone()).unwrap_or_default(),
        }
    }

    pub fn is_multiline(&self) -> bool {
        matches!(self.kind, FieldKind::Text { multiline: true, .. })
    }
}

/// What a key did to a form.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormEvent {
    /// The form consumed the key.
    Handled,
    Submit,
    Cancel,
    /// Open the focused multi-line field in the external editor.
    Editor,
    /// Not a form key; the owner may give it a meaning.
    Other(Key),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub title: String,
    pub fields: Vec<Field>,
    pub focus: usize,
    /// Validation message from the last failed submit.
    pub error: Option<String>,
    /// Key reminder drawn at the bottom.
    pub footer: String,
    /// What the form is about: a bold name and a muted line of facts.
    pub subtitle: Option<(String, String)>,
    /// The label of the primary button drawn beside the key reminder.
    pub button: Option<String>,
    /// The task branch, used to preview agent session names.
    pub branch: Option<String>,
}

impl Form {
    pub fn new(title: &str, fields: Vec<Field>) -> Form {
        Form {
            title: title.to_string(),
            fields,
            focus: 0,
            error: None,
            footer: "enter save · tab next · esc cancel".to_string(),
            subtitle: None,
            button: None,
            branch: None,
        }
    }

    pub fn get(&self, key: &str) -> String {
        self.fields.iter().find(|f| f.key == key).map(Field::value).unwrap_or_default()
    }

    /// The value, or `None` when it is blank.
    pub fn opt(&self, key: &str) -> Option<String> {
        Some(self.get(key).trim().to_string()).filter(|v| !v.is_empty())
    }

    pub fn set(&mut self, key: &str, value: &str) {
        if let Some(f) = self.fields.iter_mut().find(|f| f.key == key) {
            match &mut f.kind {
                FieldKind::Text { input, .. } => input.set(value),
                FieldKind::Choice { options, index } => {
                    *index = options.iter().position(|(v, _)| v == value).unwrap_or(*index);
                }
            }
        }
    }

    pub fn focused(&self) -> Option<&Field> {
        self.fields.get(self.focus)
    }

    fn step(&mut self, forward: bool) {
        let n = self.fields.len().max(1);
        for _ in 0..n {
            self.focus = if forward { (self.focus + 1) % n } else { (self.focus + n - 1) % n };
            if !self.fields.get(self.focus).is_some_and(|f| f.hidden) {
                break;
            }
        }
    }

    pub fn handle(&mut self, key: Key) -> FormEvent {
        match (key.code, key.ctrl) {
            (KeyCode::Esc, _) | (KeyCode::Char('c'), true) => return FormEvent::Cancel,
            (KeyCode::Enter, _) | (KeyCode::Char('s'), true) => return FormEvent::Submit,
            (KeyCode::Tab | KeyCode::Down, _) | (KeyCode::Char('n'), true) => self.step(true),
            (KeyCode::BackTab | KeyCode::Up, _) | (KeyCode::Char('p'), true) => self.step(false),
            (KeyCode::Char('e'), true) if self.focused().is_some_and(Field::is_multiline) => return FormEvent::Editor,
            _ => {
                let Some(field) = self.fields.get_mut(self.focus) else { return FormEvent::Other(key) };
                match &mut field.kind {
                    FieldKind::Text { input, .. } => {
                        if !input.handle(key) {
                            return FormEvent::Other(key);
                        }
                    }
                    FieldKind::Choice { options, index } => {
                        let n = options.len().max(1);
                        match (key.code, key.ctrl) {
                            (KeyCode::Right | KeyCode::Char('l' | ' '), false) => *index = (*index + 1) % n,
                            (KeyCode::Left | KeyCode::Char('h'), false) => *index = (*index + n - 1) % n,
                            _ => return FormEvent::Other(key),
                        }
                    }
                }
                self.error = None;
            }
        }
        FormEvent::Handled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn k(s: &str) -> Key {
        Key::parse(s).unwrap()
    }

    fn type_text(input: &mut TextInput, text: &str) {
        for c in text.chars() {
            assert!(input.handle(Key::char(c)));
        }
    }

    #[test]
    fn text_input_edits_at_the_cursor() {
        let mut i = TextInput::new("helo");
        assert_eq!(i.cursor(), 4);
        i.handle(k("left"));
        type_text(&mut i, "l");
        assert_eq!(i.value(), "hello");
        i.handle(k("home"));
        i.handle(k("delete"));
        assert_eq!(i.value(), "ello");
        i.handle(k("backspace"));
        assert_eq!(i.value(), "ello", "backspace at the start does nothing");
        i.handle(k("end"));
        i.handle(k("delete"));
        i.handle(k("right"));
        i.handle(k("backspace"));
        assert_eq!(i.value(), "ell");
        i.handle(k("ctrl-h"));
        assert_eq!(i.value(), "el");
        assert!(!i.handle(k("f5")));
        assert!(!i.handle(k("alt-x")));
        assert!(!i.is_empty());
    }

    #[test]
    fn text_input_handles_unicode_and_word_kills() {
        let mut i = TextInput::new("größe ändern  ");
        i.handle(k("ctrl-w"));
        assert_eq!(i.value(), "größe ");
        i.handle(k("ctrl-w"));
        assert_eq!(i.value(), "");
        i.set("one two");
        i.handle(k("left"));
        i.handle(k("left"));
        i.handle(k("left"));
        i.handle(k("ctrl-u"));
        assert_eq!(i.value(), "two");
        assert_eq!(i.cursor(), 0);
    }

    fn form() -> Form {
        Form::new(
            "Test",
            vec![
                Field::text("title", "Title", ""),
                Field::pick("stack", "Stack", &["backend", "frontend"], "frontend").hint("which side"),
                Field::long("goal", "Goal", "a\nb"),
            ],
        )
    }

    #[test]
    fn form_navigation_wraps() {
        let mut f = form();
        assert_eq!(f.handle(k("tab")), FormEvent::Handled);
        assert_eq!(f.focus, 1);
        assert_eq!(f.focused().unwrap().hint, "which side");
        f.handle(k("down"));
        f.handle(k("ctrl-n"));
        assert_eq!(f.focus, 0);
        f.handle(k("shift-tab"));
        assert_eq!(f.focus, 2);
        f.handle(k("up"));
        f.handle(k("ctrl-p"));
        assert_eq!(f.focus, 0);
    }

    #[test]
    fn form_edits_text_and_cycles_choices() {
        let mut f = form();
        for c in "Fix it".chars() {
            f.handle(Key::char(c));
        }
        assert_eq!(f.get("title"), "Fix it");
        f.handle(k("tab"));
        assert_eq!(f.get("stack"), "frontend");
        f.handle(k("l"));
        assert_eq!(f.get("stack"), "backend");
        f.handle(k("h"));
        f.handle(k("space"));
        f.handle(k("left"));
        f.handle(k("right"));
        assert_eq!(f.get("stack"), "backend");
        assert_eq!(f.handle(k("x")), FormEvent::Other(k("x")));
        assert_eq!(f.fields[1].display(), "backend");
        assert_eq!(f.fields[2].display(), "a ⏎ b");
        assert_eq!(f.get("missing"), "");
        assert_eq!(f.opt("title"), Some("Fix it".to_string()));
        f.set("title", "  ");
        assert_eq!(f.opt("title"), None);
        f.set("stack", "frontend");
        assert_eq!(f.get("stack"), "frontend");
        f.set("stack", "nope");
        assert_eq!(f.get("stack"), "frontend");
        f.set("missing", "ignored");
        assert_eq!(f.get("missing"), "");
    }

    #[test]
    fn form_submit_cancel_and_editor() {
        let mut f = form();
        assert_eq!(f.handle(k("enter")), FormEvent::Submit);
        assert_eq!(f.handle(k("ctrl-s")), FormEvent::Submit);
        assert_eq!(f.handle(k("esc")), FormEvent::Cancel);
        assert_eq!(f.handle(k("ctrl-c")), FormEvent::Cancel);
        // ctrl-e only means "editor" on a multi-line field.
        assert_eq!(f.handle(k("ctrl-e")), FormEvent::Other(k("ctrl-e")));
        f.focus = 2;
        assert_eq!(f.handle(k("ctrl-e")), FormEvent::Editor);
        f.error = Some("bad".into());
        f.handle(Key::char('x'));
        assert_eq!(f.error, None, "typing clears the validation message");
        f.fields[1].hidden = true;
        f.focus = 0;
        f.handle(k("tab"));
        assert_eq!(f.focus, 2, "tab skips hidden fields");
        f.handle(k("shift-tab"));
        assert_eq!(f.focus, 0);
        let mut empty = Form::new("Empty", vec![]);
        assert_eq!(empty.handle(k("x")), FormEvent::Other(k("x")));
        assert_eq!(empty.handle(k("tab")), FormEvent::Handled);
    }
}

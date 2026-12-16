//! A call of questions answered in the message box's place, as opencode's form answers them: a tab for each question
//! and a last one that reviews the answers and sends them together, or, for a lone question that takes one choice, its
//! choice sent the moment it is picked. Answers are held here until they are sent.

use lithium_client::data::{Question, Reply};
use opentui::input::{KeyCode, KeyEvent, Modifiers};

/// Its questions are those of the call without a reply, in their order.
#[derive(Debug)]
pub struct Call {
    /// The question shown, counting from the first of them; one past the last is the review.
    tab: usize,
    drafts: Vec<Draft>,
    /// While the user's own answer to the question shown is written in the line on its row.
    writing: bool,
}

#[derive(Clone, Debug, Default)]
struct Draft {
    mark: usize,
    /// In order.
    picked: Vec<u32>,
    /// As last written; the answer only while `wrote`.
    words: String,
    wrote: bool,
}

impl Draft {
    fn reply(&self) -> Option<Reply> {
        match self.wrote {
            true => Some(Reply::Wrote(self.words.clone())),
            false => (!self.picked.is_empty()).then(|| Reply::Chose(self.picked.clone())),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Choice(u32),
    /// The user's own answer, always the last.
    Own,
}

pub fn rows(question: &Question) -> Vec<Row> {
    let choices = (0..question.choices.len()).filter_map(|choice| u32::try_from(choice).ok()).map(Row::Choice);
    choices.chain([Row::Own]).collect()
}

/// A lone question that takes one choice has no tabs, and its answer goes the moment it is given.
pub fn single(questions: &[Question]) -> bool {
    matches!(questions, [question] if !question.several)
}

/// What a key does to the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// The mark, by rows.
    Move(isize),
    /// The row at that place: a choice is picked, or ticked where the question takes several, and the user's own answer
    /// is begun.
    Select(usize),
    /// The user's own answer begun with what was typed on its row.
    Write(char),
    /// To another tab, the review counting as one; the user's own answer kept as written.
    Tab(isize),
    /// The user's own answer given.
    Give,
    /// The user's own answer left, kept as written.
    Close,
    /// Left for the choice above it.
    Leave,
    /// Every answer sent, from the review.
    Submit,
    /// The call put away unanswered.
    Dismiss,
}

pub enum Outcome {
    Kept,
    /// The user's own answer is written from these words.
    Writes(String),
    Sends(Vec<Reply>),
    Dismisses,
}

impl Call {
    pub fn new(questions: usize) -> Self {
        Self { tab: 0, drafts: vec![Draft::default(); questions], writing: false }
    }

    pub fn writing(&self) -> bool {
        self.writing
    }

    /// `None` on the review.
    pub fn question<'a>(&self, questions: &'a [Question]) -> Option<&'a Question> {
        questions.get(self.tab)
    }

    pub fn tab(&self) -> usize {
        self.tab
    }

    pub fn mark(&self) -> usize {
        self.draft().map_or(0, |draft| draft.mark)
    }

    /// Whether any answer is picked or written and yet to be sent.
    pub fn begun(&self) -> bool {
        self.drafts.iter().any(|draft| !draft.picked.is_empty() || !draft.words.is_empty())
    }

    pub fn picked(&self) -> &[u32] {
        self.draft().map_or(&[], |draft| &draft.picked)
    }

    /// The user's own answer as last written, and whether it is the answer.
    pub fn words(&self) -> (&str, bool) {
        self.draft().map_or(("", false), |draft| (&draft.words, draft.wrote))
    }

    /// The answer held for the question at `at`.
    pub fn reply(&self, at: usize) -> Option<Reply> {
        self.drafts.get(at)?.reply()
    }

    fn draft(&self) -> Option<&Draft> {
        self.drafts.get(self.tab)
    }

    /// `None` where the key is none of the call's.
    pub fn act_of(&self, key: &KeyEvent, questions: &[Question]) -> Option<Act> {
        let tabbed = !single(questions);
        let back = tabbed && (key.matches("shift+tab") || key.matches("left") || key.matches("h"));
        let on = tabbed && !back && (key.matches("tab") || key.matches("right") || key.matches("l"));
        let to = |back: bool, on: bool| (back || on).then_some(Act::Tab(if back { -1 } else { 1 }));
        if self.writing {
            // Left and right move through the words, and h and l are among them.
            let back = tabbed && key.matches("shift+tab");
            let on = tabbed && !back && key.matches("tab");
            return match () {
                () if key.matches("enter") => Some(Act::Give),
                () if key.matches("escape") => Some(Act::Close),
                () if key.matches("up") => Some(Act::Leave),
                () => to(back, on),
            };
        }
        if key.matches("escape") {
            return Some(Act::Dismiss);
        }
        let Some(question) = self.question(questions) else {
            return if key.matches("enter") { Some(Act::Submit) } else { to(back, on) };
        };
        let count = rows(question).len();
        let typed = typed_char(key);
        // As opencode's form: what is typed on the row of the user's own answer begins it.
        if self.mark() + 1 == count
            && let Some(typed) = typed.filter(|typed| *typed != ' ')
        {
            return Some(Act::Write(typed));
        }
        let digit = typed.and_then(|typed| typed.to_digit(10)).map(|digit| digit as usize);
        let digit = digit.filter(|&digit| digit > 0 && digit <= count.min(9));
        match () {
            () if key.matches("up") || key.matches("k") => Some(Act::Move(-1)),
            () if key.matches("down") || key.matches("j") => Some(Act::Move(1)),
            () if key.matches("enter") || (question.several && key.matches("space")) => Some(Act::Select(self.mark())),
            () => digit.map(|digit| Act::Select(digit - 1)).or_else(|| to(back, on)),
        }
    }

    /// `line` is what the line of the user's own answer holds.
    pub fn act(&mut self, questions: &[Question], act: Act, line: &str) -> Outcome {
        let single = single(questions);
        let tabs = if single { 1 } else { questions.len() + 1 };
        let Some(question) = self.question(questions) else {
            return match act {
                Act::Tab(by) => self.go(by, tabs),
                Act::Submit => match self.drafts.iter().map(Draft::reply).collect::<Option<Vec<_>>>() {
                    Some(replies) => Outcome::Sends(replies),
                    // The review sends nothing while a question has no answer, and goes to the first that has none.
                    None => {
                        self.tab = self.drafts.iter().position(|draft| draft.reply().is_none()).unwrap_or_default();
                        Outcome::Kept
                    }
                },
                Act::Dismiss => Outcome::Dismisses,
                _ => Outcome::Kept,
            };
        };
        let (rows, several) = (rows(question), question.several);
        // A click on a row while the user's own answer is written.
        if self.writing && matches!(act, Act::Select(_)) {
            self.keep(line);
        }
        let tab = self.tab;
        let Some(draft) = self.drafts.get_mut(tab) else { return Outcome::Kept };
        match act {
            Act::Move(by) => {
                draft.mark = (draft.mark + rows.len()).saturating_add_signed(by) % rows.len();
                Outcome::Kept
            }
            Act::Select(row) => {
                draft.mark = row;
                match rows.get(row) {
                    Some(&Row::Choice(choice)) if several => {
                        match draft.picked.binary_search(&choice) {
                            Ok(at) => _ = draft.picked.remove(at),
                            Err(at) => draft.picked.insert(at, choice),
                        }
                        draft.wrote = false;
                        Outcome::Kept
                    }
                    Some(&Row::Choice(choice)) => {
                        draft.picked = vec![choice];
                        draft.wrote = false;
                        if single { Outcome::Sends(vec![Reply::Chose(vec![choice])]) } else { self.go(1, tabs) }
                    }
                    Some(Row::Own) => {
                        let words = draft.words.clone();
                        self.writing = true;
                        Outcome::Writes(words)
                    }
                    None => Outcome::Kept,
                }
            }
            Act::Write(typed) => {
                let words = format!("{}{typed}", draft.words);
                self.writing = true;
                Outcome::Writes(words)
            }
            Act::Give => match self.keep(line) {
                Some(words) if single => Outcome::Sends(vec![Reply::Wrote(words)]),
                Some(_) if !several => self.go(1, tabs),
                _ => Outcome::Kept,
            },
            Act::Close => {
                self.keep(line);
                Outcome::Kept
            }
            Act::Leave => {
                self.keep(line);
                if let Some(draft) = self.drafts.get_mut(tab) {
                    draft.mark = rows.len().saturating_sub(2);
                }
                Outcome::Kept
            }
            Act::Tab(by) => {
                if self.writing {
                    self.keep(line);
                }
                self.go(by, tabs)
            }
            Act::Submit => Outcome::Kept,
            Act::Dismiss => Outcome::Dismisses,
        }
    }

    /// Writing ends with `line` as the user's own answer to the question shown, in place of its choices; or, with none
    /// written, with no answer of the user's own. The words where there are some.
    fn keep(&mut self, line: &str) -> Option<String> {
        self.writing = false;
        let draft = self.drafts.get_mut(self.tab)?;
        draft.words = line.to_owned();
        draft.wrote = !line.trim().is_empty();
        if !draft.wrote {
            return None;
        }
        draft.picked.clear();
        Some(draft.words.clone())
    }

    fn go(&mut self, by: isize, tabs: usize) -> Outcome {
        self.tab = (self.tab + tabs).saturating_add_signed(by) % tabs;
        self.writing = false;
        Outcome::Kept
    }
}

pub fn typed_char(key: &KeyEvent) -> Option<char> {
    match key.code {
        KeyCode::Char(typed) if (key.modifiers.without_locks() & !Modifiers::SHIFT).is_empty() => Some(typed),
        _ => None,
    }
}

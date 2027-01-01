//! A call of questions as the user answers them: the answers stay together until the user submits them, and moving to
//! an answer never sends it.

use super::{REVIEW, SUBMIT, Tap};
use crate::data::{Question, Reply};
use crate::keys::{Hint, Key, KeyCode, Modifiers, Press};

/// Its questions are those of the call without a reply, in their order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// The question shown, counting from the first of them; one past the last is the review.
    tab: usize,
    drafts: Vec<Draft>,
    /// While the user's own answer to the question shown is written in the line on its row.
    writing: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Draft {
    mark: Option<usize>,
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

/// A question or the final review, as shown above a group of questions.
pub struct Tab {
    pub name: String,
    pub answered: bool,
    pub target: Tap,
}

/// What a key does to the call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    /// The mark, by rows.
    Move(isize),
    Mark(usize),
    /// The row at that place: a choice is picked, or ticked where the question takes several, and the user's own answer
    /// is begun.
    Select(usize),
    /// The user's own answer begun with what was typed on its row.
    Write(char),
    /// To another tab, the review counting as one; the user's own answer kept as written.
    Tab(isize),
    /// The user's own answer given.
    Give,
    /// Left for the choice above it.
    Leave,
    /// Every answer sent, from the review.
    Submit,
}

pub enum Outcome {
    Kept,
    /// The user's own answer is written from these words.
    Writes(String),
    Sends(Vec<Reply>),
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

    /// The last tab opens the review. Only a click made with the answers in view can submit them.
    pub fn tabs(&self, questions: &[Question], one_line: impl Fn(&str) -> String) -> impl Iterator<Item = Tab> {
        let jump = |to| Tap::Tab { tab: self.tab, to };
        let tabs = questions.iter().enumerate().map(move |(at, question)| Tab {
            name: tab_name(at, &one_line(&question.header)),
            answered: self.reply(at).is_some(),
            target: jump(at),
        });
        let (label, target) =
            if self.tab == questions.len() { (SUBMIT, Tap::Submit) } else { (REVIEW, jump(questions.len())) };
        tabs.chain([Tab { name: label.to_owned(), answered: false, target }])
    }

    pub fn mark(&self) -> Option<usize> {
        self.draft()?.mark
    }

    pub fn pause(&mut self, line: &str) {
        if self.writing {
            self.keep(line);
        }
        if self.tab == self.drafts.len() {
            self.tab = 0;
        }
        if let Some(draft) = self.drafts.get_mut(self.tab) {
            draft.mark = None;
        }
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
    pub fn act_of(&self, key: &Press, questions: &[Question]) -> Option<Act> {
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
                () if key.matches("up") => Some(Act::Leave),
                () => to(back, on),
            };
        }
        let Some(question) = self.question(questions) else {
            return if key.matches("enter") { Some(Act::Submit) } else { to(back, on) };
        };
        let count = rows(question).len();
        let typed = typed_char(key);
        // As opencode's form: what is typed on the row of the user's own answer begins it.
        if self.mark() == Some(count - 1)
            && let Some(typed) = typed.filter(|typed| *typed != ' ')
        {
            return Some(Act::Write(typed));
        }
        let digit = typed.and_then(|typed| typed.to_digit(10)).map(|digit| digit as usize);
        let digit = digit.filter(|&digit| digit > 0 && digit <= count.min(9));
        match () {
            () if key.matches("up") || key.matches("k") => Some(Act::Move(-1)),
            () if key.matches("down") || key.matches("j") => Some(Act::Move(1)),
            () if key.matches("enter") || (question.several && key.matches("space")) => self.mark().map(Act::Select),
            () => digit.map(|digit| Act::Mark(digit - 1)).or_else(|| to(back, on)),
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
                _ => Outcome::Kept,
            };
        };
        let (rows, several) = (rows(question), question.several);
        // A click on a row while the user's own answer is written.
        if self.writing && matches!(act, Act::Mark(_) | Act::Select(_)) {
            self.keep(line);
        }
        let tab = self.tab;
        let Some(draft) = self.drafts.get_mut(tab) else { return Outcome::Kept };
        match act {
            Act::Move(by) => {
                draft.mark = Some(match draft.mark {
                    Some(mark) => (mark + rows.len()).saturating_add_signed(by) % rows.len(),
                    None if by < 0 => rows.len() - 1,
                    None => 0,
                });
                Outcome::Kept
            }
            Act::Mark(row) => {
                draft.mark = Some(row);
                Outcome::Kept
            }
            Act::Select(row) => {
                draft.mark = Some(row);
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
            Act::Leave => {
                self.keep(line);
                if let Some(draft) = self.drafts.get_mut(tab) {
                    draft.mark = Some(rows.len().saturating_sub(2));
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
        }
    }

    /// Writing ends with every answer as it was before it began.
    pub fn abandon(&mut self) {
        self.writing = false;
    }

    /// Writing ends with `line` as the user's own answer to the question shown, in place of its choices; or, with none
    /// written, with no answer of the user's own. The words where there are some.
    fn keep(&mut self, line: &str) -> Option<String> {
        self.writing = false;
        let draft = self.drafts.get_mut(self.tab)?;
        draft.words = line.to_owned();
        draft.wrote = super::written(line);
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

/// The character the press types, with Shift part of it, where no other modifier is held.
pub fn typed_char(key: &Press) -> Option<char> {
    let key = Key::new(key.code, key.modifiers);
    match key.code() {
        KeyCode::Char(typed) if key.modifiers() == Modifiers::NONE => Some(typed),
        _ => None,
    }
}

/// For what is shown and marked, as opencode's form names them.
pub fn hints(call: &Call, questions: &[Question]) -> Vec<Hint> {
    let single = single(questions);
    let tab = (!single).then(|| Hint::control("tab", "next"));
    let enter = |does| Some(Hint::control("enter", does));
    let hints = match call.question(questions) {
        None => [tab, enter("submit"), Some(BACK), None],
        Some(question) if call.writing() => [tab, enter(gives(question, single)), Some(BACK), None],
        Some(question) => {
            let choose = match call.mark().and_then(|at| rows(question).get(at).copied()) {
                None => Some(Hint::own("enter", "choose")),
                Some(Row::Own) => enter("write"),
                Some(Row::Choice(_)) if question.several => enter("toggle"),
                Some(Row::Choice(_)) if single => enter("submit"),
                Some(Row::Choice(_)) => enter("confirm"),
            };
            [tab, Some(Hint::own("↑↓", "select")), choose, Some(BACK)]
        }
    };
    let mut hints: Vec<_> = hints.into_iter().flatten().collect();
    if !call.writing() {
        if let Some(question) = call.question(questions)
            && call.mark() != Some(question.choices.len())
        {
            let count = (question.choices.len() + 1).min(9);
            let mut number = Hint::own("1", "move to answer");
            if count > 1 {
                number.key = format!("1-{count}").into();
            }
            hints.push(number);
        }
        hints.push(STOP_TURN);
    }
    hints
}

/// What giving the user's own answer to the question does.
pub fn gives(question: &Question, single: bool) -> &'static str {
    match () {
        () if single => "submit",
        () if question.several => "done",
        () => "confirm",
    }
}

/// Over a lone question: whose it is where it is a task's, and its header. Empty where it has neither.
pub fn heading(asker: Option<&str>, question: &Question, one_line: impl Fn(&str) -> String) -> String {
    let parts = [asker.map(&one_line), Some(one_line(&question.header))];
    parts.into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}

/// A question on the review of its call: its header, or its text where it has none.
pub fn named(question: &Question, one_line: impl Fn(&str) -> String) -> String {
    let header = one_line(&question.header);
    if header.is_empty() { one_line(&question.text) } else { header }
}

const BACK: Hint = Hint::control("esc", "back");
const STOP_TURN: Hint = Hint::control(crate::keys::DISCARD, "stop turn");

/// The words of a reply: the labels of the choices picked, or what the user wrote, each made one line by `one_line`.
pub fn reply_words(question: &Question, reply: &Reply, one_line: impl Fn(&str) -> String) -> String {
    match reply {
        Reply::Chose(chosen) => {
            let labels = chosen.iter().filter_map(|&choice| question.choices.get(choice as usize));
            labels.map(|choice| one_line(&choice.label)).collect::<Vec<_>>().join(", ")
        }
        Reply::Wrote(words) => one_line(words),
    }
}

/// Before a choice of a question that takes several, ticked or not.
pub const TICKED: &str = "[✓] ";
pub const UNTICKED: &str = "[ ] ";

/// After the choice picked where only one may be.
pub const PICKED: &str = " ✓";

/// A question's name on its tab: its header, or where it has none, its place.
pub fn tab_name(at: usize, header: &str) -> String {
    match header.trim() {
        "" => format!("Question {}", at + 1),
        header => header.to_owned(),
    }
}

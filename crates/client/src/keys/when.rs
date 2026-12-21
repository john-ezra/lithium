//! A rule's `when`: names of what has the keys and what is under way, joined with `!`, `&&`, `||`, and parentheses.

const DEPTH_MOST: usize = 64;

/// A name the app does not know holds nowhere.
#[derive(Clone, Debug)]
pub(super) enum When {
    Name(String),
    Not(Box<When>),
    And(Box<When>, Box<When>),
    Or(Box<When>, Box<When>),
}

#[derive(Debug, PartialEq)]
enum Token {
    Name(String),
    Not,
    And,
    Or,
    Open,
    Close,
}

impl When {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let tokens = tokens(text)?;
        let mut at = 0;
        let when = Self::or(&tokens, &mut at, 0)?;
        (at == tokens.len()).then_some(when)
    }

    fn or(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut left = Self::and(tokens, at, depth)?;
        while tokens.get(*at) == Some(&Token::Or) {
            *at += 1;
            left = Self::Or(Box::new(left), Box::new(Self::and(tokens, at, depth)?));
        }
        Some(left)
    }

    fn and(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut left = Self::unary(tokens, at, depth)?;
        while tokens.get(*at) == Some(&Token::And) {
            *at += 1;
            left = Self::And(Box::new(left), Box::new(Self::unary(tokens, at, depth)?));
        }
        Some(left)
    }

    fn unary(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        let mut nots = 0;
        while tokens.get(*at) == Some(&Token::Not) {
            *at += 1;
            nots += 1;
            if nots > DEPTH_MOST {
                return None;
            }
        }
        let mut when = Self::primary(tokens, at, depth)?;
        for _ in 0..nots {
            when = Self::Not(Box::new(when));
        }
        Some(when)
    }

    fn primary(tokens: &[Token], at: &mut usize, depth: usize) -> Option<Self> {
        if depth > DEPTH_MOST {
            return None;
        }
        match tokens.get(*at)? {
            Token::Name(name) => {
                *at += 1;
                Some(Self::Name(name.clone()))
            }
            Token::Open => {
                *at += 1;
                let when = Self::or(tokens, at, depth + 1)?;
                (tokens.get(*at) == Some(&Token::Close)).then(|| *at += 1)?;
                Some(when)
            }
            _ => None,
        }
    }

    pub(super) fn holds(&self, context: &KeyContext) -> bool {
        match self {
            Self::Name(name) if name == "true" => true,
            Self::Name(name) if name == "false" => false,
            Self::Name(name) => context.holds(name),
            Self::Not(when) => !when.holds(context),
            Self::And(left, right) => left.holds(context) && right.holds(context),
            Self::Or(left, right) => left.holds(context) || right.holds(context),
        }
    }

    /// Written `false`, which leaves its command with no key.
    pub(super) fn never(&self) -> bool {
        matches!(self, Self::Name(name) if name == "false")
    }
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut rest = text;
    while let Some(character) = rest.chars().next() {
        let (token, length) = match character {
            _ if character.is_whitespace() => {
                rest = &rest[character.len_utf8()..];
                continue;
            }
            '&' if rest.starts_with("&&") => (Token::And, 2),
            '|' if rest.starts_with("||") => (Token::Or, 2),
            '!' => (Token::Not, 1),
            '(' => (Token::Open, 1),
            ')' => (Token::Close, 1),
            _ if character.is_ascii_alphabetic() || character == '_' => {
                let length = rest
                    .find(|character: char| !(character.is_ascii_alphanumeric() || "_.-".contains(character)))
                    .unwrap_or(rest.len());
                (Token::Name(rest[..length].to_owned()), length)
            }
            _ => return None,
        };
        tokens.push(token);
        rest = &rest[length..];
    }
    (!tokens.is_empty()).then_some(tokens)
}

/// What a rule's `when` can name, as the app finds it when a key is pressed.
#[derive(Clone, Copy, Debug, Default)]
pub struct KeyContext {
    pub terminal_focus: bool,
    pub terminal_open: bool,
    pub composer: bool,
    pub turn: bool,
    pub draft: bool,
    /// Also false while the message box edits or answers something.
    pub empty: bool,
}

impl KeyContext {
    pub fn holds(&self, name: &str) -> bool {
        match name {
            "terminalFocus" => self.terminal_focus,
            "terminalOpen" => self.terminal_open,
            "composerFocus" | "editableFocus" => self.composer,
            "turnRunning" => self.turn,
            "draftThreadRoute" => self.draft,
            "composerEmpty" => self.empty,
            _ => false,
        }
    }
}

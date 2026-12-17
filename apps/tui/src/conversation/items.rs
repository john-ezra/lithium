//! Build, update and refit the same widgets for snapshots and streaming changes. The timeline owns their order,
//! selection and scroll position.
use super::*;
use crate::accounts::provider_name;
use crate::fit::pre_wrapped;
use crate::{input, todos};
use lithium_client::data::{Switch, Todo};
use std::iter;

impl Conversation {
    pub(super) fn way_to_show(&self, app: &App, thread: &Thread, item: &Item) -> ItemDisplay {
        let theme = self.theme(app);
        if let Some(call) = item.request.as_ref().and_then(|request| request.call)
            && let Some(ItemDisplay::Own { body: Body::Step(step), .. }) = self.items.get(&call)
            && step.thought.is_none()
        {
            return ItemDisplay::Through(call);
        }
        let (column, body) = Body::new(app, item, thread, &theme, &self.replies);
        match &body {
            Body::Plain(_) if !item.text.trim().is_empty() => self.steps.text(&column, [Mark::Message(item.id)], |_| 0),
            Body::Step(step) => self.steps.row(&step.lines.row, Mark::Step(item.id)),
            _ => {}
        }
        self.column.add(&column);
        ItemDisplay::Own { column, body, attached: 0, gallery: None }
    }

    pub(super) fn draw_item(&mut self, app: &App, id: ItemId) {
        let theme = self.theme(app);
        let (thread, theme, room) = (&self.thread.read(), &theme, self.step_room(id));
        let picture_room = self.picture_room();
        let Some(item) = item(thread, id) else { return };
        if let Some(skills) = self.skills.get_mut() {
            skills.observe(item);
        }
        let Some(display @ ItemDisplay::Own { .. }) = self.items.get_mut(&id) else { return };
        #[cfg(test)]
        self.redrawn.push(id);
        let drawing =
            Drawing { room, thread, marked: self.marked, opened: &self.opened, contents: &self.contents, theme };
        let finish = item.kind == ItemKind::AssistantText
            && item.state != ItemState::Open
            && !item.text.trim().is_empty()
            && !self.codes.contains_key(&id);
        let Drawn { hung, codes } = display.update(app, item, &drawing, &mut self.pictures, picture_room, finish);
        if let Some(blocks) = codes
            && let ItemDisplay::Own { column, body: Body::Markdown(markdown, _), .. } = display
        {
            let marks = iter::once(Mark::Message(id)).chain((0..blocks.len()).map(|at| Mark::Code(id, at)));
            let (markdown, under) = (markdown.clone(), blocks.clone());
            self.steps.text(column, marks, move |y| {
                let y = f64::from(y) - markdown.rect().screen_y;
                let holds = |block: &usize| {
                    block_place(&markdown, *block).is_some_and(|(above, rows)| y >= above && y < above + rows)
                };
                under.iter().position(holds).map_or(0, |at| at + 1)
            });
            self.codes.insert(id, blocks);
        }
        for (hangs, hung) in hung {
            self.choosable(app, hangs, hung);
        }
        self.place(id);
    }

    fn step_room(&self, id: ItemId) -> usize {
        let indent = if self.gathered.contains_key(&id) { usize::from(GLANCE_INDENT) } else { 0 };
        self.conversation_room().saturating_sub(indent)
    }

    /// In one pass over the thread, since a thread may hold thousands of items.
    pub(super) fn refit_items(&mut self, app: &App) {
        let theme = self.theme(app);
        let thread = &self.thread.read();
        let mut drawing = Drawing {
            room: 0,
            thread,
            marked: self.marked,
            opened: &self.opened,
            contents: &self.contents,
            theme: &theme,
        };
        let asking = asking(thread).map(|request| request.id);
        let mut open: HashMap<ItemId, &Item> = HashMap::new();
        for item in thread.items.iter().filter(|item| item.state == ItemState::Open) {
            if let Some(call) = item.request.as_ref().and_then(|request| request.call) {
                open.entry(call).or_insert(item);
            }
        }
        for item in &thread.items {
            if let Some(ItemDisplay::Own {
                body: body @ (Body::Step(_) | Body::Request { .. } | Body::Question { .. }),
                ..
            }) = self.items.get(&item.id)
            {
                #[cfg(test)]
                self.redrawn.push(item.id);
                drawing.room = self.step_room(item.id);
                draw_rows(body, app, item, open.get(&item.id).copied(), asking, &drawing);
            }
        }
    }
}

impl Body {
    fn new(app: &App, item: &Item, thread: &Thread, theme: &Theme, replies: &Replies) -> (View, Self) {
        let column = match item.kind {
            ItemKind::UserMessage if !thread.is_wake(item.id) => said(app, theme, theme.accent),
            _ => View::new(app).column().padding_edge(Edge::Left, INDENT),
        };
        let body = match item.kind {
            ItemKind::UserMessage if thread.is_wake(item.id) => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Wake(words)
            }
            ItemKind::UserMessage => {
                if thread.parent_task() == Some(item.id) {
                    column.add(&Text::new(app, "Task from its parent").fg(theme.muted).italic());
                }
                let typed = Text::new(app, "");
                column.add(&typed);
                Body::Plain(typed)
            }
            ItemKind::AssistantText => {
                let markdown = Markdown::new(app).syntax_theme(theme::syntax());
                markdown.colors(said_colors(theme));
                replies.hook_links(&markdown, item.id);
                let said = Said::default();
                let places = said.places.clone();
                // OpenTUI lets go of the widget of a block that is gone only after it has asked for the widget of the
                // block in its place, so a gallery given for both would be let go of. Each asking is given a holder
                // of its own, which the gallery moves into, but for the block that still has the gallery's holder.
                markdown.code_block_renderer(blocks::PICTURES, move |block| {
                    let gallery = places.borrow().get(block.code.trim().parse::<usize>().ok()?)?.clone();
                    let held = block.previous.filter(|held| gallery.parent().as_ref() == Some(*held)).cloned();
                    Some(held.unwrap_or_else(|| View::new(block.app).child(&gallery).as_any()))
                });
                column.add(&markdown);
                Body::Markdown(markdown, said)
            }
            ItemKind::ToolCall | ItemKind::Thinking | ItemKind::Todos | ItemKind::Setup => {
                let view = View::new(app).column();
                let lines = Lines::new(app, &view);
                let thought = (item.kind == ItemKind::Thinking).then(|| {
                    let markdown = Markdown::new(app).syntax_theme(theme::syntax());
                    let muted = theme.muted;
                    markdown.colors(MarkdownColors {
                        text: muted,
                        heading: muted,
                        emphasis: muted,
                        ..said_colors(theme)
                    });
                    let whole = View::new(app).padding_edge(Edge::Left, GLANCE_INDENT).child(&markdown).visible(false);
                    view.add(&whole);
                    Thought { whole, markdown, held: 0 }
                });
                column.add(&view);
                Body::Step(Step { view, lines, thought, away: false })
            }
            ItemKind::PermissionRequest => {
                let inside = View::new(app).column();
                let lines = Lines::new(app, &inside);
                let line = quote(app, theme.warning, &inside);
                column.add(&line);
                Body::Request { line, lines }
            }
            ItemKind::Question => {
                // Broken into rows that fit before it is shown.
                let rows = Text::new(app, "").wrap(WrapMode::None);
                let line = quote(app, theme.warning, &rows);
                column.add(&line);
                Body::Question { line, rows }
            }
            ItemKind::Wake | ItemKind::Interruption | ItemKind::Compaction | ItemKind::Cleared | ItemKind::Switched => {
                let words = Text::new(app, "").fg(theme.muted);
                column.add(&quote(app, theme.muted, &words));
                Body::Note(words)
            }
            ItemKind::Notice => {
                let words = Text::new(app, "").fg(theme.warning);
                column.add(&quote(app, theme.warning, &words));
                Body::Note(words)
            }
            ItemKind::Failure => {
                let failure = Text::new(app, "").fg(theme.error);
                column.add(&quote(app, theme.error, &failure));
                Body::Failure(failure)
            }
        };
        (column, body)
    }
}

#[derive(Default)]
struct Drawn {
    hung: Vec<(Hangs, Range<usize>)>,
    codes: Option<Vec<usize>>,
}

impl ItemDisplay {
    fn update(
        &mut self,
        app: &App,
        item: &Item,
        drawing: &Drawing,
        pictures: &mut Pictures,
        picture_room: usize,
        finish: bool,
    ) -> Drawn {
        let Self::Own { column, body, attached, gallery } = self else { return Drawn::default() };
        let Drawing { thread, theme, room, .. } = *drawing;
        let id = item.id;
        let mut codes = None;
        let mut hung = Vec::new();
        match body {
            Body::Plain(text) => {
                // A message of pictures alone keeps no empty row above them.
                let said = shown_text(item).into_owned();
                text.visible(!said.is_empty()).set_text(said);
            }
            Body::Note(text) => {
                // As T3 Code marks where a new provider session started, and where the thread went on with another.
                let words = match (&item.switch, item.kind) {
                    (Some(Switch { from, to }), _) => {
                        let (from, to) = (provider_name(from), provider_name(to));
                        format!("Context handoff · {} → {}", one_line(app, from), one_line(app, to))
                    }
                    (None, ItemKind::Cleared) => "New session".to_owned(),
                    (None, _) => printable(&item.text),
                };
                text.set_text(words);
            }
            Body::Wake(text) => {
                text.set_text(wake_line(app, thread, item.id).unwrap_or_default());
            }
            Body::Failure(text) => {
                text.set_text(format!("Turn failed: {}", printable(&item.text)));
            }
            Body::Markdown(markdown, reply) => {
                let read = (item.text.len() != reply.held).then(|| blocks::read(&item.text));
                if let Some(read) = &read {
                    let said = reply.hang(app, pictures, id, &read.galleries, room);
                    hung.extend(said.into_iter().enumerate().map(|(at, hung)| (Hangs::Said(id, at), hung)));
                    markdown.set_markdown(&*read.drawn);
                    reply.held = item.text.len();
                }
                markdown.streaming(item.state == ItemState::Open);
                if finish {
                    let read = read.unwrap_or_else(|| blocks::read(&item.text));
                    codes = Some(read.code_blocks.iter().map(|code| code.block).collect());
                }
            }
            Body::Step(_) | Body::Request { .. } | Body::Question { .. } => {
                if let Body::Step(Step { thought: Some(Thought { markdown, held, .. }), .. }) = body {
                    if let Some(new) = item.text.get(*held..).filter(|new| !new.is_empty()) {
                        markdown.append(new);
                    }
                    *held = item.text.len();
                    markdown.streaming(item.state == ItemState::Open);
                }
                let asking = asking(thread).map(|request| request.id);
                draw_rows(body, app, item, open_request_about(thread, id), asking, drawing);
            }
        }
        if let Body::Plain(_) | Body::Markdown(..) = body {
            let unmarked = if let Body::Plain(_) = body { theme.surface } else { Color::TRANSPARENT };
            column.bg(if drawing.marked == Some(Mark::Message(id)) { theme.highlight_bg } else { unmarked });
        }
        if let Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) = body {
            for attachment in &item.attachments[*attached..] {
                let label = attachment_text(attachment);
                match picture::pictured(attachment) {
                    Some(kept) => {
                        let gallery = gallery.get_or_insert_with(|| {
                            let gallery = Gallery::sent(app);
                            column.add(&gallery.view);
                            gallery
                        });
                        let at = gallery.add(app, pictures, kept, &label, picture_room);
                        hung.push((Hangs::Under(id), at..at + 1));
                    }
                    None => _ = column.add(&Text::new(app, label).fg(theme.muted)),
                }
            }
            *attached = item.attachments.len();
        }
        Drawn { hung, codes }
    }
}

struct Drawing<'a> {
    room: usize,
    thread: &'a Thread,
    marked: Option<Mark>,
    opened: &'a HashSet<ItemId>,
    contents: &'a HashMap<ContentHash, FetchState>,
    theme: &'a Theme,
}

/// `open` is the oldest request still open about it.
fn draw_rows(body: &Body, app: &App, item: &Item, open: Option<&Item>, asking: Option<ItemId>, drawing: &Drawing) {
    let Drawing { room, theme, .. } = *drawing;
    match body {
        Body::Step(Step { lines, thought, .. }) => {
            let chosen = drawing.marked == Some(Mark::Step(item.id));
            lines.row.bg(if chosen { theme.highlight_bg } else { Color::TRANSPARENT });
            let room = lines.choose(room, chosen);
            let opened = drawing.opened.contains(&item.id);
            if let Some(thought) = thought {
                lines.show(app, room, THOUGHT.fg(theme.muted), &steps::opening(&item.text), "", true);
                thought.whole.visible(opened);
                return;
            }
            if item.kind == ItemKind::Todos {
                lines.show_todos(app, room, &item.todos, opened, theme);
                return;
            }
            if item.kind == ItemKind::Setup {
                draw_setup(lines, app, room, item, opened, drawing);
                return;
            }
            let Some(request) = open else {
                let output = if item.state == ItemState::Failed { theme.error } else { theme.muted };
                if opened {
                    lines.show_whole(app, room, call_mark(item.state, theme), &item.text);
                    lines.unfold(app, room, item, drawing, output);
                } else {
                    let done = item.state != ItemState::Open;
                    lines.show(app, room, call_mark(item.state, theme), &item.text, "", done);
                    lines.under.visible(false);
                }
                return;
            };
            lines.show_request(app, room, request, asking == Some(request.id), theme);
        }
        Body::Request { line, lines } => {
            let asks = asking == Some(item.id);
            line.border_color(if asks { theme.warning } else { theme.muted });
            lines.show_request(app, room.saturating_sub(QUOTED), item, asks, theme);
        }
        Body::Question { line, rows } => {
            let asks = asking == Some(item.id);
            line.border_color(if asks { theme.warning } else { theme.muted });
            rows.set_text(questions_shown(app, room.saturating_sub(QUOTED), item, asks, theme));
        }
        Body::Plain(_) | Body::Note(_) | Body::Wake(_) | Body::Failure(_) | Body::Markdown(..) => {}
    }
}

/// Shown as T3 Code's setup card shows it: what is running, the last lines it printed while it runs, and why it failed
/// where it did. Opened once it has ended, it shows the command and all it printed.
fn draw_setup(lines: &Lines, app: &App, room: usize, item: &Item, opened: bool, drawing: &Drawing) {
    let theme = drawing.theme;
    let command = match &item.input {
        Some(Input::Command { command: Attachment::Inline { text, .. } }) => text.trim(),
        _ => "",
    };
    // A running one has nothing kept to show whole yet, so it shows what it prints as it runs.
    let whole = opened && item.state != ItemState::Open;
    let line = if command.is_empty() || whole { item.text.clone() } else { format!("{} · {command}", item.text) };
    let mark = call_mark(item.state, theme);
    if whole {
        lines.show_whole(app, room, mark, &line);
        let color = if item.state == ItemState::Failed { theme.error } else { theme.muted };
        lines.unfold(app, room, item, drawing, color);
        return;
    }
    let (under, color): (Vec<String>, Color) = match item.state {
        ItemState::Open => {
            lines.show(app, room, mark, &line, "running", false);
            let printed = drawing.thread.setup_printed.iter().map(|printed| printable(printed));
            (printed.filter(|printed| !printed.trim().is_empty()).collect(), theme.muted)
        }
        // As T3 Code's card shows the end of what a failed setup printed. Where that was kept apart, the daemon gives
        // its end with why it failed.
        ItemState::Failed => {
            lines.show(app, room, mark, &line, "", false);
            // The last says why, in full.
            let why = item.attachments.len().saturating_sub(1);
            let ended = item.attachments.iter().enumerate().flat_map(|(at, attachment)| match attachment {
                Attachment::Inline { text, .. } => {
                    let text = printable(text);
                    let printed: Vec<&str> = text.lines().filter(|line| !line.trim().is_empty()).collect();
                    let from = if at == why { 0 } else { printed.len().saturating_sub(SETUP_LINES) };
                    printed[from..].iter().map(|line| (*line).to_owned()).collect()
                }
                Attachment::Stored { size, .. } => vec![format!("… {}", size_in_words(*size))],
                Attachment::File { .. } => Vec::new(),
            });
            (ended.collect(), theme.error)
        }
        ItemState::Complete => {
            lines.show(app, room, mark, &line, "", true);
            (Vec::new(), theme.muted)
        }
    };
    let room = room.saturating_sub(GLANCE_INDENT.into());
    let under: Vec<String> = under.iter().map(|line| cut_end(app, line, room)).collect();
    lines.under.set_text(under.join("\n").fg(color)).visible(!under.is_empty());
}

/// As many as T3 Code's setup card shows.
const SETUP_LINES: usize = 4;

const TODOS: &str = "≡";

impl Lines {
    fn show_whole(&self, app: &App, room: usize, mark: Span<'static>, text: &str) {
        let indent = columns(app, &mark.content) + 1;
        let rows = wrapped(app, text, room.saturating_sub(indent).max(1));
        let rest = rows.join(&format!("\n{}", " ".repeat(indent)));
        self.line.set_text(vec![mark, format!(" {rest}").into()]);
    }

    fn unfold(&self, app: &App, room: usize, item: &Item, drawing: &Drawing, color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let (mut rows, mut spans): (Vec<String>, Vec<Span<'static>>) = (Vec::new(), Vec::new());
        let held = |what: &str, attachment: &Attachment| match attachment {
            Attachment::Inline { text, .. } => Ok(text.clone()),
            Attachment::Stored { sha256, preview: Some(preview), media_type, size } => {
                match drawing.contents.get(sha256) {
                    Some(FetchState::Read(whole)) => Ok(whole.clone()),
                    Some(FetchState::Reading) => Err(format!("Loading {what}…")),
                    Some(FetchState::Failed(reason)) => Err(format!("Couldn't load {what}: {reason}")),
                    None => Err(format!("{preview}\n… {media_type} · {}", size_in_words(*size))),
                }
            }
            Attachment::Stored { media_type, size, preview: None, .. } => {
                Err(format!("{media_type} · {}", size_in_words(*size)))
            }
            // A tool's output is never a file the user attached, but shows as one would.
            Attachment::File { .. } => Err(attachment_text(attachment)),
        };
        let given = item
            .input
            .as_ref()
            .map(|given| input::lines(given, &drawing.thread.folder, |held_in| held("input", held_in)));
        for input::Line { muted, rest } in given.into_iter().flatten() {
            let (muted, rest) = (printable(&muted), printable(&rest));
            for (row, broken) in broken(app, &format!("{muted}{rest}"), room).into_iter().enumerate() {
                let shown_muted = if row == 0 { broken.get(..muted.len().min(broken.len())).unwrap_or("") } else { "" };
                let (muted_part, rest_part) = broken.split_at(shown_muted.len());
                spans.push(format!("{}{muted_part}", if spans.is_empty() { "" } else { "\n" }).fg(drawing.theme.muted));
                spans.push(rest_part.to_owned().into());
            }
        }
        let mut text = |text: &str| rows.extend(printable(text).lines().flat_map(|line| pre_wrapped(app, line, room)));
        for attachment in &item.attachments {
            match held("output", attachment) {
                Ok(whole) => text(&whole),
                Err(instead) => text(&instead),
            }
        }
        if item.attachments.is_empty() {
            text("No output.");
        }
        let gap = if spans.is_empty() { "" } else { "\n" };
        spans.push(format!("{gap}{}", rows.join("\n")).fg(color));
        self.under.set_text(spans);
        self.under.visible(true);
    }

    /// As T3 Code's row for the list: how many are done and the one at hand, opening to every one.
    fn show_todos(&self, app: &App, room: usize, todos: &[Todo], opened: bool, theme: &Theme) {
        // One text, so that the current task is what gives way, from its end, and the count always shows.
        let mut said = format!("{} {}/{}", todos::HEADING, todos::done(todos), todos.len());
        if let Some(current) = todos::current(todos) {
            said = format!("{said} · {}", current.text);
        }
        self.show(app, room, TODOS.fg(theme.muted), &said, "", true);
        self.under.visible(opened);
        if !opened {
            return;
        }
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let mut spans: Vec<Span<'static>> = Vec::new();
        for todo in todos {
            let mark = todos::mark(todo.state, theme);
            let indent = columns(app, &mark.content) + 1;
            let rows = wrapped(app, &one_line(app, &todo.text), room.saturating_sub(indent).max(1));
            let text = rows.join(&format!("\n{}", " ".repeat(indent)));
            spans.extend([if spans.is_empty() { "".into() } else { "\n".into() }, mark]);
            spans.push(format!(" {text}").fg(todos::color(todo.state, theme)));
        }
        self.under.set_text(spans);
    }

    fn glance(&self, app: &App, room: usize, attachments: &[Attachment], color: Color) {
        let room = room.saturating_sub(GLANCE_INDENT.into());
        let glance: Vec<String> = attachments.iter().flat_map(glance).map(|line| cut_end(app, &line, room)).collect();
        self.under.set_text(glance.join("\n").fg(color));
        self.under.visible(!glance.is_empty());
    }

    fn show_request(&self, app: &App, room: usize, request: &Item, asking: bool, theme: &Theme) {
        match request.state {
            // The panel shows the rest.
            ItemState::Open if asking => {
                self.show(app, room, "?".fg(theme.warning).bold(), &request.text, "asking", false);
                self.glance(app, room, &[], theme.muted);
            }
            ItemState::Open => {
                self.show(app, room, "?".fg(theme.muted), &request.text, "waits its turn", true);
                self.glance(app, room, &[], theme.muted);
            }
            ItemState::Complete | ItemState::Failed => {
                let answered = match request.request.as_ref().and_then(|request| request.answer.as_ref()) {
                    Some(Answer::Allow) => "Allowed:",
                    Some(Answer::AllowForSession) => "Allowed for the session:",
                    Some(Answer::Deny | Answer::DenyWith(_)) => "Denied:",
                    None => "Not answered:",
                };
                self.show(app, room, answered.fg(theme.muted), &request.text, "", true);
                self.glance(app, room, &request.attachments, theme.muted);
            }
        }
    }
}
/// Each shown whole, since it is something the user reads. Questions that ended without a reply to each say each was
/// not answered, since the agent then had none of the replies.
fn questions_shown(app: &App, room: usize, item: &Item, asking: bool, theme: &Theme) -> Vec<Span<'static>> {
    let Some(questions) = &item.questions else { return Vec::new() };
    let indent = " ".repeat(GLANCE_INDENT.into());
    let mut rows: Vec<Vec<Span<'static>>> = Vec::new();
    for (at, question) in questions.asked.iter().enumerate() {
        let reply = questions.replies.get(at).filter(|_| item.state != ItemState::Failed);
        let (mark, note, muted) = match (item.state, reply) {
            (_, Some(_)) => ("Answered:".fg(theme.muted), "", true),
            (ItemState::Open, None) if asking => ("?".fg(theme.warning).bold(), "asking", false),
            (ItemState::Open, None) => ("?".fg(theme.muted), "waits its turn", true),
            (_, None) => ("Not answered:".fg(theme.muted), "", true),
        };
        let paint = |text: String| if muted { text.fg(theme.muted) } else { text.into() };
        let text = format!("{} {}", mark.content, one_line(app, &question.text));
        let mut lines = noted(app, wrapped(app, &text, room), note, room).into_iter();
        // A mark too long for the room is broken as the text is, and then shows in the text's colour, which is its own
        // in every state but asking, whose mark is one column wide.
        rows.extend(lines.next().map(|first| match first.strip_prefix(mark.content.as_ref()) {
            Some(rest) => vec![mark.clone(), paint(rest.to_owned())],
            None => vec![paint(first)],
        }));
        rows.extend(lines.map(|line| vec![paint(line)]));
        if let Some(reply) = reply {
            let words = wrapped(app, &reply_words(app, question, reply), room.saturating_sub(indent.len()));
            rows.extend(words.into_iter().map(|line| vec![format!("{indent}{line}").fg(theme.muted)]));
        }
    }
    let parted: Span<'static> = "\n".into();
    rows.join(&parted)
}

/// So that `note` is never broken across rows: after the last line if it fits, else in a row of its own, cut at its end
/// if even that is too short.
fn noted(app: &App, mut lines: Vec<String>, note: &str, room: usize) -> Vec<String> {
    let Some(last) = lines.last_mut().filter(|_| !note.is_empty()) else { return lines };
    let after = format!("{last} · {note}");
    if columns(app, &after) <= room {
        *last = after;
    } else {
        lines.push(cut_end(app, &format!("· {note}"), room));
    }
    lines
}

fn glance(attachment: &Attachment) -> Vec<String> {
    let (text, kept) = match attachment {
        Attachment::Inline { text, .. } => (text.as_str(), None),
        Attachment::Stored { media_type, size, preview, .. } => {
            (preview.as_deref().unwrap_or(""), Some(format!("{media_type} · {}", size_in_words(*size))))
        }
        Attachment::File { .. } => ("", attach::attached_label(attachment)),
    };
    let text = printable(text);
    let lines: Vec<&str> = text.lines().collect();
    let mut glance: Vec<String> = lines.iter().take(GLANCE_LINES).map(|line| (*line).to_owned()).collect();
    let hidden = lines.len().saturating_sub(GLANCE_LINES);
    match kept {
        Some(kept) if glance.is_empty() => glance.push(kept),
        Some(kept) => glance.push(format!("… {kept}")),
        None if hidden == 1 => glance.push("… 1 more line".to_owned()),
        None if hidden > 1 => glance.push(format!("… {hidden} more lines")),
        None => {}
    }
    glance
}

fn open_request_about(thread: &Thread, call: ItemId) -> Option<&Item> {
    let after = thread.items.iter().rposition(|item| item.id == call)?;
    thread.items[after + 1..].iter().find(|item| {
        item.state == ItemState::Open && item.request.as_ref().is_some_and(|request| request.call == Some(call))
    })
}

impl Said {
    /// Hangs the pictures of `galleries`, each read anew for this reply. Those it holds already stay as they are; it
    /// says which of each gallery's are new.
    fn hang(
        &mut self,
        app: &App,
        pictures: &mut Pictures,
        id: ItemId,
        galleries: &[Vec<blocks::Image>],
        room: usize,
    ) -> Vec<Range<usize>> {
        self.galleries.truncate(galleries.len());
        self.galleries.resize_with(galleries.len(), || Gallery::said(app));
        let mut hung = Vec::with_capacity(galleries.len());
        for (gallery, images) in self.galleries.iter_mut().zip(galleries) {
            let named = |image: &blocks::Image| {
                let name = image.path.rsplit('/').next().unwrap_or(&image.path);
                let label = if image.alt.trim().is_empty() { name } else { &image.alt };
                (Source::File { reply: id, path: image.path.clone() }, printable_line(label))
            };
            hung.push(gallery.show(app, pictures, &images.iter().map(named).collect::<Vec<_>>(), room));
        }
        *self.places.borrow_mut() = self.galleries.iter().map(|gallery| gallery.view.clone()).collect();
        hung
    }
}

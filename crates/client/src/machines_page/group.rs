//! Form and Join describe different destinations. Until the user confirms the review, a discovery or a link
//! only identifies the other machine and its group. The daemon checks that identity and membership again at commit.

use super::*;
use crate::data::PairingPreview;
use crate::welcome::{FORM_HELP, JOIN_HELP};

#[derive(Default)]
pub(super) struct Flow {
    pub(super) stage: Stage,
    intent: Intent,
    /// A command from Welcome has its own previous screen. The generic picker has its own choice of intent.
    from_menu: bool,
    found: Vec<PairingPreview>,
}

#[derive(Default)]
pub(super) enum Stage {
    #[default]
    Menu,
    Method,
    Tailscale,
    Local,
    LinkNetwork,
    Hub(Box<PairingPlan>),
    Kind(Box<PairingPlan>),
    Review(Box<PairingPlan>),
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Intent {
    #[default]
    Form,
    Join,
    Add,
    /// The paste shortcut from Settings can receive either kind of invitation.
    Invitation,
}

impl Intent {
    fn title(self) -> &'static str {
        match self {
            Self::Form => "Form a group with another machine",
            Self::Join => "Join an existing group",
            Self::Add => "Add a machine to your group",
            Self::Invitation => "Use a pairing link",
        }
    }

    fn accepts(self, peer: &PairingPreview) -> bool {
        self == Self::Invitation || (self == Self::Join) == peer.group.is_some()
    }
}

impl Flow {
    fn matches(&self) -> impl Iterator<Item = &PairingPreview> {
        self.found.iter().filter(|peer| self.intent.accepts(peer))
    }

    pub(super) fn rows(&self) -> Vec<Row> {
        match &self.stage {
            Stage::Menu => vec![Row::Form, Row::Join],
            Stage::Method => {
                let mut rows = vec![Row::Tailscale, Row::LocalNetwork];
                if self.intent == Intent::Add {
                    rows.push(Row::MakeLink);
                }
                rows
            }
            Stage::Tailscale => {
                self.matches().map(|peer| Row::Device(peer.peer)).chain([Row::CheckAgain, Row::LocalNetwork]).collect()
            }
            Stage::Local => vec![Row::ByCode, Row::Manual],
            Stage::LinkNetwork => vec![Row::NetworkLink, Row::ExistingLink],
            Stage::Hub(_) => vec![Row::HubThere, Row::HubHere],
            Stage::Kind(_) => KINDS.into_iter().map(Row::UseAs).collect(),
            Stage::Review(_) => vec![Row::Review],
        }
    }
}

impl<T: Copy + Eq> MachinesPage<T> {
    pub(super) fn begin(&mut self, command: Command, asking: &mut impl Asking<Ticket = T>) {
        self.opened = Some(Destination::Add);
        self.flow = Flow::default();
        self.code = None;
        if self.group.as_ref().is_some_and(|group| !joining(group)) {
            self.method(Intent::Add, asking);
        } else {
            match command {
                Command::FormGroup => self.method(Intent::Form, asking),
                Command::JoinGroup => self.method(Intent::Join, asking),
                _ => self.show(Stage::Menu),
            }
        }
    }

    fn show(&mut self, stage: Stage) {
        self.cursor = match &stage {
            Stage::Kind(plan) => Some(Row::UseAs(plan.kind)),
            Stage::Hub(plan) if plan.goal == PairingGoal::FormHere => Some(Row::HubHere),
            _ => None,
        };
        self.flow.stage = stage;
        if self.cursor.is_none() {
            self.cursor = self.flow.rows().into_iter().next();
        }
    }

    fn method(&mut self, intent: Intent, asking: &mut impl Asking<Ticket = T>) {
        self.flow.intent = intent;
        self.show(Stage::Method);
        // Asking Tailscale on this machine for its status contacts none of the devices it lists.
        self.send(Asked::Devices, asking);
    }

    pub(super) fn make_link(&mut self, asking: &mut impl Asking<Ticket = T>) {
        let Some(here) = &self.reachable else {
            self.said = Some(("Waiting for this machine's network settings. Try again in a moment.".into(), true));
            return;
        };
        if here.lan == Some(false) && !here.listening.is_empty() {
            self.opened = Some(Destination::Add);
            self.show(Stage::LinkNetwork);
        } else if here.lan == Some(false) {
            self.confirm(Prompt::Lan(Some(Asked::Allow(self.other_name(2)))));
        } else if here.listening.is_empty() {
            self.said = Some(("No address to share. Check this machine's network and try again.".into(), true));
        } else {
            self.ask(Asked::Allow(self.other_name(2)), asking);
        }
    }

    pub(super) fn paste_shortcut(&mut self, asking: &mut impl Asking<Ticket = T>) {
        self.begin(Command::Pair, asking);
        if self.flow.intent != Intent::Add {
            self.flow.intent = Intent::Invitation;
        }
        self.show(Stage::Local);
        self.asking = Some((Prompt::Link, String::new()));
    }

    pub(super) fn cancel_read(&mut self) {
        self.waiting.take_if(|(_, asked)| matches!(asked, Asked::InspectPairing { .. } | Asked::Discover));
    }

    pub(super) fn flow_back(&mut self) -> bool {
        self.cancel_read();
        if self.busy() {
            return true;
        }
        match std::mem::take(&mut self.flow.stage) {
            Stage::Menu | Stage::LinkNetwork => return false,
            Stage::Method if self.flow.from_menu => {
                self.show(Stage::Menu);
                if self.flow.intent == Intent::Join {
                    self.cursor = Some(Row::Join);
                }
            }
            Stage::Method => return false,
            Stage::Local if self.flow.intent == Intent::Invitation => return false,
            from @ (Stage::Tailscale | Stage::Local) => {
                self.flow.found.clear();
                self.show(Stage::Method);
                if matches!(from, Stage::Local) {
                    self.cursor = Some(Row::LocalNetwork);
                }
            }
            Stage::Review(plan) if plan.goal != PairingGoal::Add => self.show(Stage::Kind(plan)),
            Stage::Kind(plan) if matches!(plan.goal, PairingGoal::FormHere | PairingGoal::FormThere) => {
                self.show(Stage::Hub(plan));
            }
            Stage::Review(plan) | Stage::Kind(plan) | Stage::Hub(plan) => {
                self.show(if plan.code.is_some() { Stage::Local } else { Stage::Tailscale });
            }
        }
        true
    }

    pub(super) fn flow_key(&mut self, press: &Press, asking: &mut impl Asking<Ticket = T>) {
        let row = match &self.flow.stage {
            Stage::Tailscale if press.matches("r") => Row::CheckAgain,
            Stage::Local if press.matches("p") => Row::ByCode,
            _ if press.matches("enter")
                && let Some(row) = &self.cursor =>
            {
                row.clone()
            }
            _ => return,
        };
        match row {
            Row::Form | Row::Join => {
                self.flow.from_menu = true;
                self.method(if row == Row::Form { Intent::Form } else { Intent::Join }, asking);
            }
            Row::Tailscale => {
                self.show(Stage::Tailscale);
                if matches!(self.tailnet, Some(Ok(()))) {
                    self.ask(Asked::Discover, asking);
                }
            }
            Row::CheckAgain => {
                self.flow.found.clear();
                self.tailnet = None;
                self.send(Asked::Devices, asking);
            }
            Row::Device(id) => {
                if let Some(peer) = self.flow.found.iter().find(|peer| peer.peer == id) {
                    self.choose_peer(peer.clone(), None);
                }
            }
            Row::LocalNetwork => self.show(Stage::Local),
            Row::ByCode => self.asking = Some((Prompt::Link, String::new())),
            Row::Manual => self.asking = Some((Prompt::Address, String::new())),
            Row::MakeLink => self.make_link(asking),
            Row::NetworkLink => self.confirm(Prompt::Lan(Some(Asked::Allow(self.other_name(2))))),
            Row::ExistingLink => self.ask(Asked::Allow(self.other_name(2)), asking),
            Row::HubHere | Row::HubThere => {
                let Stage::Hub(mut plan) = std::mem::take(&mut self.flow.stage) else { return };
                plan.goal = if row == Row::HubHere { PairingGoal::FormHere } else { PairingGoal::FormThere };
                self.show(Stage::Kind(plan));
            }
            Row::UseAs(kind) => {
                let Stage::Kind(mut plan) = std::mem::take(&mut self.flow.stage) else { return };
                plan.kind = kind;
                plan.lan = needs_listener(&plan)
                    && plan.code.is_some()
                    && self.reachable.as_ref().is_some_and(|here| here.lan == Some(false));
                self.show(Stage::Review(plan));
            }
            Row::Review => self.confirm(Prompt::Review),
            _ => {}
        }
    }

    fn choose_peer(&mut self, preview: PairingPreview, code: Option<PairingCode>) {
        if !self.flow.intent.accepts(&preview) {
            let reason = match self.flow.intent {
                Intent::Form => "This machine already belongs to a group. Go back and choose Join an existing group.",
                Intent::Add => "This machine already belongs to a group. Choose a machine without a group.",
                _ => "This machine has no group yet. Go back and choose Form a group with another machine.",
            };
            self.said = Some((reason.into(), true));
            return;
        }
        if !preview.can_pair && code.is_none() {
            self.said = Some(("On the other machine, open Settings > Environments and choose Allow my Tailscale devices, then check again. You can also use a pairing link.".into(), true));
            return;
        }
        let Some(here) = &self.reachable else {
            self.said = Some(("Waiting for this machine's network settings. Try again in a moment.".into(), true));
            return;
        };
        let goal = if self.flow.intent == Intent::Add {
            PairingGoal::Add
        } else if preview.group.is_some() {
            PairingGoal::Join
        } else {
            PairingGoal::FormThere
        };
        let plan = Box::new(PairingPlan { preview, code, goal, kind: here.kind, lan: false });
        self.show(match goal {
            PairingGoal::FormThere | PairingGoal::FormHere => Stage::Hub(plan),
            PairingGoal::Join => Stage::Kind(plan),
            PairingGoal::Add => Stage::Review(plan),
        });
    }

    pub(super) fn pairing_answer(&mut self, asked: Asked, answer: Result<MachinesResponse, String>, fit: &dyn Fit) {
        let reason = match (asked, answer) {
            (Asked::Discover, Ok(MachinesResponse::Discovered(found))) => {
                self.flow.found = found;
                self.show(Stage::Tailscale);
                return;
            }
            (Asked::InspectPairing { link, .. }, Ok(MachinesResponse::Preview(peer))) => {
                return self.choose_peer(*peer, Some(link.code));
            }
            (Asked::ConfirmPairing(plan), Ok(MachinesResponse::Paired { name, .. })) => {
                self.paired = pairing::after_pairing(&plan, name.clone());
                self.hidden();
                self.cursor = Some(Row::Open(Destination::Member(name.clone())));
                self.settling = !self.listed_since_asked;
                self.said = Some((pairing::paired(&fit.one_line(&name)), false));
                return;
            }
            (Asked::ConfirmPairing(plan), Err(reason)) => {
                self.show(if plan.code.is_some() { Stage::Local } else { Stage::Tailscale });
                reason
            }
            (_, Err(reason)) => reason,
            _ => NOT_ASKED.to_owned(),
        };
        let retry = if matches!(self.flow.stage, Stage::Local) {
            "Check the address or ask for a fresh link."
        } else {
            "Check again to refresh the list."
        };
        self.said = Some((format!("{} · {retry}", shown_reason(fit, &reason)), true));
    }

    pub(super) fn flow_hints(&self) -> Vec<Hint> {
        let mut keys = Vec::new();
        if !self.busy() {
            keys.push(Hint::own(
                "enter",
                if matches!(self.flow.stage, Stage::Review(_)) { "confirm" } else { "choose" },
            ));
            match self.flow.stage {
                Stage::Local => keys.push(Hint::own("p", "paste link")),
                Stage::Tailscale => keys.push(Hint::own("r", "check again")),
                _ => {}
            }
        }
        keys.extend(MOVE_KEYS.iter().cloned());
        keys
    }
}

fn needs_listener(plan: &PairingPlan) -> bool {
    plan.goal != PairingGoal::Add && (plan.goal == PairingGoal::FormHere || plan.kind != MachineKind::Controller)
}

impl<T: Copy + Eq> MachinesPage<T> {
    pub(super) fn flow_lines(&self, lines: &mut Lines, group: &MachinesListed) {
        let fit = lines.fit;
        match &self.flow.stage {
            Stage::Menu => {
                lines.text("How would you like to use Lithium?".into());
                lines.drawn.push(Line::Gap);
                lines.action(Row::Form, Intent::Form.title());
                lines.said(FORM_HELP, 4);
                lines.action(Row::Join, Intent::Join.title());
                lines.said(JOIN_HELP, 4);
            }
            Stage::Method => {
                lines.text(self.flow.intent.title().into());
                lines.said("How would you like to connect?", 0);
                lines.drawn.push(Line::Gap);
                lines.action(Row::Tailscale, "Tailscale (recommended)");
                lines.said("Find your other machines automatically, even on different networks.", 4);
                if matches!(self.tailnet, Some(Err(_))) {
                    lines.said_in("Set up Tailscale on this machine to continue with Tailscale.", 4, Tone::Warning);
                }
                lines.action(Row::LocalNetwork, "Local network");
                lines.said("Use a private pairing link on the same network. Lithium won't scan it.", 4);
                if self.flow.intent == Intent::Add {
                    lines.drawn.push(Line::Gap);
                    lines.action(Row::MakeLink, "Create pairing link");
                    lines.said("Invite the other machine to join from its side.", 4);
                }
            }
            Stage::Tailscale => self.tailscale_lines(lines),
            Stage::Local => {
                lines.text(self.flow.intent.title().into());
                lines.said("Connect both machines to the same trusted local network.", 0);
                lines.drawn.push(Line::Gap);
                let other = match self.flow.intent {
                    Intent::Join => "On a member of your group",
                    Intent::Add => "On the machine you're adding",
                    _ => "On your other machine",
                };
                lines.text(other.into());
                lines.said("1. Open Lithium and press Alt+K.", 0);
                lines.said("2. Choose Create pairing link.", 0);
                lines.said("3. Choose Local network and enable access if asked.", 0);
                lines.said("4. Copy the pairing link. It expires in five minutes.", 0);
                lines.drawn.push(Line::Gap);
                lines.text("On this machine".into());
                lines.action(Row::ByCode, "Paste a pairing link");
                lines.said("Paste anywhere on this page to review the invitation.", 4);
                lines.action(Row::Manual, "Enter an address and code");
            }
            Stage::LinkNetwork => {
                lines.text("Create pairing link".into());
                lines.action(Row::NetworkLink, "Local network");
                lines.said("Enable local network access to share a link on this network.", 4);
                lines.action(Row::ExistingLink, "Use existing addresses");
                if let Some(here) = &self.reachable {
                    lines.said(&addresses(&here.listening), 4);
                }
            }
            Stage::Hub(plan) => {
                lines.text("Which machine should be the hub?".into());
                lines.said("The hub manages group membership, shared settings and projects. Choose a machine that stays online. You can transfer this later.", 0);
                lines.drawn.push(Line::Gap);
                lines.action(Row::HubThere, &fit.one_line(&plan.preview.name));
                lines.said(&format!("Other machine · {}", plan.preview.address), 4);
                lines.action(Row::HubHere, &local_label(fit, group));
            }
            Stage::Kind(plan) => {
                lines.text("How will you use this machine?".into());
                if let Some(group) = &plan.preview.group {
                    group_details(lines, group);
                }
                lines.drawn.push(Line::Gap);
                for kind in KINDS {
                    lines.action(Row::UseAs(kind), kind_title(kind));
                    lines.said(kind_means(kind), 4);
                }
            }
            Stage::Review(plan) => {
                let name = fit.one_line(&plan.preview.name);
                let connection = if plan.code.is_some() { "Pairing link" } else { "Tailscale" };
                lines.text("Review your group".into());
                lines.said(&format!("{connection} · {name} · {}", plan.preview.address), 0);
                if let Some(other) = &plan.preview.group {
                    group_details(lines, other);
                } else {
                    let hub = match plan.goal {
                        PairingGoal::FormHere => local_label(fit, group),
                        PairingGoal::Add => fit.one_line(&group.hub),
                        _ => name.clone(),
                    };
                    lines.said(&format!("Hub · {hub}"), 0);
                    lines.said(&format!("{name} · {}", kind_title(plan.preview.kind)), 0);
                }
                lines.said(&format!("This machine · {}", kind_title(plan.kind)), 0);
                if let Some(change) = self.listener_change(plan) {
                    lines.said_in(change, 0, Tone::Warning);
                }
                lines.drawn.push(Line::Gap);
                lines.action(Row::Review, review_action(plan.goal));
            }
        }
    }

    fn tailscale_lines(&self, lines: &mut Lines) {
        let joining = self.flow.intent == Intent::Join;
        let fit = lines.fit;
        lines.text(if joining { "Groups on Tailscale" } else { "Machines on Tailscale" }.into());
        match &self.tailnet {
            None => lines.said("Checking Tailscale on this machine…", 0),
            Some(Err(reason)) => {
                lines.said_in(&shown_reason(fit, reason), 0, Tone::Warning);
                lines.said("Set up Tailscale on this machine to continue with Tailscale.", 0);
                lines.said("Download it at tailscale.com/download, open it and sign in with the same account as your other machine.", 0);
            }
            Some(Ok(())) if self.busy() => lines.said("Looking for Lithium on your Tailscale devices…", 0),
            Some(Ok(())) if self.flow.matches().next().is_none() => {
                let empty = match (joining, self.flow.found.is_empty()) {
                    (true, true) => "No groups found.",
                    (false, true) => "No machines available to add.",
                    (true, false) => {
                        "No groups found. To connect two machines for the first time, choose Form a group with another machine."
                    }
                    (false, false) if self.flow.intent == Intent::Add => "The machines found already belong to groups.",
                    (false, false) => "The machines found already belong to groups. Choose Join an existing group.",
                };
                lines.said(empty, 0);
                lines.said("On your other machine, sign in to the same Tailscale account and open Lithium. In Settings > Environments choose Allow my Tailscale devices.", 0);
                if let Some(release) = &self.release {
                    let running = fit.one_line(&release.running);
                    lines.said(&format!("This machine · Daemon {running} · {:?} updates", release.channel), 0);
                }
            }
            Some(Ok(())) => {
                for peer in self.flow.matches() {
                    let row = Row::Device(peer.peer);
                    if let Some(group) = &peer.group {
                        lines.action(row, &format!("Hub · {}", fit.one_line(&group.hub)));
                        member_names(lines, group, 4);
                    } else {
                        lines.action(row, &fit.one_line(&peer.name));
                        lines.said(&format!("{} · {}", kind_title(peer.kind), peer.address), 4);
                    }
                    if !peer.can_pair {
                        lines.said_in("Requires permission on the other machine or a pairing link.", 4, Tone::Warning);
                    }
                }
            }
        }
        lines.drawn.push(Line::Gap);
        lines.action(Row::CheckAgain, "Check again");
        lines.action(Row::LocalNetwork, "Use local network");
    }

    fn listener_change(&self, plan: &PairingPlan) -> Option<&'static str> {
        if plan.lan {
            Some("This will enable local network access on this machine. Lithium will keep listening after restart.")
        } else if needs_listener(plan) && plan.code.is_none() && self.reachable.as_ref()?.by.is_none() {
            Some("Lithium will listen on Tailscale. Devices signed in as you can pair without a code.")
        } else {
            None
        }
    }

    pub(super) fn review_confirmation(&self, fit: &dyn Fit) -> Option<Confirming> {
        let Stage::Review(plan) = &self.flow.stage else { return None };
        let name = fit.one_line(&plan.preview.name);
        let question = match plan.goal {
            PairingGoal::FormHere => format!("Form a group with {name} and make this machine the hub?"),
            PairingGoal::FormThere => format!("Form a group with {name} as the hub?"),
            PairingGoal::Join => {
                format!("Join the group with {} as its hub?", fit.one_line(&plan.preview.group.as_ref()?.hub))
            }
            PairingGoal::Add => format!("Add {name} to this group?"),
        };
        let mut says =
            String::from("Only join machines you trust. Members can open conversations, files and terminals.");
        if let Some(change) = self.listener_change(plan) {
            says.push(' ');
            says.push_str(change);
        }
        Some(Confirming { question, says, go: review_action(plan.goal) })
    }
}

fn review_action(goal: PairingGoal) -> &'static str {
    match goal {
        PairingGoal::FormHere | PairingGoal::FormThere => "Form group",
        PairingGoal::Join => "Join group",
        PairingGoal::Add => "Add machine",
    }
}

fn group_details(lines: &mut Lines, group: &crate::data::GroupPreview) {
    lines.said(&format!("Hub · {}", lines.fit.one_line(&group.hub)), 0);
    member_names(lines, group, 0);
}

fn member_names(lines: &mut Lines, group: &crate::data::GroupPreview, indent: u8) {
    let names: Vec<_> = group.members.iter().map(|name| lines.fit.one_line(name)).collect();
    lines.said(&format!("Members · {}", names.join(", ")), indent);
}

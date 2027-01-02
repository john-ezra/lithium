//! Form and Join describe different destinations. Until the user confirms the review, a discovery or a link
//! only identifies the other machine and its group. The daemon checks that identity and membership again at commit.

use super::*;
use crate::data::PairingPreview;
use crate::welcome::{FORM_HELP, JOIN_HELP};

#[derive(Default)]
pub(super) struct Flow {
    pub(super) stage: Stage,
    pub(super) pending: Option<u32>,
    intent: Intent,
    /// A command from Welcome has its own previous screen. The generic picker has its own choice of intent.
    from_menu: bool,
    /// A link entered on the local network page may still have reached the peer over Tailscale.
    from_tailscale: bool,
    pub(super) tailnet: Option<Result<(), String>>,
    found: Vec<PairingPreview>,
    /// Only the suggested alias of a nameless standalone can be changed by the recipient.
    may_name: bool,
}

#[derive(Default)]
pub(super) enum Stage {
    #[default]
    Menu,
    Method,
    Tailscale,
    Local,
    LinkNetwork(String),
    Hub(Box<PairingPlan>),
    /// Where limited or full access is chosen, with how the work switches stand for full.
    Access(Box<PairingPlan>, WorkSwitches),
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

    pub(super) fn ready(&self) -> bool {
        matches!(self.tailnet, Some(Ok(())))
    }

    pub(super) fn accepts_link(&self) -> bool {
        matches!(self.stage, Stage::Local) || matches!(self.stage, Stage::Tailscale) && self.ready()
    }

    pub(super) fn offers_updates(&self) -> bool {
        matches!(self.stage, Stage::Method | Stage::Local | Stage::Tailscale)
    }

    /// How the work switches stand where access is being chosen.
    pub(super) fn work(&self) -> Option<WorkSwitches> {
        match &self.stage {
            Stage::Access(_, work) => Some(*work),
            _ => None,
        }
    }

    fn source(&self) -> Stage {
        if self.from_tailscale { Stage::Tailscale } else { Stage::Local }
    }

    fn switch_intent(&self) -> Option<(Row, Intent)> {
        if self.matches().next().is_some() || self.found.is_empty() {
            return None;
        }
        match self.intent {
            Intent::Form => Some((Row::Join, Intent::Join)),
            Intent::Join => Some((Row::Form, Intent::Form)),
            _ => None,
        }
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
            Stage::Tailscale => self
                .matches()
                .map(|peer| Row::Device(peer.peer))
                .chain(self.switch_intent().map(|(row, _)| row))
                .chain([Row::CheckAgain])
                .chain(self.ready().then_some([Row::ByCode, Row::Manual]).into_iter().flatten())
                .chain([Row::LocalNetwork])
                .collect(),
            Stage::Local => vec![Row::ByCode, Row::Manual],
            Stage::LinkNetwork(_) => vec![Row::NetworkLink, Row::ExistingLink],
            Stage::Hub(plan) if !plan.preview.access.has_full_access() => vec![Row::HubHere],
            Stage::Hub(_) => vec![Row::HubThere, Row::HubHere],
            // A machine that stands alone with limited access joins another's group with nothing more.
            Stage::Access(plan, _) if plan.inviting() && !plan.preview.access.has_full_access() => {
                vec![Row::UseAs(AccessRow::Limited)]
            }
            Stage::Access(..) => AccessRow::ALL.into_iter().map(Row::UseAs).collect(),
            Stage::Review(_) => [Row::Review].into_iter().chain(self.may_name.then_some(Row::PeerName)).collect(),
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
            Stage::Access(plan, _) => {
                Some(Row::UseAs(AccessRow::of(if plan.inviting() { plan.invitee } else { plan.access })))
            }
            Stage::Hub(plan) if plan.goal == PairingGoal::FormHere => Some(Row::HubHere),
            _ => None,
        };
        self.flow.stage = stage;
        if self.cursor.is_none() {
            self.cursor = self.flow.rows().into_iter().next();
        }
    }

    /// Where the access of one of the two machines is chosen: the other's where this machine invites it, and else this
    /// machine's own. The work switches start as chosen before, or as that machine has them.
    fn choose_access(&mut self, plan: Box<PairingPlan>) {
        let (chosen, kept) = match plan.inviting() {
            true => (plan.invitee, plan.preview.access),
            false => (plan.access, self.own_access()),
        };
        let work = if chosen.has_full_access() { chosen.work() } else { kept.work() };
        self.show(Stage::Access(plan, work));
    }

    fn own_access(&self) -> MachineAccess {
        self.reachable.as_ref().map_or(MachineAccess::STANDALONE, |here| here.access)
    }

    fn method(&mut self, intent: Intent, asking: &mut impl Asking<Ticket = T>) {
        self.flow.intent = intent;
        self.show(Stage::Method);
        self.reading_release = Some(asking.release_status());
        // Asking Tailscale on this machine for its status contacts none of the devices it lists.
        self.send(Asked::Devices, asking);
    }

    pub(super) fn make_link(&mut self, name: String) {
        let Some(here) = &self.reachable else {
            self.said = Some(("Waiting for this machine's network settings. Try again in a moment.".into(), true));
            return;
        };
        if here.lan == Some(false) && !here.listening.is_empty() {
            self.opened = Some(Destination::Add);
            self.show(Stage::LinkNetwork(name));
        } else if here.lan == Some(false) {
            self.confirm(Prompt::Lan(Some(name)));
        } else if here.listening.is_empty() {
            self.said = Some(("No address to share. Check this machine's network and try again.".into(), true));
        } else {
            self.grant(name, None);
        }
    }

    pub(super) fn paste_shortcut(&mut self, asking: &mut impl Asking<Ticket = T>) {
        self.reading_release = Some(asking.release_status());
        self.opened = Some(Destination::Add);
        self.code = None;
        self.flow = Flow::default();
        self.flow.intent = if self.group.as_ref().is_some_and(joining) { Intent::Invitation } else { Intent::Add };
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
            Stage::Menu | Stage::LinkNetwork(_) => return false,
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
            Stage::Review(plan) if plan.inviting() || plan.code.is_none() => self.choose_access(plan),
            Stage::Review(plan) if plan.goal == PairingGoal::FormThere && plan.access.has_full_access() => {
                self.show(Stage::Hub(plan))
            }
            Stage::Access(plan, _) if matches!(plan.goal, PairingGoal::FormHere | PairingGoal::FormThere) => {
                self.show(Stage::Hub(plan));
            }
            Stage::Review(_) | Stage::Access(..) | Stage::Hub(_) => self.show(self.flow.source()),
        }
        true
    }

    pub(super) fn flow_key(&mut self, press: &Press, asking: &mut impl Asking<Ticket = T>) {
        let row = match &self.flow.stage {
            Stage::Tailscale if press.matches("r") => Row::CheckAgain,
            _ if press.matches("p") && self.flow.accepts_link() => Row::ByCode,
            _ if press.matches("enter")
                && let Some(row) = &self.cursor =>
            {
                row.clone()
            }
            _ => return,
        };
        match row {
            Row::Form | Row::Join => {
                let intent = if row == Row::Form { Intent::Form } else { Intent::Join };
                if matches!(self.flow.stage, Stage::Tailscale) {
                    self.flow.intent = intent;
                    self.show(Stage::Tailscale);
                } else {
                    self.flow.from_menu = true;
                    self.method(intent, asking);
                }
            }
            Row::Tailscale => {
                self.show(Stage::Tailscale);
                if self.flow.ready() {
                    self.ask(Asked::Discover, asking);
                } else if self.flow.tailnet.is_none() && self.listing.is_none() {
                    self.send(Asked::Devices, asking);
                }
            }
            Row::CheckAgain => {
                self.flow.found.clear();
                self.flow.tailnet = None;
                self.cursor = Some(Row::CheckAgain);
                self.reading_release = Some(asking.release_status());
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
            Row::MakeLink => self.make_link(self.other_name(2)),
            Row::NetworkLink | Row::ExistingLink => {
                let Stage::LinkNetwork(name) = &self.flow.stage else { return };
                if row == Row::NetworkLink {
                    self.confirm(Prompt::Lan(Some(name.clone())));
                } else {
                    self.grant(name.clone(), None);
                }
            }
            Row::HubHere | Row::HubThere => {
                let Stage::Hub(mut plan) = std::mem::take(&mut self.flow.stage) else { return };
                plan.goal = if row == Row::HubHere { PairingGoal::FormHere } else { PairingGoal::FormThere };
                if plan.inviting() {
                    plan.access = plan.preview.invited_as.unwrap_or_else(|| self.own_access());
                    if !plan.access.has_full_access() {
                        self.show(Stage::Hub(plan));
                        let none = "The hub needs full access, which this machine would not have. Make the other machine the \
                                    hub, or use a link that grants full access.";
                        self.said = Some((none.into(), true));
                        return;
                    }
                    self.choose_access(plan);
                } else if plan.code.is_some() {
                    self.review_access(plan);
                } else {
                    plan.access = MachineAccess::Limited;
                    self.choose_access(plan);
                }
            }
            Row::UseAs(row) => {
                let Stage::Access(mut plan, work) = std::mem::take(&mut self.flow.stage) else { return };
                if let Some(work) = row.turned(work) {
                    self.flow.stage = Stage::Access(plan, work);
                    return;
                }
                let access = if row == AccessRow::Full { MachineAccess::Full(work) } else { MachineAccess::Limited };
                if plan.inviting() {
                    plan.invitee = access;
                } else {
                    plan.access = access;
                }
                self.review_access(plan);
            }
            Row::Review => self.confirm(Prompt::Review),
            Row::PeerName => self.asking = Some((Prompt::PeerName, String::new())),
            _ => {}
        }
    }

    fn review_access(&mut self, mut plan: Box<PairingPlan>) {
        plan.lan = plan.needs_listener()
            && !plan.preview.over_tailscale
            && self.reachable.as_ref().is_some_and(|here| here.lan == Some(false));
        self.show(Stage::Review(plan));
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
        if !preview.can_pair {
            self.cursor = Some(Row::ByCode);
            self.said = Some(("Use a machine with full access to its group. On that machine, open Settings > Group > Members & access and enable Tailscale pairing requests, or create a new pairing link.".into(), true));
            return;
        }
        if matches!(self.flow.stage, Stage::Tailscale) && !preview.over_tailscale {
            self.said = Some(("This link reached the other machine over the local network. Choose Use local network or enter its Tailscale address and code.".into(), true));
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
        self.flow.from_tailscale = matches!(self.flow.stage, Stage::Tailscale);
        self.flow.may_name = code.is_some() && preview.group.is_none() && preview.name == self.other_name(1);
        let access = if goal == PairingGoal::Add {
            if !here.access.has_full_access()
                || preview.invited_as.is_some_and(|granted| !granted.same_access(here.access))
            {
                self.said = Some(("To add a machine, use a machine with full access to the group and a link that grants full access. You can also create a link here and send it to the new machine.".into(), true));
                return;
            }
            here.access
        } else {
            preview.invited_as.unwrap_or(MachineAccess::Limited)
        };
        let invitee = MachineAccess::Limited;
        let plan = Box::new(PairingPlan { preview, code, goal, access, invitee, lan: false });
        match goal {
            PairingGoal::FormThere if plan.preview.invited_as.is_none_or(MachineAccess::has_full_access) => {
                self.show(Stage::Hub(plan))
            }
            PairingGoal::Add => self.choose_access(plan),
            _ if plan.code.is_some() => self.review_access(plan),
            _ => self.choose_access(plan),
        }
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
            (Asked::ConfirmPairing(plan), Err(reason)) if plan.code.is_none() => {
                self.show(Stage::Review(plan));
                self.said = Some((fit.reason(&reason), true));
                return;
            }
            (Asked::ConfirmPairing(_), Err(reason)) => {
                self.show(self.flow.source());
                reason
            }
            (_, Err(reason)) => reason,
            _ => NOT_ASKED.to_owned(),
        };
        let retry = if matches!(self.flow.stage, Stage::Local) {
            "Check the address or ask for a fresh link. Compare versions in Updates on both machines."
        } else {
            "Check again to refresh the list."
        };
        self.said = Some((format!("{} · {retry}", fit.reason(&reason)), true));
    }

    pub(super) fn flow_hints(&self) -> Vec<Hint> {
        if self.flow.pending.is_some() {
            return vec![Hint::control("esc", "cancel request")];
        }
        let mut keys = Vec::new();
        if !self.busy() {
            keys.push(Hint::own("enter", if self.cursor == Some(Row::Review) { "confirm" } else { "choose" }));
            if self.flow.accepts_link() {
                keys.push(Hint::control("p", "paste link"));
            }
            if matches!(self.flow.stage, Stage::Tailscale) {
                keys.push(Hint::control("r", "check again"));
            }
            if self.flow.offers_updates() {
                keys.push(Hint::control("u", "updates"));
            }
        }
        keys.extend(MOVE_KEYS.iter().cloned());
        keys
    }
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
                if matches!(self.flow.tailnet, Some(Err(_))) {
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
                lines.said("1. Open Lithium. If you see Welcome, press Esc.", 0);
                lines.said("2. Open command search and choose Create pairing link.", 0);
                lines.said("3. If asked, choose Local network and enable access.", 0);
                lines
                    .said("4. Choose access for the machine that will use the link. Limited access is the default.", 0);
                if self.flow.intent == Intent::Add {
                    lines.said("To join this group, grant this machine full access, as it has now. You can also create a link here instead.", 0);
                }
                lines.said("5. Copy the pairing link. It expires in five minutes.", 0);
                lines.drawn.push(Line::Gap);
                lines.text("On this machine".into());
                lines.action(Row::ByCode, "Paste a pairing link");
                lines.said("Paste anywhere on this page to review the invitation.", 4);
                lines.action(Row::Manual, "Enter an address and code");
            }
            Stage::LinkNetwork(_) => {
                lines.text("Create pairing link".into());
                lines.action(Row::NetworkLink, "Local network");
                lines.said("Enable local network access to share a link on this network.", 4);
                lines.action(Row::ExistingLink, "Tailscale only");
                if let Some(here) = &self.reachable {
                    lines.said(&addresses(&here.listening), 4);
                }
            }
            Stage::Hub(plan) => {
                lines.text("Which machine should be the hub?".into());
                lines.said("The hub manages group membership, shared settings and projects. Choose a machine that stays online. You can transfer this later.", 0);
                lines.drawn.push(Line::Gap);
                if !plan.preview.access.has_full_access() {
                    lines.said("A machine with limited access cannot be the hub.", 0);
                } else {
                    lines.action(Row::HubThere, &fit.one_line(&plan.preview.name));
                    lines.said(&format!("Other machine · {}", plan.preview.address), 4);
                }
                lines.action(Row::HubHere, &local_label(fit, group));
            }
            Stage::Access(plan, work) => {
                if plan.inviting() {
                    lines.text(format!("Access for {}", fit.one_line(&plan.preview.name)));
                } else {
                    lines.text("Request access for this machine".into());
                    lines.said("Pairing finishes when you approve this access.", 0);
                }
                if let Some(group) = &plan.preview.group {
                    group_details(lines, group);
                }
                lines.drawn.push(Line::Gap);
                let mut switches = false;
                for row in self.flow.rows() {
                    let Row::UseAs(access) = row else { continue };
                    match access.switch(*work) {
                        Some(enabled) => {
                            if !std::mem::replace(&mut switches, true) {
                                work_heading(lines, true);
                            }
                            let chosen = lines.chosen(&row);
                            lines.drawn.push(work_switch(Mark::Row(row), chosen, access.title(), enabled));
                        }
                        None => lines.action(row, access.title()),
                    }
                    lines.said(access.means(), 4);
                }
            }
            Stage::Review(plan) => {
                let name = fit.one_line(&plan.preview.name);
                let connection = if plan.preview.over_tailscale { "Tailscale" } else { "Local network" };
                if let Some(id) = self.flow.pending {
                    lines.text(format!("Waiting for approval · Request {id}"));
                    lines.said(approval_instructions(plan.goal), 0);
                    lines
                        .said("Pairing finishes automatically after approval. The request expires in five minutes.", 0);
                    lines.drawn.push(Line::Gap);
                } else {
                    lines.text("Review your group".into());
                }
                lines.said(&format!("{connection} · {name} · {}", plan.preview.address), 0);
                if let Some(other) = &plan.preview.group {
                    group_details(lines, other);
                } else {
                    let hub = match plan.goal {
                        PairingGoal::FormHere => local_label(fit, group),
                        PairingGoal::Add if group.hub.is_empty() => local_label(fit, group),
                        PairingGoal::Add => fit.one_line(&group.hub),
                        _ => name.clone(),
                    };
                    lines.said(&format!("Hub · {hub}"), 0);
                    lines.said(&format!("{name} · {}", plan.peer_access().described()), 0);
                }
                lines.said(&format!("This machine · {}", plan.access.described()), 0);
                if let Some(change) = self.listener_change(plan) {
                    lines.said_in(change, 0, Tone::Warning);
                } else if !plan.access.runs_agents() && self.reachable.as_ref().is_some_and(|here| here.by.is_none()) {
                    lines.said("This machine runs no work, so it only opens connections to the group.", 0);
                }
                if self.flow.pending.is_some() {
                    return;
                }
                lines.drawn.push(Line::Gap);
                lines.action(Row::Review, review_action(plan.goal));
                if self.flow.may_name {
                    lines.action(Row::PeerName, "Name the other machine");
                }
            }
        }
        if self.flow.offers_updates() {
            let app = if crate::reopen::program() == "lithium-gui" { "Desktop" } else { "TUI" };
            let version = format!("This machine · {app} {}", crate::VERSION);
            match &self.release {
                Some(release) => {
                    let daemon = fit.one_line(&release.running);
                    lines.said(&format!("{version} · Daemon {daemon} · {:?} updates", release.channel), 0);
                }
                None => lines.said(&version, 0),
            }
        }
    }

    fn tailscale_lines(&self, lines: &mut Lines) {
        let joining = self.flow.intent == Intent::Join;
        let fit = lines.fit;
        lines.text(if joining { "Groups on Tailscale" } else { "Machines on Tailscale" }.into());
        match &self.flow.tailnet {
            None => lines.said("Checking Tailscale on this machine…", 0),
            Some(Err(reason)) => {
                lines.said_in(&fit.reason(reason), 0, Tone::Warning);
                lines.said("Set up Tailscale on this machine to continue with Tailscale.", 0);
                lines.said("Download it at tailscale.com/download, open it and sign in with the same account as your other machine.", 0);
            }
            Some(Ok(())) if matches!(self.waiting, Some((_, Asked::Discover))) => {
                lines.said("Looking for Lithium on your Tailscale devices…", 0);
            }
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
                if self.flow.found.is_empty() {
                    lines.said("Open Lithium on the other machine and check that Tailscale uses the same account.", 0);
                    lines.said("Compare versions in Updates on both machines. Older releases can't review pairing.", 0);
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
                        lines.said(&format!("{} · {}", peer.access.title(), peer.address), 4);
                    }
                    if !peer.can_pair {
                        lines.said_in("Requires permission on the other machine or a pairing link.", 4, Tone::Warning);
                    }
                }
            }
        }
        lines.drawn.push(Line::Gap);
        if let Some((row, intent)) = self.flow.switch_intent() {
            lines.action(row, intent.title());
        }
        lines.action(Row::CheckAgain, "Check again");
        if self.flow.ready() {
            lines.action(Row::ByCode, "Paste a pairing link");
            lines.action(Row::Manual, "Enter an address and code");
        }
        lines.action(Row::LocalNetwork, "Use local network");
    }

    fn listener_change(&self, plan: &PairingPlan) -> Option<&'static str> {
        if plan.lan {
            Some("This will enable local network access on this machine. Lithium will keep listening after restart.")
        } else if plan.needs_listener() && plan.preview.over_tailscale && self.reachable.as_ref()?.by.is_none() {
            Some(if plan.code.is_some() {
                "Lithium will listen on Tailscale. Pairing will require a code."
            } else {
                "Lithium will listen on Tailscale. You approve requests from your devices."
            })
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
        let mut says = String::from(
            "A machine with full access can use the group's conversations, files, terminals and signed-in agents. One with limited access does the work it is handed.",
        );
        if plan.code.is_none() {
            says.push(' ');
            says.push_str(approval_instructions(plan.goal));
        }
        if let Some(change) = self.listener_change(plan) {
            says.push(' ');
            says.push_str(change);
        }
        Some(Confirming { question, says, go: review_action(plan.goal) })
    }
}

fn approval_instructions(goal: PairingGoal) -> &'static str {
    if goal == PairingGoal::Join {
        "Approve the matching request in Settings > Group > Members & access on any machine with full access to the group."
    } else {
        "Approve the matching request in Settings > Group > Members & access on the other machine."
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

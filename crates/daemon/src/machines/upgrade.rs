//! The user reviews one deterministic plan. Rechecking each participant before installation
//! lets us resume a partial upgrade without overwriting new local work.
use super::hub::{MIGRATE, Operation, Outcome};
use super::preferences::{Preferences, Values};
use super::roster::Roster;
use super::{Machines, PublicKey};
use lithium_protocol::{Favorites, Project, ProjectRepository, encode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Serialize, Deserialize)]
pub(super) struct Inspection {
    pub membership: [u8; 32],
    group: Option<[u8; 16]>,
    values: Values,
    favorites: Favorites,
    projects: Vec<Project>,
    repositories: Vec<ProjectRepository>,
}

impl Inspection {
    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(encode(self)).into()
    }
}

impl Machines {
    pub(super) async fn inspect(&self, roster: &Roster, own: PublicKey) -> Result<Inspection, String> {
        let mut result = Inspection {
            membership: roster.membership(own),
            group: roster.group_id(),
            values: self.local_preferences()?,
            favorites: roster.favorites.clone(),
            projects: vec![],
            repositories: vec![],
        };
        if let Some((view, git)) = self.project_view.get()
            && let Some(projects) = view.upgrade()
        {
            result.projects = projects.local_listing();
            for project in &mut result.projects {
                project.folder.clear();
                project.active = None;
            }
            result.repositories = projects.repositories(git).await;
        }
        Ok(result)
    }

    pub(super) async fn migrate(&self, confirm: Option<String>) -> Result<String, String> {
        self.require_listener()?;
        let own = self.key()?.public();
        let local = self.roster()?;
        if local.hub().is_some_and(|hub| hub != own) {
            return Err("This machine already follows a hub.".into());
        }
        if local.members().next().is_none() {
            return Err("There is no existing group. Use lithium pair --create-group.".into());
        }
        let membership = local.membership(own);
        let mut inputs = vec![(own, "This machine".to_owned(), self.inspect(&local, own).await?)];
        let mut favorites = local.favorites.clone();
        let mut pending = Vec::new();
        for (entry, member) in local.members() {
            if member.off {
                return Err(format!("{} is switched off. Enable it or remove it before migration.", member.name));
            }
            let at = entry.dialed_at();
            let Outcome::Inspected(inspection) = self
                .operation(entry.key, at.clone(), Operation::Inspect)
                .await
                .map_err(|e| format!("{} · {e}", member.name))?
            else {
                return Err(MIGRATE.into());
            };
            if inspection.membership != membership {
                self.exchange_with_all(true);
                return Err(format!(
                    "{} has a different membership list. Let the group finish synchronizing and review again.",
                    member.name
                ));
            }
            if inspection.group.is_none() {
                pending.push((entry.key, at, member.name.clone(), inspection.digest()));
            } else if inspection.group != local.group_id() {
                return Err("These machines already follow a different group.".into());
            }
            favorites.merge(&inspection.favorites);
            inputs.push((entry.key, member.name.clone(), *inspection));
        }
        if pending.is_empty() {
            return Ok("All machines have joined this group.".into());
        }
        let mut preferences = match &local.authority {
            Some(confirmed) => confirmed.preferences.clone(),
            None => Preferences::migrate(own, BTreeMap::from([(own, inputs[0].2.values)]))?,
        };
        let mut projects = local.authority.as_ref().map(|a| a.projects.clone()).unwrap_or_default();
        for (key, _, inspection) in &inputs {
            if inspection.group.is_none() {
                preferences.import(*key, inspection.values)?;
                projects.register(*key, &inspection.projects, &inspection.repositories);
            }
        }
        let mut summary = "Hub · this machine".to_owned();
        for (key, name, inspection) in &inputs {
            summary.push_str(&format!("\n{name} · {}", preferences.preview(*key)));
            for project in &inspection.projects {
                let title = project.title.chars().filter(|c| !c.is_control()).collect::<String>();
                let preferred = projects.preferred(*key, project.id);
                let source = inputs.iter().find(|(key, _, _)| Some(*key) == preferred);
                let decision = match source {
                    Some((owner, source, _)) if owner != key && !project.checkout => {
                        format!("use {source} for name, defaults and actions, keep local settings on disk")
                    }
                    Some((_, source, _)) => format!("preferred on {source}"),
                    None => "checkout only".into(),
                };
                summary.push_str(&format!("\n  {title} · {decision}"));
            }
        }
        let digest = Sha256::digest(encode(&(&inputs, &projects, &preferences, &favorites)));
        let code: String = digest[..6].iter().map(|n| format!("{n:02x}")).collect();
        if confirm.is_none() {
            return Ok(format!(
                "{summary}\nKeep local identities, permissions, project folders and threads.\nTo apply this review run lithium pair --migrate {code}"
            ));
        }
        if confirm.as_deref() != Some(&code) {
            return Err("The group changed. Review it again with lithium pair --migrate.".into());
        }
        let adopted = self
            .rewrite(|roster| {
                if roster.membership(own) != membership
                    || roster.authority != local.authority
                    || roster.moving.is_some()
                {
                    return Err("Review the updated group first.".into());
                }
                if let Some(authority) = &mut roster.authority {
                    authority.preferences = preferences;
                } else {
                    roster.authority = Some(self.new_group(own, preferences)?);
                    roster.identify_self(own, "Hub");
                }
                roster.authority_mut(own)?.projects = projects;
                roster.favorites.merge(&favorites);
                Ok(())
            })?
            .roster;
        for (key, at, name, reviewed) in pending {
            self.operation(key, at, Operation::Migrate { roster: Box::new(adopted.shared()), reviewed })
                .await
                .map_err(|e| format!("{name} · {e} Resume with lithium pair --migrate."))?;
        }
        self.exchange_with_all(true);
        Ok(format!("{summary}\nGroup migration complete."))
    }
}

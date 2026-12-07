use std::collections::{BTreeMap, HashMap};

use crate::config::TeamsConfig;
use crate::model::{Team, TeamHome, TeamInvite, TeamRole};

const VALID_COLORS: &[&str] = &[
    "black",
    "dark_blue",
    "dark_green",
    "dark_aqua",
    "dark_red",
    "dark_purple",
    "gold",
    "gray",
    "dark_gray",
    "blue",
    "green",
    "aqua",
    "red",
    "light_purple",
    "yellow",
    "white",
];

/// Pure-Rust store for player-managed teams with O(1) player-to-team lookup.
#[derive(Debug, Default)]
pub struct TeamsStore {
    pub teams: BTreeMap<String, Team>,
    /// Player UUID -> canonical team ID (O(1) hot-path lookup).
    player_to_team: HashMap<String, String>,
    /// Target player UUID -> pending team invites.
    invites: HashMap<String, Vec<TeamInvite>>,
    pub dirty: bool,
}

impl TeamsStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_yaml(&mut self, yaml: &str) -> Result<(), serde_yaml::Error> {
        self.teams = serde_yaml::from_str(yaml)?;
        self.rebuild_index();
        self.dirty = false;
        Ok(())
    }

    pub fn save_yaml(&self) -> String {
        serde_yaml::to_string(&self.teams).unwrap_or_default()
    }

    fn rebuild_index(&mut self) {
        self.player_to_team.clear();
        for (id, team) in &self.teams {
            for uid in team.members.keys() {
                self.player_to_team.insert(uid.clone(), id.clone());
            }
        }
    }

    pub fn player_team_id(&self, uuid: &str) -> Option<&str> {
        self.player_to_team.get(uuid).map(String::as_str)
    }

    pub fn player_team(&self, uuid: &str) -> Option<&Team> {
        let id = self.player_to_team.get(uuid)?;
        self.teams.get(id)
    }

    pub fn team_by_name(&self, name: &str) -> Option<&Team> {
        self.teams.get(&name.trim().to_ascii_lowercase())
    }

    pub fn update_member_name(&mut self, uuid: &str, name: &str) {
        if let Some(tid) = self.player_to_team.get(uuid).cloned() {
            if let Some(t) = self.teams.get_mut(&tid) {
                if t.member_names.get(uuid).map(String::as_str) != Some(name) {
                    t.member_names.insert(uuid.to_string(), name.to_string());
                    self.dirty = true;
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Team Lifecycle
    // -----------------------------------------------------------------------

    pub fn create_team(
        &mut self,
        owner_uuid: &str,
        owner_name: &str,
        raw_name: &str,
        now_ms: i64,
        cfg: &TeamsConfig,
    ) -> Result<&Team, String> {
        if self.player_to_team.contains_key(owner_uuid) {
            return Err("You are already in a team. Leave or disband it first.".to_string());
        }
        let name = validate_team_name(raw_name, cfg.max_name_length)?;
        let id = name.to_ascii_lowercase();
        if self.teams.contains_key(&id) {
            return Err(format!("A team named '{name}' already exists."));
        }
        let tag: String = name.chars().take(cfg.max_tag_length.max(1)).collect();
        let mut team = Team {
            id: id.clone(),
            name,
            tag,
            color: "aqua".to_string(),
            description: String::new(),
            members: BTreeMap::new(),
            member_names: BTreeMap::new(),
            allies: Default::default(),
            ally_requests: Default::default(),
            home: None,
            friendly_fire: cfg.default_friendly_fire,
            stats: Default::default(),
            created_ms: now_ms,
        };
        team.members.insert(owner_uuid.to_string(), TeamRole::Owner);
        team.member_names
            .insert(owner_uuid.to_string(), owner_name.to_string());
        self.player_to_team.insert(owner_uuid.to_string(), id.clone());
        self.teams.insert(id.clone(), team);
        self.dirty = true;
        Ok(self.teams.get(&id).unwrap())
    }

    pub fn disband_team(&mut self, actor_uuid: &str, bypass: bool) -> Result<Team, String> {
        let tid = self
            .player_to_team
            .get(actor_uuid)
            .cloned()
            .ok_or_else(|| "You are not in a team.".to_string())?;
        let role = self
            .teams
            .get(&tid)
            .and_then(|t| t.members.get(actor_uuid).copied())
            .unwrap_or(TeamRole::Member);
        if !bypass && role != TeamRole::Owner {
            return Err("Only the team owner can disband the team.".to_string());
        }
        let removed = self.teams.remove(&tid).unwrap();
        for uid in removed.members.keys() {
            self.player_to_team.remove(uid);
        }
        // Clean up ally references in other teams.
        for other in self.teams.values_mut() {
            other.allies.remove(&tid);
            other.ally_requests.remove(&tid);
        }
        self.dirty = true;
        Ok(removed)
    }

    pub fn invite_player(
        &mut self,
        actor_uuid: &str,
        actor_name: &str,
        target_uuid: &str,
        now_ms: i64,
        cfg: &TeamsConfig,
    ) -> Result<String, String> {
        let tid = self
            .player_to_team
            .get(actor_uuid)
            .cloned()
            .ok_or_else(|| "You are not in a team.".to_string())?;
        let team = self.teams.get(&tid).unwrap();
        let role = team.members.get(actor_uuid).copied().unwrap_or(TeamRole::Member);
        if role < TeamRole::Admin {
            return Err("Only team Admins and Owners can invite players.".to_string());
        }
        if team.members.len() >= cfg.max_team_size {
            return Err(format!(
                "Your team is full (max {} members).",
                cfg.max_team_size
            ));
        }
        if self.player_to_team.contains_key(target_uuid) {
            return Err("That player is already in a team.".to_string());
        }
        let team_name = team.name.clone();
        let list = self.invites.entry(target_uuid.to_string()).or_default();
        list.retain(|i| i.team_id != tid && i.expires_ms > now_ms);
        list.push(TeamInvite {
            team_id: tid,
            inviter_name: actor_name.to_string(),
            expires_ms: now_ms.saturating_add((cfg.invite_expiry_seconds as i64) * 1000),
        });
        Ok(team_name)
    }

    pub fn join_team(
        &mut self,
        player_uuid: &str,
        player_name: &str,
        team_query: Option<&str>,
        now_ms: i64,
        cfg: &TeamsConfig,
    ) -> Result<String, String> {
        if self.player_to_team.contains_key(player_uuid) {
            return Err("You are already in a team.".to_string());
        }
        let list = self
            .invites
            .get_mut(player_uuid)
            .ok_or_else(|| "You have no pending team invites.".to_string())?;
        list.retain(|i| i.expires_ms > now_ms);
        let chosen_idx = match team_query {
            Some(q) => {
                let q_low = q.trim().to_ascii_lowercase();
                list.iter()
                    .position(|i| i.team_id == q_low)
                    .ok_or_else(|| format!("No active invite from team '{q}'."))?
            }
            None => {
                if list.is_empty() {
                    return Err("You have no pending team invites.".to_string());
                }
                list.len() - 1
            }
        };
        let inv = list.remove(chosen_idx);
        let team = self
            .teams
            .get_mut(&inv.team_id)
            .ok_or_else(|| "That team no longer exists.".to_string())?;
        if team.members.len() >= cfg.max_team_size {
            return Err("That team is now full.".to_string());
        }
        team.members
            .insert(player_uuid.to_string(), TeamRole::Member);
        team.member_names
            .insert(player_uuid.to_string(), player_name.to_string());
        let name = team.name.clone();
        self.player_to_team
            .insert(player_uuid.to_string(), inv.team_id);
        self.dirty = true;
        Ok(name)
    }

    pub fn leave_team(&mut self, player_uuid: &str) -> Result<String, String> {
        let tid = self
            .player_to_team
            .get(player_uuid)
            .cloned()
            .ok_or_else(|| "You are not in a team.".to_string())?;
        let team = self.teams.get_mut(&tid).unwrap();
        let role = team.members.get(player_uuid).copied().unwrap_or(TeamRole::Member);
        if role == TeamRole::Owner && team.members.len() > 1 {
            return Err(
                "Transfer ownership (/team promote) or disband (/team disband) before leaving."
                    .to_string(),
            );
        }
        let team_name = team.name.clone();
        team.members.remove(player_uuid);
        team.member_names.remove(player_uuid);
        self.player_to_team.remove(player_uuid);
        if team.members.is_empty() {
            self.teams.remove(&tid);
            for other in self.teams.values_mut() {
                other.allies.remove(&tid);
                other.ally_requests.remove(&tid);
            }
        }
        self.dirty = true;
        Ok(team_name)
    }

    pub fn kick_member(&mut self, actor_uuid: &str, target_uuid: &str) -> Result<String, String> {
        let tid = self
            .player_to_team
            .get(actor_uuid)
            .cloned()
            .ok_or_else(|| "You are not in a team.".to_string())?;
        if actor_uuid == target_uuid {
            return Err("Use /team leave to leave your own team.".to_string());
        }
        let team = self.teams.get_mut(&tid).unwrap();
        let actor_role = team.members.get(actor_uuid).copied().unwrap_or(TeamRole::Member);
        let target_role = team
            .members
            .get(target_uuid)
            .copied()
            .ok_or_else(|| "That player is not in your team.".to_string())?;
        if actor_role <= target_role || actor_role < TeamRole::Admin {
            return Err("You cannot kick a member of equal or higher rank.".to_string());
        }
        team.members.remove(target_uuid);
        let kicked_name = team
            .member_names
            .remove(target_uuid)
            .unwrap_or_else(|| target_uuid.to_string());
        self.player_to_team.remove(target_uuid);
        self.dirty = true;
        Ok(kicked_name)
    }

    pub fn promote_member(
        &mut self,
        actor_uuid: &str,
        target_uuid: &str,
    ) -> Result<TeamRole, String> {
        let tid = self
            .player_to_team
            .get(actor_uuid)
            .cloned()
            .ok_or_else(|| "You are not in a team.".to_string())?;
        let team = self.teams.get_mut(&tid).unwrap();
        let actor_role = team.members.get(actor_uuid).copied().unwrap_or(TeamRole::Member);
        if actor_role != TeamRole::Owner {
            return Err("Only the team Owner can promote members.".to_string());
        }
        let target_role = team
            .members
            .get(target_uuid)
            .copied()
            .ok_or_else(|| "That player is not in your team.".to_string())?;
        let next = match target_role {
            TeamRole::Member => TeamRole::Admin,
            TeamRole::Admin => {
                // Transfer ownership.
                team.members.insert(actor_uuid.to_string(), TeamRole::Admin);
                TeamRole::Owner
            }
            TeamRole::Owner => return Err("That player is already Owner.".to_string()),
        };
        team.members.insert(target_uuid.to_string(), next);
        self.dirty = true;
        Ok(next)
    }

    pub fn demote_member(
        &mut self,
        actor_uuid: &str,
        target_uuid: &str,
    ) -> Result<TeamRole, String> {
        let tid = self
            .player_to_team
            .get(actor_uuid)
            .cloned()
            .ok_or_else(|| "You are not in a team.".to_string())?;
        let team = self.teams.get_mut(&tid).unwrap();
        let actor_role = team.members.get(actor_uuid).copied().unwrap_or(TeamRole::Member);
        if actor_role != TeamRole::Owner {
            return Err("Only the team Owner can demote members.".to_string());
        }
        let target_role = team
            .members
            .get(target_uuid)
            .copied()
            .ok_or_else(|| "That player is not in your team.".to_string())?;
        if target_role != TeamRole::Admin {
            return Err("Only Admins can be demoted to Member.".to_string());
        }
        team.members
            .insert(target_uuid.to_string(), TeamRole::Member);
        self.dirty = true;
        Ok(TeamRole::Member)
    }

    // -----------------------------------------------------------------------
    // Customization, Home & PvP
    // -----------------------------------------------------------------------

    pub fn set_tag(
        &mut self,
        actor_uuid: &str,
        raw_tag: &str,
        cfg: &TeamsConfig,
    ) -> Result<String, String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        let tag = validate_team_name(raw_tag, cfg.max_tag_length)?;
        self.teams.get_mut(&tid).unwrap().tag = tag.clone();
        self.dirty = true;
        Ok(tag)
    }

    pub fn set_color(&mut self, actor_uuid: &str, raw_color: &str) -> Result<String, String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        let color = raw_color.trim().to_ascii_lowercase();
        if !VALID_COLORS.contains(&color.as_str()) {
            return Err(format!(
                "Invalid color. Valid colors: {}",
                VALID_COLORS.join(", ")
            ));
        }
        self.teams.get_mut(&tid).unwrap().color = color.clone();
        self.dirty = true;
        Ok(color)
    }

    pub fn set_desc(
        &mut self,
        actor_uuid: &str,
        desc: &str,
        cfg: &TeamsConfig,
    ) -> Result<String, String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        let trimmed = desc.trim();
        if trimmed.len() > cfg.max_desc_length {
            return Err(format!(
                "Description exceeds maximum length ({}).",
                cfg.max_desc_length
            ));
        }
        self.teams.get_mut(&tid).unwrap().description = trimmed.to_string();
        self.dirty = true;
        Ok(trimmed.to_string())
    }

    pub fn set_home(&mut self, actor_uuid: &str, home: TeamHome) -> Result<(), String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        self.teams.get_mut(&tid).unwrap().home = Some(home);
        self.dirty = true;
        Ok(())
    }

    pub fn del_home(&mut self, actor_uuid: &str) -> Result<(), String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        self.teams.get_mut(&tid).unwrap().home = None;
        self.dirty = true;
        Ok(())
    }

    pub fn toggle_pvp(&mut self, actor_uuid: &str) -> Result<bool, String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        let team = self.teams.get_mut(&tid).unwrap();
        team.friendly_fire = !team.friendly_fire;
        let next = team.friendly_fire;
        self.dirty = true;
        Ok(next)
    }

    // -----------------------------------------------------------------------
    // Alliances (Mutual)
    // -----------------------------------------------------------------------

    /// Request or accept an alliance with `other_name`. Returns `Ok(true)` if alliance is now formed,
    /// `Ok(false)` if a request was sent.
    pub fn ally_team(&mut self, actor_uuid: &str, other_name: &str) -> Result<(bool, String), String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        let other_id = other_name.trim().to_ascii_lowercase();
        if tid == other_id {
            return Err("You cannot ally with your own team.".to_string());
        }
        let other_display = self
            .teams
            .get(&other_id)
            .ok_or_else(|| format!("Team '{other_name}' not found."))?
            .name
            .clone();

        if self.teams.get(&tid).unwrap().allies.contains(&other_id) {
            return Err(format!("You are already allied with '{other_display}'."));
        }

        // If the other team already sent us a request, form the alliance!
        let mutual = self
            .teams
            .get_mut(&tid)
            .unwrap()
            .ally_requests
            .remove(&other_id);
        if mutual {
            self.teams.get_mut(&tid).unwrap().allies.insert(other_id.clone());
            self.teams.get_mut(&other_id).unwrap().allies.insert(tid);
            self.dirty = true;
            Ok((true, other_display))
        } else {
            self.teams
                .get_mut(&other_id)
                .unwrap()
                .ally_requests
                .insert(tid);
            self.dirty = true;
            Ok((false, other_display))
        }
    }

    pub fn unally_team(&mut self, actor_uuid: &str, other_name: &str) -> Result<String, String> {
        let tid = self.require_role(actor_uuid, TeamRole::Admin)?;
        let other_id = other_name.trim().to_ascii_lowercase();
        let other_display = self
            .teams
            .get(&other_id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| other_name.to_string());

        let removed = self.teams.get_mut(&tid).unwrap().allies.remove(&other_id);
        let removed_req = self
            .teams
            .get_mut(&tid)
            .unwrap()
            .ally_requests
            .remove(&other_id);
        if let Some(other) = self.teams.get_mut(&other_id) {
            other.allies.remove(&tid);
            other.ally_requests.remove(&tid);
        }
        if !removed && !removed_req {
            return Err(format!("Not allied with '{other_display}'."));
        }
        self.dirty = true;
        Ok(other_display)
    }

    // -----------------------------------------------------------------------
    // Hot-Path Friendly Fire & Stats
    // -----------------------------------------------------------------------

    /// O(1) check whether PvP damage from `attacker_uuid` to `victim_uuid` should be cancelled.
    pub fn should_cancel_pvp(
        &self,
        attacker_uuid: &str,
        victim_uuid: &str,
        cfg: &TeamsConfig,
    ) -> bool {
        if attacker_uuid == victim_uuid {
            return false;
        }
        let Some(a_tid) = self.player_to_team.get(attacker_uuid) else {
            return false;
        };
        let Some(v_tid) = self.player_to_team.get(victim_uuid) else {
            return false;
        };
        if a_tid == v_tid {
            return self
                .teams
                .get(a_tid)
                .map(|t| !t.friendly_fire)
                .unwrap_or(false);
        }
        if !cfg.ally_friendly_fire {
            return self
                .teams
                .get(a_tid)
                .map(|t| t.allies.contains(v_tid))
                .unwrap_or(false);
        }
        false
    }

    pub fn record_kill(
        &mut self,
        killer_uuid: Option<&str>,
        victim_uuid: &str,
        cfg: &TeamsConfig,
    ) {
        if let Some(v_tid) = self.player_to_team.get(victim_uuid).cloned() {
            if let Some(t) = self.teams.get_mut(&v_tid) {
                t.stats.deaths = t.stats.deaths.saturating_add(1);
                t.stats.score = t.stats.score.saturating_sub(cfg.death_score_penalty);
                self.dirty = true;
            }
        }
        if let Some(ku) = killer_uuid {
            if ku != victim_uuid {
                if let Some(k_tid) = self.player_to_team.get(ku).cloned() {
                    let same_team = self.player_to_team.get(victim_uuid) == Some(&k_tid);
                    if !same_team {
                        if let Some(t) = self.teams.get_mut(&k_tid) {
                            t.stats.kills = t.stats.kills.saturating_add(1);
                            t.stats.score = t.stats.score.saturating_add(cfg.kill_score_points);
                            self.dirty = true;
                        }
                    }
                }
            }
        }
    }

    pub fn leaderboard(&self, page: usize, page_size: usize) -> (Vec<&Team>, usize, usize) {
        let mut list: Vec<&Team> = self.teams.values().collect();
        list.sort_by(|a, b| {
            b.stats
                .score
                .cmp(&a.stats.score)
                .then_with(|| b.stats.kills.cmp(&a.stats.kills))
                .then_with(|| a.id.cmp(&b.id))
        });
        let page_size = page_size.max(1);
        let total_pages = list.len().div_ceil(page_size).max(1);
        let clamped = page.clamp(1, total_pages);
        let start = (clamped - 1) * page_size;
        let slice = list.into_iter().skip(start).take(page_size).collect();
        (slice, clamped, total_pages)
    }

    fn require_role(&self, actor_uuid: &str, min_role: TeamRole) -> Result<String, String> {
        let tid = self
            .player_to_team
            .get(actor_uuid)
            .cloned()
            .ok_or_else(|| "You are not in a team.".to_string())?;
        let role = self
            .teams
            .get(&tid)
            .and_then(|t| t.members.get(actor_uuid).copied())
            .unwrap_or(TeamRole::Member);
        if role < min_role {
            return Err(format!(
                "Requires at least {} rank in your team.",
                min_role.label()
            ));
        }
        Ok(tid)
    }
}

pub fn validate_team_name(raw: &str, max_len: usize) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(format!("Must be 1 to {max_len} characters long."));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err("Only letters, numbers, '_' and '-' are allowed.".to_string());
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_invite_join_roles_and_disband() {
        let cfg = TeamsConfig::default();
        let mut store = TeamsStore::new();

        store.create_team("u1", "Alice", "Wolves", 1000, &cfg).unwrap();
        assert_eq!(store.player_team_id("u1"), Some("wolves"));

        store.invite_player("u1", "Alice", "u2", 2000, &cfg).unwrap();
        let joined = store.join_team("u2", "Bob", Some("wolves"), 3000, &cfg).unwrap();
        assert_eq!(joined, "Wolves");

        // Promote Bob to Admin, then demote back to Member
        assert_eq!(store.promote_member("u1", "u2").unwrap(), TeamRole::Admin);
        assert_eq!(store.demote_member("u1", "u2").unwrap(), TeamRole::Member);

        // Kick Bob
        assert_eq!(store.kick_member("u1", "u2").unwrap(), "Bob");
        assert!(store.player_team_id("u2").is_none());

        // Disband
        let disbanded = store.disband_team("u1", false).unwrap();
        assert_eq!(disbanded.name, "Wolves");
        assert!(store.teams.is_empty());
    }

    #[test]
    fn alliances_and_friendly_fire() {
        let cfg = TeamsConfig::default();
        let mut store = TeamsStore::new();

        store.create_team("u1", "Alice", "Red", 1000, &cfg).unwrap();
        store.invite_player("u1", "Alice", "u2", 1000, &cfg).unwrap();
        store.join_team("u2", "Bob", None, 1000, &cfg).unwrap();

        store.create_team("u3", "Carol", "Blue", 1000, &cfg).unwrap();

        // Teammates protected by default
        assert!(store.should_cancel_pvp("u1", "u2", &cfg));
        // Toggle friendly fire on
        assert!(store.toggle_pvp("u1").unwrap());
        assert!(!store.should_cancel_pvp("u1", "u2", &cfg));

        // Non-allies can fight
        assert!(!store.should_cancel_pvp("u1", "u3", &cfg));

        // Mutual ally request -> formed
        let (formed1, _) = store.ally_team("u1", "Blue").unwrap();
        assert!(!formed1);
        let (formed2, _) = store.ally_team("u3", "Red").unwrap();
        assert!(formed2);
        assert!(store.should_cancel_pvp("u1", "u3", &cfg));

        // Unally restores PvP
        store.unally_team("u1", "Blue").unwrap();
        assert!(!store.should_cancel_pvp("u1", "u3", &cfg));
    }

    #[test]
    fn stats_leaderboard_and_yaml_roundtrip() {
        let cfg = TeamsConfig::default();
        let mut store = TeamsStore::new();

        store.create_team("u1", "Alice", "Alpha", 1000, &cfg).unwrap();
        store.create_team("u2", "Bob", "Beta", 1000, &cfg).unwrap();

        store.record_kill(Some("u1"), "u2", &cfg);
        store.record_kill(Some("u1"), "u2", &cfg);

        let (top, page, total) = store.leaderboard(1, 10);
        assert_eq!(page, 1);
        assert_eq!(total, 1);
        assert_eq!(top[0].name, "Alpha");
        assert_eq!(top[0].stats.kills, 2);
        assert_eq!(top[0].stats.score, 20);
        assert_eq!(top[1].stats.deaths, 2);
        assert_eq!(top[1].stats.score, -10);

        let yaml = store.save_yaml();
        let mut loaded = TeamsStore::new();
        loaded.load_yaml(&yaml).unwrap();
        assert_eq!(loaded.player_team_id("u1"), Some("alpha"));
        assert_eq!(loaded.player_team("u1").unwrap().stats.kills, 2);
    }
}

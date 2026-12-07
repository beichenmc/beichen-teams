use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum TeamRole {
    Member = 1,
    Admin = 2,
    Owner = 3,
}

impl TeamRole {
    pub fn label(self) -> &'static str {
        match self {
            TeamRole::Member => "Member",
            TeamRole::Admin => "Admin",
            TeamRole::Owner => "Owner",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TeamHome {
    pub world: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    #[serde(default)]
    pub yaw: f32,
    #[serde(default)]
    pub pitch: f32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TeamStats {
    pub kills: u64,
    pub deaths: u64,
    pub score: i64,
}

impl TeamStats {
    pub fn kdr(&self) -> f64 {
        if self.deaths == 0 {
            self.kills as f64
        } else {
            (self.kills as f64) / (self.deaths as f64)
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Team {
    /// Lowercase canonical identifier.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Short chat/tab tag.
    pub tag: String,
    /// Named Minecraft color (`gold`, `aqua`, `red`, etc.).
    pub color: String,
    pub description: String,
    /// Member UUID -> role.
    pub members: BTreeMap<String, TeamRole>,
    /// Member UUID -> last known username.
    pub member_names: BTreeMap<String, String>,
    /// Canonical IDs of allied teams.
    pub allies: BTreeSet<String>,
    /// Incoming pending ally requests (from other team IDs).
    pub ally_requests: BTreeSet<String>,
    pub home: Option<TeamHome>,
    pub friendly_fire: bool,
    pub stats: TeamStats,
    pub created_ms: i64,
}

impl Default for Team {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            tag: String::new(),
            color: "aqua".to_string(),
            description: String::new(),
            members: BTreeMap::new(),
            member_names: BTreeMap::new(),
            allies: BTreeSet::new(),
            ally_requests: BTreeSet::new(),
            home: None,
            friendly_fire: false,
            stats: TeamStats::default(),
            created_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamInvite {
    pub team_id: String,
    pub inviter_name: String,
    pub expires_ms: i64,
}

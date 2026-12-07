use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "kebab-case")]
pub struct TeamsConfig {
    pub prefix: String,
    pub max_team_size: usize,
    pub max_name_length: usize,
    pub max_tag_length: usize,
    pub max_desc_length: usize,
    pub invite_expiry_seconds: u64,
    pub default_friendly_fire: bool,
    pub ally_friendly_fire: bool,
    /// Optional chat prefix (e.g. `"@"`) that routes a message to team chat.
    pub chat_prefix: String,
    pub kill_score_points: i64,
    pub death_score_penalty: i64,
    pub autosave_seconds: u32,
}

impl Default for TeamsConfig {
    fn default() -> Self {
        Self {
            prefix: "<gold>[Teams]</gold> ".to_string(),
            max_team_size: 10,
            max_name_length: 16,
            max_tag_length: 6,
            max_desc_length: 80,
            invite_expiry_seconds: 120,
            default_friendly_fire: false,
            ally_friendly_fire: false,
            chat_prefix: "@".to_string(),
            kill_score_points: 10,
            death_score_penalty: 5,
            autosave_seconds: 30,
        }
    }
}

impl TeamsConfig {
    pub fn from_yaml(text: &str) -> Result<Self, serde_yaml::Error> {
        serde_yaml::from_str(text)
    }

    pub fn to_yaml(&self) -> String {
        serde_yaml::to_string(self).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_roundtrips_yaml() {
        let cfg = TeamsConfig::default();
        let yaml = cfg.to_yaml();
        let parsed = TeamsConfig::from_yaml(&yaml).expect("valid yaml");
        assert_eq!(cfg, parsed);
        assert_eq!(parsed.chat_prefix, "@");
    }
}

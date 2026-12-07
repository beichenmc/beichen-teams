#![forbid(unsafe_code)]
//! `teams` — Independent Rust/WASM player-managed teams/clans plugin for BeichenMC.
//!
//! Features:
//! - `/team create|disband|invite|join|leave|kick|promote|demote|info|list|top|tag|color|desc|sethome|home|delhome|pvp|ally|unally|neutral|chat|reload`
//! - `/tc [message]` and `@<message>` team-chat routing
//! - Roles (`Owner`, `Admin`, `Member`), configurable max size, mutual alliances
//! - Friendly-fire protection between teammates & allies (`EntityDamage`)
//! - Team kill/death/KDR/score tracking + `/team top` leaderboard + YAML persistence
//!
//! Performance gate (50+ players, 20.0 TPS):
//! - O(1) `player_to_team` lookup on `EntityDamage`, `AsyncChat`, and `PlayerDeath`.
//! - `EntityDamage` is dynamically muted whenever 0 teams exist.

use std::collections::HashSet;
use std::sync::LazyLock;

use beichen_plugin_bindings::Guest;
use beichen_plugin_bindings::bindings;
use beichen_plugin_bindings::bindings::beichenmc::plugin::commands::{CommandSender, SenderKind};
use beichen_plugin_bindings::bindings::beichenmc::plugin::events::{
    self, EntityRef, Event, EventKind,
};
use beichen_plugin_bindings::bindings::beichenmc::plugin::types::{
    ChatTarget, Location, Priority, Vec3,
};
use beichen_plugin_bindings::bindings::beichenmc::plugin::{
    clock, log, player, scheduler, server, storage,
};
use parking_lot::Mutex;
use teams_core::config::TeamsConfig;
use teams_core::model::{Team, TeamHome};
use teams_core::store::TeamsStore;

const CONFIG_FILE: &str = "config.yml";
const DATA_FILE: &str = "teams.yml";
const AUTOSAVE_PERIOD_TICKS: u32 = 600; // 30 seconds

#[derive(Debug, Default)]
struct Handlers {
    player_join: u32,
    player_quit: u32,
    async_chat: u32,
    entity_damage: u32,
    player_death: u32,
}

struct Runtime {
    config: TeamsConfig,
    store: TeamsStore,
    handlers: Handlers,
    /// Online player UUIDs with toggled team-chat mode (`/tc` or `/team chat`).
    team_chat_toggled: HashSet<String>,
    autosave_task: u32,
}

static RUNTIME: LazyLock<Mutex<Option<Runtime>>> = LazyLock::new(|| Mutex::new(None));

fn mm_json(mm: &str) -> String {
    beichen_plugin_fmt::minimessage_to_json(mm)
}

fn send_mm(target: &ChatTarget, mm: &str) {
    server::send_chat(target, &mm_json(mm));
}

fn sender_target(sender: &CommandSender) -> ChatTarget {
    match sender.kind {
        SenderKind::Player => match &sender.player {
            Some(uid) => ChatTarget::Player(uid.clone()),
            None => ChatTarget::Console,
        },
        SenderKind::Console => ChatTarget::Console,
    }
}

fn escape_mm(s: &str) -> String {
    s.replace('<', "\\<")
}

fn has_perm(sender: &CommandSender, node: &str) -> bool {
    if sender.kind == SenderKind::Console {
        return true;
    }
    let Some(uid) = sender.player.as_deref() else {
        return false;
    };
    player::has_permission(uid, &format!("teams.{node}"))
        || player::has_permission(uid, "teams.admin")
}

fn require_player<'a>(sender: &'a CommandSender, prefix: &str) -> Option<&'a str> {
    if sender.kind != SenderKind::Player {
        send_mm(
            &ChatTarget::Console,
            &format!("{prefix}<red>This command can only be used by players.</red>"),
        );
        return None;
    }
    sender.player.as_deref()
}

fn format_team_info(team: &Team) -> String {
    let members: Vec<String> = team
        .members
        .iter()
        .map(|(uid, role)| {
            let name = team
                .member_names
                .get(uid)
                .map(String::as_str)
                .unwrap_or(uid.as_str());
            format!("{} ({})", escape_mm(name), role.label())
        })
        .collect();
    let allies = if team.allies.is_empty() {
        "none".to_string()
    } else {
        team.allies.iter().cloned().collect::<Vec<_>>().join(", ")
    };
    let desc = if team.description.is_empty() {
        "(none)".to_string()
    } else {
        escape_mm(&team.description)
    };
    let ff = if team.friendly_fire { "ON" } else { "OFF" };
    format!(
        "<gold>=== Team <{color}>[{tag}] {name}</{color}> ===</gold>\n\
         <gray>Description:</gray> <white>{desc}</white>\n\
         <gray>Stats:</gray> <white>Score {} | {}K / {}D (KDR {:.2})</white> <gray>| Friendly Fire:</gray> <white>{ff}</white>\n\
         <gray>Allies:</gray> <white>{allies}</white>\n\
         <gray>Members ({}):</gray> <white>{}</white>",
        team.stats.score,
        team.stats.kills,
        team.stats.deaths,
        team.stats.kdr(),
        team.members.len(),
        members.join(", "),
        color = team.color,
        tag = escape_mm(&team.tag),
        name = escape_mm(&team.name),
    )
}

impl Runtime {
    fn sync_dynamic_listeners(&self) {
        events::set_listening(EventKind::EntityDamage, !self.store.teams.is_empty());
    }

    fn save_if_dirty(&mut self, force: bool) {
        if !self.store.dirty && !force {
            return;
        }
        let yaml = self.store.save_yaml();
        let _ = storage::write_file(DATA_FILE, yaml.as_bytes());
        self.store.dirty = false;
    }

    fn broadcast_team(&self, team_id: &str, mm: &str) {
        let Some(team) = self.store.teams.get(team_id) else {
            return;
        };
        let json = mm_json(mm);
        for online in server::online_players() {
            if team.members.contains_key(&online.uuid) {
                server::send_chat(&ChatTarget::Player(online.uuid), &json);
            }
        }
    }

    fn send_team_chat(&self, sender_uid: &str, sender_name: &str, msg: &str) -> bool {
        let Some(team) = self.store.player_team(sender_uid) else {
            return false;
        };
        let line = format!(
            "<{color}>[Team {tag}]</{color}> <white>{}</white><gray>:</gray> <yellow>{}</yellow>",
            escape_mm(sender_name),
            escape_mm(msg),
            color = team.color,
            tag = escape_mm(&team.tag),
        );
        self.broadcast_team(&team.id, &line);
        true
    }

    fn resolve_member_in_team(&self, team_id: &str, query: &str) -> Option<String> {
        if let Some(info) = server::get_player_info(query) {
            if self.store.player_team_id(&info.uuid) == Some(team_id) {
                return Some(info.uuid);
            }
        }
        let q = query.trim().to_ascii_lowercase();
        let team = self.store.teams.get(team_id)?;
        team.member_names
            .iter()
            .find(|(_, name)| name.to_ascii_lowercase() == q)
            .map(|(uid, _)| uid.clone())
    }

    fn handle_command(&mut self, sender: &CommandSender, label: &str, args: &[String]) -> bool {
        let cmd = label.to_ascii_lowercase();
        let target = sender_target(sender);
        let prefix = self.config.prefix.clone();

        if matches!(cmd.as_str(), "tc" | "teamchat") {
            let Some(uid) = require_player(sender, &prefix) else {
                return true;
            };
            if self.store.player_team_id(uid).is_none() {
                send_mm(&target, &format!("{prefix}<red>You are not in a team.</red>"));
                return true;
            }
            if args.is_empty() {
                let on = if self.team_chat_toggled.remove(uid) {
                    false
                } else {
                    self.team_chat_toggled.insert(uid.to_string());
                    true
                };
                player::set_chat_team_channel(uid, on);
                let st = if on { "enabled" } else { "disabled" };
                send_mm(
                    &target,
                    &format!("{prefix}<yellow>Team chat mode <white>{st}</white>.</yellow>"),
                );
            } else {
                self.send_team_chat(uid, &sender.name, &args.join(" "));
            }
            return true;
        }

        if !matches!(cmd.as_str(), "team" | "teams" | "clan" | "clans") {
            return false;
        }

        let sub = args
            .first()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_else(|| "help".to_string());
        let rest = if args.len() > 1 { &args[1..] } else { &[] };

        match sub.as_str() {
            "create" => {
                if !has_perm(sender, "create") {
                    send_mm(&target, &format!("{prefix}<red>No permission.</red>"));
                    return true;
                }
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(name) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team create <name></yellow>"));
                    return true;
                };
                let now = clock::now_millis();
                match self
                    .store
                    .create_team(uid, &sender.name, name, now, &self.config)
                {
                    Ok(team) => {
                        let tname = team.name.clone();
                        self.sync_dynamic_listeners();
                        send_mm(
                            &target,
                            &format!("{prefix}<green>Created team <white>{}</white>!</green>", escape_mm(&tname)),
                        );
                    }
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "disband" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let bypass = has_perm(sender, "admin");
                match self.store.disband_team(uid, bypass) {
                    Ok(team) => {
                        self.team_chat_toggled.remove(uid);
                        self.sync_dynamic_listeners();
                        send_mm(
                            &target,
                            &format!("{prefix}<yellow>Disbanded team <white>{}</white>.</yellow>", escape_mm(&team.name)),
                        );
                    }
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "invite" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(other_name) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team invite <player></yellow>"));
                    return true;
                };
                let Some(info) = server::get_player_info(other_name) else {
                    send_mm(&target, &format!("{prefix}<red>Player not found online.</red>"));
                    return true;
                };
                let now = clock::now_millis();
                match self
                    .store
                    .invite_player(uid, &sender.name, &info.uuid, now, &self.config)
                {
                    Ok(team_name) => {
                        send_mm(
                            &target,
                            &format!(
                                "{prefix}<green>Invited <white>{}</white> to <white>{}</white>.</green>",
                                escape_mm(&info.name),
                                escape_mm(&team_name)
                            ),
                        );
                        send_mm(
                            &ChatTarget::Player(info.uuid),
                            &format!(
                                "{prefix}<yellow>You were invited to join team <white>{}</white>. Type <green>/team join {}</green>!</yellow>",
                                escape_mm(&team_name),
                                escape_mm(&team_name)
                            ),
                        );
                    }
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "join" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let now = clock::now_millis();
                match self.store.join_team(
                    uid,
                    &sender.name,
                    rest.first().map(String::as_str),
                    now,
                    &self.config,
                ) {
                    Ok(team_name) => {
                        let tid = self.store.player_team_id(uid).unwrap().to_string();
                        self.broadcast_team(
                            &tid,
                            &format!(
                                "{prefix}<green><white>{}</white> joined <white>{}</white>!</green>",
                                escape_mm(&sender.name),
                                escape_mm(&team_name)
                            ),
                        );
                    }
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "leave" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let prev_tid = self.store.player_team_id(uid).map(str::to_string);
                match self.store.leave_team(uid) {
                    Ok(team_name) => {
                        self.team_chat_toggled.remove(uid);
                        player::set_chat_team_channel(uid, false);
                        self.sync_dynamic_listeners();
                        send_mm(
                            &target,
                            &format!("{prefix}<yellow>You left team <white>{}</white>.</yellow>", escape_mm(&team_name)),
                        );
                        if let Some(tid) = prev_tid {
                            self.broadcast_team(
                                &tid,
                                &format!("{prefix}<gray>{} left the team.</gray>", escape_mm(&sender.name)),
                            );
                        }
                    }
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "kick" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(query) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team kick <player></yellow>"));
                    return true;
                };
                let Some(tid) = self.store.player_team_id(uid).map(str::to_string) else {
                    send_mm(&target, &format!("{prefix}<red>You are not in a team.</red>"));
                    return true;
                };
                let Some(member_uid) = self.resolve_member_in_team(&tid, query) else {
                    send_mm(&target, &format!("{prefix}<red>Member not found in your team.</red>"));
                    return true;
                };
                match self.store.kick_member(uid, &member_uid) {
                    Ok(kicked_name) => {
                        self.team_chat_toggled.remove(&member_uid);
                        send_mm(
                            &target,
                            &format!("{prefix}<yellow>Kicked <white>{}</white> from the team.</yellow>", escape_mm(&kicked_name)),
                        );
                        if server::get_player_info(&member_uid).is_some() {
                            send_mm(
                                &ChatTarget::Player(member_uid),
                                &format!("{prefix}<red>You were kicked from your team.</red>"),
                            );
                        }
                    }
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "promote" | "demote" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(query) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team {sub} <player></yellow>"));
                    return true;
                };
                let Some(tid) = self.store.player_team_id(uid).map(str::to_string) else {
                    send_mm(&target, &format!("{prefix}<red>You are not in a team.</red>"));
                    return true;
                };
                let Some(member_uid) = self.resolve_member_in_team(&tid, query) else {
                    send_mm(&target, &format!("{prefix}<red>Member not found in your team.</red>"));
                    return true;
                };
                let res = if sub == "promote" {
                    self.store.promote_member(uid, &member_uid)
                } else {
                    self.store.demote_member(uid, &member_uid)
                };
                match res {
                    Ok(new_role) => send_mm(
                        &target,
                        &format!(
                            "{prefix}<green>Updated <white>{}</white> to <white>{}</white>.</green>",
                            escape_mm(query),
                            new_role.label()
                        ),
                    ),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "info" => {
                let team = if let Some(q) = rest.first() {
                    self.store.team_by_name(q)
                } else if let Some(uid) = sender.player.as_deref() {
                    self.store.player_team(uid)
                } else {
                    None
                };
                match team {
                    Some(t) => send_mm(&target, &format_team_info(t)),
                    None => send_mm(&target, &format!("{prefix}<red>Team not found.</red>")),
                }
                true
            }
            "list" => {
                let names: Vec<String> = self
                    .store
                    .teams
                    .values()
                    .map(|t| format!("<{}>[{}] {}</{}> ({})", t.color, escape_mm(&t.tag), escape_mm(&t.name), t.color, t.members.len()))
                    .collect();
                send_mm(
                    &target,
                    &format!(
                        "{prefix}<gold>Teams ({}):</gold> {}",
                        names.len(),
                        if names.is_empty() {
                            "<gray>(none)</gray>".to_string()
                        } else {
                            names.join("<gray>, </gray>")
                        }
                    ),
                );
                true
            }
            "top" => {
                let page = rest
                    .first()
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(1);
                let (entries, cur, total) = self.store.leaderboard(page, 10);
                let mut lines = vec![format!(
                    "{prefix}<gold>Top Teams</gold> <gray>(Page {cur}/{total})</gray>"
                )];
                let offset = (cur - 1) * 10;
                for (i, t) in entries.iter().enumerate() {
                    lines.push(format!(
                        "<gray>{}.</gray> <{}>[{}] {}</{}> <gray>-</gray> <white>Score {} ({}K/{}D, KDR {:.2})</white>",
                        offset + i + 1,
                        t.color,
                        escape_mm(&t.tag),
                        escape_mm(&t.name),
                        t.color,
                        t.stats.score,
                        t.stats.kills,
                        t.stats.deaths,
                        t.stats.kdr()
                    ));
                }
                send_mm(&target, &lines.join("\n"));
                true
            }
            "tag" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(raw) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team tag <tag></yellow>"));
                    return true;
                };
                match self.store.set_tag(uid, raw, &self.config) {
                    Ok(tag) => send_mm(&target, &format!("{prefix}<green>Team tag set to <white>[{tag}]</white>.</green>")),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "color" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(raw) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team color <color></yellow>"));
                    return true;
                };
                match self.store.set_color(uid, raw) {
                    Ok(c) => send_mm(&target, &format!("{prefix}<green>Team color set to <{c}>{c}</{c}>.</green>")),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "desc" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                if rest.is_empty() {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team desc <description></yellow>"));
                    return true;
                }
                match self.store.set_desc(uid, &rest.join(" "), &self.config) {
                    Ok(_) => send_mm(&target, &format!("{prefix}<green>Team description updated.</green>")),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "sethome" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(loc) = player::position(uid) else {
                    return true;
                };
                match self.store.set_home(
                    uid,
                    TeamHome {
                        world: loc.world,
                        x: loc.pos.x,
                        y: loc.pos.y,
                        z: loc.pos.z,
                        yaw: loc.yaw,
                        pitch: loc.pitch,
                    },
                ) {
                    Ok(()) => send_mm(&target, &format!("{prefix}<green>Team home saved.</green>")),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "home" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(home) = self.store.player_team(uid).and_then(|t| t.home.clone()) else {
                    send_mm(&target, &format!("{prefix}<red>Your team has no home set.</red>"));
                    return true;
                };
                let loc = Location {
                    world: home.world,
                    pos: Vec3 {
                        x: home.x,
                        y: home.y,
                        z: home.z,
                    },
                    yaw: home.yaw,
                    pitch: home.pitch,
                };
                player::teleport_in(uid, &loc);
                send_mm(&target, &format!("{prefix}<green>Teleported to team home.</green>"));
                true
            }
            "delhome" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                match self.store.del_home(uid) {
                    Ok(()) => send_mm(&target, &format!("{prefix}<yellow>Team home removed.</yellow>")),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "pvp" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                match self.store.toggle_pvp(uid) {
                    Ok(on) => {
                        let st = if on { "ENABLED" } else { "DISABLED" };
                        send_mm(&target, &format!("{prefix}<yellow>Team friendly fire is now <white>{st}</white>.</yellow>"));
                    }
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "ally" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(other) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team ally <team></yellow>"));
                    return true;
                };
                match self.store.ally_team(uid, other) {
                    Ok((true, name)) => send_mm(
                        &target,
                        &format!("{prefix}<green>You are now allied with <white>{}</white>!</green>", escape_mm(&name)),
                    ),
                    Ok((false, name)) => send_mm(
                        &target,
                        &format!("{prefix}<yellow>Sent alliance request to <white>{}</white>.</yellow>", escape_mm(&name)),
                    ),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "unally" | "neutral" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                let Some(other) = rest.first() else {
                    send_mm(&target, &format!("{prefix}<yellow>Usage: /team {sub} <team></yellow>"));
                    return true;
                };
                match self.store.unally_team(uid, other) {
                    Ok(name) => send_mm(
                        &target,
                        &format!("{prefix}<yellow>Removed alliance with <white>{}</white>.</yellow>", escape_mm(&name)),
                    ),
                    Err(e) => send_mm(&target, &format!("{prefix}<red>{e}</red>")),
                }
                true
            }
            "chat" => {
                let Some(uid) = require_player(sender, &prefix) else {
                    return true;
                };
                if self.store.player_team_id(uid).is_none() {
                    send_mm(&target, &format!("{prefix}<red>You are not in a team.</red>"));
                    return true;
                }
                if rest.is_empty() {
                    let on = if self.team_chat_toggled.remove(uid) {
                        false
                    } else {
                        self.team_chat_toggled.insert(uid.to_string());
                        true
                    };
                    player::set_chat_team_channel(uid, on);
                    let st = if on { "enabled" } else { "disabled" };
                    send_mm(&target, &format!("{prefix}<yellow>Team chat <white>{st}</white>.</yellow>"));
                } else {
                    self.send_team_chat(uid, &sender.name, &rest.join(" "));
                }
                true
            }
            "reload" => {
                if !has_perm(sender, "admin") {
                    send_mm(&target, &format!("{prefix}<red>No permission.</red>"));
                    return true;
                }
                self.config = load_config();
                send_mm(&target, &format!("{prefix}<green>Configuration reloaded.</green>"));
                true
            }
            _ => {
                send_mm(
                    &target,
                    &format!(
                        "{prefix}<yellow>/team</yellow> <gray>create|disband|invite|join|leave|kick|promote|demote|info|list|top|tag|color|desc|sethome|home|delhome|pvp|ally|unally|neutral|chat</gray>"
                    ),
                );
                true
            }
        }
    }
}

fn load_config() -> TeamsConfig {
    match storage::read_config(CONFIG_FILE) {
        Some(text) => TeamsConfig::from_yaml(&text).unwrap_or_default(),
        None => {
            let cfg = TeamsConfig::default();
            let _ = storage::write_file(CONFIG_FILE, cfg.to_yaml().as_bytes());
            cfg
        }
    }
}

fn load_store() -> TeamsStore {
    let mut store = TeamsStore::new();
    if let Some(bytes) = storage::read_file(DATA_FILE) {
        if let Ok(s) = std::str::from_utf8(&bytes) {
            let _ = store.load_yaml(s);
        }
    }
    store
}

struct TeamsPlugin;

impl Guest for TeamsPlugin {
    fn on_enable() {
        let config = load_config();
        let store = load_store();
        let handlers = Handlers {
            player_join: events::register(EventKind::PlayerJoin, Priority::Monitor, false),
            player_quit: events::register(EventKind::PlayerQuit, Priority::Monitor, false),
            async_chat: events::register(EventKind::AsyncChat, Priority::Low, true),
            entity_damage: events::register(EventKind::EntityDamage, Priority::Low, true),
            player_death: events::register(EventKind::PlayerDeath, Priority::Monitor, false),
        };
        if !config.chat_prefix.is_empty() {
            server::set_chat_team_prefix(Some(&config.chat_prefix));
        }
        let autosave_task =
            scheduler::run_task_timer(AUTOSAVE_PERIOD_TICKS, AUTOSAVE_PERIOD_TICKS);
        let count = store.teams.len();
        let rt = Runtime {
            config,
            store,
            handlers,
            team_chat_toggled: HashSet::new(),
            autosave_task,
        };
        rt.sync_dynamic_listeners();
        *RUNTIME.lock() = Some(rt);
        log::log(
            log::Level::Info,
            &format!("[teams] enabled ({count} teams loaded)"),
        );
    }

    fn on_disable() {
        if let Some(mut rt) = RUNTIME.lock().take() {
            scheduler::cancel_task(rt.autosave_task);
            rt.save_if_dirty(true);
        }
    }

    fn on_event(handler: u32, mut event: Event) -> Event {
        let mut guard = RUNTIME.lock();
        let Some(rt) = guard.as_mut() else {
            return event;
        };

        match &mut event {
            Event::PlayerJoin(ev) if handler == rt.handlers.player_join => {
                if let Some(info) = server::get_player_info(&ev.player) {
                    rt.store.update_member_name(&ev.player, &info.name);
                }
            }
            Event::PlayerQuit(ev) if handler == rt.handlers.player_quit => {
                rt.team_chat_toggled.remove(&ev.player);
            }
            Event::AsyncChat(ev) if handler == rt.handlers.async_chat => {
                if ev.cancelled || ev.message.is_empty() {
                    return event;
                }
                let pfx = &rt.config.chat_prefix;
                let has_prefix = !pfx.is_empty() && ev.message.starts_with(pfx);
                let toggled = rt.team_chat_toggled.contains(&ev.player);
                if has_prefix || toggled {
                    let body = if has_prefix {
                        ev.message[pfx.len()..].trim()
                    } else {
                        ev.message.trim()
                    };
                    if !body.is_empty() {
                        let sender_name = server::get_player_info(&ev.player)
                            .map(|i| i.name)
                            .unwrap_or_else(|| ev.player.clone());
                        if rt.send_team_chat(&ev.player, &sender_name, body) {
                            ev.cancelled = true;
                        }
                    }
                }
            }
            Event::EntityDamage(ev) if handler == rt.handlers.entity_damage => {
                if let (EntityRef::Player(victim), Some(EntityRef::Player(attacker))) =
                    (&ev.victim, &ev.damager)
                {
                    if rt.store.should_cancel_pvp(attacker, victim, &rt.config) {
                        ev.cancelled = true;
                    }
                }
            }
            Event::PlayerDeath(ev) if handler == rt.handlers.player_death => {
                rt.store
                    .record_kill(ev.killer.as_deref(), &ev.player, &rt.config);
            }
            _ => {}
        }

        event
    }

    fn on_command(sender: CommandSender, label: String, args: Vec<String>) -> bool {
        let mut guard = RUNTIME.lock();
        let Some(rt) = guard.as_mut() else {
            return false;
        };
        rt.handle_command(&sender, &label, &args)
    }

    fn on_tab_complete(_sender: CommandSender, label: String, args: Vec<String>) -> Vec<String> {
        if !matches!(
            label.to_ascii_lowercase().as_str(),
            "team" | "teams" | "clan" | "clans"
        ) {
            return Vec::new();
        }
        let guard = RUNTIME.lock();
        let Some(rt) = guard.as_ref() else {
            return Vec::new();
        };
        let pfx = args
            .last()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let filter = |items: Vec<String>| -> Vec<String> {
            items
                .into_iter()
                .filter(|s| s.to_ascii_lowercase().starts_with(&pfx))
                .collect()
        };
        if args.len() <= 1 {
            return filter(
                [
                    "create", "disband", "invite", "join", "leave", "kick", "promote", "demote",
                    "info", "list", "top", "tag", "color", "desc", "sethome", "home", "delhome",
                    "pvp", "ally", "unally", "neutral", "chat", "reload",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
            );
        }
        if args.len() == 2 {
            match args[0].to_ascii_lowercase().as_str() {
                "invite" | "kick" | "promote" | "demote" => {
                    return filter(
                        server::online_players()
                            .into_iter()
                            .map(|p| p.name)
                            .collect(),
                    );
                }
                "info" | "ally" | "unally" | "neutral" | "join" => {
                    return filter(rt.store.teams.values().map(|t| t.name.clone()).collect());
                }
                "color" => {
                    return filter(
                        [
                            "aqua", "blue", "gold", "green", "red", "yellow", "light_purple",
                            "dark_purple", "white", "gray",
                        ]
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                    );
                }
                _ => {}
            }
        }
        Vec::new()
    }

    fn on_task(task_id: u32) {
        let mut guard = RUNTIME.lock();
        let Some(rt) = guard.as_mut() else {
            return;
        };
        if task_id == rt.autosave_task {
            rt.save_if_dirty(false);
        }
    }
}

bindings::export!(TeamsPlugin with_types_in bindings);

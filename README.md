# beichen-teams

Independent Rust/WASM player-managed teams and clans plugin for BeichenMC with BetterTeams/SimpleClans-compatible commands, roles, mutual alliances, friendly-fire protection, team chat, and stats leaderboards.

Target runtime: **BeichenMC `v0.2.0-mc26.3`** (`beichenmc:plugin@0.14.0` WIT / `wasm32-wasip2`).

## Features

- **Team Management**: `/team create|disband|invite|join|leave|kick|promote|demote|info|list|top|tag|color|desc|sethome|home|delhome|pvp|ally|unally|neutral|chat|reload`.
- **Roles & Capacity**: `Owner`, `Admin`, and `Member` hierarchy with configurable `max-team-size` and ownership transfer via `/team promote`.
- **Alliances & Friendly Fire**: Mutual `/team ally` / `/team unally` (`neutral`) and per-team `/team pvp` friendly-fire toggle enforced in O(1) on `EntityDamage`.
- **Team Chat**: `/tc [message]`, `/team chat [message]`, and configurable `@<message>` prefix routing.
- **Stats & Leaderboards**: Tracks team kills, deaths, KDR, and score on `PlayerDeath`, paginated via `/team top [page]`, with YAML persistence.
- **Performance Gate**: O(1) `player_to_team` lookup on hot events and dynamic `EntityDamage` muting when 0 teams exist.

## Build

```bash
rustup target add wasm32-wasip2
cargo build --release -p teams --target wasm32-wasip2
```

Output component: `target/wasm32-wasip2/release/teams.wasm`

### Host Unit Tests (`teams-core`)

```bash
cargo test --target x86_64-pc-windows-gnu -p teams-core
```

## Interoperability Notice

This is an independent Rust implementation built for BeichenMC. No upstream source code is copied or bundled. Not affiliated with or endorsed by BetterTeams, SimpleClans, or their authors.

## License

MIT License (see `LICENSE`).

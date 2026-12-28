//! Shard boot config, read from `shard.toml` (CLAUDE.md commands). Parsed
//! by hand — three keys don't earn a serde dependency; unknown keys are
//! refused so a typo can't silently run defaults.

use sim_core::beacon::{BEACON_COFFER, BEACON_SIGNAL, BEACON_STAR};
use std::net::SocketAddr;

/// How often the world is written, in ticks — 60 s at 30 Hz.
///
/// Chosen against what a crash costs rather than against what a save
/// costs, which is the inversion `reference/SAVES.md` §4 makes available:
/// their knob's other end is a shard-wide freeze, so they cannot go below
/// ten minutes. Ours has no freeze to trade against — the encode is a
/// bounded pass on the sim thread and the write is on the store thread — so
/// the only cost of a shorter interval is disk, and the only cost of a
/// longer one is a player's hour.
///
/// Proposed default, DECISIONS.md §open ("world persistence v0").
pub const DEFAULT_WORLD_SAVE_INTERVAL_TICKS: u64 = 1_800;
/// How long a transcript file is kept (`transcript_days`): two weeks, long
/// enough for a report to be filed and read.
pub const DEFAULT_TRANSCRIPT_DAYS: u32 = 14;
/// How long a play log day file is kept (`play_log_days`): a season of
/// wipes, enough to read retention wipe over wipe.
pub const DEFAULT_PLAY_LOG_DAYS: u32 = 90;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetSim {
    pub lat_ms: u32,
    pub jitter_ms: u32,
    pub loss_pct: u8,
}

#[derive(Clone, Debug)]
pub struct ShardConfig {
    /// UDP bind address. Port 0 binds ephemeral (the test path).
    pub bind: SocketAddr,
    /// World seed — the whole island derives from it (TERRAIN.md §0).
    pub seed: u64,
    /// Dev-only fixed spawn `"x,z"` in meters (DECISIONS.md §open row
    /// "dev spawn override"). Unset is the shipping default; never set it
    /// on a public shard — every joiner lands on the same point. `"auto"`
    /// (mild, level ground) and `"biome:<name>"` ask the island for it
    /// instead (`sim_core::find`), resolved here once the seed is known.
    pub dev_spawn: Option<(f32, f32)>,
    /// Dev-only sky and clock at boot, `/weather` and `/time` without an
    /// admin wallet: `dev_env = "storm,midnight"`, either half optional.
    /// Queued as the same `Command::AdminEnv` the admin lane mints, so it
    /// replays. `(weather code or KEEP_WEATHER, time per mille or KEEP_TIME)`.
    pub dev_env: Option<(u8, u16)>,
    /// Dev-only fake network: `"lat_ms,jitter_ms,loss_pct"` — e.g.
    /// `netsim = "30,10,1"` for a 60 ms-RTT-shaped link with a percent of
    /// loss, applied to BOTH datagram lanes (C→S inputs and S→C
    /// snapshots) at the connection tasks; the sim thread never knows.
    /// Unset is the shipping default and the only sane public value: this
    /// exists so the netcode can be FELT on loopback at the RTT it is
    /// tuned for (netcode v2's bar is 60 ms) instead of tuned at zero and
    /// shipped to find out. The jitter RNG is seeded from the knob and
    /// the slot, so a report of "feels wrong at 30,10,1" reproduces.
    pub netsim: Option<NetSim>,
    /// Dev-only spawn kit override: `"item.id:count, item.id:count, …"`,
    /// **replacing** `content/balance.toml`'s `[[spawn_kit]]` wholesale for
    /// this shard's fresh spawns and respawns. Unset is the shipping
    /// default, which is the content's own kit — a rock and a torch
    /// (DECISIONS.md 2026-08-15).
    ///
    /// **Why this exists at all.** The nine-entry kit it replaces (900
    /// wood, 500 stone, 100 metal frags, a plan and a hammer) was never
    /// balance: its own comment in `balance.toml` called it *"testing
    /// scaffolding"*, and it shipped because a naked spawn made the build
    /// wheel read `350 Wood (0)` and left the whole building interaction
    /// unreachable to anyone testing it. Deleting it from content without
    /// replacing the capability would have made every future build/hammer
    /// pass start by hand-editing `content/`, which is worse than a flag:
    /// an edited content tree is a set nobody declared, and `CLAUDE.md`'s
    /// packager entry is what that costs.
    ///
    /// **It is `dev_spawn`'s shape on purpose**, and it inherits that key's
    /// caveats exactly. Both are shard-local perturbations of the sim's
    /// inputs that no header records, so a shard run with either is not
    /// reproducible from its seed and content hash alone — set it on a dev
    /// box and never on a public shard. It is deliberately NOT a boolean
    /// naming a second kit baked into the binary: the counts live here,
    /// where an operator typed them for one session, rather than in
    /// `crates/`, which is what wall 7 is about.
    ///
    /// Ids and counts are validated against the loaded content at boot
    /// (`dev_spawn_kit`), so a typo refuses the boot rather than quietly
    /// granting nothing.
    pub dev_spawn_kit: Option<Vec<(String, u32)>>,
    /// TLS identity for a PUBLIC shard: paths to a real certificate chain
    /// and its private key. Both or neither — set, the shard serves that
    /// identity and browsers trust it outright (no `serverCertificateHashes`,
    /// which is the dev flow and needs a short-lived cert). Unset is the
    /// shipping default and self-signs for loopback, which is what every
    /// test and the local dev flow use.
    pub cert_pem: Option<String>,
    pub key_pem: Option<String>,
    /// Whether a proven identity is REQUIRED to join.
    ///
    /// `false` (the shipping default) is a shard that takes guests: a player
    /// with no wallet and no launcher plays anyway, which is the same posture
    /// `elo::Player::Anonymous` has always taken on the client. `true`
    /// refuses a joiner who offers no address with `REFUSE_AUTH`.
    ///
    /// **Guests are the only thing it decides.** A joiner who offers an
    /// address is verified either way (`auth::verify`): refused on a bad
    /// signature, saved under the address on a good one. So turning it off
    /// lets guests in without weakening anybody's login (`siwe_wire.rs`
    /// pins both halves on a guest shard).
    ///
    /// **It is a knob and not a wall because a shard's admission policy is
    /// the operator's**, and the two real cases both exist: a public armed
    /// shard wants everyone identified, and a local dev shard must be
    /// joinable with nothing running but the binary. Every test in this repo
    /// depends on the second.
    /// Default `false`, DECISIONS.md §open ("siwe identity v1").
    pub require_auth: bool,
    /// Dev-only: `dev_heli = false` keeps the patrol heli out (`HeliDef::INERT`).
    /// Its first pass lands five minutes after boot and a burst downs anyone
    /// standing in the open, which is every capture probe on a slow box.
    /// Default `true`, the content's own heli.
    pub dev_heli: bool,
    /// Dev-only: `dev_works_lit = true` opens and lights every work on the
    /// first sweep after boot, by setting each one's opening and fallback
    /// hour to zero — the real path, events, unlocks and all. The island is
    /// at the top of the arc at once: guns unlocked, and the animals at fel
    /// tier C, which is otherwise days of play away. Default `false`.
    pub dev_works_lit: bool,
    /// Dev-only: `dev_arc_hour = 120` starts a FRESH world's arc clock at
    /// that hour of the wipe, before the first tick, so the works sweep and
    /// the blight (`sim_core::blight`) find the island as it would stand
    /// then. A loaded world keeps its own clock. Default `None`, hour 0.
    pub dev_arc_hour: Option<u32>,
    /// Dev-only: `dev_panic = "sim"` (or `"store"`) panics that thread once
    /// the shard is up, for `tests/crash_exit.rs`. Default `None`.
    pub dev_panic: Option<String>,
    /// Dev-only: `dev_finale = "fed,120"` (or `"dark,120"`) opens the wipe's
    /// finale at boot with its quota full (or empty) and its hour that many
    /// seconds out, whatever the schedule says: the one way to look at how a
    /// wipe ends without waiting a week. Default `None`.
    pub dev_finale: Option<(bool, u32)>,
    /// Dev-only: `dev_airdrop_s = 60` sends the first supply plane
    /// (`content/mobs.toml` `[airdrop]`) this many seconds after boot, and
    /// with `dev_spawn` set drops it [`DEV_AIRDROP_AHEAD_M`] north of there,
    /// in front of the capture probe's first view. The flight itself takes up
    /// to a minute to arrive and another to fall. Default `None`.
    pub dev_airdrop_s: Option<u32>,
    /// Dev-only, a slot of `sim_core::beacon` each: `dev_coffer_s = 60`
    /// boots the shard with the ziggurat's coffer forced and that many
    /// seconds from opening, whatever the act or the day; `dev_signal_s`
    /// with a called plane that lets go that long after, where
    /// `dev_airdrop_s` drops its own; `dev_star_s` with a star that lands
    /// there then, whatever the hour. Default none.
    pub dev_beacons_s: [Option<u32>; sim_core::limits::MAX_BEACONS],
    /// Where `content/*.toml` lives (CLAUDE.md wall 7). Default `content`
    /// resolves against the CWD, which the repo commands make the repo
    /// root. The shard binary refuses to boot on invalid content.
    pub content_dir: String,
    /// The player save file (`store.rs`), or `None` for **a shard that
    /// remembers nothing past its own process**.
    ///
    /// Unset is the shipping default, and with `require_auth` also at its
    /// default it is today's behaviour exactly: no identity, so no key, so
    /// every join builds a fresh character. That is what keeps every test in
    /// this repo hermetic — no test writes a file it did not ask for — and it
    /// is why arming persistence is one deliberate line rather than something
    /// a shard does to its working directory by surprise.
    ///
    /// **Precisely, because the middle case is real:** the store's index is
    /// in memory and the file is only how it survives a restart. So a shard
    /// with `require_auth = true` and no `save_file` remembers a player for
    /// the life of its process — a reconnect after a network blip keeps your
    /// inventory, a restart does not. That is a strictly better default than
    /// "forget on every disconnect" and it costs nothing, but it is not
    /// persistence, and an operator who wants a base to outlive a deploy sets
    /// this key.
    ///
    /// Set, the file is created if absent and **validated against this
    /// shard's seed and content hash at boot**: a mismatch refuses to boot
    /// rather than handing a hundred players an empty inventory. See
    /// `store::open` for the refusals and what each one asks the operator to
    /// do about it.
    ///
    /// Persistence also needs an *identity* to file a save under, which is
    /// the signature's business and not this knob's: a player who signs in
    /// is saved, and a guest (admitted where `require_auth` is off) is
    /// remembered by nobody.
    /// Proposed default `None`, DECISIONS.md §open ("player persistence v0").
    pub save_file: Option<String>,
    /// Path to the **world** file: bases, boxes, bags, fuses, stumps, and
    /// the bodies standing in it. Unset ⇒ the world is generated fresh from
    /// the seed on every boot, which is what every shard did before world
    /// persistence and what every test still runs.
    ///
    /// **A different key from `save_file`, deliberately** — that is
    /// `reference/SAVES.md` §5's split and it is the one that matters at
    /// wipe time: a wipe destroys the world and keeps the player store
    /// (which is where blueprints will live), so they have to be two files
    /// an operator can delete independently. Setting one without the other
    /// is legal and both halves are useful alone: a world with no player
    /// store forgets who you are but keeps your base standing as a sleeper
    /// you can walk back into; a player store with no world hands you your
    /// inventory on a fresh island.
    ///
    /// Proposed default `None`, DECISIONS.md §open ("world persistence v0").
    pub world_file: Option<String>,
    /// How often the world is written, in ticks. The reference game's
    /// `server.saveinterval` is 600 s and its two ends are "how much a crash
    /// costs" against "how often everyone freezes" (`reference/SAVES.md`
    /// §4) — ours has no second end, because the walk is off the sim thread
    /// and the write is off it again, so this trades crash cost against
    /// nothing but disk writes.
    ///
    /// Proposed default 1800 ticks = 60 s at 30 Hz, DECISIONS.md §open
    /// ("world persistence v0").
    pub world_save_interval_ticks: u64,
    /// The posted wipe schedule (`wipe.rs`, `ARC.md` F8): `wipe_days = 7`
    /// wipes every seven days from `wipe_anchor` (default 1970-01-01 19:00
    /// UTC, a Thursday — so 7 is every Thursday at 19:00 UTC). Unset ⇒ no
    /// schedule; an admin's `/wipe` still works. Needs `world_file` or
    /// `save_file`, because a wipe of a shard that keeps nothing is a restart.
    pub wipe: Option<crate::wipe::Schedule>,
    /// Every Nth wipe also clears blueprints (and glyphs). 2 ⇒ blueprints
    /// survive one wipe (`DESIGN.md` §2); 0 ⇒ never by schedule (`/wipe N bp`
    /// still forces one).
    pub blueprint_wipe_every: u32,
    /// Where the status endpoint listens (`status.rs`): a plain HTTP
    /// responder answering `GET /status.json` with integers read off
    /// `ShardStats` atomics — `players`, `max_players`, `tick` — on its own
    /// thread, never touching the sim. It is what lights the shard list's
    /// `players` column (`ci/shardlist.py` is the eventual consumer).
    ///
    /// Unset is the shipping default and serves **nothing**, which is the
    /// honest state: a live shard changes nothing until its operator says
    /// where to listen, and publishing the resulting URL anywhere is a
    /// separate operator act again. Port 0 binds ephemeral (the test path,
    /// same as `bind`). DECISIONS.md §open ("shard status endpoint v0").
    pub status_addr: Option<SocketAddr>,
    /// Where the companion listens (`companion.rs`): the page and API a
    /// player or an agent signs in to from outside the game. Unset serves
    /// nothing, like `status_addr`.
    pub companion_addr: Option<SocketAddr>,
    /// The shard's name for SIWE domain binding — what goes in the signed
    /// message, and what a player sees in their wallet prompt.
    ///
    /// **It must be the host the client dialled**, because that is the whole
    /// of the domain binding: the client builds the message from the address
    /// it connected to and the server from this key, so a signature
    /// collected by `evil.example` cannot be presented at `gates.example` —
    /// the two messages differ and the recovered signer will not match.
    /// Defaults to the bind host, which is right for a dev shard and wrong
    /// for anything behind a name, so a public shard sets it.
    pub domain: String,
    /// Every name a SIWE proof may be bound to (`siwe_domains`), when one
    /// name is not enough: a browser page signs its OWN host, because a
    /// wallet (EIP-4361) compares the message's domain with the page that
    /// asked and warns on a mismatch — and the page is on `elopros.com`
    /// while the shard is dialled at `game.elopros.com`.
    ///
    /// `None` — the key absent — is exactly the one-name shard above:
    /// [`ShardConfig::siwe_accepts`] is `[domain]` and nothing else changes.
    /// Set, it is the WHOLE list and the parser holds it to naming `domain`
    /// too, since that is what a desktop client signs. **Every name here is
    /// one whose pages may collect a signature this shard accepts**, so list
    /// only names you serve.
    pub siwe_domains: Option<Vec<String>>,
    /// elo's account key (`elo_account_pubkey`: standard base64 of 32 bytes,
    /// what `GET {origin}/api/account/pubkey` serves). With it, a player
    /// signed in to Elo Pros joins with the pass elo signed for this game and
    /// one of [`ShardConfig::siwe_accepts`]' names (`auth::verify_pass`) —
    /// as the wallet it links, or as their account when it links none. Pinned
    /// here rather than fetched, so a join still makes no network call.
    /// `None`, the default, admits no pass; wallets and guests are unchanged.
    pub elo_account_key: Option<[u8; 32]>,
    /// Moving players between this game's servers (`handoff.rs`, v153):
    /// `handoff_addr`, `handoff_keys`, `handoff_key` with `handoff_key_id`,
    /// and `arena_addr`. All unset, the default: no handoff is admitted or
    /// issued, and `/arena` says the arena is not open here.
    pub handoff: crate::handoff::Config,
    /// The ticket door (`entitle.rs`): does a joiner own a copy of this game?
    ///
    /// [`entitle::Config::off`] is the shipping default and checks **nothing**
    /// — the same honest state `status_addr` takes. Community and training
    /// shards run this way on purpose (`DECISIONS.md` 2026-08-04: one build,
    /// two populations — the armed set is the perimeter), and so does every
    /// test in this repo.
    ///
    /// Armed, it requires `require_auth = true`, because a guest has no wallet
    /// to ask about; `parse_shard_toml` refuses the pair rather than warning.
    pub entitle: crate::entitle::Config,
    /// Where skin ownership is read (`skins.rs`): `skins_origin`, and the
    /// dev knob `skins_all`. Off by default — nobody owns a skin, so every
    /// item wears its own look and every skinned craft refuses.
    pub skins: crate::skins::Config,
    /// Where a player's platform name and picture are read (`faces.rs`):
    /// `faces_origin`. Off by default — everyone is their short address.
    pub faces: crate::faces::Config,
    /// What the wipe pays each board's top places, to the wallet that took
    /// them (`standings.rs`): `prize_ticker`, `prize_island`, `prize_works`,
    /// `prize_hoard`, `prize_fight`, `prize_min_minutes`, `prize_agents`.
    /// Off by default — a shard pays nothing until its operator says so.
    pub prizes: crate::standings::Prizes,
    /// A Discord webhook the wipe's results are posted to. Off by default.
    pub discord_webhook: Option<String>,
    /// What may leave through THE EXCHANGE (`standings::Exits`):
    /// `extract_cap` JUNK a wallet a wipe, less `extract_fee_pct`, paid only
    /// to wallets that played `extract_min_minutes` this wipe. Zero by
    /// default — nothing leaves until the operator arms it (`ALPHA.md` §2).
    pub exits: crate::standings::Exits,
    /// Lines told to each player a few seconds after they join, in order
    /// (`motd = "…"`, once per line). Empty by default.
    pub motd: Vec<String>,
    /// The oldest client **release** this shard will admit, packed by
    /// [`protocol::version::pack`]. A joiner below it meets `REFUSE_BUILD`.
    ///
    /// **Zero is the shipping default and admits everything**, which is the
    /// same honest state `status_addr` and `entitle` take: a shard requires
    /// nothing until its operator says so. That is not a hole — `PROTO_VER`
    /// is still exact and still refuses any client whose bytes disagree, so
    /// the floor at 0 means "any client that can talk to me may", not "any
    /// client at all".
    ///
    /// It exists for the case the protocol number cannot see: a release that
    /// parses fine and is wrong about something that is not a byte — a
    /// prediction rule that moved, a number that changed in `content/`. The
    /// operator raises the floor when they ship one of those, which is a
    /// judgement about a release and belongs in a config file rather than in
    /// a constant somebody has to rebuild to change.
    ///
    /// Written in `shard.toml` as a semver string (`min_client = "0.1.0"`),
    /// because a packed integer in a config file is a number nobody can
    /// check by eye.
    pub min_client: u32,
    /// Wallets trusted with the admin lane (`admin_wallets`, admin v0).
    /// **Empty by default: nobody is an admin** — `entitle.rs`'s
    /// one-build-two-populations posture applied to privilege.
    pub admins: crate::admin::Admins,
    /// Where the anomaly log is appended (`anomaly_file`). `None` ⇒ no log
    /// and every push is a no-op, which is what a test shard runs. Required
    /// where the shard pays out or sells tickets: the cheat checks' flags
    /// are written nowhere else.
    pub anomaly_file: Option<String>,
    /// Where admin bans last (`ban_file`, `admin::Bans`). `None` ⇒ a ban
    /// holds for the uptime only.
    pub ban_file: Option<String>,
    /// Caption and translate what players say (`captions`, `scribe.rs`).
    /// Off by default; on, the boot needs a transcriber's key in the
    /// environment.
    pub captions: bool,
    /// Where transcripts are kept (`transcript_file`), one file a day beside
    /// it; `None` keeps none. And for how many days (`transcript_days`).
    pub transcript_file: Option<String>,
    pub transcript_days: u32,
    /// Where the play log is kept (`play_log`, `playlog.rs`), one file a day
    /// beside it; `None` keeps none. And for how many days (`play_log_days`).
    pub play_log: Option<String>,
    pub play_log_days: u32,
    /// **How many resident inhabitants the shard seats itself**
    /// (`population.rs`). Bots, dialled over this shard's own wire after the
    /// bind, running the raid profile — half owners building and locking,
    /// half attackers planting charges.
    ///
    /// **Zero is the shipping default**, and it is the honest one for a
    /// public shard: a population is scaffolding for a world that does not
    /// have enough players yet, and an operator who has players does not want
    /// bots eating their slots. It exists because the opposite state was
    /// worse — three consecutive judges ranked "a shard has no inhabitants"
    /// the largest playable gap in the game, and until this key every
    /// opponent in the tree lived inside a `#[test]`.
    ///
    /// Capped at [`crate::population::MAX_POPULATION`] and refused above it,
    /// so at least one seat is always a person's. Refused outright when
    /// `require_auth` is set, because an inhabitant handshakes as a guest.
    pub population: usize,
    /// **The most declared agents (`HELLO_AGENT`) seated at once**
    /// (`agent_seats`). A joining agent meets `REFUSE_FULL` once the shard's
    /// connected-agent gauge reaches it, so the rest of the seats stay a
    /// person's however many agents dial. People are never counted against
    /// it. Zero is the shipping default and caps nothing.
    pub agent_seats: u32,
    /// **This host's own public addresses** (`own_sources`), counted by no
    /// per-source cap (`net.rs`: the in-flight handshakes, the network's and
    /// the seats, `SEATS_PER_SOURCE`). A
    /// shard bound to a wildcard (`0.0.0.0`) cannot know the address its
    /// house agents arrive from — they dial its public name, so they come
    /// from the box's public address — and without this all of them count as
    /// one source. Empty unless set; at most [`OWN_SOURCES_MAX`].
    pub own_sources: Vec<std::net::IpAddr>,
    /// **An agent-only world** (`agents_only`): the shard seats declared
    /// agents (`HELLO_AGENT`) and spectators, and refuses a person at the
    /// hello with `REFUSE_AGENTS`. Off by default. Anyone may host one
    /// (`shard-agents.toml`); we never run one. Refused together with a
    /// `population`, because an inhabitant handshakes as a person.
    pub agents_only: bool,
    /// Which congestion controller quinn runs (`cc = "cubic" | "bbr"`).
    ///
    /// **CUBIC is the default and stays the default.** `NETCODE.md` §2.1
    /// names the reason this is worth a key at all: CUBIC halves cwnd on
    /// loss, and a collapsed window at 100 ms RTT can fall below our 30 Hz
    /// send rate — so the controller is one of the few transport choices
    /// that can change how the game feels. BBR is loss-insensitive and is
    /// labelled experimental in quinn, which is exactly why it is an
    /// operator's A/B rather than a new default.
    ///
    /// §2.2 promised this as a `--cc` flag from the day it was written and
    /// it did not exist until 2026-08-15, which meant "measure before
    /// trusting" had never been runnable. `net_congestion_events` is the
    /// measurement it unblocks.
    pub congestion: Congestion,
    /// The spectator door (`NETCODE.md` §2.3): read-only seats that watch a
    /// consenting player's view over the ordinary snapshot stream. **Shut by
    /// default** ([`Spectate::OFF`]), the same honest state `status_addr`
    /// takes; `spectate = true` opens it. The switch a demo shard turns on so
    /// its agent can be watched from a browser (`jev-watch`'s temporary
    /// shard is the first).
    pub spectate: Spectate,
    /// The most players a team may hold (`team_max`, wire v108): Rust's
    /// `relationshipmanager.maxteamsize`, at most the wire's `TEAM_MAX` (8,
    /// the default). 2 and 3 make a duo or trio shard; 0 or 1 turns teams off.
    pub team_max: u8,
}

/// Default per-target seat cap once the spectator door is open — how many
/// viewers one player's feed serves. Four because a feed is a stream per
/// viewer, and a popular agent should be re-broadcast, not fanned out from
/// the shard (`NETCODE.md` §2.3). Proposed default, `DECISIONS.md` §open.
pub const DEFAULT_SPECTATORS_PER_TARGET: usize = 4;

/// The longest a human's feed may be delayed, in seconds. The delay line
/// holds a spectator's snapshots and events in memory for that long, so the
/// ceiling bounds it: at 60 s a delayed seat reserves 7.1 MB when it opens —
/// 2.0 MB of snapshots and a 5.0 MB event line sized for eight messages a
/// tick (entry sizes 1,120 B and 344 B, measured). Proposed default,
/// `DECISIONS.md` §open.
pub const SPECTATE_HUMAN_DELAY_MAX_S: u32 = 60;

/// The spectator door's configuration (`shard.toml` `spectate*` keys).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Spectate {
    /// Seats this shard offers; 0 is a shut door. At most
    /// `limits::MAX_SPECTATORS`, which sizes every per-seat table.
    pub seats: usize,
    /// Seats one watched player may fill. At most `seats`.
    pub per_target: usize,
    /// Seconds a **human's** feed is delayed; 0 refuses human feeds outright,
    /// which is the default. An agent's feed is never delayed: consenting to
    /// be watched is what declaring `HELLO_AGENT` means. A human who opts in
    /// (`HELLO_WATCHABLE`) is admitted only behind this delay, so a spectator
    /// cannot become a live ghost on somebody who plays against them.
    pub human_delay_s: u32,
}

impl Spectate {
    /// No seats. What every shard runs unless its operator opens the door.
    pub const OFF: Self = Self {
        seats: 0,
        per_target: 0,
        human_delay_s: 0,
    };

    /// The door open at its defaults: every seat the limits allow, the
    /// default per-target cap, human feeds refused.
    pub const fn on() -> Self {
        Self {
            seats: sim_core::limits::MAX_SPECTATORS,
            per_target: DEFAULT_SPECTATORS_PER_TARGET,
            human_delay_s: 0,
        }
    }

    pub fn open(&self) -> bool {
        self.seats > 0
    }
}

/// Congestion controller selection (`shard.toml` `cc`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Congestion {
    /// quinn's default. Ours too, until somebody measures otherwise.
    #[default]
    Cubic,
    /// Loss-insensitive; experimental in quinn.
    Bbr,
}

impl ShardConfig {
    /// Loopback + ephemeral port: what tests and local bots use.
    pub fn ephemeral(seed: u64) -> Self {
        Self {
            bind: "127.0.0.1:0".parse().expect("static addr"),
            congestion: Congestion::Cubic,
            seed,
            dev_spawn: None,
            dev_env: None,
            dev_spawn_kit: None,
            netsim: None,
            cert_pem: None,
            key_pem: None,
            require_auth: false,
            dev_heli: true,
            dev_works_lit: false,
            dev_arc_hour: None,
            dev_panic: None,
            dev_finale: None,
            dev_airdrop_s: None,
            dev_beacons_s: [None; sim_core::limits::MAX_BEACONS],
            content_dir: "content".into(),
            save_file: None,
            world_file: None,
            world_save_interval_ticks: DEFAULT_WORLD_SAVE_INTERVAL_TICKS,
            wipe: None,
            blueprint_wipe_every: 2,
            status_addr: None,
            companion_addr: None,
            domain: "127.0.0.1".into(),
            siwe_domains: None,
            elo_account_key: None,
            handoff: crate::handoff::Config::default(),
            entitle: crate::entitle::Config::off(),
            skins: crate::skins::Config::off(),
            faces: crate::faces::Config::off(),
            prizes: crate::standings::Prizes::default(),
            discord_webhook: None,
            exits: crate::standings::Exits {
                cap: 0,
                fee_pct: DEFAULT_EXTRACT_FEE_PCT,
                min_minutes: 0,
            },
            motd: Vec::new(),
            min_client: 0,
            admins: crate::admin::Admins::none(),
            anomaly_file: None,
            ban_file: None,
            captions: false,
            transcript_file: None,
            transcript_days: DEFAULT_TRANSCRIPT_DAYS,
            play_log: None,
            play_log_days: DEFAULT_PLAY_LOG_DAYS,
            population: 0,
            agent_seats: 0,
            own_sources: Vec::new(),
            agents_only: false,
            spectate: Spectate::OFF,
            team_max: protocol::TEAM_MAX as u8,
        }
    }

    /// The names a SIWE proof may be bound to: `siwe_domains` when the
    /// operator listed them, and otherwise `domain` alone — which is the
    /// shard as it was before the list existed, byte for byte.
    pub fn siwe_accepts(&self) -> &[String] {
        match &self.siwe_domains {
            Some(list) => list,
            None => std::slice::from_ref(&self.domain),
        }
    }
}

/// Most names `siwe_domains` may list. Each one is an `ecrecover` a refused
/// signature costs the handshake, so the list is short by construction: the
/// shard's own name and the page that plays on it.
pub const SIWE_DOMAINS_MAX: usize = 4;

/// `siwe_domains`' value: this file's quoted comma string,
/// `"game.example, example"`. Refused whole on any entry that could not be a
/// host a client signs — a TOML array (`["a", "b"]`) included, since this
/// parser is one `key = value` per line and would read its brackets and
/// quotes as part of each name.
///
/// Lowercased on the way in: a page signs `location.hostname`, which a
/// browser always reports lowercase, and the shard rebuilds the message byte
/// for byte, so `Game.Example` as written could never match a signature.
fn parse_siwe_domains(value: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::with_capacity(SIWE_DOMAINS_MAX);
    for entry in value.split(',').map(str::trim) {
        if entry.is_empty() {
            continue;
        }
        let entry = entry.to_ascii_lowercase();
        let entry = entry.as_str();
        if entry.len() > protocol::DOMAIN_MAX || !is_siwe_host(entry) {
            return Err(format!(
                "siwe_domains names `{entry}`, which is not a bare host of 1..={} bytes \
                 (no port, no scheme) — write the names as one quoted comma string, \
                 \"game.example, example\"",
                protocol::DOMAIN_MAX
            ));
        }
        if out.iter().any(|d| d == entry) {
            return Err(format!("siwe_domains names `{entry}` twice"));
        }
        // Checked before the push, so a long line cannot grow the list past
        // the cap it is about to be refused for.
        if out.len() >= SIWE_DOMAINS_MAX {
            return Err(format!(
                "siwe_domains names more than {SIWE_DOMAINS_MAX} hosts"
            ));
        }
        out.push(entry.to_string());
    }
    if out.is_empty() {
        return Err("siwe_domains names no host — omit the key to accept `domain` alone".into());
    }
    Ok(out)
}

/// Most addresses `own_sources` may list: a host's few public addresses,
/// not a way to switch the per-source caps off for a network.
pub const OWN_SOURCES_MAX: usize = 8;

/// `own_sources`' value: a quoted comma string of plain IP addresses,
/// `"203.0.113.7, 2001:db8::7"`, read canonical (a v4-mapped v6 address is
/// its v4 one). Refused whole on anything that is not one — a name too, since
/// resolving it would make the exemption whatever DNS says that day — and on
/// an unspecified address, which no connection comes from.
fn parse_own_sources(value: &str) -> Result<Vec<std::net::IpAddr>, String> {
    let mut out: Vec<std::net::IpAddr> = Vec::with_capacity(OWN_SOURCES_MAX);
    for entry in value.split(',').map(str::trim) {
        if entry.is_empty() {
            continue;
        }
        let Ok(ip) = entry.parse::<std::net::IpAddr>() else {
            return Err(format!(
                "own_sources names `{entry}`, which is not an IP address (no port, no \
                 name) — write them as one quoted comma string, \"203.0.113.7, 2001:db8::7\""
            ));
        };
        let ip = ip.to_canonical();
        if ip.is_unspecified() {
            return Err(format!(
                "own_sources names `{entry}`, which no connection comes from — name this \
                 host's public address"
            ));
        }
        if out.contains(&ip) {
            return Err(format!("own_sources names `{entry}` twice"));
        }
        if out.len() >= OWN_SOURCES_MAX {
            return Err(format!(
                "own_sources names more than {OWN_SOURCES_MAX} addresses"
            ));
        }
        out.push(ip);
    }
    if out.is_empty() {
        return Err("own_sources names no address — omit the key to exempt none".into());
    }
    Ok(out)
}

/// A host as a client signs it: what `client::net::handshake` leaves of the
/// address it dialled once the port is gone, or what a page's
/// `location.hostname` reads. A name, a bracketed IPv6 literal (`[::1]`, the
/// dialled spelling), or a bare one (`::1`, the bind-host default's).
fn is_siwe_host(s: &str) -> bool {
    if let Some(v6) = s.strip_prefix('[').and_then(|v| v.strip_suffix(']')) {
        return v6.parse::<std::net::Ipv6Addr>().is_ok();
    }
    s.parse::<std::net::Ipv6Addr>().is_ok()
        || s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-' || b == b'_')
}

/// `"0.1.0"` → the packed [`protocol::version::VER`] form. Rejects anything
/// that is not three plain numbers, and rejects a component ≥ 1000 with the
/// reason rather than wrapping it into the field above — the packing's own
/// cap, restated at the one place an operator types a version by hand.
///
/// A prerelease suffix is refused rather than ignored: `min_client =
/// "0.2.0-rc1"` looks like it means something and the decimal packing cannot
/// express it (`protocol::version`'s header says why), so accepting it would
/// silently apply a floor of 0.2.0 — the ignored-field-becomes-a-supported-one
/// failure, arriving as a shard admitting builds its operator meant to refuse.
pub fn parse_min_client(s: &str) -> Result<u32, String> {
    let mut parts = s.split('.');
    let mut got = [0u32; 3];
    for (i, name) in ["major", "minor", "patch"].iter().enumerate() {
        let raw = parts.next().ok_or_else(|| {
            format!("`{s}` is not a version — want three numbers, e.g. \"0.1.0\"")
        })?;
        got[i] = raw
            .parse::<u32>()
            .map_err(|_| format!("`{s}`: the {name} part `{raw}` is not a plain number"))?;
    }
    if parts.next().is_some() {
        return Err(format!(
            "`{s}` has more than three parts — want e.g. \"0.1.0\""
        ));
    }
    if got[1] >= 1_000 || got[2] >= 1_000 {
        return Err(format!("`{s}`: minor and patch must each be below 1000"));
    }
    Ok(protocol::version::pack(got[0], got[1], got[2]))
}

/// The latest hour `dev_arc_hour` may start a world at: three months of
/// wipe, far past anything the arc or the blight still changes.
pub const DEV_ARC_HOUR_MAX: u32 = 24 * 90;

/// The seconds `dev_finale` may put the finale's hour out: past the first
/// sweeps, within its shipped day.
const DEV_FINALE_S: std::ops::RangeInclusive<u32> = 20..=86_400;

/// `dev_finale`'s value: `fed` or `dark`, then the seconds.
fn parse_dev_finale(value: &str) -> Option<(bool, u32)> {
    let (how, secs) = value.split_once(',')?;
    let fed = match how.trim() {
        "fed" => true,
        "dark" => false,
        _ => return None,
    };
    let secs = secs.trim().parse().ok()?;
    DEV_FINALE_S.contains(&secs).then_some((fed, secs))
}
/// How far north (+z, the way a fresh view looks) of `dev_spawn` a dev supply
/// drop comes down.
pub const DEV_AIRDROP_AHEAD_M: f32 = 26.0;

/// `dev_env`'s value: comma parts, each a `/weather` or a `/time` word, read
/// by the admin lane's own parser so the two cannot spell a sky twice.
fn parse_dev_env(value: &str) -> Option<(u8, u16)> {
    use protocol::admin::{parse, AdminCmd};
    let (mut weather, mut time) = (
        sim_core::weather::KEEP_WEATHER,
        sim_core::weather::KEEP_TIME,
    );
    for part in value.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let as_line = |verb: &str| {
            protocol::ChatText::sanitize(format!("/{verb} {part}").as_bytes())
                .and_then(|t| parse(&t))
        };
        match (as_line("weather"), as_line("time")) {
            (Some(AdminCmd::Weather { mode }), _) => weather = mode,
            (_, Some(AdminCmd::Time { frac_pm })) => time = frac_pm,
            _ => return None,
        }
    }
    Some((weather, time))
}

/// Parse `key = value` lines; `#` comments and blanks skipped; string
/// values may be double-quoted. Refuses unknown keys, missing keys, and
/// unparseable values.
/// Minutes of play a wallet needs this wipe before a purse can pay it:
/// twelve hours (operator, 2026-10-10: *"you're not going to be making money
/// unless you're pulling like 12 hours"*). The money is an extra for the
/// players who live here, and a wallet farm has to actually play.
pub const DEFAULT_PRIZE_MIN_MINUTES: u32 = 720;

/// Per cent of extracted JUNK burnt at the exchange (`DESIGN.md` §3.1: 2%).
pub const DEFAULT_EXTRACT_FEE_PCT: u64 = 2;

/// `motd`: how many lines, and how long each may be — a chat line less the
/// `[server] ` prefix `admin::server_line` puts on it.
pub const MOTD_MAX_LINES: usize = 4;
pub const MOTD_MAX_BYTES: usize = protocol::ChatText::CAP - "[server] ".len();

pub fn parse_shard_toml(text: &str) -> Result<ShardConfig, String> {
    let mut bind: Option<SocketAddr> = None;
    let mut seed: Option<u64> = None;
    let mut dev_spawn: Option<(f32, f32)> = None;
    let mut dev_spawn_find: Option<String> = None;
    let mut dev_env: Option<(u8, u16)> = None;
    let mut dev_spawn_kit: Option<Vec<(String, u32)>> = None;
    let mut netsim: Option<NetSim> = None;
    let mut min_client: Option<u32> = None;
    let mut content_dir: Option<String> = None;
    let mut require_auth: Option<bool> = None;
    let mut dev_heli: Option<bool> = None;
    let mut dev_works_lit: Option<bool> = None;
    let mut dev_arc_hour: Option<u32> = None;
    let mut dev_panic: Option<String> = None;
    let mut dev_finale: Option<(bool, u32)> = None;
    let mut dev_airdrop_s: Option<u32> = None;
    let mut dev_beacons_s = [None; sim_core::limits::MAX_BEACONS];
    let mut cert_pem: Option<String> = None;
    let mut key_pem: Option<String> = None;
    let mut save_file: Option<String> = None;
    let mut world_file: Option<String> = None;
    let mut world_save_interval_ticks: u64 = DEFAULT_WORLD_SAVE_INTERVAL_TICKS;
    let mut wipe_days: Option<u32> = None;
    let mut wipe_anchor: Option<u64> = None;
    let mut blueprint_wipe_every: u32 = 2;
    let mut status_addr: Option<SocketAddr> = None;
    let mut companion_addr: Option<SocketAddr> = None;
    let mut domain: Option<String> = None;
    let mut siwe_domains: Option<Vec<String>> = None;
    let mut elo_account_key: Option<[u8; 32]> = None;
    let mut handoff = crate::handoff::Config::default();
    let mut handoff_seed: Option<[u8; 32]> = None;
    let mut handoff_key_id: Option<String> = None;
    let mut entitle_origin: Option<String> = None;
    let mut entitle_slug: Option<String> = None;
    let mut admins: Option<crate::admin::Admins> = None;
    let mut anomaly_file: Option<String> = None;
    let mut ban_file: Option<String> = None;
    let mut captions = false;
    let mut transcript_file: Option<String> = None;
    let mut transcript_days = DEFAULT_TRANSCRIPT_DAYS;
    let mut play_log: Option<String> = None;
    let mut play_log_days = DEFAULT_PLAY_LOG_DAYS;
    let mut population: Option<usize> = None;
    let mut agent_seats: u32 = 0;
    let mut own_sources: Vec<std::net::IpAddr> = Vec::new();
    let mut agents_only: Option<bool> = None;
    let mut team_max: Option<u8> = None;
    let mut congestion: Option<Congestion> = None;
    let mut entitle_timeout_secs: Option<u64> = None;
    let mut entitle_sweep_secs: Option<u64> = None;
    let mut spectate: Option<bool> = None;
    let mut spectate_seats: Option<usize> = None;
    let mut spectate_per_target: Option<usize> = None;
    let mut spectate_human_delay_s: Option<u32> = None;
    let mut skins_origin: Option<String> = None;
    let mut faces_origin: Option<String> = None;
    let mut prizes = crate::standings::Prizes {
        min_minutes: DEFAULT_PRIZE_MIN_MINUTES,
        ..crate::standings::Prizes::default()
    };
    let mut discord_webhook: Option<String> = None;
    let mut exits = crate::standings::Exits {
        cap: 0,
        fee_pct: DEFAULT_EXTRACT_FEE_PCT,
        min_minutes: 0,
    };
    let mut skins_all: Option<bool> = None;
    let mut skins_timeout_secs: Option<u64> = None;
    let mut motd: Vec<String> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .ok_or_else(|| format!("shard.toml line {}: expected key = value", n + 1))?;
        let key = key.trim();
        let value = value.trim().trim_matches('"');
        match key {
            "bind" => {
                bind = Some(
                    value
                        .parse()
                        .map_err(|e| format!("shard.toml line {}: bad bind: {e}", n + 1))?,
                );
            }
            "seed" => {
                seed = Some(
                    value
                        .parse()
                        .map_err(|e| format!("shard.toml line {}: bad seed: {e}", n + 1))?,
                );
            }
            "dev_spawn" if value == "auto" || value.starts_with("biome:") => {
                // Asked for, not typed: resolved below, once the seed is
                // known (`sim_core::find`).
                if let Some(name) = value.strip_prefix("biome:") {
                    if sim_core::find::biome_named(name).is_none() {
                        return Err(format!(
                            "shard.toml line {}: dev_spawn biome `{name}` is not one of {:?}",
                            n + 1,
                            sim_core::terrain::BIOME_NAMES
                        ));
                    }
                }
                dev_spawn_find = Some(value.to_string());
            }
            "dev_spawn" => {
                let (x, z) = value
                    .split_once(',')
                    .ok_or_else(|| format!("shard.toml line {}: dev_spawn wants \"x,z\"", n + 1))?;
                let x: f32 = x
                    .trim()
                    .parse()
                    .map_err(|e| format!("shard.toml line {}: bad dev_spawn x: {e}", n + 1))?;
                let z: f32 = z
                    .trim()
                    .parse()
                    .map_err(|e| format!("shard.toml line {}: bad dev_spawn z: {e}", n + 1))?;
                let island = sim_core::terrain::ISLAND_SIZE;
                if !(x.is_finite()
                    && z.is_finite()
                    && (0.0..=island).contains(&x)
                    && (0.0..=island).contains(&z))
                {
                    return Err(format!(
                        "shard.toml line {}: dev_spawn ({x},{z}) outside the {island} m island",
                        n + 1
                    ));
                }
                dev_spawn = Some((x, z));
            }
            // `"item.id:count, item.id:count, …"`. Shape only here — that
            // an id exists and that a count fits its stack are questions
            // for the loaded content, and this function has none
            // (`dev_spawn_kit`, below, is where the boot asks them).
            "dev_env" => {
                dev_env = Some(
                    parse_dev_env(value)
                        .ok_or_else(|| format!("shard.toml line {}: dev_env wants \"<weather>,<time>\" (e.g. \"storm,midnight\")", n + 1))?,
                );
            }
            "netsim" => {
                // `dev_spawn`'s comma-string shape, inherited on purpose —
                // this parser is one `key = value` per line, not TOML, so
                // a compound value is a quoted comma string or nothing.
                let mut parts = value.split(',');
                let (a, b, c) = (parts.next(), parts.next(), parts.next());
                let (Some(a), Some(b), Some(c), None) = (a, b, c, parts.next()) else {
                    return Err(format!(
                        "shard.toml line {}: netsim wants \"lat_ms,jitter_ms,loss_pct\"",
                        n + 1
                    ));
                };
                let lat_ms: u32 = a
                    .trim()
                    .parse()
                    .map_err(|e| format!("shard.toml line {}: bad netsim lat_ms: {e}", n + 1))?;
                let jitter_ms: u32 = b
                    .trim()
                    .parse()
                    .map_err(|e| format!("shard.toml line {}: bad netsim jitter_ms: {e}", n + 1))?;
                let loss_pct: u8 = c
                    .trim()
                    .parse()
                    .map_err(|e| format!("shard.toml line {}: bad netsim loss_pct: {e}", n + 1))?;
                // A dev tool, not a chaos monkey: bound where a typo would
                // otherwise boot a shard nobody can reach and call it lag.
                if lat_ms > 2_000 || jitter_ms > 1_000 || loss_pct > 50 {
                    return Err(format!(
                        "shard.toml line {}: netsim out of range (lat ≤ 2000, jitter ≤ 1000, loss ≤ 50)",
                        n + 1
                    ));
                }
                netsim = Some(NetSim {
                    lat_ms,
                    jitter_ms,
                    loss_pct,
                });
            }
            "dev_spawn_kit" => {
                let mut stacks = Vec::with_capacity(sim_core::limits::MAX_SPAWN_KIT);
                for part in value.split(',') {
                    let part = part.trim();
                    if part.is_empty() {
                        continue;
                    }
                    // Wall 4 at the push site, not after the loop: the cap
                    // is checked before the Vec grows, so a hostile or
                    // machine-generated config line cannot make this parse
                    // allocate past the sim's own kit width — it used to
                    // collect the whole line first and count afterwards.
                    // Overflow policy: refuse the boot at the first stack
                    // past the cap (never truncate into a kit the operator
                    // did not write), without reading the tail — the count
                    // an operator needs is the cap, not how far past it
                    // they went.
                    if stacks.len() == sim_core::limits::MAX_SPAWN_KIT {
                        return Err(format!(
                            "shard.toml line {}: dev_spawn_kit is past the sim's \
                             {}-slot kit — refused at the stack after `{}` rather \
                             than truncated",
                            n + 1,
                            sim_core::limits::MAX_SPAWN_KIT,
                            stacks
                                .last()
                                .map(|(id, _): &(String, u32)| id.as_str())
                                .unwrap_or("?"),
                        ));
                    }
                    let (id, count) = part.split_once(':').ok_or_else(|| {
                        format!(
                            "shard.toml line {}: dev_spawn_kit wants \
                             \"item.id:count, …\", got `{part}`",
                            n + 1
                        )
                    })?;
                    let count: u32 = count.trim().parse().map_err(|e| {
                        format!(
                            "shard.toml line {}: bad dev_spawn_kit count for `{id}`: {e}",
                            n + 1
                        )
                    })?;
                    stacks.push((id.trim().to_string(), count));
                }
                if stacks.is_empty() {
                    return Err(format!(
                        "shard.toml line {}: dev_spawn_kit is empty — delete the \
                         key to use the content's own kit, or write \
                         `dev_spawn_kit = \"\"` nowhere at all",
                        n + 1
                    ));
                }
                dev_spawn_kit = Some(stacks);
            }
            "cert_pem" | "key_pem" => {
                if value.is_empty() {
                    return Err(format!("shard.toml line {}: empty {key}", n + 1));
                }
                if key == "cert_pem" {
                    cert_pem = Some(value.to_string());
                } else {
                    key_pem = Some(value.to_string());
                }
            }
            "dev_heli" => match value {
                "true" => dev_heli = Some(true),
                "false" => dev_heli = Some(false),
                other => {
                    return Err(format!(
                        "shard.toml line {}: dev_heli must be true or false, got `{other}`",
                        n + 1
                    ))
                }
            },
            "dev_works_lit" => match value {
                "true" => dev_works_lit = Some(true),
                "false" => dev_works_lit = Some(false),
                other => {
                    return Err(format!(
                        "shard.toml line {}: dev_works_lit must be true or false, got `{other}`",
                        n + 1
                    ))
                }
            },
            "dev_finale" => {
                dev_finale = Some(parse_dev_finale(value).ok_or_else(|| {
                    format!(
                        "shard.toml line {}: dev_finale wants \"fed,<seconds>\" or \
                         \"dark,<seconds>\", {} to {} of them",
                        n + 1,
                        DEV_FINALE_S.start(),
                        DEV_FINALE_S.end()
                    )
                })?);
            }
            "dev_arc_hour" => {
                dev_arc_hour = Some(
                    value
                        .parse::<u32>()
                        .ok()
                        .filter(|h| *h <= DEV_ARC_HOUR_MAX)
                        .ok_or_else(|| {
                            format!(
                                "shard.toml line {}: dev_arc_hour must be a whole hour \
                                 from 0 to {DEV_ARC_HOUR_MAX}",
                                n + 1
                            )
                        })?,
                );
            }
            "dev_panic" => match value {
                "sim" | "store" => dev_panic = Some(value.to_string()),
                other => {
                    return Err(format!(
                        "shard.toml line {}: dev_panic must be sim or store, got `{other}`",
                        n + 1
                    ))
                }
            },
            "dev_airdrop_s" | "dev_signal_s" | "dev_coffer_s" | "dev_star_s" => {
                let s = value.parse::<u32>().ok().filter(|s| *s <= 86_400);
                let s = s.ok_or_else(|| {
                    format!(
                        "shard.toml line {}: {key} must be whole seconds, a day at most",
                        n + 1
                    )
                })?;
                match key {
                    "dev_signal_s" => dev_beacons_s[BEACON_SIGNAL] = Some(s),
                    "dev_coffer_s" => dev_beacons_s[BEACON_COFFER] = Some(s),
                    "dev_star_s" => dev_beacons_s[BEACON_STAR] = Some(s),
                    _ => dev_airdrop_s = Some(s),
                }
            }
            "require_auth" => match value {
                "true" => require_auth = Some(true),
                "false" => require_auth = Some(false),
                // Refused rather than coerced: a shard that read `yes` as
                // false would take guests while its operator believed it
                // did not, and admission policy is the one setting where a
                // silent default is a security posture nobody chose.
                other => {
                    return Err(format!(
                        "shard.toml line {}: require_auth must be true or false, got `{other}`",
                        n + 1
                    ))
                }
            },
            "content_dir" => {
                if value.is_empty() {
                    return Err(format!("shard.toml line {}: empty content_dir", n + 1));
                }
                content_dir = Some(value.to_string());
            }
            // Empty is refused rather than read as "off": a line the operator
            // wrote is a line they meant, and `save_file = ""` would be a
            // shard that silently remembers nobody while its config says it
            // should. Off is the key being absent.
            "save_file" => {
                if value.is_empty() {
                    return Err(format!(
                        "shard.toml line {}: empty save_file — omit the key to run \
                         without persistence, which is the default",
                        n + 1
                    ));
                }
                save_file = Some(value.to_string());
            }
            // Empty is refused rather than read as "off", the same rule
            // `save_file` states: a line the operator wrote is a line they
            // meant, and off is the key being absent.
            "world_file" => {
                if value.is_empty() {
                    return Err(format!(
                        "shard.toml line {}: empty world_file — omit the key to \
                         generate a fresh world every boot, which is the default",
                        n + 1
                    ));
                }
                world_file = Some(value.to_string());
            }
            "world_save_interval_ticks" => {
                let v: u64 = value.parse().map_err(|_| {
                    format!(
                        "shard.toml line {}: world_save_interval_ticks must be a \
                         whole number of ticks",
                        n + 1
                    )
                })?;
                // Zero would be a save every tick — a write of up to
                // `WORLD_SAVE_MAX_BYTES` thirty times a second, which is not
                // a configuration anybody wants and is much more likely a
                // typo for "off" (which is omitting `world_file`).
                if v == 0 {
                    return Err(format!(
                        "shard.toml line {}: world_save_interval_ticks = 0 would \
                         write the world every tick; omit `world_file` to turn \
                         world persistence off",
                        n + 1
                    ));
                }
                world_save_interval_ticks = v;
            }
            "wipe_days" => {
                let v: u32 = value
                    .parse()
                    .ok()
                    .filter(|d| (1..=365).contains(d))
                    .ok_or_else(|| {
                        format!(
                            "shard.toml line {}: wipe_days must be 1..=365 — omit the key \
                             for no schedule",
                            n + 1
                        )
                    })?;
                wipe_days = Some(v);
            }
            "wipe_anchor" => {
                wipe_anchor = Some(
                    crate::wipe::parse_anchor(value)
                        .map_err(|e| format!("shard.toml line {}: {e}", n + 1))?,
                );
            }
            "blueprint_wipe_every" => {
                blueprint_wipe_every = value.parse().map_err(|_| {
                    format!(
                        "shard.toml line {}: blueprint_wipe_every must be a whole \
                         number (0 = never)",
                        n + 1
                    )
                })?;
            }
            // A `SocketAddr` like `bind`, and refused when it does not parse
            // — an empty value fails the same parse, so the "a line the
            // operator wrote is a line they meant" rule holds without a
            // separate check. Off is the key being absent.
            "companion_addr" => {
                let addr: SocketAddr = value
                    .parse()
                    .map_err(|e| format!("shard.toml line {}: bad companion_addr: {e}", n + 1))?;
                // The watch origin's rule: a serial hand-rolled listener that
                // signs people in is published through a reviewed proxy
                // (nginx buffers, rate-limits and terminates TLS), never
                // bound where the internet can hold its one thread.
                if !addr.ip().is_loopback() {
                    return Err(format!(
                        "shard.toml line {}: companion_addr must be loopback; publish it through a reverse proxy",
                        n + 1
                    ));
                }
                companion_addr = Some(addr);
            }
            "status_addr" => {
                status_addr = Some(
                    value
                        .parse()
                        .map_err(|e| format!("shard.toml line {}: bad status_addr: {e}", n + 1))?,
                );
            }
            "domain" => {
                if value.is_empty() || value.len() > protocol::DOMAIN_MAX {
                    return Err(format!(
                        "shard.toml line {}: domain must be 1..={} bytes — it is \
                         the host players dial, and it goes in what they sign",
                        n + 1,
                        protocol::DOMAIN_MAX
                    ));
                }
                domain = Some(value.to_string());
            }
            // More names a proof may be bound to (`ShardConfig::siwe_domains`).
            // Absent ⇒ `domain` alone, which is every shard before the key.
            "siwe_domains" => {
                siwe_domains = Some(
                    parse_siwe_domains(value)
                        .map_err(|e| format!("shard.toml line {}: {e}", n + 1))?,
                );
            }
            // elo's account key (`ShardConfig::elo_account_key`). Absent ⇒
            // this shard admits no Elo Pros pass.
            "elo_account_pubkey" => {
                use base64::Engine;
                let raw = base64::engine::general_purpose::STANDARD
                    .decode(value)
                    .ok()
                    .filter(|b| b.len() == 32)
                    .ok_or_else(|| {
                        format!(
                            "shard.toml line {}: elo_account_pubkey is standard base64 of 32 bytes, \
                             as GET /api/account/pubkey serves it",
                            n + 1
                        )
                    })?;
                let mut key = [0u8; 32];
                key.copy_from_slice(&raw);
                elo_account_key = Some(key);
            }
            // Moving players between this game's servers (`handoff.rs`).
            "handoff_addr" | "arena_addr" => {
                let v = value.to_ascii_lowercase();
                if !crate::handoff::addr_ok(&v) {
                    return Err(format!(
                        "shard.toml line {}: {key} is a server address, host:port",
                        n + 1
                    ));
                }
                if key == "handoff_addr" {
                    handoff.addr = Some(v);
                } else {
                    handoff.arena = Some(v);
                }
            }
            "handoff_keys" => {
                handoff.keys = crate::handoff::parse_keys(value)
                    .map_err(|e| format!("shard.toml line {}: {e}", n + 1))?;
            }
            "handoff_key" => {
                let text = std::fs::read_to_string(value)
                    .map_err(|e| format!("shard.toml line {}: handoff_key {value}: {e}", n + 1))?;
                handoff_seed = Some(
                    crate::handoff::parse_seed(&text)
                        .map_err(|e| format!("shard.toml line {}: handoff_key: {e}", n + 1))?,
                );
            }
            "handoff_key_id" => handoff_key_id = Some(value.to_string()),
            // The ticket door (`entitle.rs`). Absent ⇒ this shard checks no
            // copies, which is what every test, every community shard and
            // the local dev flow run on.
            "entitle_origin" => {
                if value.is_empty() {
                    return Err(format!(
                        "shard.toml line {}: entitle_origin is empty — omit the key \
                         to check no copies, rather than naming nowhere",
                        n + 1
                    ));
                }
                if !value.starts_with("https://") && !value.starts_with("http://") {
                    return Err(format!(
                        "shard.toml line {}: entitle_origin needs a scheme, e.g. \
                         https://elopros.com",
                        n + 1
                    ));
                }
                // A trailing slash would build `…//api/…`, which some origins
                // serve and some 404. Trimmed here rather than at every call.
                entitle_origin = Some(value.trim_end_matches('/').to_string());
            }
            "entitle_slug" => entitle_slug = Some(value.to_string()),
            // Skin ownership (`skins.rs`): the platform whose item contract
            // says who owns which skin. Absent ⇒ nobody owns any.
            "skins_origin" => {
                if value.is_empty() {
                    return Err(format!(
                        "shard.toml line {}: skins_origin is empty — omit the key \
                         to read no skins, rather than naming nowhere",
                        n + 1
                    ));
                }
                if !value.starts_with("https://") && !value.starts_with("http://") {
                    return Err(format!(
                        "shard.toml line {}: skins_origin needs a scheme, e.g. \
                         https://elopros.com",
                        n + 1
                    ));
                }
                skins_origin = Some(value.trim_end_matches('/').to_string());
            }
            // Names and pictures (`faces.rs`): the platform whose account
            // page they are set on. Absent ⇒ every player is an address.
            "faces_origin" => {
                if value.is_empty() {
                    return Err(format!(
                        "shard.toml line {}: faces_origin is empty — omit the key \
                         to read no names, rather than naming nowhere",
                        n + 1
                    ));
                }
                if !value.starts_with("https://") && !value.starts_with("http://") {
                    return Err(format!(
                        "shard.toml line {}: faces_origin needs a scheme, e.g. \
                         https://elopros.com",
                        n + 1
                    ));
                }
                faces_origin = Some(value.trim_end_matches('/').to_string());
            }
            // Prizes (`standings.rs`): a coin, and each board's purse by
            // place. Paid by the operator from the payout file the wipe
            // writes; the shard holds no keys.
            "prize_ticker" => {
                if !crate::standings::Prizes::valid_ticker(value) {
                    return Err(format!(
                        "shard.toml line {}: prize_ticker `{value}` — a bare ticker \
                         in capitals, e.g. JUNK (BUSINESS.md: never a `$`)",
                        n + 1
                    ));
                }
                // New ORBS is minted only by the elo farm (stake JUNK/ELO);
                // a game never pays it, and the cashier refuses it anyway.
                if value == "ORBS" {
                    return Err(format!(
                        "shard.toml line {}: prize_ticker ORBS — new ORBS comes only \
                         from the farm, so prizes pay JUNK or ELO",
                        n + 1
                    ));
                }
                prizes.ticker = value.to_string();
            }
            "prize_island" | "prize_works" | "prize_hoard" | "prize_fight" => {
                let board = match key {
                    "prize_island" => crate::standings::BOARD_ISLAND,
                    "prize_works" => crate::standings::BOARD_WORKS,
                    "prize_hoard" => crate::standings::BOARD_HOARD,
                    _ => crate::standings::BOARD_FIGHT,
                };
                prizes.places[board as usize] = crate::standings::Prizes::parse_places(value)
                    .map_err(|e| format!("shard.toml line {}: {key}: {e}", n + 1))?;
            }
            "prize_min_minutes" => {
                prizes.min_minutes = value.parse().map_err(|_| {
                    format!(
                        "shard.toml line {}: prize_min_minutes must be whole minutes",
                        n + 1
                    )
                })?;
            }
            "prize_agents" => match value {
                "true" => prizes.agents = true,
                "false" => prizes.agents = false,
                _ => {
                    return Err(format!(
                        "shard.toml line {}: prize_agents must be true or false",
                        n + 1
                    ))
                }
            },
            "extract_cap" => {
                exits.cap = value.parse().map_err(|_| {
                    format!("shard.toml line {}: extract_cap must be whole JUNK", n + 1)
                })?;
            }
            "extract_fee_pct" => {
                exits.fee_pct = value.parse().ok().filter(|p| *p <= 100).ok_or_else(|| {
                    format!("shard.toml line {}: extract_fee_pct is 0..=100", n + 1)
                })?;
            }
            "extract_min_minutes" => {
                exits.min_minutes = value.parse().map_err(|_| {
                    format!(
                        "shard.toml line {}: extract_min_minutes must be whole minutes",
                        n + 1
                    )
                })?;
            }
            "motd" => {
                if motd.len() >= MOTD_MAX_LINES {
                    return Err(format!(
                        "shard.toml line {}: at most {MOTD_MAX_LINES} motd lines",
                        n + 1
                    ));
                }
                if value.len() > MOTD_MAX_BYTES
                    || protocol::ChatText::sanitize(value.as_bytes()).is_none()
                {
                    return Err(format!(
                        "shard.toml line {}: a motd line is 1..={MOTD_MAX_BYTES} bytes of text",
                        n + 1
                    ));
                }
                motd.push(value.to_string());
            }
            "discord_webhook" => {
                if !value.starts_with("https://") {
                    return Err(format!(
                        "shard.toml line {}: discord_webhook must be an https:// url",
                        n + 1
                    ));
                }
                discord_webhook = Some(value.to_string());
            }
            "skins_all" => match value {
                "true" => skins_all = Some(true),
                "false" => skins_all = Some(false),
                other => {
                    return Err(format!(
                        "shard.toml line {}: skins_all must be true or false, got `{other}`",
                        n + 1
                    ))
                }
            },
            "skins_timeout_secs" => {
                skins_timeout_secs = Some(value.parse().map_err(|e| {
                    format!("shard.toml line {}: bad skins_timeout_secs: {e}", n + 1)
                })?);
            }
            "entitle_timeout_secs" => {
                entitle_timeout_secs = Some(value.parse().map_err(|e| {
                    format!("shard.toml line {}: bad entitle_timeout_secs: {e}", n + 1)
                })?);
            }
            "entitle_sweep_secs" => {
                entitle_sweep_secs = Some(value.parse().map_err(|e| {
                    format!("shard.toml line {}: bad entitle_sweep_secs: {e}", n + 1)
                })?);
            }
            "admin_wallets" => {
                // Refused whole on any bad entry (`Admins::parse`): a
                // typo'd admin address is an operator expecting a
                // privilege they do not have, and boot is the cheap place
                // to find out.
                admins = Some(
                    crate::admin::Admins::parse(value)
                        .map_err(|e| format!("shard.toml line {}: {e}", n + 1))?,
                );
            }
            "anomaly_file" => {
                if value.is_empty() {
                    return Err(format!("shard.toml line {}: anomaly_file is empty", n + 1));
                }
                anomaly_file = Some(value.to_string());
            }
            "ban_file" => {
                if value.is_empty() {
                    return Err(format!("shard.toml line {}: ban_file is empty", n + 1));
                }
                ban_file = Some(value.to_string());
            }
            "min_client" => {
                min_client = Some(
                    parse_min_client(value)
                        .map_err(|e| format!("shard.toml line {}: bad min_client: {e}", n + 1))?,
                );
            }
            // Refused above the cap rather than clamped, which is wall 4's
            // "a bound with a stated overflow policy" at a config line: a
            // shard that seated 99 of the 200 an operator asked for would be
            // running a population nobody chose, and the operator would read
            // the number they typed as the number that is playing.
            "team_max" => {
                let v: u8 = value
                    .parse()
                    .ok()
                    .filter(|v| usize::from(*v) <= protocol::TEAM_MAX)
                    .ok_or_else(|| {
                        format!(
                            "shard.toml line {}: team_max must be a whole number from 0 \
                             (teams off) to {} (the wire's cap)",
                            n + 1,
                            protocol::TEAM_MAX
                        )
                    })?;
                team_max = Some(v);
            }
            "population" => {
                let v: usize = value.parse().map_err(|_| {
                    format!(
                        "shard.toml line {}: population must be a whole number of \
                         inhabitants (0 seats none, which is the default)",
                        n + 1
                    )
                })?;
                if v > crate::population::MAX_POPULATION {
                    return Err(format!(
                        "shard.toml line {}: population {v} is over the {} cap — a \
                         shard whose every slot is a bot refuses the player it was \
                         seated for",
                        n + 1,
                        crate::population::MAX_POPULATION
                    ));
                }
                population = Some(v);
            }
            "agent_seats" => {
                agent_seats = value.parse().map_err(|_| {
                    format!(
                        "shard.toml line {}: agent_seats must be a whole number of \
                         seats (0 caps nothing, which is the default)",
                        n + 1
                    )
                })?;
            }
            // The host's own public addresses, which no per-source cap
            // counts (`ShardConfig::own_sources`).
            "own_sources" => {
                own_sources = parse_own_sources(value)
                    .map_err(|e| format!("shard.toml line {}: {e}", n + 1))?;
            }
            // Admission policy, so refused rather than coerced, as
            // `require_auth` is.
            "captions" => match value {
                "true" => captions = true,
                "false" => captions = false,
                other => {
                    return Err(format!(
                        "shard.toml line {}: captions must be true or false, got `{other}`",
                        n + 1
                    ))
                }
            },
            "transcript_file" => {
                if value.is_empty() {
                    return Err(format!(
                        "shard.toml line {}: transcript_file is empty",
                        n + 1
                    ));
                }
                transcript_file = Some(value.to_string());
            }
            "play_log" => {
                if value.is_empty() {
                    return Err(format!("shard.toml line {}: play_log is empty", n + 1));
                }
                play_log = Some(value.to_string());
            }
            "play_log_days" => {
                play_log_days = value.parse().ok().filter(|&d| d > 0).ok_or_else(|| {
                    format!(
                        "shard.toml line {}: play_log_days must be a whole number of days, \
                         at least 1",
                        n + 1
                    )
                })?;
            }
            "transcript_days" => {
                transcript_days = value.parse().ok().filter(|&d| d > 0).ok_or_else(|| {
                    format!(
                        "shard.toml line {}: transcript_days must be a whole number of days, \
                         at least 1",
                        n + 1
                    )
                })?;
            }
            "agents_only" => match value {
                "true" => agents_only = Some(true),
                "false" => agents_only = Some(false),
                other => {
                    return Err(format!(
                        "shard.toml line {}: agents_only must be true or false, got `{other}`",
                        n + 1
                    ))
                }
            },
            // Refused rather than defaulted on an unknown value: an
            // operator who typed `cc = "bbr2"` wanted something other than
            // CUBIC, and silently giving them CUBIC is the A/B reporting a
            // result for a controller it never ran.
            "cc" => match value {
                "cubic" => congestion = Some(Congestion::Cubic),
                "bbr" => congestion = Some(Congestion::Bbr),
                other => {
                    return Err(format!(
                        "shard.toml line {}: cc must be \"cubic\" or \"bbr\", got \
                         `{other}` (cubic is the default; bbr is experimental in \
                         quinn and is an A/B, not a recommendation)",
                        n + 1
                    ))
                }
            },
            // The spectator door (`NETCODE.md` §2.3). `spectate` opens it;
            // the other three are refused without it below, because a cap on
            // a shut door is a setting the operator believes is doing
            // something.
            "spectate" => match value {
                "true" => spectate = Some(true),
                "false" => spectate = Some(false),
                other => {
                    return Err(format!(
                        "shard.toml line {}: spectate must be true or false, got `{other}`",
                        n + 1
                    ))
                }
            },
            "spectate_seats" | "spectate_per_target" => {
                let v: usize = value.parse().ok().filter(|v| *v >= 1).ok_or_else(|| {
                    format!(
                        "shard.toml line {}: {key} must be a whole number of seats, at least 1",
                        n + 1
                    )
                })?;
                if v > sim_core::limits::MAX_SPECTATORS {
                    return Err(format!(
                        "shard.toml line {}: {key} {v} is over the {} seats a shard has \
                         (limits::MAX_SPECTATORS sizes every per-seat table)",
                        n + 1,
                        sim_core::limits::MAX_SPECTATORS
                    ));
                }
                if key == "spectate_seats" {
                    spectate_seats = Some(v);
                } else {
                    spectate_per_target = Some(v);
                }
            }
            "spectate_human_delay_s" => {
                let v: u32 = value.parse().map_err(|_| {
                    format!(
                        "shard.toml line {}: spectate_human_delay_s must be whole seconds \
                         (0 refuses human feeds, which is the default)",
                        n + 1
                    )
                })?;
                if v > SPECTATE_HUMAN_DELAY_MAX_S {
                    return Err(format!(
                        "shard.toml line {}: spectate_human_delay_s {v} is over the \
                         {SPECTATE_HUMAN_DELAY_MAX_S} s the delay line may hold",
                        n + 1
                    ));
                }
                spectate_human_delay_s = Some(v);
            }
            other => return Err(format!("shard.toml line {}: unknown key `{other}`", n + 1)),
        }
    }
    let spectate = if spectate.unwrap_or(false) {
        let d = Spectate::on();
        let seats = spectate_seats.unwrap_or(d.seats);
        let per_target = spectate_per_target.unwrap_or(d.per_target.min(seats));
        if per_target > seats {
            return Err(format!(
                "shard.toml: spectate_per_target ({per_target}) is more than \
                 spectate_seats ({seats}) — one player cannot fill more seats than exist"
            ));
        }
        Spectate {
            seats,
            per_target,
            human_delay_s: spectate_human_delay_s.unwrap_or(d.human_delay_s),
        }
    } else {
        if spectate_seats.is_some()
            || spectate_per_target.is_some()
            || spectate_human_delay_s.is_some()
        {
            return Err(
                "shard.toml: a spectate_* key needs spectate = true — the door \
                        is shut and the setting would do nothing"
                    .into(),
            );
        }
        Spectate::OFF
    };
    // Both or neither: half a TLS identity is a shard that self-signs while
    // its operator believes it is public.
    if cert_pem.is_some() != key_pem.is_some() {
        return Err("shard.toml: cert_pem and key_pem must be set together".into());
    }
    let entitle = crate::entitle::Config {
        origin: entitle_origin,
        slug: entitle_slug.unwrap_or_else(|| crate::ENTITLE_SLUG.to_string()),
        timeout: entitle_timeout_secs
            .map(std::time::Duration::from_secs)
            .unwrap_or(crate::entitle::DEFAULT_TIMEOUT),
        sweep: entitle_sweep_secs
            .map(std::time::Duration::from_secs)
            .unwrap_or(crate::entitle::DEFAULT_SWEEP),
    };
    // Refused here rather than clamped at the call site: a cadence nobody
    // chose is worse than a boot that says which line to fix.
    entitle.sane().map_err(|e| format!("shard.toml: {e}"))?;
    let faces = crate::faces::Config {
        origin: faces_origin,
        ..crate::faces::Config::off()
    };
    let skins = crate::skins::Config {
        origin: skins_origin,
        all: skins_all.unwrap_or(false),
        timeout: skins_timeout_secs
            .map(std::time::Duration::from_secs)
            .unwrap_or(crate::skins::DEFAULT_TIMEOUT),
    };
    // Lending every skin to everyone is how a look is seen before it is
    // sold, on a dev or test shard. On a shard that sells the game it is
    // handing the store away, which is the line Rust's server guidelines
    // draw for community servers as well — so the pair refuses to boot.
    if skins.all && entitle.armed() {
        return Err(
            "shard.toml: skins_all lends every paid skin to every player — it is for \
             dev and test shards, and this one has a ticket door (entitle_origin)"
                .into(),
        );
    }
    // The sky and clock at boot, without an admin wallet: a dev shard's
    // knob. A shard with a ticket door is a public one, and its sky is the
    // schedule's (or an admin's, said in chat and logged).
    if dev_env.is_some() && entitle.armed() {
        return Err(
            "shard.toml: dev_env sets the sky and clock with no admin — it is for \
             dev shards, and this one has a ticket door (entitle_origin)"
                .into(),
        );
    }
    if skins.all && skins.origin.is_some() {
        return Err(
            "shard.toml: skins_all and skins_origin together — the origin would never \
             be asked. Keep one"
                .into(),
        );
    }
    // A ticket door over an open door is a shard that checks copies and then
    // admits everyone who offers no address at all — the check has nothing to
    // hang on, because a guest has no wallet to ask about. Refused rather
    // than warned: unlike the save_file case below it, this one silently
    // gives the game away.
    if entitle.armed() && !require_auth.unwrap_or(false) {
        return Err(
            "shard.toml: entitle_origin needs require_auth = true — a guest has \
                    no wallet to check, so a ticket door over an open door checks nobody"
                .into(),
        );
    }
    // An inhabitant handshakes as `Address::GUEST` (`botclient::run_bot`), so
    // a shard that refuses guests refuses every one of them — and the
    // supervisor would re-man each post forever against its own front door,
    // a reconnect storm a shard runs against itself. Refused here, with the
    // two keys named, rather than discovered as a `refused_auth` counter
    // climbing at 0.5 Hz on a shard whose config asked for company.
    if population.unwrap_or(0) > 0 && require_auth.unwrap_or(false) {
        return Err(
            "shard.toml: population needs require_auth = false — an inhabitant \
                    joins as a guest, so an authenticating shard refuses every one \
                    of them and the population re-dials its own closed door"
                .into(),
        );
    }
    // The same storm through the other door: an inhabitant says no
    // `HELLO_AGENT`, so an agent-only shard refuses every one of them.
    if population.unwrap_or(0) > 0 && agents_only.unwrap_or(false) {
        return Err(
            "shard.toml: population needs agents_only = false — an inhabitant joins \
             as a person, so an agent-only shard refuses every one of them and the \
             population re-dials its own closed door. Seat agents with gates-agent instead"
                .into(),
        );
    }
    if prizes.places.iter().any(|p| !p.is_empty()) && prizes.ticker.is_empty() {
        return Err("shard.toml: prize places without prize_ticker — paid in what?".into());
    }
    // A shard that pays out or sells tickets is the one a cheat is worth
    // something on, and the cheat checks write their flags only to the
    // anomaly log: with none, they run and every flag is lost. Refused with
    // the key that armed it, after the pairings above have named theirs.
    let armed_by = if exits.cap > 0 {
        Some("extract_cap")
    } else if prizes.armed() {
        Some("prize_ticker")
    } else if entitle.armed() {
        Some("entitle_origin")
    } else {
        None
    };
    if let (Some(key), None) = (armed_by, &anomaly_file) {
        return Err(format!(
            "shard.toml: {key} needs anomaly_file — a shard that pays out or sells \
             tickets runs the cheat checks, and they write their flags only there"
        ));
    }
    if wipe_anchor.is_some() && wipe_days.is_none() {
        return Err("shard.toml: wipe_anchor without wipe_days — the anchor of no schedule".into());
    }
    if wipe_days.is_some() && save_file.is_none() && world_file.is_none() {
        return Err(
            "shard.toml: wipe_days needs world_file or save_file — a shard that keeps \
             nothing has nothing to wipe"
                .into(),
        );
    }
    // Unset ⇒ the bind host, which is what a dev shard on loopback wants and
    // what a shard behind a DNS name must override. (No bind is refused by
    // the literal below, before `domain` is read.)
    let domain = domain.or_else(|| bind.map(|b| b.ip().to_string()));
    // The list is the WHOLE set of names a proof may be bound to, so it has
    // to carry the one every desktop client signs: the host it dialled,
    // which is `domain`. Leaving it out would refuse every desktop login as
    // a wrong signature, so it refuses the boot instead.
    if let (Some(list), Some(d)) = (&siwe_domains, &domain) {
        if !list.contains(d) && list.iter().any(|e| e.eq_ignore_ascii_case(d)) {
            return Err(format!(
                "shard.toml: domain `{d}` has capitals, and siwe_domains is read lowercase \
                 (a browser signs its hostname lowercase) — write `domain` lowercase, as \
                 players dial it"
            ));
        }
        if !list.contains(d) {
            return Err(format!(
                "shard.toml: siwe_domains must name `{d}` (the `domain` key, or the bind \
                 host when that is unset) — it is what a desktop client signs, and a \
                 list without it refuses every desktop sign-in"
            ));
        }
    }
    // `dev_spawn = "auto"` or `"biome:<name>"`: the generator decides where
    // that ground is, so the shard searches its own island for it.
    if let (Some(q), Some(seed)) = (&dev_spawn_find, seed) {
        dev_spawn = Some(match q.strip_prefix("biome:") {
            None => sim_core::find::spawn_ground(seed),
            Some(name) => {
                let want = sim_core::find::biome_named(name).expect("checked when parsed");
                sim_core::find::biome_ground(seed, want).ok_or_else(|| {
                    format!("shard.toml: dev_spawn: seed {seed} has no level {name} ground")
                })?
            }
        });
    }
    match (handoff_seed, handoff_key_id) {
        (Some(seed), Some(id)) if crate::handoff::key_id_ok(&id) => {
            handoff.signer = Some((id, seed))
        }
        (Some(_), Some(id)) => {
            return Err(format!(
                "shard.toml: handoff_key_id `{id}` is not a key id (a-z 0-9 -, up to 31)"
            ))
        }
        (None, None) => {}
        _ => return Err("shard.toml: handoff_key and handoff_key_id go together".into()),
    }
    if (handoff.signer.is_some() || !handoff.keys.is_empty()) && handoff.addr.is_none() {
        return Err(
            "shard.toml: handoff_keys and handoff_key need handoff_addr, the address a handoff \
             names this shard by"
                .into(),
        );
    }
    Ok(ShardConfig {
        prizes,
        discord_webhook,
        exits,
        motd,
        wipe: wipe_days.map(|d| {
            crate::wipe::Schedule::days(d, wipe_anchor.unwrap_or(crate::wipe::DEFAULT_ANCHOR))
        }),
        blueprint_wipe_every,
        congestion: congestion.unwrap_or_default(),
        bind: bind.ok_or("shard.toml: missing `bind`")?,
        seed: seed.ok_or("shard.toml: missing `seed`")?,
        dev_spawn,
        dev_env,
        dev_spawn_kit,
        netsim,
        cert_pem,
        key_pem,
        require_auth: require_auth.unwrap_or(false),
        dev_heli: dev_heli.unwrap_or(true),
        dev_works_lit: dev_works_lit.unwrap_or(false),
        dev_arc_hour,
        dev_panic,
        dev_finale,
        dev_airdrop_s,
        dev_beacons_s,
        content_dir: content_dir.unwrap_or_else(|| "content".into()),
        save_file,
        world_file,
        world_save_interval_ticks,
        status_addr,
        companion_addr,
        // Unset ⇒ 0, which admits every client that can talk to this shard at
        // all. `PROTO_VER` is still exact; this floor is the operator's extra.
        min_client: min_client.unwrap_or(0),
        domain: domain.expect("`bind` is read above, and its host is the default"),
        siwe_domains,
        elo_account_key,
        handoff,
        entitle,
        skins,
        faces,
        admins: admins.unwrap_or_else(crate::admin::Admins::none),
        anomaly_file,
        ban_file,
        captions,
        transcript_file,
        transcript_days,
        play_log,
        play_log_days,
        // Unset ⇒ 0, a shard that seats nobody but the players who dial it.
        population: population.unwrap_or(0),
        agent_seats,
        own_sources,
        agents_only: agents_only.unwrap_or(false),
        spectate,
        team_max: team_max.unwrap_or(protocol::TEAM_MAX as u8),
    })
}

/// Resolve `dev_spawn_kit` against the content this shard actually loaded,
/// or say which entry is wrong.
///
/// `None` in, `None` out — the shard then runs `content.bake_spawn_kit()`,
/// which is the shipping path and the only one a public shard ever takes.
///
/// **Every refusal `bake_spawn_kit` makes, this makes too**, and by asking
/// the same questions of the same tables rather than by trusting the key:
/// an unknown id, a zero count, a count past the item's own stack size, and
/// a repeat (`grant_kit` writes slots and never merges, so a repeated id is
/// a typo that silently halves what the operator meant). A dev shard that
/// boots is therefore a dev shard whose kit the sim can actually represent
/// — the alternative is a flag that grants nothing and reads as a defect in
/// whatever verb the session was there to test.
///
/// It does NOT re-ask the content's own balance questions, because it is not
/// balance: this kit never reaches a player who did not type it.
///
/// ⚠ **That sentence is about who sees the kit, not about how often.** Since
/// 2026-08-15 `World::wake` grants the kit on every respawn, so whatever is
/// typed here is minted per DEATH, not once per character — the documented
/// example in `shard.toml.example` re-mints 900 wood, 500 stone and 100
/// metal frags every time a tester dies. That is the exact arithmetic
/// `world.rs`'s grant comment cites as the reason the old shipped kit could
/// not be re-granted, re-opened on the dev path alone and deliberately: the
/// key exists so a build/hammer session is not blocked, and a tester who
/// dies five times wanting materials is not a balance failure. It IS a
/// reason not to reach for this key on anything a stranger can join.
pub fn dev_spawn_kit(
    spec: Option<&[(String, u32)]>,
    content: &content::Content,
) -> Result<Option<sim_core::inventory::SpawnKit>, String> {
    let Some(spec) = spec else {
        return Ok(None);
    };
    let mut kit = sim_core::inventory::SpawnKit::EMPTY;
    for (i, (entry, count)) in spec.iter().enumerate() {
        // `item.assault_rifle+item.holosight+item.lasersight`: a gun minted
        // with those attachments on (`attach.rs`), for footage and tests.
        let mut parts = entry.split('+');
        let id = parts.next().unwrap_or_default();
        let mut mods = 0u8;
        for m in parts {
            let bit = content
                .attachments
                .iter()
                .position(|a| a.id == m)
                .ok_or_else(|| format!("dev_spawn_kit: `{m}` is not an attachment"))?;
            mods |= 1 << bit;
        }
        let item = content
            .item(id)
            .ok_or_else(|| format!("dev_spawn_kit: no such item `{id}`"))?;
        if *count == 0 {
            return Err(format!(
                "dev_spawn_kit: `{id}` grants 0, which is a slot that draws empty"
            ));
        }
        if *count as u64 > item.stack as u64 {
            return Err(format!(
                "dev_spawn_kit: `{id}` grants {count} past its own stack size {}",
                item.stack
            ));
        }
        if spec[..i]
            .iter()
            .any(|(prev, _)| prev.split('+').next() == Some(id))
        {
            return Err(format!(
                "dev_spawn_kit: `{id}` granted twice — the kit writes slots and \
                 never merges, so the second entry overwrites nothing and the \
                 first is what you get"
            ));
        }
        let idx = content
            .item_index(id)
            .ok_or_else(|| format!("dev_spawn_kit: `{id}` vanished between two lookups"))?;
        let stack = sim_core::gather::ItemStack {
            item: idx,
            count: u16::try_from(*count)
                .map_err(|_| format!("dev_spawn_kit: `{id}` count {count} overflows u16"))?,
            // Minted whole, `bake_spawn_kit`'s rule: a dev kit tool at 0
            // would be a dead tool on every tester's spawn.
            cond: u16::try_from(item.condition_max)
                .map_err(|_| format!("dev_spawn_kit: `{id}` condition_max overflows u16"))?,
            skin: 0,
            data: if mods == 0 {
                0
            } else {
                sim_core::combat::GunState {
                    mods,
                    ..sim_core::combat::GunState::NONE
                }
                .data()
            },
        };
        if !kit.set(i, stack) {
            return Err(format!(
                "dev_spawn_kit: `{id}` did not fit the sim's {}-slot kit",
                sim_core::limits::MAX_SPAWN_KIT
            ));
        }
    }
    Ok(Some(kit))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A congestion controller an operator did not choose is an A/B that
    /// reports a result for the wrong arm. So: the two names parse, the
    /// default is CUBIC (unwritten and written), and **anything else is a
    /// boot failure rather than a silent fallback** — the failure mode this
    /// refuses is a `shard.toml` reading `cc = "bbr2"` while the shard runs
    /// CUBIC and the operator reads the measurement as BBR's.
    /// `motd` lines stack in order; a line the chat lane would cut, or a
    /// fifth line, is refused at boot rather than said short.
    #[test]
    fn motd_lines_stack_or_refuse() {
        let base = "bind = \"127.0.0.1:0\"\nseed = 1\n";
        assert!(parse_shard_toml(base).unwrap().motd.is_empty());
        let cfg = parse_shard_toml(&format!(
            "{base}motd = \"ALPHA WEEK 1: a dry run\"\nmotd = \"paid x2 when JUNK goes live\"\n"
        ))
        .unwrap();
        assert_eq!(
            cfg.motd,
            ["ALPHA WEEK 1: a dry run", "paid x2 when JUNK goes live"]
        );
        let long = "x".repeat(MOTD_MAX_BYTES + 1);
        assert!(parse_shard_toml(&format!("{base}motd = \"{long}\"\n")).is_err());
        let five = "motd = \"a\"\n".repeat(MOTD_MAX_LINES + 1);
        assert!(parse_shard_toml(&format!("{base}{five}")).is_err());
        // What fits here fits on the wire with its prefix.
        let fits = "x".repeat(MOTD_MAX_BYTES);
        let said = crate::wipe::chat(&fits).unwrap();
        assert!(said.as_bytes().ends_with(fits.as_bytes()));
    }

    /// The purse: a bare ticker and up to a board's worth of places; places
    /// with no coin, a `$`, or more places than a board shows are refused.
    #[test]
    fn prizes_parse_or_refuse_what_cannot_be_paid() {
        let base = "bind = \"127.0.0.1:0\"\nseed = 1\n";
        let cfg = parse_shard_toml(base).unwrap();
        assert!(!cfg.prizes.armed(), "a shard pays nothing by default");
        assert_eq!(cfg.prizes.min_minutes, DEFAULT_PRIZE_MIN_MINUTES);
        assert_eq!(cfg.exits.cap, 0, "and lets nothing leave by default");
        assert_eq!(cfg.exits.min_minutes, 0, "and pays every wallet that does");
        // A paying shard keeps the cheat checks' flags (`armed_needs_…`).
        let logged = format!("{base}anomaly_file = \"anomaly.jsonl\"\n");
        let cfg = parse_shard_toml(&format!(
            "{logged}extract_cap = 1000\nextract_fee_pct = 5\nextract_min_minutes = 120\n"
        ))
        .unwrap();
        assert_eq!(
            (cfg.exits.cap, cfg.exits.fee_pct, cfg.exits.min_minutes),
            (1000, 5, 120)
        );
        assert!(parse_shard_toml(&format!("{base}extract_fee_pct = 101\n")).is_err());
        let cfg = parse_shard_toml(&format!(
            "{logged}prize_ticker = \"JUNK\"\nprize_island = \"500, 300,200\"\n\
             prize_fight = 50\nprize_min_minutes = 60\nprize_agents = true\n\
             discord_webhook = \"https://discord.com/api/webhooks/1/x\"\n"
        ))
        .unwrap();
        assert!(cfg.prizes.armed());
        assert_eq!(cfg.prizes.places[0], vec![500, 300, 200]);
        assert_eq!(cfg.prizes.places[3], vec![50]);
        assert_eq!((cfg.prizes.min_minutes, cfg.prizes.agents), (60, true));
        assert!(cfg.discord_webhook.is_some());
        for bad in [
            "prize_island = \"500\"\n",
            "prize_ticker = \"$JUNK\"\nprize_island = \"500\"\n",
            "prize_ticker = \"ORBS\"\nprize_island = \"500\"\n",
            "prize_ticker = \"JUNK\"\nprize_island = \"6,5,4,3,2,1\"\n",
            "prize_ticker = \"JUNK\"\nprize_works = \"lots\"\n",
            "discord_webhook = \"http://insecure\"\n",
        ] {
            assert!(parse_shard_toml(&format!("{base}{bad}")).is_err(), "{bad}");
        }
    }

    /// A shard that pays out (`extract_cap`, prizes) or sells tickets
    /// (`entitle_origin`) refuses to boot without `anomaly_file`, the only
    /// place the cheat checks write a flag; with one, or paying nothing, it
    /// boots.
    #[test]
    fn armed_needs_an_anomaly_file() {
        let base = "bind = \"127.0.0.1:0\"\nseed = 1\n";
        let log = "anomaly_file = \"anomaly.jsonl\"\n";
        for (key, armed) in [
            ("extract_cap", "extract_cap = 1000\n"),
            (
                "prize_ticker",
                "prize_ticker = \"JUNK\"\nprize_island = \"500,300\"\n",
            ),
            (
                "entitle_origin",
                "entitle_origin = \"https://elo.example\"\nrequire_auth = true\n",
            ),
        ] {
            let err = parse_shard_toml(&format!("{base}{armed}")).unwrap_err();
            assert!(
                err.contains(key) && err.contains("anomaly_file"),
                "{key}: {err}"
            );
            parse_shard_toml(&format!("{base}{armed}{log}"))
                .unwrap_or_else(|e| panic!("{key} with a log boots: {e}"));
        }
        // Paying nothing needs no log: a zero cap, zero purses.
        for unarmed in [
            "extract_cap = 0\n",
            "prize_ticker = \"JUNK\"\nprize_island = \"0\"\n",
            "prize_ticker = \"JUNK\"\n",
        ] {
            parse_shard_toml(&format!("{base}{unarmed}"))
                .unwrap_or_else(|e| panic!("{unarmed:?} pays nothing: {e}"));
        }
        // The ticket door's own pairing still names its own key first.
        let err = parse_shard_toml(&format!("{base}entitle_origin = \"https://elo.example\"\n"))
            .unwrap_err();
        assert!(err.contains("require_auth"), "{err}");
    }

    /// Every shard config the repo ships (`shards.toml` is the shard list,
    /// not a shard's config) boots under that rule, and the public one is a
    /// paying shard that names its log, so the rule is exercised, not skipped.
    #[test]
    fn the_tracked_configs_boot_under_the_anomaly_rule() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let mut public = None;
        for name in [
            "shard.toml.example",
            "shard-public.toml",
            "shard-agents.toml",
        ] {
            let text = std::fs::read_to_string(root.join(name)).unwrap();
            let cfg = parse_shard_toml(&text).unwrap_or_else(|e| panic!("{name}: {e}"));
            if name == "shard-public.toml" {
                public = Some(cfg);
            }
        }
        let public = public.unwrap();
        assert!(public.exits.cap > 0 && public.anomaly_file.is_some());
    }

    /// `siwe_domains`: absent is `domain` alone, set is the whole list and
    /// must carry `domain`, and anything that could not be a signed host is
    /// a boot failure rather than a name nobody can ever match.
    #[test]
    fn siwe_domains_parse_or_refuse() {
        let base = "bind = \"127.0.0.1:0\"\nseed = 1\n";
        let cfg = parse_shard_toml(base).unwrap();
        assert_eq!(cfg.siwe_domains, None);
        assert_eq!(cfg.siwe_accepts(), ["127.0.0.1"], "the bind host, alone");
        let named = format!("{base}domain = \"game.example\"\n");
        let cfg = parse_shard_toml(&named).unwrap();
        assert_eq!(cfg.siwe_accepts(), ["game.example"]);
        let cfg = parse_shard_toml(&format!(
            "{named}siwe_domains = \"game.example, example\"\n"
        ))
        .unwrap();
        assert_eq!(cfg.siwe_accepts(), ["game.example", "example"]);
        assert_eq!(cfg.domain, "game.example", "the list leaves `domain` alone");
        let cfg =
            parse_shard_toml(&format!("{base}siwe_domains = \"127.0.0.1, [::1]\"\n")).unwrap();
        assert_eq!(cfg.siwe_accepts(), ["127.0.0.1", "[::1]"]);
        // Capitals are read lowercase: a browser signs its hostname that way,
        // so a capital as written could never match a signature.
        let cfg = parse_shard_toml(&format!(
            "{named}siwe_domains = \"Game.Example, EXAMPLE\"\n"
        ))
        .unwrap();
        assert_eq!(cfg.siwe_accepts(), ["game.example", "example"]);
        for bad in [
            // the TOML array this parser cannot read
            "siwe_domains = [\"game.example\", \"example\"]\n",
            "siwe_domains = [game.example, example]\n",
            // a host as dialled, not as signed
            "siwe_domains = \"game.example:61234\"\n",
            "siwe_domains = \"https://game.example\"\n",
            "siwe_domains = \"game.example, game.example\"\n",
            // the same host twice once lowercased
            "siwe_domains = \"game.example, Game.Example\"\n",
            // lowercasing is not a licence for anything else
            "siwe_domains = \"Game.Example:61234\"\n",
            "siwe_domains = \"game.example, ex ample\"\n",
            "siwe_domains = \"game.example, a, b, c, d\"\n",
            "siwe_domains = \"\"\n",
            "siwe_domains = \" , \"\n",
            // without `domain`, every desktop sign-in would be refused
            "siwe_domains = \"example\"\n",
        ] {
            assert!(parse_shard_toml(&format!("{named}{bad}")).is_err(), "{bad}");
        }
        assert!(
            parse_shard_toml(&format!("{base}siwe_domains = \"example\"\n")).is_err(),
            "the bind-host default counts as `domain` and must be listed too"
        );
        let capital = parse_shard_toml(&format!(
            "{base}domain = \"Game.Example\"\nsiwe_domains = \"Game.Example\"\n"
        ))
        .unwrap_err();
        assert!(capital.contains("lowercase"), "{capital}");
    }

    #[test]
    fn the_wipe_schedule_parses_or_refuses() {
        let base = "bind = \"127.0.0.1:0\"\nseed = 1\nworld_file = \"w\"\n";
        let cfg = parse_shard_toml(base).unwrap();
        assert_eq!((cfg.wipe, cfg.blueprint_wipe_every), (None, 2));
        let cfg =
            parse_shard_toml(&format!("{base}wipe_days = 14\nblueprint_wipe_every = 0\n")).unwrap();
        assert_eq!(
            cfg.wipe,
            Some(crate::wipe::Schedule::days(14, crate::wipe::DEFAULT_ANCHOR))
        );
        assert_eq!(cfg.blueprint_wipe_every, 0);
        let cfg = parse_shard_toml(&format!(
            "{base}wipe_days = 7\nwipe_anchor = \"2026-10-08 19:00\"\n"
        ))
        .unwrap();
        assert_eq!(cfg.wipe.unwrap().anchor, 1_791_486_000);
        for bad in [
            format!("{base}wipe_days = 0\n"),
            format!("{base}wipe_anchor = \"2026-10-08 19:00\"\n"),
            format!("{base}wipe_days = 7\nwipe_anchor = \"Thursday\"\n"),
            "bind = \"127.0.0.1:0\"\nseed = 1\nwipe_days = 7\n".to_string(),
        ] {
            assert!(parse_shard_toml(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_congestion_knob_parses_or_refuses_but_never_guesses() {
        let base = "bind = \"127.0.0.1:0\"\nseed = 1\n";
        let of = |s: &str| parse_shard_toml(s).map(|c| c.congestion);

        assert_eq!(of(base).unwrap(), Congestion::Cubic, "default is cubic");
        assert_eq!(
            of(&format!("{base}cc = \"cubic\"\n")).unwrap(),
            Congestion::Cubic
        );
        assert_eq!(
            of(&format!("{base}cc = \"bbr\"\n")).unwrap(),
            Congestion::Bbr
        );

        let err = of(&format!("{base}cc = \"bbr2\"\n")).unwrap_err();
        assert!(
            err.contains("cc must be"),
            "an unknown controller must name itself in the error, got: {err}"
        );
    }

    /// The floor an operator types has to mean what it looks like, and the
    /// packing is the one place a typo turns into a shard admitting builds it
    /// meant to refuse.
    #[test]
    fn the_client_floor_parses_as_a_version_or_says_why_not() {
        assert_eq!(
            parse_min_client("0.1.0").unwrap(),
            protocol::version::pack(0, 1, 0)
        );
        assert_eq!(
            parse_min_client("1.2.3").unwrap(),
            protocol::version::pack(1, 2, 3)
        );
        assert_eq!(parse_min_client("0.0.0").unwrap(), 0);

        // Ordered the way semver is, which is what makes the shard's gate one
        // `<`. This is the property, not an implementation detail.
        assert!(parse_min_client("0.1.0").unwrap() < parse_min_client("0.2.0").unwrap());
        assert!(parse_min_client("0.9.9").unwrap() < parse_min_client("1.0.0").unwrap());
        assert!(parse_min_client("0.1.9").unwrap() < parse_min_client("0.1.10").unwrap());

        // Each refusal names the thing that is wrong, because the operator is
        // reading it at boot with the file open.
        for bad in [
            "",
            "0.1",
            "0.1.0.0",
            "1",
            "v0.1.0",
            "0.x.0",
            "0.1.0-rc1",
            "latest",
        ] {
            assert!(
                parse_min_client(bad).is_err(),
                "`{bad}` should not parse as a version"
            );
        }
        // A component that would carry into the field above it: 0.1.1000 and
        // 0.2.0 must not become the same number.
        assert!(parse_min_client("0.1.1000").is_err());
        assert!(parse_min_client("0.1000.0").is_err());
    }

    /// Unset ⇒ 0 ⇒ admits everything, and the key is refused rather than
    /// ignored when it is malformed — an ignored floor is a shard whose
    /// operator believes it is gating and is not.
    #[test]
    fn the_client_floor_defaults_open_and_refuses_nonsense() {
        let cfg = parse_shard_toml("bind = \"127.0.0.1:4433\"\nseed = 7\n").unwrap();
        assert_eq!(cfg.min_client, 0, "an unset floor must admit everything");

        let cfg = parse_shard_toml("bind = \"127.0.0.1:4433\"\nseed = 7\nmin_client = \"0.2.0\"\n")
            .unwrap();
        assert_eq!(cfg.min_client, protocol::version::pack(0, 2, 0));

        let err = parse_shard_toml("bind = \"127.0.0.1:4433\"\nseed = 7\nmin_client = \"soon\"\n")
            .expect_err("a floor that is not a version must refuse the boot");
        assert!(
            err.contains("min_client"),
            "the error must name the key: {err}"
        );
    }

    #[test]
    fn parses_and_refuses() {
        let cfg = parse_shard_toml("# shard\nbind = \"127.0.0.1:4433\"\nseed = 7\n").unwrap();
        assert_eq!(cfg.bind.port(), 4433);
        assert_eq!(cfg.seed, 7);
        assert_eq!(cfg.dev_spawn, None);
        assert_eq!(cfg.content_dir, "content");
        let cfg = parse_shard_toml(
            "bind = \"127.0.0.1:1\"\nseed = 7\ncontent_dir = \"/srv/gates/content\"\n",
        )
        .unwrap();
        assert_eq!(cfg.content_dir, "/srv/gates/content");
        assert!(
            parse_shard_toml("bind = \"127.0.0.1:1\"\nseed = 7\ncontent_dir = \"\"\n").is_err()
        );
        assert!(parse_shard_toml("bind = \"127.0.0.1:1\"").is_err()); // missing seed
        assert!(parse_shard_toml("bind = \"127.0.0.1:1\"\nseed = 1\nwat = 2").is_err());
        // TLS identity: both or neither, and neither may be empty.
        let base = "bind = \"127.0.0.1:1\"\nseed = 1\n";
        let pub_cfg = parse_shard_toml(&format!(
            "{base}cert_pem = \"/c/fullchain.pem\"\nkey_pem = \"/c/privkey.pem\"\n"
        ))
        .unwrap();
        assert_eq!(pub_cfg.cert_pem.as_deref(), Some("/c/fullchain.pem"));
        assert_eq!(pub_cfg.key_pem.as_deref(), Some("/c/privkey.pem"));
        assert!(parse_shard_toml(&format!("{base}cert_pem = \"/c/f.pem\"\n")).is_err());
        assert!(parse_shard_toml(&format!("{base}key_pem = \"/c/k.pem\"\n")).is_err());
        assert!(parse_shard_toml(&format!("{base}cert_pem = \"\"\nkey_pem = \"x\"\n")).is_err());
    }

    #[test]
    fn dev_spawn_parses_and_refuses() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 1\n";
        let ok = parse_shard_toml(&format!("{base}dev_spawn = \"1024, 1024\"\n")).unwrap();
        assert_eq!(ok.dev_spawn, Some((1024.0, 1024.0)));
        let auto = parse_shard_toml(&format!("{base}dev_spawn = \"auto\"\n")).unwrap();
        let (x, z) = auto.dev_spawn.expect("auto resolves to ground");
        assert!(sim_core::find::mild(1, x, z));
        assert!(parse_shard_toml(&format!("{base}dev_spawn = \"biome:desert\"\n")).is_ok());
        for bad in [
            "\"1024\"",
            "\"1024,\"",
            "\"-1,5\"",
            "\"9999,5\"",
            "\"nan,5\"",
            "\"biome:moon\"",
        ] {
            assert!(
                parse_shard_toml(&format!("{base}dev_spawn = {bad}\n")).is_err(),
                "accepted dev_spawn = {bad}"
            );
        }
    }

    /// The dev kit override parses its own shape and refuses the rest.
    ///
    /// Unset is the shipping default and means "the content's kit", which is
    /// the assertion that matters most: a public shard that never writes this
    /// key must be indistinguishable from one built before the key existed.
    ///
    /// Proven red by deleting the `stacks.is_empty()` refusal (the `""` case
    /// then parses to an empty kit, which seats a naked spawn on a shard whose
    /// operator asked for a fat one) and by deleting the `split_once(':')`
    /// error (`"item.wood"` with no count then panics on unwrap rather than
    /// naming the line).
    #[test]
    fn dev_spawn_kit_parses_and_refuses() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 1\n";
        assert_eq!(
            parse_shard_toml(base).unwrap().dev_spawn_kit,
            None,
            "an unset key must mean the content's own kit"
        );

        let ok = parse_shard_toml(&format!(
            "{base}dev_spawn_kit = \"item.wood:900, item.stone:500\"\n"
        ))
        .unwrap();
        assert_eq!(
            ok.dev_spawn_kit,
            Some(vec![
                ("item.wood".to_string(), 900),
                ("item.stone".to_string(), 500)
            ]),
            "order is load-bearing — the first entries land on the hotbar"
        );

        for bad in [
            "\"\"",                     // empty: delete the key instead
            "\"item.wood\"",            // no count
            "\"item.wood:\"",           // no count
            "\"item.wood:lots\"",       // not a number
            "\"item.wood:-1\"",         // not a count
            "\"item.wood:4294967296\"", // past u32
        ] {
            assert!(
                parse_shard_toml(&format!("{base}dev_spawn_kit = {bad}\n")).is_err(),
                "accepted dev_spawn_kit = {bad}"
            );
        }

        // Past the sim's kit width, refused here rather than truncated into a
        // kit the operator did not write.
        let long: Vec<String> = (0..sim_core::limits::MAX_SPAWN_KIT + 1)
            .map(|i| format!("item.x{i}:1"))
            .collect();
        assert!(
            parse_shard_toml(&format!("{base}dev_spawn_kit = \"{}\"\n", long.join(", "))).is_err(),
            "a kit past MAX_SPAWN_KIT was accepted"
        );
    }

    /// Wall 4's "no push without a cap check" AT the push site, not after
    /// the loop — the arm used to collect the whole line into the Vec and
    /// count afterwards, so an over-cap line was refused only after the
    /// parse had allocated whatever the config held.
    ///
    /// The observable difference is which error a bounded parse reports on
    /// a line whose TAIL is garbage: entries past the cap are never read,
    /// so the refusal must be the cap naming itself, never a parse error
    /// from an entry the parse had no business reaching. Proven red against
    /// the unfixed code (cap checked after the loop): the same input then
    /// reported `bad dev_spawn_kit count` from the malformed entry past the
    /// cap, because the loop had walked into territory the cap forbids.
    #[test]
    fn the_kit_parse_is_bounded_at_the_push_site() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 1\n";
        // MAX_SPAWN_KIT legal entries, then one more that does not even
        // parse. A push-site cap refuses before touching it.
        let mut parts: Vec<String> = (0..sim_core::limits::MAX_SPAWN_KIT)
            .map(|i| format!("item.x{i}:1"))
            .collect();
        parts.push("item.tail:not_a_number".into());
        let err = parse_shard_toml(&format!("{base}dev_spawn_kit = \"{}\"\n", parts.join(", ")))
            .expect_err("an over-cap kit must refuse the boot");
        assert!(
            err.contains(&format!("{}-slot kit", sim_core::limits::MAX_SPAWN_KIT)),
            "the refusal must name the cap, not the tail it never read: {err}"
        );
        assert!(
            !err.contains("not_a_number"),
            "an entry past the cap was parsed — the check is not at the push \
             site: {err}"
        );

        // Exactly at the cap is legal: the bound refuses the first stack
        // PAST it, never the kit that fills it.
        let full: Vec<String> = (0..sim_core::limits::MAX_SPAWN_KIT)
            .map(|i| format!("item.x{i}:1"))
            .collect();
        let ok = parse_shard_toml(&format!("{base}dev_spawn_kit = \"{}\"\n", full.join(", ")))
            .expect("a kit that exactly fills the slots must parse");
        assert_eq!(
            ok.dev_spawn_kit.map(|k| k.len()),
            Some(sim_core::limits::MAX_SPAWN_KIT)
        );
    }
}

#[cfg(test)]
mod auth_cfg_tests {
    use super::*;

    /// The spectator door is shut unless the operator opens it, and opening
    /// it takes every default at once (`NETCODE.md` §2.3).
    #[test]
    fn dev_airdrop_is_off_by_default_and_refuses_a_bad_wait() {
        let base = "bind = \"127.0.0.1:0\"\nseed = 1\n";
        assert_eq!(parse_shard_toml(base).unwrap().dev_airdrop_s, None);
        let soon = parse_shard_toml(&format!("{base}dev_airdrop_s = 60\n")).unwrap();
        assert_eq!(soon.dev_airdrop_s, Some(60));
        let coffer = parse_shard_toml(&format!("{base}dev_coffer_s = 90\n")).unwrap();
        assert_eq!(coffer.dev_beacons_s[BEACON_COFFER], Some(90));
        assert_eq!(coffer.dev_airdrop_s, None);
        for bad in ["-1", "86401", "soon"] {
            let err = parse_shard_toml(&format!("{base}dev_airdrop_s = {bad}\n")).unwrap_err();
            assert!(err.contains("dev_airdrop_s"), "{err}");
        }
    }

    #[test]
    fn dev_arc_hour_is_off_by_default_and_refuses_a_bad_hour() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        assert_eq!(parse_shard_toml(base).unwrap().dev_arc_hour, None);
        let late = parse_shard_toml(&format!("{base}dev_arc_hour = 120\n")).unwrap();
        assert_eq!(late.dev_arc_hour, Some(120));
        for bad in [
            "dev_arc_hour = -1\n",
            "dev_arc_hour = 2161\n",
            "dev_arc_hour = noon\n",
        ] {
            let err = parse_shard_toml(&format!("{base}{bad}")).unwrap_err();
            assert!(err.contains("dev_arc_hour"), "{err}");
        }
    }

    #[test]
    fn dev_finale_is_off_by_default_and_refuses_a_bad_one() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        assert_eq!(parse_shard_toml(base).unwrap().dev_finale, None);
        for (line, want) in [("fed,120", (true, 120)), ("dark, 600", (false, 600))] {
            let c = parse_shard_toml(&format!("{base}dev_finale = \"{line}\"\n")).unwrap();
            assert_eq!(c.dev_finale, Some(want));
        }
        for bad in ["fed", "120", "lit,120", "fed,-1", "dark,5", "fed,90000"] {
            let err = parse_shard_toml(&format!("{base}dev_finale = \"{bad}\"\n")).unwrap_err();
            assert!(err.contains("dev_finale"), "{err}");
        }
    }

    #[test]
    fn agent_seats_default_off_and_read_whole_numbers() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        assert_eq!(parse_shard_toml(base).unwrap().agent_seats, 0);
        assert_eq!(ShardConfig::ephemeral(1).agent_seats, 0);
        let capped = parse_shard_toml(&format!("{base}agent_seats = 80\n")).unwrap();
        assert_eq!(capped.agent_seats, 80);
        for bad in [
            "agent_seats = -1\n",
            "agent_seats = most\n",
            "agent_seats = \n",
        ] {
            let err = parse_shard_toml(&format!("{base}{bad}")).unwrap_err();
            assert!(err.contains("agent_seats"), "{err}");
        }
    }

    /// `own_sources`: absent is none, set is a short list of plain addresses
    /// read canonical; anything else refuses the boot. The public shard binds
    /// a wildcard and its house agents dial it from its own public address,
    /// so its config has to name that address.
    #[test]
    fn own_sources_parse_or_refuse_and_the_public_shard_names_its_host() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        assert!(parse_shard_toml(base).unwrap().own_sources.is_empty());
        assert!(ShardConfig::ephemeral(1).own_sources.is_empty());
        let three = parse_shard_toml(&format!(
            "{base}own_sources = \"203.0.113.7, ::ffff:198.51.100.2, 2001:db8::7\"\n"
        ))
        .unwrap();
        let want: Vec<std::net::IpAddr> = ["203.0.113.7", "198.51.100.2", "2001:db8::7"]
            .iter()
            .map(|a| a.parse().unwrap())
            .collect();
        assert_eq!(
            three.own_sources, want,
            "v4-mapped is read as its v4 address"
        );
        let too_many = (1..=OWN_SOURCES_MAX + 1)
            .map(|i| format!("203.0.113.{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        for bad in [
            "own_sources = \"game.example\"\n".to_string(),
            "own_sources = \"203.0.113.7:61234\"\n".to_string(),
            "own_sources = \"203.0.113.7, 203.0.113.7\"\n".to_string(),
            "own_sources = \"0.0.0.0\"\n".to_string(),
            "own_sources = \"\"\n".to_string(),
            format!("own_sources = \"{too_many}\"\n"),
        ] {
            let err = parse_shard_toml(&format!("{base}{bad}")).unwrap_err();
            assert!(err.contains("own_sources"), "{bad}: {err}");
        }

        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../shard-public.toml");
        let public = parse_shard_toml(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert!(public.bind.ip().is_unspecified());
        assert!(
            public
                .own_sources
                .contains(&"5.161.193.186".parse().unwrap()),
            "the house agents' box (ops/gates-village@.service) is exempt"
        );
    }

    #[test]
    fn agents_only_defaults_off_reads_both_ways_and_refuses_a_population() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        assert!(!parse_shard_toml(base).unwrap().agents_only);
        assert!(!ShardConfig::ephemeral(1).agents_only);
        let on = parse_shard_toml(&format!("{base}agents_only = true\nspectate = true\n")).unwrap();
        assert!(on.agents_only && on.spectate.open());
        assert!(
            !parse_shard_toml(&format!("{base}agents_only = false\n"))
                .unwrap()
                .agents_only
        );
        for bad in ["yes", "1", "True", ""] {
            let err = parse_shard_toml(&format!("{base}agents_only = {bad}\n")).unwrap_err();
            assert!(err.contains("agents_only"), "{err}");
        }
        let err =
            parse_shard_toml(&format!("{base}agents_only = true\npopulation = 4\n")).unwrap_err();
        assert!(
            err.contains("agents_only") && err.contains("population"),
            "{err}"
        );
        // A population alone still boots: the refusal is the pair.
        assert_eq!(
            parse_shard_toml(&format!("{base}population = 4\n"))
                .unwrap()
                .population,
            4
        );
    }

    #[test]
    fn team_max_defaults_to_rusts_eight_and_holds_to_the_wire() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        assert_eq!(parse_shard_toml(base).unwrap().team_max, 8);
        let duo = parse_shard_toml(&format!("{base}team_max = 2\n")).unwrap();
        assert_eq!(duo.team_max, 2);
        for bad in ["team_max = 9\n", "team_max = -1\n", "team_max = two\n"] {
            let err = parse_shard_toml(&format!("{base}{bad}")).unwrap_err();
            assert!(err.contains("team_max"), "{err}");
        }
    }

    #[test]
    fn the_spectator_door_is_shut_by_default_and_opens_whole() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        let off = parse_shard_toml(base).unwrap();
        assert_eq!(off.spectate, Spectate::OFF);
        assert!(!off.spectate.open());
        let on = parse_shard_toml(&format!("{base}spectate = true\n")).unwrap();
        assert_eq!(on.spectate, Spectate::on());
        assert_eq!(on.spectate.seats, sim_core::limits::MAX_SPECTATORS);
        assert_eq!(on.spectate.human_delay_s, 0, "human feeds stay refused");
        let tuned = parse_shard_toml(&format!(
            "{base}spectate = true\nspectate_seats = 3\nspectate_per_target = 2\n\
             spectate_human_delay_s = 30\n"
        ))
        .unwrap();
        assert_eq!(
            tuned.spectate,
            Spectate {
                seats: 3,
                per_target: 2,
                human_delay_s: 30
            }
        );
    }

    #[test]
    fn a_spectator_setting_the_door_cannot_honour_is_refused() {
        let base = "bind = \"127.0.0.1:1\"\nseed = 7\n";
        for (extra, needle) in [
            ("spectate_seats = 4\n", "spectate = true"),
            ("spectate = yes\n", "true or false"),
            ("spectate = true\nspectate_seats = 0\n", "at least 1"),
            ("spectate = true\nspectate_seats = 17\n", "MAX_SPECTATORS"),
            (
                "spectate = true\nspectate_seats = 2\nspectate_per_target = 3\n",
                "more than",
            ),
            (
                "spectate = true\nspectate_human_delay_s = 61\n",
                "delay line",
            ),
        ] {
            let err = parse_shard_toml(&format!("{base}{extra}")).expect_err(extra);
            assert!(err.contains(needle), "{extra:?}: {err}");
        }
    }

    /// The default is guests-welcome, and that is load-bearing: every test
    /// in this repo joins a shard with no launcher running.
    #[test]
    fn require_auth_defaults_off() {
        assert!(!ShardConfig::ephemeral(1).require_auth);
        let cfg = parse_shard_toml("bind = \"127.0.0.1:1\"\nseed = 7\n").expect("parses");
        assert!(!cfg.require_auth);
    }

    #[test]
    fn require_auth_reads_both_ways() {
        let on = parse_shard_toml("bind = \"127.0.0.1:1\"\nseed = 7\nrequire_auth = true\n")
            .expect("parses");
        assert!(on.require_auth);
        let off = parse_shard_toml("bind = \"127.0.0.1:1\"\nseed = 7\nrequire_auth = false\n")
            .expect("parses");
        assert!(!off.require_auth);
    }

    /// Anything else is refused, not coerced. A shard that read `yes` as
    /// false would take guests while its operator believed it did not —
    /// admission is the one setting where a silent default is a posture
    /// nobody chose.
    #[test]
    fn a_fuzzy_require_auth_is_refused() {
        for bad in ["yes", "1", "on", "True", ""] {
            let src = format!("bind = \"127.0.0.1:1\"\nseed = 7\nrequire_auth = {bad}\n");
            assert!(
                parse_shard_toml(&src).is_err(),
                "require_auth = `{bad}` must be refused, not coerced"
            );
        }
    }
}

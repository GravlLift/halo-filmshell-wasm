use filmshell::game::{Grenade, Level, LevelBox, Medal};
use filmshell::research::{
    components::{self, Component, Params, Table},
    container::{Film as RawFilm, Framing},
    grenades as research_grenades,
    payload::{self, Reader},
    snapshot, zones as research_zones,
};
use filmshell::{
    Ammo, Chunk, ChunkKind, Coordinates, Energy, EntityId, EquipmentCharge, Event, Film, GameMode,
    GameVariant, GrenadeCount, GroundWeapon, Header, Heat, HeldSlot, Highlight, Input, Kill, Life,
    MedalAward, PathPoint, Player, PlayerId, Ride, Sample, Scoreboard, TeamId, Tick, TimedEvent,
    VehicleTrack, WeaponSlot, WorldObject, Zone,
};
use js_sys::{Array, ArrayBuffer, Reflect, Uint8Array};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use wasm_bindgen::{prelude::*, JsCast};

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FilmData<'a> {
    header: &'a Header,
    clock: FilmClock<'a>,
    players: &'a [Player],
    variant: Option<&'a GameVariant>,
    mode: GameMode,
    level: Option<LevelData<'a>>,
    coordinates: Option<&'a Coordinates>,
    lives: Vec<LifeData<'a>>,
    vehicles: &'a [VehicleTrack],
    rides: Vec<Ride>,
    world_objects: &'a [WorldObject],
    #[serde(skip_serializing_if = "Option::is_none")]
    camo_pickups: Option<Vec<CamoPickup>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    weapon_pickups: Option<Vec<WeaponPickup>>,
    ground_weapons: Vec<GroundWeaponData<'a>>,
    grenade_flights: Vec<GrenadeFlightData<'a>>,
    projectile_flights: Vec<ProjectileFlightData<'a>>,
    zones: &'a [Zone],
    hill_score: Option<HillScoreData>,
    events: Vec<Cow<'a, TimedEvent>>,
    kills: Vec<KillData<'a>>,
    highlights: &'a [Highlight],
    medal_names: BTreeMap<u32, &'static str>,
    medals: Vec<MedalData>,
    scoreboard: &'a Scoreboard,
    states: Vec<PlayerStateData<'a>>,
}

#[derive(Deserialize)]
struct PlayerTeamInput {
    xuid: String,
    team: u32,
}

#[derive(Serialize)]
struct GroundWeaponData<'a> {
    #[serde(flatten)]
    weapon: &'a GroundWeapon,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<Vec<GroundPointData>>,
}

#[derive(Serialize)]
struct GroundPointData {
    tick: Tick,
    position: filmshell::Position,
}

#[derive(Serialize)]
struct HillScoreData {
    points_to_win: u32,
    hills_to_win: u32,
    points: Vec<HillPointData>,
}

#[derive(Serialize)]
struct HillPointData {
    tick: Tick,
    team: TeamId,
    points: u32,
}

#[derive(Serialize)]
struct HitchData {
    at: u32,
    skipped: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FilmClock<'a> {
    frame_count: usize,
    frame_ticks: &'a [u32],
    end: filmshell::Tick,
    ticks_per_frame: u32,
    highlight_zero: Option<f64>,
    hitches: Vec<HitchData>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LevelData<'a> {
    id: filmshell::TagId,
    name: &'a str,
    structure: filmshell::TagId,
    play: LevelBoxData,
    index_bits: u32,
    others: Vec<LevelBoxData>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LevelBoxData {
    index: u32,
    min: [f32; 3],
    max: [f32; 3],
    widths: [u32; 3],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerStateData<'a> {
    player_id: PlayerId,
    state: InventoryStateData<'a>,
}

#[derive(Serialize)]
struct GrenadeFlightData<'a> {
    player: PlayerId,
    grenade: Option<Grenade>,
    path: &'a [PathPoint],
    end: Tick,
    deleted: bool,
}

#[derive(Serialize)]
struct ProjectileFlightData<'a> {
    player: Option<PlayerId>,
    projectile: filmshell::TagId,
    path: &'a [PathPoint],
    end: Tick,
    deleted: bool,
}

#[derive(Serialize)]
struct CamoPickup {
    tag: filmshell::TagId,
    position: CamoPosition,
    from: Tick,
    removed: Option<Tick>,
    ready_at: Tick,
}

struct CamoBirth {
    tick: Tick,
    pad: Option<(u32, u32, [u32; 3])>,
}

#[derive(Serialize)]
struct WeaponPickup {
    tag: filmshell::TagId,
    position: filmshell::Position,
    from: Tick,
    removed: Option<Tick>,
    ready_at: Tick,
}

struct RackWeaponBirth {
    tag: u32,
    tick: Tick,
    pad: (u32, u32, [u32; 3]),
    position: filmshell::Position,
}

fn weapon_pickups_from_births(
    births: &BTreeMap<(u32, u32), RackWeaponBirth>,
    deletions: &BTreeMap<(u32, u32), Vec<Tick>>,
) -> Vec<WeaponPickup> {
    let mut ordered: Vec<_> = births.iter().collect();
    ordered.sort_by_key(|(_, birth)| birth.tick);
    let mut consumed = BTreeSet::new();
    let mut pickups = Vec::new();
    for (&entity, birth) in ordered {
        if consumed.contains(&entity) {
            continue;
        }
        let deletion = deletions
            .get(&entity)
            .and_then(|ticks| ticks.iter().copied().find(|tick| *tick >= birth.tick));
        let replacement = deletion.and_then(|ready| {
            births
                .iter()
                .find(|(other, candidate)| {
                    **other != entity
                        && candidate.tick == ready
                        && candidate.pad == birth.pad
                        && candidate.tag == birth.tag
                })
                .map(|(&other, _)| (other, ready))
        });
        let (ready_at, removed) = if let Some((successor, ready)) = replacement {
            consumed.insert(successor);
            (
                ready,
                deletions
                    .get(&successor)
                    .and_then(|ticks| ticks.iter().copied().find(|tick| *tick >= ready)),
            )
        } else {
            let pending = deletion.is_none()
                && births
                    .values()
                    .any(|other| other.tick < birth.tick && other.pad == birth.pad);
            (
                if pending {
                    Tick(birth.tick.0 + 1800)
                } else {
                    birth.tick
                },
                deletion,
            )
        };
        pickups.push(WeaponPickup {
            tag: filmshell::TagId(birth.tag),
            position: birth.position,
            from: birth.tick,
            ready_at,
            removed,
        });
    }
    pickups
}

#[derive(Serialize)]
struct CamoPosition {
    x: f64,
    y: f64,
}

struct CamoSnapshot {
    tick: Tick,
    items: Vec<((u32, u32), [f32; 3])>,
}

fn camo_pickups_from_snapshots(
    snapshots: &[CamoSnapshot],
    deletions: &BTreeMap<(u32, u32), Vec<Tick>>,
    births: &BTreeMap<(u32, u32), CamoBirth>,
) -> Vec<CamoPickup> {
    let mut pickups = Vec::new();
    let mut replaced = BTreeSet::new();
    for (index, current) in snapshots.iter().enumerate() {
        let next = snapshots.get(index + 1).map(|snapshot| snapshot.tick);
        for &(entity, position) in &current.items {
            if replaced.contains(&entity) {
                continue;
            }
            let deletion = deletions
                .get(&entity)
                .and_then(|ticks| ticks.iter().copied().find(|tick| *tick >= current.tick));
            let removed = match (next, deletion) {
                (Some(next), Some(deletion)) => Some(next.min(deletion)),
                (Some(next), None) => Some(next),
                (None, deletion) => deletion,
            };
            let replacement = births.get(&entity).and_then(|birth| {
                let pad = birth.pad?;
                let ready = deletion?;
                births
                    .iter()
                    .find(|(other, candidate)| {
                        **other != entity && candidate.tick == ready && candidate.pad == Some(pad)
                    })
                    .map(|(other, _)| (birth.tick, ready, *other))
            });
            let (from, ready_at, removed) = if let Some((from, ready, successor)) = replacement {
                replaced.insert(entity);
                replaced.insert(successor);
                let removed = deletions
                    .get(&successor)
                    .and_then(|ticks| ticks.iter().copied().find(|tick| *tick >= ready));
                (from, ready, removed)
            } else {
                let pending = births.get(&entity).filter(|birth| {
                    deletion.is_none()
                        && birth.pad.is_some()
                        && births
                            .values()
                            .any(|other| other.tick < birth.tick && other.pad == birth.pad)
                });
                match pending {
                    Some(birth) => (birth.tick, Tick(birth.tick.0 + 1800), removed),
                    None => (current.tick, current.tick, removed),
                }
            };
            pickups.push(CamoPickup {
                tag: filmshell::TagId(0xe7be9f5c),
                position: CamoPosition {
                    x: -10.0 * position[1] as f64,
                    y: 10.0 * position[0] as f64,
                },
                from,
                removed,
                ready_at,
            });
        }
    }
    pickups
}

#[derive(Default, Serialize)]
struct InventoryStateData<'a> {
    inputs: &'a [Input],
    ammo: Vec<Ammo>,
    energy: Vec<Energy>,
    heat: Vec<Heat>,
    grenades: Vec<GrenadeCount>,
    equipment: Vec<EquipmentCharge>,
    weapons: Vec<WeaponSlot>,
    held: Vec<HeldSlot>,
}

#[derive(Clone, Copy)]
struct PathOwner {
    previous: PlayerId,
    current: PlayerId,
    from: Tick,
    to: Tick,
}

fn path_player(player: PlayerId, tick: Tick, owners: &[PathOwner]) -> PlayerId {
    let matches: BTreeSet<_> = owners
        .iter()
        .filter(|owner| {
            owner.previous == player
                && owner.from.0 <= tick.0.saturating_add(2)
                && owner.to.0.saturating_add(2) >= tick.0
        })
        .map(|owner| owner.current)
        .collect();
    if matches.len() == 1 {
        return *matches.first().unwrap();
    }
    if matches.is_empty() {
        if let Some(first) = owners
            .iter()
            .filter(|owner| owner.previous == player)
            .min_by_key(|owner| owner.from)
        {
            if tick < first.from {
                return first.current;
            }
        }
    }
    player
}

fn inventory_events<'a>(film: &'a Film, owners: &[PathOwner]) -> Vec<Cow<'a, TimedEvent>> {
    film.events()
        .iter()
        .map(|timed| {
            let player = match &timed.event {
                Event::Pickup(value) => value.player,
                Event::Shot(value) => value.player,
                Event::Action(value) => value.player,
                Event::Throw(value) => value.player,
                Event::EquipmentUse(value) => value.player,
                Event::VehicleExit(value) => value.player,
                _ => return Cow::Borrowed(timed),
            };
            let corrected = path_player(player, timed.tick, owners);
            if corrected == player {
                return Cow::Borrowed(timed);
            }
            let mut event = timed.clone();
            match &mut event.event {
                Event::Pickup(value) => value.player = corrected,
                Event::Shot(value) => value.player = corrected,
                Event::Action(value) => value.player = corrected,
                Event::Throw(value) => value.player = corrected,
                Event::EquipmentUse(value) => value.player = corrected,
                Event::VehicleExit(value) => value.player = corrected,
                _ => {}
            }
            Cow::Owned(event)
        })
        .collect()
}

fn inventory_states<'a>(film: &'a Film, owners: &[PathOwner]) -> Vec<PlayerStateData<'a>> {
    let mut states: BTreeMap<PlayerId, InventoryStateData<'a>> = BTreeMap::new();
    for player in film.players() {
        let Some(source) = film.player_state(player.id) else {
            continue;
        };
        states.entry(player.id).or_default().inputs = &source.inputs;
        for value in &source.ammo {
            states
                .entry(path_player(player.id, value.tick, owners))
                .or_default()
                .ammo
                .push(*value);
        }
        for value in &source.energy {
            states
                .entry(path_player(player.id, value.tick, owners))
                .or_default()
                .energy
                .push(*value);
        }
        for value in &source.heat {
            states
                .entry(path_player(player.id, value.tick, owners))
                .or_default()
                .heat
                .push(*value);
        }
        for value in &source.grenades {
            states
                .entry(path_player(player.id, value.tick, owners))
                .or_default()
                .grenades
                .push(*value);
        }
        for value in &source.equipment {
            states
                .entry(path_player(player.id, value.tick, owners))
                .or_default()
                .equipment
                .push(*value);
        }
        for value in &source.weapons {
            states
                .entry(path_player(player.id, value.tick, owners))
                .or_default()
                .weapons
                .push(*value);
        }
        for value in &source.held {
            states
                .entry(path_player(player.id, value.tick, owners))
                .or_default()
                .held
                .push(*value);
        }
    }
    states
        .into_iter()
        .map(|(player_id, mut state)| {
            state.ammo.sort_by_key(|value| value.tick);
            state.energy.sort_by_key(|value| value.tick);
            state.heat.sort_by_key(|value| value.tick);
            state.grenades.sort_by_key(|value| value.tick);
            state.equipment.sort_by_key(|value| value.tick);
            state.weapons.sort_by_key(|value| value.tick);
            state.held.sort_by_key(|value| value.tick);
            PlayerStateData { player_id, state }
        })
        .collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KillData<'a> {
    tick: filmshell::Tick,
    kill: &'a Kill,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MedalData {
    tick: Option<filmshell::Tick>,
    award: MedalAward,
}

#[derive(Serialize)]
struct LifeData<'a> {
    player: Option<PlayerId>,
    entity: Option<EntityId>,
    died: bool,
    death: Option<Tick>,
    samples: &'a [Sample],
    camo_ends: Vec<Tick>,
}

impl<'a> From<&'a Life> for LifeData<'a> {
    fn from(life: &'a Life) -> Self {
        Self {
            player: life.player,
            entity: life.entity,
            died: life.died,
            death: life.death,
            samples: &life.samples,
            camo_ends: Vec::new(),
        }
    }
}

fn metadata_players(payload: &[u8], players: &BTreeMap<u64, PlayerId>) -> BTreeMap<u8, PlayerId> {
    let mut found: BTreeMap<u64, (u64, usize)> = BTreeMap::new();
    for bit in 5..(payload.len() as u64 * 8).saturating_sub(63) {
        let mut reader = filmshell::format::BitReader::at(payload, bit + 48);
        if reader.read(8) != 9 || reader.read(8) != 0 {
            continue;
        }
        let mut reader = filmshell::format::BitReader::at(payload, bit);
        let mut xuid = 0u64;
        for byte in 0..8 {
            xuid |= (reader.read(8) as u64) << (byte * 8);
        }
        if !players.contains_key(&xuid) {
            continue;
        }
        let entry = found.entry(xuid).or_insert((bit, 0));
        entry.1 += 1;
    }
    let mut indexes: BTreeMap<u8, Vec<PlayerId>> = BTreeMap::new();
    for (xuid, (bit, count)) in found {
        if count < 2 {
            continue;
        }
        let index = filmshell::format::BitReader::at(payload, bit - 5).read(5) as u8;
        indexes.entry(index).or_default().push(players[&xuid]);
    }
    indexes
        .into_iter()
        .filter_map(|(index, owners)| (owners.len() == 1).then_some((index, owners[0])))
        .collect()
}

fn biped_creations(payload: &[u8]) -> Vec<(EntityId, u8)> {
    let mut found = Vec::new();
    let mut bit = 0;
    let limit = payload.len() as u64 * 8;
    while bit + 72 <= limit {
        let mut header = filmshell::format::BitReader::at(payload, bit);
        if header.read(3) != 1 {
            bit += 1;
            continue;
        }
        let index = header.read(13);
        let generation = header.read(2);
        if header.read(6) != 35 || !(512..768).contains(&index) || generation == 0 {
            bit += 1;
            continue;
        }
        if header.read(1) != 1
            || header.read(8) != 13
            || header.read(1) != 1
            || header.read(32) != 0x1876bda0
            || header.read(1) != 0
        {
            bit += 1;
            continue;
        }
        let player = header.read(5) as u8;
        found.push((
            EntityId(((generation - 1) * 256 + index - 512) as u16),
            player,
        ));
        bit += 72;
    }
    found
}

fn body_death(
    start: Tick,
    next: Option<Tick>,
    player: PlayerId,
    deaths: &[(Tick, PlayerId)],
) -> Option<Tick> {
    deaths
        .iter()
        .filter(|(tick, owner)| {
            *owner == player && tick.0 >= start.0 && next.is_none_or(|next| tick.0 < next.0)
        })
        .map(|(tick, _)| *tick)
        .min()
}

fn owner_at_start(
    start: Tick,
    owners: &BTreeMap<EntityId, Vec<(Tick, PlayerId)>>,
    claimed: &BTreeSet<(EntityId, Tick)>,
) -> Option<(EntityId, Tick, PlayerId)> {
    let mut candidates = owners.iter().flat_map(|(&entity, entries)| {
        entries.iter().filter_map(move |&(tick, player)| {
            (tick == start && !claimed.contains(&(entity, tick))).then_some((entity, tick, player))
        })
    });
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

fn owner_for_life(
    start: Tick,
    end: Tick,
    owners: &BTreeMap<EntityId, Vec<(Tick, PlayerId)>>,
    claimed: &BTreeSet<(EntityId, Tick)>,
    deaths: &[(Tick, PlayerId)],
    slack: u32,
) -> Option<(EntityId, Tick, PlayerId)> {
    let mut candidates = Vec::new();
    for (&entity, entries) in owners {
        for &(spawn, player) in entries {
            if claimed.contains(&(entity, spawn)) || spawn.0 > start.0.saturating_add(slack) {
                continue;
            }
            let next = owners
                .values()
                .flatten()
                .filter(|(tick, owner)| *owner == player && tick.0 > spawn.0)
                .map(|(tick, _)| *tick)
                .min();
            if next.is_some_and(|next| start.0 >= next.0) {
                continue;
            }
            let Some(death) = body_death(spawn, next, player, deaths) else {
                continue;
            };
            if death.0.abs_diff(end.0) <= 15.max(slack) {
                candidates.push((entity, spawn, player));
            }
        }
    }
    if candidates.len() == 1 {
        candidates.first().copied()
    } else {
        None
    }
}

fn authoritative_lives(film: &Film) -> Vec<LifeData<'_>> {
    let raw = film.raw();
    let players: BTreeMap<_, _> = film
        .players()
        .iter()
        .filter_map(|player| player.xuid().map(|xuid| (xuid.0, player.id)))
        .collect();
    let mut rosters = BTreeMap::new();
    for packet in raw.packets().filter(|packet| packet.kind == 8) {
        let roster = metadata_players(packet.payload, &players);
        if !roster.is_empty() {
            rosters.insert(packet.chunk, roster);
        }
    }
    let mut owners: BTreeMap<EntityId, Vec<(Tick, PlayerId)>> = BTreeMap::new();
    for frame in raw.frames() {
        let Some((_, roster)) = rosters.range(..=frame.chunk).next_back() else {
            continue;
        };
        for (entity, index) in biped_creations(frame.payload()) {
            if let Some(&player) = roster.get(&index) {
                let entries = owners.entry(entity).or_default();
                if entries.last() != Some(&(frame.tick, player)) {
                    entries.push((frame.tick, player));
                }
            }
        }
    }
    let deaths: Vec<_> = film
        .kills()
        .map(|(tick, kill)| (tick, kill.victim))
        .collect();
    let slack = film.clock().ticks_per_frame() * 2;
    let mut assignments: Vec<_> = film
        .lives()
        .iter()
        .map(|life| {
            let entity = life.entity?;
            let first = life.samples.first()?;
            owners
                .get(&entity)
                .and_then(|entries| {
                    entries
                        .iter()
                        .rev()
                        .find(|(tick, _)| tick.0 <= first.tick.0.saturating_add(slack))
                })
                .map(|&(tick, player)| (entity, tick, player))
        })
        .collect();
    let mut claimed: BTreeSet<_> = assignments
        .iter()
        .flatten()
        .map(|&(entity, tick, _)| (entity, tick))
        .collect();
    for (source, assignment) in film.lives().iter().zip(&mut assignments) {
        if source.entity.is_some() || assignment.is_some() {
            continue;
        }
        let Some(first) = source.samples.first() else {
            continue;
        };
        let owner = owner_at_start(first.tick, &owners, &claimed).or_else(|| {
            owner_for_life(
                first.tick,
                source.samples.last()?.tick,
                &owners,
                &claimed,
                &deaths,
                slack,
            )
        });
        if let Some(owner) = owner {
            claimed.insert((owner.0, owner.1));
            *assignment = Some(owner);
        }
    }
    film.lives()
        .iter()
        .zip(assignments)
        .map(|(source, assignment)| {
            let mut life = LifeData::from(source);
            let Some((entity, spawn, player)) = assignment else {
                return life;
            };
            let next = owners
                .values()
                .flatten()
                .filter(|(tick, owner)| *owner == player && tick.0 > spawn.0)
                .map(|(tick, _)| *tick)
                .min();
            life.player = Some(player);
            life.entity = Some(entity);
            life.death = body_death(spawn, next, player, &deaths);
            life.died = source.died || life.death.is_some();
            life
        })
        .collect()
}

impl From<LevelBox> for LevelBoxData {
    fn from(level_box: LevelBox) -> Self {
        Self {
            index: level_box.index,
            min: level_box.min,
            max: level_box.max,
            widths: level_box.widths,
        }
    }
}

impl<'a> From<&'a Level> for LevelData<'a> {
    fn from(level: &'a Level) -> Self {
        Self {
            id: level.id,
            name: level.name,
            structure: level.structure,
            play: level.play.into(),
            index_bits: level.index_bits,
            others: level.others.iter().copied().map(Into::into).collect(),
        }
    }
}

#[wasm_bindgen]
pub fn parse_map_variant(bytes: &[u8]) -> Result<String, JsValue> {
    let map = filmshell::map_variant::MapVariant::from_bytes(bytes)
        .map_err(|error| JsValue::from_str(&error.to_string()))?;
    serde_json::to_string(&serde_json::json!({
        "level": map.level,
        "objectives": map.objectives(),
    }))
    .map_err(|error| JsValue::from_str(&error.to_string()))
}

#[wasm_bindgen]
pub fn parse_film(chunks: &JsValue) -> Result<String, JsValue> {
    parse_film_inner(chunks, &[])
}

#[wasm_bindgen]
pub fn parse_film_with_teams(chunks: &JsValue, teams_json: &str) -> Result<String, JsValue> {
    let teams: Vec<PlayerTeamInput> =
        serde_json::from_str(teams_json).map_err(|error| JsValue::from_str(&error.to_string()))?;
    parse_film_inner(chunks, &teams)
}

fn parse_film_inner(chunks: &JsValue, teams: &[PlayerTeamInput]) -> Result<String, JsValue> {
    let chunks = Array::from(chunks)
        .iter()
        .map(|input| {
            let index = read_u32(&input, "index")?;
            let chunk_type = read_u32(&input, "chunkType")?;
            let kind = ChunkKind::from_manifest(chunk_type).ok_or_else(|| {
                JsValue::from_str(&format!("Unknown film chunk type: {chunk_type}"))
            })?;
            let buffer = Reflect::get(&input, &JsValue::from_str("bytes"))?
                .dyn_into::<ArrayBuffer>()
                .map_err(|_| JsValue::from_str("Chunk bytes must be an ArrayBuffer"))?;
            let bytes = Uint8Array::new(&buffer).to_vec();
            Ok(Chunk::new(index, kind, bytes))
        })
        .collect::<Result<Vec<_>, JsValue>>()?;
    let film = Film::from_chunks(chunks).map_err(|error| JsValue::from_str(&error.to_string()))?;
    let hill_score = film
        .hill_score()
        .map(|hill| HillScoreData {
            points_to_win: hill.points_to_win,
            hills_to_win: hill.hills_to_win,
            points: hill
                .points
                .iter()
                .map(|point| HillPointData {
                    tick: point.tick,
                    team: point.team,
                    points: point.points,
                })
                .collect(),
        })
        .or_else(|| hill_score_with_teams(&film, teams));
    let clock = film.clock();
    let mut camo_ends = BTreeMap::new();
    let mut camo_pickups = None;
    let mut weapon_pickups = None;
    let mut ground_paths = BTreeMap::new();
    let shroud_flights = shroud_flight_keys(
        &film,
        &mut camo_ends,
        &mut camo_pickups,
        &mut ground_paths,
        &mut weapon_pickups,
    );
    let mut lives = authoritative_lives(&film);
    for life in &mut lives {
        if let (Some(entity), Some(first), Some(last)) =
            (life.entity, life.samples.first(), life.samples.last())
        {
            if let Some(ends) = camo_ends.get(&entity) {
                life.camo_ends = ends
                    .iter()
                    .copied()
                    .filter(|tick: &Tick| *tick >= first.tick && *tick <= last.tick)
                    .collect();
            }
        }
    }
    let owners: Vec<_> = film
        .lives()
        .iter()
        .zip(&lives)
        .filter_map(|(previous, current)| {
            Some(PathOwner {
                previous: previous.player?,
                current: current.player?,
                from: previous.samples.first()?.tick,
                to: previous.samples.last()?.tick,
            })
        })
        .collect();
    let data = FilmData {
        header: film.header(),
        clock: FilmClock {
            frame_count: clock.frame_count(),
            frame_ticks: clock.frame_ticks(),
            end: clock.end(),
            ticks_per_frame: clock.ticks_per_frame(),
            highlight_zero: clock.highlight_zero(),
            hitches: clock
                .hitches()
                .into_iter()
                .map(|hitch| HitchData {
                    at: hitch.at,
                    skipped: hitch.skipped,
                })
                .collect(),
        },
        players: film.players(),
        variant: film.variant(),
        mode: film.mode(),
        level: film.level().map(Into::into),
        coordinates: film.coordinates(),
        lives,
        vehicles: film.vehicles(),
        rides: film
            .rides()
            .iter()
            .map(|ride| {
                let mut corrected = *ride;
                corrected.player = path_player(ride.player, ride.from, &owners);
                corrected
            })
            .collect(),
        world_objects: film.world_objects(),
        camo_pickups,
        weapon_pickups,
        ground_weapons: film
            .ground_weapons()
            .iter()
            .enumerate()
            .map(|(index, weapon)| GroundWeaponData {
                weapon,
                path: ground_paths.remove(&index),
            })
            .collect(),
        grenade_flights: film
            .grenades()
            .iter()
            .enumerate()
            .filter(|(index, _)| !shroud_flights.contains(&(true, *index)))
            .map(|(_, flight)| GrenadeFlightData {
                player: flight.path.first().map_or(flight.player, |point| {
                    path_player(flight.player, point.tick, &owners)
                }),
                grenade: flight.grenade,
                path: &flight.path,
                end: flight.end,
                deleted: flight.deleted,
            })
            .collect(),
        projectile_flights: film
            .projectiles()
            .iter()
            .enumerate()
            .map(|(index, flight)| ProjectileFlightData {
                player: flight.player.map(|player| {
                    flight
                        .path
                        .first()
                        .map_or(player, |point| path_player(player, point.tick, &owners))
                }),
                projectile: if shroud_flights.contains(&(false, index)) {
                    filmshell::TagId(0x2e22ae6e)
                } else {
                    flight.projectile
                },
                path: &flight.path,
                end: flight.end,
                deleted: flight.deleted,
            })
            .chain(
                shroud_flights
                    .iter()
                    .filter(|(paired, _)| *paired)
                    .map(|&(_, index)| {
                        let flight = &film.grenades()[index];
                        ProjectileFlightData {
                            player: Some(flight.path.first().map_or(flight.player, |point| {
                                path_player(flight.player, point.tick, &owners)
                            })),
                            projectile: filmshell::TagId(0x2e22ae6e),
                            path: &flight.path,
                            end: flight.end,
                            deleted: flight.deleted,
                        }
                    }),
            )
            .collect(),
        zones: film.zones(),
        hill_score,
        events: inventory_events(&film, &owners),
        kills: film
            .kills()
            .map(|(tick, kill)| KillData { tick, kill })
            .collect(),
        highlights: film.highlights(),
        medal_names: (0..=u8::MAX as u32)
            .filter_map(|index| Medal::from_index(index).map(|medal| (index, medal.name())))
            .collect(),
        medals: film
            .medals()
            .map(|(tick, award)| MedalData { tick, award })
            .collect(),
        scoreboard: film.scoreboard(),
        states: inventory_states(&film, &owners),
    };
    serde_json::to_string(&data).map_err(|error| JsValue::from_str(&error.to_string()))
}

fn is_camo_end(bytes: &[u8], bit: u64) -> bool {
    if bit.saturating_add(10) > bytes.len() as u64 * 8 {
        return false;
    }
    let mut reader = filmshell::format::BitReader::at(bytes, bit);
    reader.read(3) == 2 && reader.read_bit() && reader.read(6) == 0
}

fn camo_component_end(
    bytes: &[u8],
    op: &payload::EntityOp,
    table: &Table,
    params: &Params,
) -> bool {
    let payload::OpKind::Update { list, fields } = &op.kind else {
        return false;
    };
    if op.entity_type != Some(payload::BIPED) || fields.camo != Some(2) {
        return false;
    }
    let mut header = filmshell::format::BitReader::at(bytes, op.at as u64 + 15);
    if header.read_bit() {
        header.read(7);
    }
    if header.read_bit() {
        header.read(32);
        header.read(32);
    } else {
        let count = header.read(3);
        for _ in 0..count {
            header.read(6);
        }
    }
    let parsed = components::parse(bytes, header.position() as i64, list, table, params);
    if parsed.end.is_none() {
        return false;
    }
    parsed.starts.iter().any(|(row, bit)| {
        table.get(*row) == Some(Component::Camo)
            && u64::try_from(*bit).is_ok_and(|bit| is_camo_end(bytes, bit))
    })
}

fn shroud_flight_keys(
    film: &Film,
    camo_ends: &mut BTreeMap<EntityId, Vec<Tick>>,
    camo_pickups: &mut Option<Vec<CamoPickup>>,
    ground_paths: &mut BTreeMap<usize, Vec<GroundPointData>>,
    weapon_pickups: &mut Option<Vec<WeaponPickup>>,
) -> BTreeSet<(bool, usize)> {
    let Some(level) = film.level() else {
        return BTreeSet::new();
    };
    let raw = film.raw();
    let mut shroud_births = BTreeSet::new();
    for frame in raw.frames() {
        let payload = frame.payload();
        for bit in 0..(payload.len() as u64 * 8).saturating_sub(127) {
            let mut header = filmshell::format::BitReader::at(payload, bit);
            if header.read(3) != 1 {
                continue;
            }
            let entity = header.read(13);
            header.read(2);
            if header.read(6) != 41 || !(1024..1280).contains(&entity) {
                continue;
            }
            let mut primer = filmshell::format::BitReader::at(payload, bit + 19);
            if primer.read(23) != 0x4c0c00 >> 1 {
                continue;
            }
            let mut tag = filmshell::format::BitReader::at(payload, bit + 43);
            let tag = (tag.read(16) << 16) | tag.read(16);
            let mut marker = filmshell::format::BitReader::at(payload, bit + 106);
            if tag == 0x2e22ae6e && marker.read(16) == 0x8001 {
                shroud_births.insert((frame.tick, entity));
            }
        }
    }
    let Some(first) = raw.frames().next() else {
        return BTreeSet::new();
    };
    let framing = if first.timestamp_us.is_some() {
        Framing::Packets
    } else {
        Framing::Markers
    };
    let mut chunks = vec![raw.header_chunk().to_vec()];
    chunks.extend(raw.replay_chunks().map(|(_, chunk)| chunk.to_vec()));
    let table = Table::read(&chunks[0], "biped-");
    let raw_film = RawFilm::new(chunks, framing);
    let mut params = Params::new(level.play.widths);
    params.box_bits = level.index_bits;
    params.play_box = level.play.index;
    for other in level.others {
        if let Some(widths) = params.box_widths.get_mut(other.index as usize) {
            *widths = other.widths;
        }
    }
    let snapshot_context = snapshot::Context::new(&raw_film.chunks[0], params, params.box_bits);
    let mut snapshots = Vec::new();
    let mut frame_index = 0;
    for (chunk_index, chunk) in raw_film.chunks.iter().enumerate().skip(1) {
        let Some(packets) = raw_film.packets(chunk_index) else {
            continue;
        };
        let start = frame_index;
        for packet in packets {
            if packet.kind == 0 {
                frame_index += 1;
            }
            if packet.kind != snapshot::ENTITY_TABLE {
                continue;
            }
            let Some(tick) = film.clock().tick(start) else {
                continue;
            };
            let items = snapshot::entities(chunk, packet.start, packet.end, &snapshot_context)
                .into_iter()
                .filter(|entity| entity.entity_type == 37 && entity.flags == 3)
                .filter_map(|entity| {
                    let (creation, state) = snapshot::creation(chunk, &entity)?;
                    if creation.tag != 0xe7be9f5c {
                        return None;
                    }
                    let position = snapshot::raw_position(chunk, &entity, state)?;
                    (position != [0.0, 0.0, 0.0])
                        .then_some(((entity.index, entity.generation), position))
                })
                .collect();
            snapshots.push(CamoSnapshot { tick, items });
        }
    }
    let mut deletions = BTreeMap::<(u32, u32), Vec<Tick>>::new();
    let mut camo_births = BTreeMap::new();
    let mut weapon_births = BTreeMap::new();
    let mut decoded = research_grenades::Flights::default();
    let mut reader = research_grenades::reader(&mut decoded);
    let mut camo_reader = |frame: usize, bytes: &[u8], payload: &payload::Payload| {
        let (Some(table), Some(tick)) = (&table, film.clock().tick(frame)) else {
            return;
        };
        for op in &payload.ops {
            if let (Some(42), payload::OpKind::Create { tag: Some(tag) }, Some(fields)) =
                (op.entity_type, &op.kind, op.init.as_deref())
            {
                if let (Some(Some(components::Parent::Object(parent))), Some((box_index, codes))) =
                    (fields.parent, fields.position)
                {
                    if let Some(source) = level.level_box(box_index) {
                        weapon_births.insert(
                            (op.index, op.generation),
                            RackWeaponBirth {
                                tag: *tag,
                                tick,
                                pad: (parent, box_index, codes),
                                position: filmshell::Position::new(
                                    -10.0 * source.engine(1, codes[1]),
                                    10.0 * source.engine(0, codes[0]),
                                ),
                            },
                        );
                    }
                }
            }
            if matches!(
                op.kind,
                payload::OpKind::Create {
                    tag: Some(0xe7be9f5c)
                }
            ) {
                let pad = op.init.as_deref().and_then(|fields| {
                    let components::Parent::Object(parent) = fields.parent?? else {
                        return None;
                    };
                    let (box_index, position) = fields.position?;
                    Some((parent, box_index, position))
                });
                camo_births.insert((op.index, op.generation), CamoBirth { tick, pad });
            }
            if matches!(op.kind, payload::OpKind::Delete) {
                deletions
                    .entry((op.index, op.generation))
                    .or_default()
                    .push(tick);
            }
            if !camo_component_end(bytes, op, table, &params) {
                continue;
            }
            if let Some(entity) = op.biped_id().and_then(|id| u16::try_from(id).ok()) {
                camo_ends.entry(EntityId(entity)).or_default().push(tick);
            }
        }
    };
    let mut ground_entities = BTreeMap::new();
    let mut ground_reader = |frame: usize, _: &[u8], payload: &payload::Payload| {
        let (Some(tick), Some(coordinates)) = (film.clock().tick(frame), film.coordinates()) else {
            return;
        };
        for op in &payload.ops {
            let entity = (op.index, op.generation);
            match (&op.entity_type, &op.kind) {
                (Some(42), payload::OpKind::Create { tag: Some(tag) })
                    if matches!(*tag, 0x0017592c | 0x2a392328) =>
                {
                    ground_entities.remove(&entity);
                    let mut matching = film
                        .ground_weapons()
                        .iter()
                        .enumerate()
                        .filter(|(_, weapon)| weapon.tag.0 == *tag && weapon.from == tick);
                    if let Some((index, _)) = matching.next() {
                        if matching.next().is_none() {
                            ground_entities.insert(entity, index);
                            ground_paths.entry(index).or_default();
                        }
                    }
                }
                (Some(42), payload::OpKind::Update { fields, .. }) => {
                    let (Some(&index), Some((box_index, codes))) =
                        (ground_entities.get(&entity), fields.position)
                    else {
                        continue;
                    };
                    let Some(source) = level.level_box(box_index) else {
                        continue;
                    };
                    let window = [0, 1].map(|axis| {
                        if box_index == level.play.index {
                            codes[axis] as f64
                        } else {
                            (source.engine(axis, codes[axis]) - level.play.min[axis] as f64)
                                * 2f64.powi(level.play.widths[axis] as i32)
                                / (level.play.max[axis] as f64 - level.play.min[axis] as f64)
                                - 0.5
                        }
                    });
                    ground_paths
                        .entry(index)
                        .or_default()
                        .push(GroundPointData {
                            tick,
                            position: filmshell::Position::new(
                                coordinates.offset_x
                                    - coordinates.scale_x
                                        * window[1]
                                        * 2f64.powi(15 - level.play.widths[1] as i32),
                                coordinates.offset_y
                                    + coordinates.scale_y
                                        * window[0]
                                        * 2f64.powi(15 - level.play.widths[0] as i32),
                            ),
                        });
                }
                (_, payload::OpKind::Delete) => {
                    ground_entities.remove(&entity);
                }
                _ => {}
            }
        }
    };
    let mut readers: [&mut Reader<'_>; 3] = [&mut reader, &mut camo_reader, &mut ground_reader];
    payload::walk_shared(&raw_film, params, &mut readers);
    drop(readers);
    drop(reader);
    drop(camo_reader);
    *weapon_pickups = Some(weapon_pickups_from_births(&weapon_births, &deletions));
    if !snapshots.is_empty() {
        *camo_pickups = Some(camo_pickups_from_snapshots(
            &snapshots,
            &deletions,
            &camo_births,
        ));
    }
    let Some(coordinates) = film.coordinates() else {
        return BTreeSet::new();
    };
    decoded
        .projectiles
        .iter()
        .filter(|projectile| {
            projectile.tag == 0x2e22ae6e
                || usize::try_from(projectile.from)
                    .ok()
                    .and_then(|frame| film.clock().tick(frame))
                    .is_some_and(|tick| shroud_births.contains(&(tick, projectile.entity)))
        })
        .filter_map(|projectile| {
            let &(frame, box_index, codes) = projectile.path.first()?;
            let tick = film.clock().tick(usize::try_from(frame).ok()?)?;
            let source = level.level_box(box_index)?;
            let window = [0, 1].map(|axis| {
                if box_index == level.play.index {
                    codes[axis] as f64
                } else {
                    (source.engine(axis, codes[axis]) - level.play.min[axis] as f64)
                        * 2f64.powi(level.play.widths[axis] as i32)
                        / (level.play.max[axis] as f64 - level.play.min[axis] as f64)
                        - 0.5
                }
            });
            let x = coordinates.offset_x
                - coordinates.scale_x * window[1] * 2f64.powi(15 - level.play.widths[1] as i32);
            let y = coordinates.offset_y
                + coordinates.scale_y * window[0] * 2f64.powi(15 - level.play.widths[0] as i32);
            let candidates = film
                .grenades()
                .iter()
                .enumerate()
                .map(|(index, flight)| ((true, index), flight.path.first()))
                .chain(
                    film.projectiles()
                        .iter()
                        .enumerate()
                        .map(|(index, flight)| ((false, index), flight.path.first())),
                );
            let mut matching = candidates.filter(|(_, point)| {
                point.is_some_and(|point| {
                    point.tick == tick
                        && (point.position.x - x).abs() < 1e-8
                        && (point.position.y - y).abs() < 1e-8
                })
            });
            let (key, _) = matching.next()?;
            matching.next().is_none().then_some(key)
        })
        .collect()
}

fn hill_score_with_teams(film: &Film, teams: &[PlayerTeamInput]) -> Option<HillScoreData> {
    if film.mode() != GameMode::KingOfTheHill {
        return None;
    }
    let level = film.level()?;
    let team_by_xuid: HashMap<u64, u8> = teams
        .iter()
        .filter_map(|player| {
            let xuid = player.xuid.parse().ok()?;
            let team = u8::try_from(player.team).ok().filter(|team| *team < 2)?;
            Some((xuid, team))
        })
        .collect();
    let player_teams: Vec<_> = film
        .players()
        .iter()
        .map(|player| {
            player
                .xuid()
                .and_then(|xuid| team_by_xuid.get(&xuid.0).copied())
                .or_else(|| player.team.map(|team| team.0))
                .filter(|team| *team < 2)
                .map(i32::from)
        })
        .collect();
    if !player_teams.iter().any(Option::is_some) {
        return None;
    }

    let raw = film.raw();
    let first_frame = raw.frames().next()?;
    let framing = if first_frame.timestamp_us.is_some() {
        Framing::Packets
    } else {
        Framing::Markers
    };
    let mut chunks = vec![raw.header_chunk().to_vec()];
    chunks.extend(raw.replay_chunks().map(|(_, chunk)| chunk.to_vec()));
    if let Some(highlights) = raw.highlights_chunk() {
        chunks.push(highlights.to_vec());
    }
    let raw_film = RawFilm::new(chunks, framing);

    let mut params = Params::new(level.play.widths);
    params.box_bits = level.index_bits;
    params.play_box = level.play.index;
    for other in level.others {
        if let Some(widths) = params.box_widths.get_mut(other.index as usize) {
            *widths = other.widths;
        }
    }
    let team_of = |player: i32| {
        usize::try_from(player)
            .ok()
            .and_then(|index| player_teams.get(index))
            .copied()
            .flatten()
    };
    let mut decoded = research_zones::HillScore::default();
    let mut hill_reader = research_zones::hill_score_reader(team_of, &mut decoded);
    let mut readers: [&mut Reader<'_>; 1] = [&mut hill_reader];
    payload::walk_shared(&raw_film, params, &mut readers);
    drop(readers);
    drop(hill_reader);
    let decoded = research_zones::finish_hill_score(decoded)?;
    let points = decoded
        .runs
        .into_iter()
        .filter_map(|(frame, team, points)| {
            let tick = film.clock().tick(usize::try_from(frame).ok()?)?;
            Some(HillPointData {
                tick,
                team: TeamId(u8::try_from(team).ok()?),
                points,
            })
        })
        .collect::<Vec<_>>();
    (!points.is_empty()).then_some(HillScoreData {
        points_to_win: decoded.to_win,
        hills_to_win: decoded.hills,
        points,
    })
}

fn read_u32(value: &JsValue, field: &str) -> Result<u32, JsValue> {
    let number = Reflect::get(value, &JsValue::from_str(field))?
        .as_f64()
        .ok_or_else(|| JsValue::from_str(&format!("Chunk {field} must be a number")))?;
    if !number.is_finite() || number < 0.0 || number > u32::MAX as f64 || number.fract() != 0.0 {
        return Err(JsValue::from_str(&format!(
            "Chunk {field} must be a non-negative integer"
        )));
    }
    Ok(number as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rack_weapons_join_warning_and_live_entities_without_crossing_pads() {
        let birth = |tag, tick, parent| RackWeaponBirth {
            tag,
            tick: Tick(tick),
            pad: (parent, 0, [100, 200, 300]),
            position: filmshell::Position::new(1.0, 2.0),
        };
        let births = BTreeMap::from([
            ((10, 1), birth(0x71ab0a2c, 100, 988)),
            ((11, 1), birth(0x71ab0a2c, 1903, 988)),
            ((12, 1), birth(0x0a1992bc, 200, 989)),
            ((13, 1), birth(0x0a1992bc, 2003, 989)),
            ((14, 1), birth(0x71ab0a2c, 1903, 990)),
        ]);
        let deletions = BTreeMap::from([
            ((10, 1), vec![Tick(1903)]),
            ((11, 1), vec![Tick(2100)]),
            ((12, 1), vec![Tick(2003)]),
            ((13, 1), vec![Tick(2300)]),
        ]);
        let pickups = weapon_pickups_from_births(&births, &deletions);
        assert_eq!(pickups.len(), 3);
        assert_eq!(pickups[0].from, Tick(100));
        assert_eq!(pickups[0].ready_at, Tick(1903));
        assert_eq!(pickups[0].removed, Some(Tick(2100)));
        assert_eq!(pickups[1].ready_at, Tick(2003));
        assert_eq!(pickups[1].removed, Some(Tick(2300)));
        assert_eq!(pickups[2].from, pickups[2].ready_at);
    }

    #[test]
    fn origin_power_weapon_lifecycle_from_real_film() {
        let Ok(directory) = std::env::var("HALO_POWER_FIXTURE") else {
            return;
        };
        let chunks: Vec<_> = (0..40)
            .map(|index| {
                Chunk::new(
                    index,
                    ChunkKind::from_manifest(if index == 0 { 1 } else { 2 }).unwrap(),
                    std::fs::read(
                        std::path::Path::new(&directory).join(format!("filmChunk{index}")),
                    )
                    .unwrap(),
                )
            })
            .collect();
        let film = Film::from_chunks(chunks).unwrap();
        let mut pickups = None;
        shroud_flight_keys(
            &film,
            &mut BTreeMap::new(),
            &mut None,
            &mut BTreeMap::new(),
            &mut pickups,
        );
        let pickups = pickups.unwrap();
        for (tag, warning, ready) in [(0x71ab0a2c, 9144, 10947), (0x0a1992bc, 10944, 12747)] {
            let pickup = pickups
                .iter()
                .find(|pickup| pickup.tag.0 == tag && pickup.from == Tick(warning))
                .unwrap();
            assert_eq!(pickup.ready_at, Tick(ready));
            assert!(pickup
                .removed
                .is_some_and(|removed| removed > pickup.ready_at));
            assert!(!pickups
                .iter()
                .any(|pickup| pickup.tag.0 == tag && pickup.from == Tick(ready)));
        }
    }

    #[test]
    fn recharge_camo_lifecycle_from_real_film() {
        let Ok(directory) = std::env::var("HALO_CAMO_FIXTURE") else {
            return;
        };
        let chunks: Vec<_> = (0..=22)
            .map(|index| {
                Chunk::new(
                    index,
                    ChunkKind::from_manifest(if index == 0 { 1 } else { 2 }).unwrap(),
                    std::fs::read(
                        std::path::Path::new(&directory).join(format!("filmChunk{index}")),
                    )
                    .unwrap(),
                )
            })
            .collect();
        let film = Film::from_chunks(chunks).unwrap();
        let mut pickups = None;
        shroud_flight_keys(
            &film,
            &mut BTreeMap::new(),
            &mut pickups,
            &mut BTreeMap::new(),
            &mut None,
        );
        let pickups = pickups.unwrap();
        let respawn = pickups
            .iter()
            .find(|pickup| pickup.from == Tick(8740))
            .unwrap();
        assert_eq!(respawn.ready_at, Tick(10557));
        assert_eq!(respawn.removed, Some(Tick(10635)));
        assert_eq!(
            pickups
                .iter()
                .filter(|pickup| pickup.ready_at == Tick(19557))
                .count(),
            1,
        );
    }

    #[test]
    fn camo_replacement_joins_warning_and_ready_lifetimes_across_snapshots() {
        let snapshots = [9591, 10000, 10600].map(|tick| CamoSnapshot {
            tick: Tick(tick),
            items: vec![(
                (if tick < 10557 { 1631 } else { 1678 }, 1),
                [2.0, -4.0, 1.0],
            )],
        });
        let pad = Some((885, 0, [97676, 130655, 16384]));
        let births = BTreeMap::from([
            (
                (1631, 1),
                CamoBirth {
                    tick: Tick(8740),
                    pad,
                },
            ),
            (
                (1678, 1),
                CamoBirth {
                    tick: Tick(10557),
                    pad,
                },
            ),
        ]);
        let deletions = BTreeMap::from([
            ((1631, 1), vec![Tick(10557)]),
            ((1678, 1), vec![Tick(10635)]),
        ]);
        let pickups = camo_pickups_from_snapshots(&snapshots, &deletions, &births);
        assert_eq!(pickups.len(), 1);
        assert_eq!(pickups[0].from, Tick(8740));
        assert_eq!(pickups[0].ready_at, Tick(10557));
        assert_eq!(pickups[0].removed, Some(Tick(10635)));
    }

    #[test]
    fn camo_end_requires_the_complete_default_component() {
        assert!(is_camo_end(&[0x50, 0x00], 0));
        assert!(!is_camo_end(&[0x50], 0));
        assert!(!is_camo_end(&[0x58, 0x00], 0));
        assert!(!is_camo_end(&[0x40, 0x00], 0));
        assert!(!is_camo_end(&[0x30, 0x00], 0));
    }

    #[test]
    fn camo_seen_in_only_one_snapshot_ends_at_its_entity_deletion() {
        let snapshots = [
            CamoSnapshot {
                tick: Tick(1200),
                items: vec![((768, 2), [2.0, -4.0, 1.0])],
            },
            CamoSnapshot {
                tick: Tick(2400),
                items: vec![],
            },
        ];
        let deletions = BTreeMap::from([((768, 2), vec![Tick(2091)])]);
        let pickups = camo_pickups_from_snapshots(&snapshots, &deletions, &BTreeMap::new());
        assert_eq!(pickups.len(), 1);
        assert_eq!(pickups[0].from, Tick(1200));
        assert_eq!(pickups[0].removed, Some(Tick(2091)));
        assert_eq!((pickups[0].position.x, pickups[0].position.y), (40.0, 20.0));
    }

    #[test]
    fn restores_shrouds_from_real_film() {
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/match-downloader/films/e4f0dcd3-629d-4ddc-b8cd-b16b4a22097f");
        if !fixture.exists() {
            return;
        }
        let manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fixture.join("manifest.json")).unwrap()).unwrap();
        let chunks: Vec<_> = manifest["CustomData"]["Chunks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|chunk| {
                let index = chunk["Index"].as_u64().unwrap() as u32;
                Chunk::new(
                    index,
                    ChunkKind::from_manifest(chunk["ChunkType"].as_u64().unwrap() as u32).unwrap(),
                    std::fs::read(fixture.join(format!("filmChunk{index}"))).unwrap(),
                )
            })
            .collect();
        let film = Film::from_chunks(chunks).unwrap();
        assert!(!shroud_flight_keys(
            &film,
            &mut BTreeMap::new(),
            &mut None,
            &mut BTreeMap::new(),
            &mut None
        )
        .is_empty());
    }

    #[test]
    fn inventory_follows_the_corrected_body_owner_and_preserves_initial_state() {
        let owners = [
            PathOwner {
                previous: PlayerId(4),
                current: PlayerId(4),
                from: Tick(2079),
                to: Tick(2859),
            },
            PathOwner {
                previous: PlayerId(4),
                current: PlayerId(5),
                from: Tick(3337),
                to: Tick(6531),
            },
            PathOwner {
                previous: PlayerId(4),
                current: PlayerId(4),
                from: Tick(6562),
                to: Tick(9212),
            },
        ];
        assert_eq!(path_player(PlayerId(4), Tick(631), &owners), PlayerId(4));
        assert_eq!(path_player(PlayerId(4), Tick(4694), &owners), PlayerId(5));
        assert_eq!(path_player(PlayerId(4), Tick(5617), &owners), PlayerId(5));
        assert_eq!(path_player(PlayerId(4), Tick(6560), &owners), PlayerId(4));
        assert_eq!(path_player(PlayerId(9), Tick(4694), &owners), PlayerId(9));
    }

    #[test]
    fn ambiguous_inventory_ownership_is_not_reassigned() {
        let owners = [
            PathOwner {
                previous: PlayerId(4),
                current: PlayerId(5),
                from: Tick(100),
                to: Tick(200),
            },
            PathOwner {
                previous: PlayerId(4),
                current: PlayerId(6),
                from: Tick(100),
                to: Tick(200),
            },
        ];
        assert_eq!(path_player(PlayerId(4), Tick(150), &owners), PlayerId(4));
    }

    fn write_bits(bits: &mut Vec<u8>, value: u64, width: u32) {
        for offset in (0..width).rev() {
            bits.push(((value >> offset) & 1) as u8);
        }
    }

    fn bytes(bits: &[u8]) -> Vec<u8> {
        let mut out = vec![0; bits.len().div_ceil(8)];
        for (index, bit) in bits.iter().enumerate() {
            out[index / 8] |= bit << (7 - index % 8);
        }
        out
    }

    #[test]
    fn reads_creation_owner_and_generation_without_byte_alignment() {
        let mut bits = vec![0, 0, 0, 0, 0];
        for (value, width) in [
            (1, 3),
            (597, 13),
            (2, 2),
            (35, 6),
            (1, 1),
            (13, 8),
            (1, 1),
            (0x1876bda0, 32),
            (0, 1),
            (4, 5),
        ] {
            write_bits(&mut bits, value, width);
        }
        assert_eq!(biped_creations(&bytes(&bits)), vec![(EntityId(341), 4)]);
        bits[5 + 24] = 0;
        assert!(biped_creations(&bytes(&bits)).is_empty());
    }

    #[test]
    fn maps_engine_indices_through_repeated_known_xuids() {
        let xuid = 0x0009000312345678u64;
        let mut bits = Vec::new();
        write_bits(&mut bits, 7, 5);
        for byte in xuid.to_le_bytes() {
            write_bits(&mut bits, byte as u64, 8);
        }
        write_bits(&mut bits, 0, 32);
        for byte in xuid.to_le_bytes() {
            write_bits(&mut bits, byte as u64, 8);
        }
        assert_eq!(
            metadata_players(&bytes(&bits), &BTreeMap::from([(xuid, PlayerId(3))])),
            BTreeMap::from([(7, PlayerId(3))])
        );
        assert!(
            metadata_players(&bytes(&bits[..69]), &BTreeMap::from([(xuid, PlayerId(3))]))
                .is_empty()
        );
    }

    #[test]
    fn recovers_an_unassigned_track_only_from_a_unique_unclaimed_creation() {
        let owners = BTreeMap::from([(EntityId(14), vec![(Tick(4804), PlayerId(4))])]);
        assert_eq!(
            owner_at_start(Tick(4804), &owners, &BTreeSet::new()),
            Some((EntityId(14), Tick(4804), PlayerId(4)))
        );
        assert_eq!(owner_at_start(Tick(4805), &owners, &BTreeSet::new()), None);
        assert_eq!(
            owner_at_start(
                Tick(4804),
                &owners,
                &BTreeSet::from([(EntityId(14), Tick(4804))])
            ),
            None
        );
    }

    #[test]
    fn does_not_guess_between_creations_on_the_same_tick() {
        let owners = BTreeMap::from([
            (EntityId(14), vec![(Tick(4804), PlayerId(4))]),
            (EntityId(15), vec![(Tick(4804), PlayerId(3))]),
        ]);
        assert_eq!(owner_at_start(Tick(4804), &owners, &BTreeSet::new()), None);
    }

    #[test]
    fn recovers_a_late_position_track_only_with_a_unique_creation_and_death_interval() {
        let owners = BTreeMap::from([
            (EntityId(14), vec![(Tick(4804), PlayerId(4))]),
            (EntityId(15), vec![(Tick(4900), PlayerId(3))]),
        ]);
        let deaths = [(Tick(5500), PlayerId(4)), (Tick(5500), PlayerId(3))];
        assert_eq!(
            owner_for_life(
                Tick(4810),
                Tick(5499),
                &owners,
                &BTreeSet::new(),
                &deaths,
                2
            ),
            Some((EntityId(14), Tick(4804), PlayerId(4)))
        );
        assert_eq!(
            owner_for_life(
                Tick(5000),
                Tick(5499),
                &owners,
                &BTreeSet::new(),
                &deaths,
                2
            ),
            None
        );
        assert_eq!(
            owner_for_life(
                Tick(4810),
                Tick(5499),
                &owners,
                &BTreeSet::from([(EntityId(14), Tick(4804))]),
                &deaths,
                2
            ),
            None
        );
    }

    #[test]
    fn body_ownership_separates_simultaneous_deaths() {
        let deaths = [(Tick(29390), PlayerId(3)), (Tick(29390), PlayerId(4))];
        assert_eq!(
            body_death(Tick(25160), Some(Tick(30000)), PlayerId(4), &deaths),
            Some(Tick(29390))
        );
    }

    #[test]
    fn does_not_attach_next_rounds_death_to_a_surviving_body() {
        let deaths = [(Tick(32205), PlayerId(0))];
        assert_eq!(
            body_death(Tick(22109), Some(Tick(25162)), PlayerId(0), &deaths),
            None
        );
        assert_eq!(
            body_death(Tick(25162), None, PlayerId(0), &deaths),
            Some(Tick(32205))
        );
    }
}

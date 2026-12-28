//! An AI as its own program (docs/ai-league.md). The headless game starts one process per seat
//! and talks to it over its standard input and output: the seat's welcome once, then for each
//! decision what the seat received, answered with its orders. The program keeps the seat's
//! `Mirror`, so a player sees the fog-filtered `World` and nothing else.
use crate::{
    client::ViewPolicy,
    events::Event,
    mirror::{Mirror, Observation},
    model::CommandResult,
    orders::Order,
    world::World,
};
use aoe_core::TileCoord;
use aoe_protocol::{GameplayClientMessage, GameplayServerMessage};
use aoe_simulation::civilisation::CivilisationRules;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{Error, ErrorKind, Read, Result, Write},
    sync::Arc,
};

/// The largest frame either side accepts.
const MAX_FRAME: usize = 256 << 20;
/// Map chunks a seat asks for in one answer.
const CHUNKS: usize = 16;

pub type Chunk = (i32, i32);
/// A requested map chunk, or why it could not be read.
pub type LoadedChunk = (
    Chunk,
    std::result::Result<Arc<crate::TerrainObservation>, String>,
);

/// The first frame: the slot the program plays and the public rules of its civilisation.
#[derive(Serialize, Deserialize)]
pub struct Welcome {
    pub message: GameplayServerMessage,
    pub rules: Option<CivilisationRules>,
}

/// What the seat received since its last decision.
#[derive(Default, Serialize, Deserialize)]
pub struct Delivery {
    pub messages: Vec<GameplayServerMessage>,
    pub chunks: Vec<LoadedChunk>,
    pub observation: Option<Observation>,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Answer {
    /// The view subscription and the orders, as a socket client sends them.
    pub messages: Vec<GameplayClientMessage>,
    /// Map hash and chunk of explored ground the seat has no terrain for.
    pub wanted: Vec<([u8; 32], Chunk)>,
    /// Processor time the program has used so far, in microseconds.
    pub cpu_micros: u64,
}

pub fn write_frame(out: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let bytes = postcard::to_allocvec(value).map_err(Error::other)?;
    let length = u32::try_from(bytes.len()).map_err(Error::other)?;
    out.write_all(&length.to_le_bytes())?;
    out.write_all(&bytes)?;
    out.flush()
}

/// The next frame, or `None` when the other side closed the pipe between two frames.
pub fn read_frame<T: DeserializeOwned>(input: &mut impl Read) -> Result<Option<T>> {
    let mut length = [0; 4];
    match input.read_exact(&mut length) {
        Err(error) if error.kind() == ErrorKind::UnexpectedEof => return Ok(None),
        other => other?,
    }
    let length = u32::from_le_bytes(length) as usize;
    if length > MAX_FRAME {
        return Err(Error::other("frame too large"));
    }
    let mut bytes = Vec::new();
    input.take(length as u64).read_to_end(&mut bytes)?;
    if bytes.len() != length {
        return Err(ErrorKind::UnexpectedEof.into());
    }
    postcard::from_bytes(&bytes).map(Some).map_err(Error::other)
}

/// Where a player puts its orders during one decision.
pub struct Orders {
    next: u64,
    messages: Vec<GameplayClientMessage>,
    refused: Vec<Event>,
    focus: Option<Option<TileCoord>>,
}

impl Orders {
    /// An empty decision whose orders are numbered from `next`, for a player that plays
    /// its seat inside the process that holds the seat's mirror.
    pub fn starting(next: u64) -> Self {
        Self {
            next,
            messages: Vec::new(),
            refused: Vec::new(),
            focus: None,
        }
    }

    /// What the player asked for, once it has decided.
    pub fn finish(self) -> Sent {
        Sent {
            next: self.next,
            messages: self.messages,
            refused: self.refused,
            focus: self.focus,
        }
    }

    /// Send one order. Its verdict arrives later as `Event::OrderResult` with this number.
    pub fn send(&mut self, order: Order) -> u64 {
        let sequence = self.next;
        self.next += 1;
        match order.message(sequence) {
            Some(message) => self.messages.push(message),
            None => self.refused.push(Event::OrderResult {
                sequence,
                result: CommandResult::RejectedInvalidDestination,
            }),
        }
        sequence
    }

    /// Look at `tile` from the next decision on, or follow the realm again with `None`.
    pub fn focus_view(&mut self, tile: Option<TileCoord>) {
        self.focus = Some(tile);
    }
}

/// One decision's orders, as [`Orders::finish`] returns them.
pub struct Sent {
    /// The number of the next order.
    pub next: u64,
    pub messages: Vec<GameplayClientMessage>,
    /// Refusals the seat made itself, to hand to the player with its next events.
    pub refused: Vec<Event>,
    /// A new place to look at (`None` inside: follow the realm), when the player moved.
    pub focus: Option<Option<TileCoord>>,
}

/// An AI: called at every decision of its seat, in game-clock order.
pub trait Player {
    fn decide(&mut self, world: &World, events: &[Event], orders: &mut Orders);
}

/// Plays one seat over the program's standard input and output until the game ends.
pub fn play(player: &mut impl Player) -> Result<()> {
    let (input, output) = (std::io::stdin().lock(), std::io::stdout().lock());
    play_on(player, input, output)
}

pub fn play_on(
    player: &mut impl Player,
    mut input: impl Read,
    mut output: impl Write,
) -> Result<()> {
    let Some(welcome) = read_frame::<Welcome>(&mut input)? else {
        return Ok(());
    };
    let mut mirror = Mirror::new(&welcome.message).ok_or(ErrorKind::InvalidData)?;
    if let Some(rules) = welcome.rules {
        mirror.set_civilisation(crate::rules::Civilisation::from_rules(rules));
    }
    let (mut events, mut next, mut last) = (Vec::new(), 1, None);
    while let Some(delivery) = read_frame::<Delivery>(&mut input)? {
        for message in delivery.messages {
            events.extend(mirror.apply(message));
        }
        if let Some(observation) = delivery.observation {
            events.extend(mirror.observe(observation));
        }
        for (chunk, result) in delivery.chunks {
            mirror.insert_observation(chunk, result);
        }
        let mut answer = Answer::default();
        let tick = mirror.world().tick();
        if mirror.world().ready() && last != Some(tick) {
            last = Some(tick);
            let mut orders = Orders::starting(next);
            player.decide(mirror.world(), &std::mem::take(&mut events), &mut orders);
            next = orders.next;
            events.extend(orders.refused);
            if let Some(tile) = orders.focus {
                mirror.focus_view(tile, ViewPolicy::default());
            }
            answer.messages.extend(mirror.take_subscribe());
            answer.messages.extend(orders.messages);
        }
        answer.wanted = mirror.wanted_chunks(CHUNKS);
        answer.cpu_micros = cpu_micros();
        write_frame(&mut output, &answer)?;
    }
    Ok(())
}

/// The main thread's processor time as Linux accounts it; zero where that is not readable.
fn cpu_micros() -> u64 {
    std::fs::read_to_string("/proc/self/schedstat")
        .ok()
        .and_then(|text| text.split(' ').next()?.parse::<u64>().ok())
        .map_or(0, |nanos| nanos / 1_000)
}

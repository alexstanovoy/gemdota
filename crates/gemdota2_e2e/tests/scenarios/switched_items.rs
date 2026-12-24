//! What a client knows of a Radiance that its bearer switches off and on, as a real server tells it to
//! either side. The server never says whether an item in a bag is on.
use dotaoss_proto::{
    Cheat, EventKind, Fixed, HeroId, ItemId, ItemSlot, ItemView, SlotId, Target, WorldView,
};
use gemdota2_engine::api::{Action, Input, Switches};
use gemdota2_testkit::{Client, Expected, Server, expect};

fn radiance() -> ItemId {
    ItemId::from_key("item_radiance").expect("a known item")
}

/// The Radiance of the first seat, where a view has it.
fn held(view: &WorldView) -> Option<&ItemView> {
    let owner = view.players.iter().find(|row| row.slot == SlotId(0))?;
    let mut items = view.unit(owner.unit?)?.items.iter().flatten();
    items.find(|item| item.id == radiance())
}

/// What a match tells one of its two clients, tick by tick.
struct Told {
    clients: [Client; 2],
    ticks: Vec<(WorldView, Vec<EventKind>)>,
    /// Runs for as long as its clients.
    _server: Server,
}

impl Told {
    /// Axe is the first seat. `watched` is the client that is told.
    fn new(watched: usize) -> Self {
        let server = Server::demo();
        let mut clients = server.playing([HeroId::AXE, HeroId::PUDGE]);
        clients.rotate_left(watched);
        Self {
            clients,
            ticks: Vec::new(),
            _server: server,
        }
    }

    fn pass(&mut self, ticks: usize) {
        let Self {
            clients,
            ticks: told,
            ..
        } = self;
        let [watched, other] = clients;
        for _ in 0..ticks {
            Client::step_observing(watched, other, |tick| {
                let view = tick.view().expect("a view").clone();
                let events = tick.facts().map(|fact| fact.event().clone());
                told.push((view, events.collect()));
            });
        }
    }

    fn axe(&mut self) -> &mut Client {
        let mut clients = self.clients.iter_mut();
        let axe = clients.find(|client| client.app().lobby().slot == Some(SlotId(0)));
        axe.expect("the first seat")
    }

    fn act(&mut self, action: Action) {
        let axe = self.axe();
        let seen = axe.frame().presented();
        axe.act(Input::Play(seen, action));
    }

    fn switch(&mut self) {
        self.act(Action::Use(ItemSlot(0), Target::None));
    }
}

/// Axe switches his Radiance with nobody in its reach, and then again and again with an enemy beside
/// him. The first tick of the enemy comes with it.
fn match_with_a_radiance(watched: usize) -> (Told, usize) {
    let mut told = Told::new(watched);
    told.pass(5);
    told.act(Action::Setup(Cheat::Item { item: radiance() }));
    told.pass(15);
    for _ in 0..3 {
        told.switch();
        told.pass(20);
    }
    let axe = told.axe().frame().hero(SlotId(0)).expect("Axe").position();
    let mut at = axe;
    at.x += Fixed::from_int(200);
    told.act(Action::Setup(Cheat::CreateHero {
        hero: HeroId::LINA,
        enemy: true,
        at,
    }));
    let beside = told.ticks.len();
    told.pass(40);
    for _ in 0..4 {
        told.switch();
        told.pass(40);
    }
    (told, beside)
}

/// Whether it is on after each tick, by what its bearer did: it is when it is bought, and each use of
/// it turns it round.
fn truth(told: &Told) -> Vec<bool> {
    let mut is_on = true;
    let ticks = told.ticks.iter().map(|(_, events)| {
        let is_use = |event: &&EventKind| {
            matches!(event, EventKind::ItemUsed { item, .. } if *item == radiance())
        };
        is_on ^= events.iter().filter(is_use).count() % 2 == 1;
        is_on
    });
    ticks.collect()
}

/// What a client knows after each tick that joins at one of them, where it sees the item.
fn known_since(told: &Told, joined: usize) -> Vec<(usize, Option<bool>)> {
    let mut switches = Switches::default();
    let mut before = None;
    let mut known = Vec::new();
    for (tick, (view, events)) in told.ticks.iter().enumerate().skip(joined) {
        switches = switches.read(before, view, events.iter());
        before = Some(view);
        if let Some(item) = held(view) {
            known.push((tick, switches.is_on(item)));
        }
    }
    known
}

#[test]
fn whenever_a_client_joins_it_never_takes_a_radiance_for_the_wrong_side() {
    let (told, _) = match_with_a_radiance(0);
    let truth = truth(&told);
    let uses = truth.windows(2).filter(|two| two[0] != two[1]).count();
    expect(uses, Expected::self_check("it was switched seven times", 7));
    let wrong: Vec<_> = (0..told.ticks.len())
        .flat_map(|joined| {
            let known = known_since(&told, joined).into_iter();
            let wrong = known.filter(|&(tick, known)| known.is_some_and(|on| on != truth[tick]));
            wrong.map(move |(tick, _)| (joined, tick))
        })
        .collect();
    expect(
        wrong,
        Expected::contract("it is as it is told, or it is not known", Vec::new()),
    );
}

#[test]
fn an_enemy_in_reach_tells_whoever_joins_late_whether_a_radiance_is_on() {
    /// The fire goes on for half a second, and what has just been switched is not asked for.
    const SETTLED: usize = 20;
    let (told, beside) = match_with_a_radiance(0);
    let truth = truth(&told);
    let last = truth.len() - 1;
    let open: Vec<_> = (beside..last - SETTLED)
        .filter(|&joined| {
            let known = known_since(&told, joined);
            let settled = known.iter().find(|(tick, _)| *tick == joined + SETTLED);
            settled.is_none_or(|(_, known)| known.is_none())
        })
        .collect();
    expect(
        open,
        Expected::contract("less than a second settles it", Vec::new()),
    );
}

#[test]
fn who_has_seen_a_radiance_from_the_start_always_knows_whether_it_is_on() {
    let (told, _) = match_with_a_radiance(0);
    let truth = truth(&told);
    let missed: Vec<_> = known_since(&told, 0)
        .into_iter()
        .filter(|&(tick, known)| known != Some(truth[tick]))
        .collect();
    expect(
        missed,
        Expected::contract("each switch is seen as it happens", Vec::new()),
    );
}

#[test]
fn the_other_side_never_takes_a_radiance_for_the_wrong_side() {
    let (told, _) = match_with_a_radiance(1);
    let (own, _) = match_with_a_radiance(0);
    let truth = truth(&own);
    let known: Vec<_> = (0..told.ticks.len())
        .step_by(5)
        .flat_map(|joined| known_since(&told, joined))
        .collect();
    let settled = known.iter().filter(|(_, known)| known.is_some());
    expect(
        settled.count() > 0,
        Expected::self_check("it comes to see it burn", true),
    );
    let wrong = known
        .iter()
        .filter(|(tick, known)| known.is_some_and(|on| on != truth[*tick]));
    expect(
        wrong.collect::<Vec<_>>(),
        Expected::contract("it is as it is told, or it is not known", Vec::new()),
    );
}

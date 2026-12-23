//! Sounds of the interface and of the animations on screen, neither of which is a fact of the
//! match. A press is heard at once, a marker at the instant its sequence reaches it.
use super::{Part, Soundtrack};
use crate::api::GameTime;
use dotaoss_proto::{EntityId, PingKind, RejectReason, Team};
use gemdota2_audio::{
    self as audio, Audience, AudioTime, Error, HookId, Key, Request, Source, Time, Trigger,
    VoiceEvent,
};

impl Soundtrack {
    /// A press, a refusal or a panel, by its stock action. Unknown actions are silent.
    pub fn press(&mut self, action: &str) -> Result<bool, Error> {
        let hooks = self.desk.as_ref().map(|desk| &desk.hooks);
        self.here(hooks.and_then(|hooks| hooks.lookup(Trigger::Interface, action)))
    }

    /// A sound a Panorama stylesheet names itself, as authored.
    pub fn panel(&mut self, event: &str) -> Result<bool, Error> {
        let hooks = self.desk.as_ref().map(|desk| &desk.hooks);
        self.here(hooks.and_then(|hooks| hooks.panel_sound(event)))
    }

    /// An order of the player's `hero`, to use an `item` or for something else, was refused. The
    /// hero says so where stock has a line for it. A reason stock has no sound for gets its plain
    /// denial.
    pub fn refuse(
        &mut self,
        reason: RejectReason,
        item: bool,
        hero: Option<EntityId>,
    ) -> Result<bool, Error> {
        let line = match reason {
            RejectReason::OnCooldown => Some(VoiceEvent::NotReady),
            RejectReason::NotEnoughMana => Some(VoiceEvent::NoMana),
            _ => None,
        };
        if let (Some(hero), Some(line)) = (hero, line) {
            self.reply(hero, None, line)?;
        }
        self.press(match reason {
            RejectReason::HeroDead => "hero_dead",
            RejectReason::OnCooldown if item => "item_cooldown",
            RejectReason::OnCooldown => "ability_cooldown",
            RejectReason::NotEnoughMana => "no_mana",
            RejectReason::NotEnoughGold => "no_gold",
            RejectReason::NotLearned | RejectReason::CannotLearn => "not_learned",
            RejectReason::NoCharges | RejectReason::NoScanCharge => "no_charges",
            RejectReason::Disabled | RejectReason::NotReady | RejectReason::ItemRestricted
                if item =>
            {
                "muted"
            }
            RejectReason::Disabled => "silenced",
            RejectReason::NotAtShop => "not_at_secret_shop",
            RejectReason::CannotLockCombining => "cannot_lock_combining",
            RejectReason::ClosedGround => "out_of_range",
            _ => "cancel",
        })
    }

    pub(super) fn here(&mut self, hook: Option<HookId>) -> Result<bool, Error> {
        let (Some(desk), Some(hook)) = (&self.desk, hook) else {
            return Ok(false);
        };
        self.presses += 1;
        let request = self.local(self.presses, Part::Interface);
        desk.hooks.fire(&mut self.engine, hook, request)?;
        Ok(true)
    }

    /// A ping of the viewer's own side, where that side was shown it.
    pub fn ping(&mut self, team: Team, kind: PingKind) -> Result<bool, Error> {
        let name = match kind {
            PingKind::Regular | PingKind::OnMyWay | PingKind::Gather => "Regular",
            PingKind::Danger => "Danger",
            PingKind::Attack => "Attack",
            PingKind::Defend => "Defend",
            PingKind::EnemyVision => "EnemyVision",
            PingKind::NeedVision => "NeedVision",
        };
        let Some(desk) = &self.desk else {
            return Ok(false);
        };
        let Some(hook) = desk.hooks.lookup(Trigger::HeardPing, name) else {
            return Ok(false);
        };
        self.presses += 1;
        let audience = match self.engine.perspective() {
            audio::Perspective::Spectator => Audience::Spectators,
            audio::Perspective::Player { .. } => Audience::Team(u16::from(team == Team::Dire)),
        };
        let request = Request {
            audience,
            ..self.local(self.presses, Part::Interface)
        };
        desk.hooks.fire(&mut self.engine, hook, request)?;
        Ok(true)
    }

    /// Play a sound marker at the exact game time its sequence reached it.
    pub fn marker(
        &mut self,
        unit: EntityId,
        attachment: u16,
        at: GameTime,
        ordinal: u16,
        audience: Audience,
        marker: &gemdota2_anim::Marker,
    ) -> Result<bool, Error> {
        let Some(desk) = &self.desk else {
            return Ok(false);
        };
        let marker = &marker.event;
        let Some(hook) = desk.hooks.animation(marker) else {
            return Ok(false);
        };
        let second = i64::from(self.hz.get());
        let tick = at.micros().saturating_mul(second) / 1_000_000;
        let claimed = |event| self.scene.claimed(unit, event, tick, second);
        if desk.hooks.events(hook).any(claimed) {
            return Ok(false);
        }
        let request = Request {
            epoch: self.epoch,
            key: Key {
                occurrence: (at.micros() as u64) << 20 | u64::from(unit.index() & 0xF_FFFF),
                role: Part::Animation as u16,
                marker: ordinal,
                ..Key::default()
            },
            at: Time::Game(AudioTime::micros(at.micros())),
            audience,
            source: Some(Source::Follow(Self::emitter(unit, attachment))),
        };
        desk.hooks.fire_marker(&mut self.engine, request, marker)
    }
}

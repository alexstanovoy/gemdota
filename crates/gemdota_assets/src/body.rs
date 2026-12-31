//! What the code of the game has bodies do, where no script of it says so.
use crate::{
    Scale,
    wire::{wire, wire_enum},
};

/// A pose parameter of a model that the code of the game moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PoseCue {
    /// By its name in the model.
    pub parameter: String,
    /// The modifier that moves it for as long as it lasts, by its name in the game.
    pub modifier: String,
    /// Where to, in ten-thousandths of the units of the parameter. Without the modifier it is at zero.
    pub value_bp: i32,
}
wire!(PoseCue {
    parameter,
    modifier,
    value_bp
});

/// What a modifier does to the body of who has it on.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BodyChange {
    /// By its name in the game.
    pub modifier: String,
    /// The ability or the item it is from, where another one puts it on as well.
    pub source: Option<String>,
    /// How much larger the body is, in ten-thousandths, and how much more for each stack.
    pub size_bp: i32,
    pub size_bp_per_stack: i32,
    /// How long the body takes to its new size, if not as long as with most.
    pub millis: Option<u32>,
    /// How long it stays of that size. Then this fades until the modifier ends.
    pub full_millis: Option<u32>,
    /// Whether it only is so for a caster with a Scepter.
    pub takes_scepter: bool,
    /// The modifier of activities by which its model has other sequences meanwhile.
    pub word: Option<String>,
}
wire!(BodyChange {
    modifier,
    source,
    size_bp,
    size_bp_per_stack,
    millis,
    full_millis,
    takes_scepter,
    word
});

impl BodyChange {
    /// By what the table of them is in order.
    #[must_use]
    pub fn order(&self) -> (&str, Option<&str>) {
        (&self.modifier, self.source.as_deref())
    }
}

/// How many times as large as usual the body of a unit gets at the most.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyLimit {
    /// The unit, by its name in the game.
    pub unit: String,
    pub most: Scale,
}
wire!(BodyLimit { unit, most });

/// What a gesture belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GestureCause {
    Ability,
    Item,
    Modifier,
}
wire_enum!(GestureCause {
    0 => Ability,
    1 => Item,
    2 => Modifier,
});

/// When a gesture begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum GestureMoment {
    /// The caster winds up.
    Windup,
    /// It breaks its windup off.
    BrokenOff,
    /// The spell or the item takes effect.
    Cast,
    /// The caster is done channelling.
    ChannelEnd,
    /// The caster is where it was carried or sent to.
    Arrival,
    /// What the caster has thrown is on its way back.
    Return,
    /// The unit is brought into being by it, and makes the gesture itself.
    Summoned,
    /// The modifier is put on. The gesture ends with it.
    Gained,
    /// The modifier is gone.
    Lost,
}
wire_enum!(GestureMoment {
    0 => Windup,
    1 => BrokenOff,
    2 => Cast,
    3 => ChannelEnd,
    4 => Arrival,
    5 => Return,
    6 => Summoned,
    7 => Gained,
    8 => Lost,
});

/// A gesture that the code of an ability, an item or a modifier starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GestureBinding {
    pub cause: GestureCause,
    /// The ability, the item or the modifier, by its name in the game.
    pub name: String,
    pub moment: GestureMoment,
    /// Whether it is who put the modifier on that makes the gesture, and not who wears it.
    pub is_of_caster: bool,
    /// The activity of the model.
    pub activity: String,
}
wire!(GestureBinding {
    cause,
    name,
    moment,
    is_of_caster,
    activity
});

impl GestureBinding {
    /// By what the table of them is in order.
    #[must_use]
    pub fn order(&self) -> (GestureCause, &str, GestureMoment, &str) {
        (self.cause, &self.name, self.moment, &self.activity)
    }
}

//! Tooltip content is bound by the native widget to a displayed target.
//! The same XML arrow, frame, cascade, layout and input tree cover every type.
use crate::{
    Document, Error, Image, LocKey, PanelId, Ratio, SpecialValue, Stock, Target, Ui, UiText,
    UiTime,
    stock::{element, root, widget},
};

/// Hover-delay before a freshly hovered HUD tooltip starts its `.TooltipVisible` fade-in.
pub const TOOLTIP_HOVER_DELAY_MICROS: i32 = 150_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Edge {
    Left,
    #[default]
    Right,
    Above,
    Below,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub name: Option<LocKey>,
    pub level: Option<u16>,
    pub icon: Option<Image>,
    pub description: Option<LocKey>,
    pub lore: Option<LocKey>,
    pub cast_type: Option<LocKey>,
    pub target_type: Option<LocKey>,
    pub immunity: Option<LocKey>,
    pub dispel: Option<LocKey>,
    pub mana: Vec<u16>,
    pub cooldown: Vec<u16>,
    pub cost: Option<i32>,
    pub specials: Vec<SpecialValue>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TooltipBody {
    Ability(Details),
    Item(Details),
    Buff {
        name: LocKey,
        description: LocKey,
        seconds: Option<u16>,
    },
    Gold {
        reliable: i32,
        unreliable: i32,
        buyback_cost: i32,
        death_cost: i32,
        death_seconds: u16,
    },
    Glyph {
        charges: u16,
        cooldown_seconds: u16,
        use_cooldown_seconds: u16,
        base_cooldown_seconds: u16,
    },
    Scan {
        charges: u16,
        cooldown_seconds: u16,
        base_cooldown_seconds: u16,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tooltip {
    pub target: Target,
    pub side: Edge,
    pub body: TooltipBody,
}

impl TooltipBody {
    fn tag(&self) -> &'static str {
        match self {
            Self::Ability(_) | Self::Item(_) => "DOTATooltipAbility",
            Self::Gold { .. } => "DOTATooltipGold",
            Self::Buff { .. } => "DOTATooltipBuff",
            Self::Glyph { .. } => "DOTATooltipGlyph",
            Self::Scan { .. } => "DOTATooltipRadar",
        }
    }
}

pub(super) fn compose(stock: &mut Stock<'_>, doc: &mut Document) -> Result<(), Error> {
    let base = stock.load_path("panorama/layout/tooltips/tooltip_base.vxml_c")?;
    for kind in [
        "DOTATooltipAbility",
        "DOTATooltipBuff",
        "DOTATooltipGold",
        "DOTATooltipGlyph",
        "DOTATooltipRadar",
    ] {
        let mut inner = stock.layout(kind)?;
        let content = inner.root.take().ok_or(Error::NoRoot)?;
        let mut framed = base.clone();
        framed.styles.extend(inner.styles);
        let outer = root(&mut framed)?;
        outer.kind = kind.into();
        let contents = element(outer, "Contents")?;
        contents.classes = content.classes;
        contents.children = content.children;
        element(root(&mut doc.layout)?, "Tooltips")?
            .children
            .push(widget(kind, format!("{kind}Window")));
        doc.register(framed)?;
    }
    let mut details = stock.layout("DOTAAbilityDetails")?;
    element(root(&mut details)?, "AbilityDescriptionContainer")?
        .children
        .push(widget("Label", "DescriptionText".into()));
    doc.register(details)
}

pub(super) struct Tooltips {
    manager: PanelId,
    current: Option<Tooltip>,
}

impl Tooltips {
    pub fn new(ui: &mut Ui) -> Result<Self, Error> {
        let manager = ui.named("Tooltips")?;
        let children = ui
            .descendants(manager)?
            .iter()
            .filter(|p| p.parent == Some(manager))
            .map(|p| p.id)
            .collect::<Vec<_>>();
        for id in children {
            // Keep tooltip containers structurally mounted so CSS `.TooltipVisible`
            // opacity transitions (`tooltip_base.vcss_c`: 0.175s) run smoothly without
            // `set_visible(false)` wiping active tracks. Base `opacity: 0.0` ensures zero
            // drawn quads and zero layout visibility until `.TooltipVisible` activates.
            ui.set_visible(id, true)?;
            ui.pointer_active(id, false)?;
            ui.toggle(id, "TooltipVisible", false)?;
        }
        Ok(Self {
            manager,
            current: None,
        })
    }

    pub fn bind(
        &mut self,
        ui: &mut Ui,
        at: UiTime,
        raw_data: Option<&Tooltip>,
    ) -> Result<(), Error> {
        let valid_target = |tip: &Tooltip| {
            ui.panel(tip.target.panel)
                .is_ok_and(|p| p.action == tip.target.action)
        };
        let stale_rebind = raw_data.is_some_and(|tip| !valid_target(tip))
            || self.current.as_ref().is_some_and(|tip| !valid_target(tip));
        let data = raw_data.filter(|tip| valid_target(tip));

        if self.current.as_ref() == data {
            if self.current.is_none()
                && let Some((window, _, _, _)) = ui.tooltip_anchor
                && !ui.panel_moving(window)
                && ui
                    .panel(window)
                    .is_ok_and(|p| p.style.opacity == Ratio::ZERO)
            {
                ui.tooltip_anchor = None;
            }
            return Ok(());
        }

        let Some(tip) = data else {
            self.current = None;
            if let Some((window, _, _, _)) = ui.tooltip_anchor {
                ui.toggle(window, "TooltipVisible", false)?;
                if stale_rebind {
                    ui.cancel_motion(window)?;
                    ui.tooltip_anchor = None;
                } else {
                    let leave_at = ui.hover_since().unwrap_or(at).min(at);
                    ui.set_transition_origin(window, leave_at, 0)?;
                }
            }
            return Ok(());
        };

        let id = ui.resolve(self.manager, &format!("{}Window", tip.body.tag()))?;
        let was_visible = ui
            .tooltip_anchor
            .is_some_and(|(w, _, _, _)| ui.panel(w).is_ok_and(|p| p.style.opacity > Ratio::ZERO));
        if let Some((prev_window, _, _, _)) = ui.tooltip_anchor
            && prev_window != id
        {
            ui.toggle(prev_window, "TooltipVisible", false)?;
            ui.cancel_motion(prev_window)?;
        }
        ui.set_visible(id, true)?;
        let hover_start = ui.hover_since().unwrap_or(at).min(at);
        let delay = if was_visible {
            0
        } else {
            TOOLTIP_HOVER_DELAY_MICROS
        };
        ui.toggle(id, "TooltipVisible", true)?;
        ui.set_transition_origin(id, hover_start, delay)?;
        for (name, edge) in [
            ("LeftArrowVisible", Edge::Right),
            ("RightArrowVisible", Edge::Left),
            ("BottomArrowVisible", Edge::Above),
            ("TopArrowVisible", Edge::Below),
        ] {
            ui.toggle(id, name, tip.side == edge)?;
        }
        match &tip.body {
            TooltipBody::Ability(info) | TooltipBody::Item(info) => {
                Self::details(ui, id, info, matches!(tip.body, TooltipBody::Item(_)))?
            }
            TooltipBody::Buff {
                name,
                description,
                seconds,
            } => {
                ui.set_token(ui.resolve(id, "BuffName")?, Some(name.clone()))?;
                ui.set_token(
                    ui.resolve(id, "BuffDescription")?,
                    Some(description.clone()),
                )?;
                ui.native_text(
                    ui.resolve(id, "BuffDuration")?,
                    seconds.map(|n| UiText::Clock(i32::from(n))),
                )?;
            }
            TooltipBody::Gold {
                reliable,
                unreliable,
                buyback_cost,
                death_cost,
                death_seconds,
            } => {
                for (key, value) in [
                    ("reliable_gold", reliable),
                    ("unreliable_gold", unreliable),
                    ("buyback_cost", buyback_cost),
                    ("death_cost", death_cost),
                ] {
                    ui.number(id, key, *value)?;
                }
                ui.string(id, "death_time", UiText::Clock(i32::from(*death_seconds)))?;
                let total = reliable.saturating_add(*unreliable);
                let deficit = buyback_cost.saturating_sub(total);
                let surplus = total.saturating_sub(*buyback_cost);
                set_optional_var(ui.number(id, "buyback_gold_needed", deficit.max(0)))?;
                set_optional_var(ui.number(id, "buyback_gold_surplus", surplus.max(0)))?;
                set_optional_class(ui.toggle(id, "ShowDeathCost", *death_cost > 0))?;
                set_optional_class(ui.toggle(id, "ShowDeathTime", *death_seconds > 0))?;
                set_optional_class(ui.toggle(id, "ShowBuybackCost", *buyback_cost > 0))?;
                set_optional_class(ui.toggle(id, "CooldownReady", true))?;
                set_optional_class(ui.toggle(id, "BuybackGoldRequired", total < *buyback_cost))?;
            }
            TooltipBody::Glyph {
                charges,
                cooldown_seconds,
                use_cooldown_seconds,
                base_cooldown_seconds,
            } => {
                ui.number(id, "charges_available", i32::from(*charges))?;
                ui.string(
                    id,
                    "cooldown_time",
                    UiText::Clock(i32::from(*cooldown_seconds)),
                )?;
                set_optional_var(ui.string(
                    id,
                    "glyph_hotkey",
                    UiText::Player(crate::PlayerText::default()),
                ))?;
                set_optional_var(ui.number(
                    id,
                    "glyph_use_cooldown",
                    i32::from(*use_cooldown_seconds),
                ))?;
                let glyph_base = if base_cooldown_seconds.is_multiple_of(60) {
                    UiText::Number(i32::from(*base_cooldown_seconds / 60))
                } else {
                    UiText::Fixed {
                        millis: i32::from(*base_cooldown_seconds) * 1000 / 60,
                        precision: 1,
                    }
                };
                set_optional_var(ui.string(id, "glyph_base_cooldown", glyph_base))?;
                set_optional_class(ui.toggle(id, "CooldownReady", *cooldown_seconds == 0))?;
            }
            TooltipBody::Scan {
                charges,
                cooldown_seconds,
                base_cooldown_seconds,
            } => {
                ui.number(id, "charges_available", i32::from(*charges))?;
                ui.string(
                    id,
                    "cooldown_time",
                    UiText::Clock(i32::from(*cooldown_seconds)),
                )?;
                set_optional_var(ui.string(
                    id,
                    "scan_hotkey",
                    UiText::Player(crate::PlayerText::default()),
                ))?;
                set_optional_var(ui.string(
                    id,
                    "scan_base_cooldown",
                    UiText::Clock(i32::from(*base_cooldown_seconds)),
                ))?;
            }
        }
        let arrow = ui.resolve(
            id,
            match tip.side {
                Edge::Right => "LeftArrow",
                Edge::Left => "RightArrow",
                Edge::Below => "TopArrow",
                Edge::Above => "BottomArrow",
            },
        )?;
        ui.tooltip_anchor = Some((id, tip.target.panel, arrow, tip.side));
        ui.invalidate(id.index(), false);
        self.current = Some(tip.clone());
        Ok(())
    }

    fn details(ui: &mut Ui, window: PanelId, d: &Details, item: bool) -> Result<(), Error> {
        let id = ui.resolve(window, "AbilityDetails")?;
        ui.set_visible(ui.resolve(window, "AbilityDetailsV2")?, false)?;
        ui.toggle(window, "IsItem", item)?;
        ui.toggle(id, "Item", item)?;
        if let Ok(class) = ui.class("IsAbility") {
            ui.set_class(id, &class, !item)?;
        }
        ui.toggle(id, "HideLore", d.lore.is_none())?;
        let name = d
            .name
            .as_ref()
            .ok_or(Error::InvalidBinding("missing tooltip title"))?;
        ui.string(id, "name", UiText::Token(name.clone()))?;
        let level = ui.resolve(id, "AbilityLevel")?;
        ui.set_visible(level, d.level.is_some())?;
        if let Some(n) = d.level {
            ui.string(level, "level", UiText::Number(i32::from(n)))?;
        }
        ui.set_specials(id, d.level, d.specials.clone())?;
        ui.bind_image(ui.resolve(id, "ItemImage")?, d.icon.clone())?;
        let text = ui.resolve(id, "DescriptionText")?;
        ui.set_token(text, d.description.clone())?;
        ui.set_visible(text, d.description.is_some())?;
        for (key, field, token) in [
            ("AbilityCastType", "casttype", &d.cast_type),
            ("AbilityTargetType", "targettype", &d.target_type),
            ("AbilitySpellImmunityType", "spellimmunity", &d.immunity),
            ("AbilityDispelType", "dispeltype", &d.dispel),
            ("AbilityLore", "lore", &d.lore),
        ] {
            let panel = ui.resolve(id, key)?;
            ui.set_visible(panel, token.is_some())?;
            ui.optional(panel, field, token.clone().map(UiText::Token))?;
        }
        for (label, field, values) in [
            ("AbilityManaCost", "manacost", &d.mana),
            ("AbilityCooldown", "cooldown", &d.cooldown),
        ] {
            let panel = ui.resolve(id, label)?;
            ui.set_visible(panel, !values.is_empty())?;
            if !values.is_empty() {
                ui.string(panel, field, UiText::Levels(values.clone().into()))?;
            }
        }
        ui.optional(id, "buy_cost", d.cost.map(UiText::Number))?;
        Ok(())
    }
}

fn set_optional_var(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::MissingVariable(_)) => Ok(()),
        Err(err) => Err(err),
    }
}

fn set_optional_class(result: Result<(), Error>) -> Result<(), Error> {
    match result {
        Ok(()) | Err(Error::UnknownClass(_)) => Ok(()),
        Err(err) => Err(err),
    }
}

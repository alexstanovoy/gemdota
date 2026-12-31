use crate::{
    ActionId, Document, Error, LocKey, PanelId, PlayerText, Stock, Ui, UiText,
    stock::{element, root, widget},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channel {
    #[default]
    Allies,
    All,
    Spectator,
}

/// What a player did that the game tells in the chat by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Deed {
    BoughtBack,
    Paused,
}

impl Deed {
    const fn line(self) -> &'static str {
        match self {
            Self::BoughtBack => "DOTA_Chat_BuyBack",
            Self::Paused => "DOTA_Chat_Paused",
        }
    }
}

impl Channel {
    fn token(self, ui: &Ui) -> Result<LocKey, Error> {
        ui.token(match self {
            Self::Allies => "DOTA_ChatTarget_GameAllies",
            Self::All => "DOTA_ChatTarget_GameAll",
            Self::Spectator => "DOTA_ChatTarget_GameSpectator",
        })
    }
}

/// The place of the player in a line of the game.
const DOER: &str = "%s1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub channel: Channel,
    pub sender: PlayerText,
    pub body: PlayerText,
    pub expired: bool,
    /// What the sender did, instead of a message, with the place of the sender among the ten.
    pub deed: Option<(Deed, Option<usize>)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChatView<'a> {
    pub active: bool,
    pub target: Channel,
    pub draft: Option<PlayerText>,
    pub submit: Option<ActionId>,
    /// Disclosed window in presentation order, oldest first.
    pub messages: &'a [Message],
}

pub(super) fn compose(
    stock: &mut Stock<'_>,
    doc: &mut Document,
    capacity: usize,
) -> Result<(), Error> {
    if capacity > heatel::panorama::MAX_PANELS {
        return Err(Error::Limit("chat history capacity"));
    }
    let mut chat = stock.layout("DOTAChat")?;
    let lines = element(root(&mut chat)?, "ChatLinesPanel")?;
    for n in 0..capacity {
        let mut line = widget("Label", format!("ChatLine{n}"));
        line.classes.push("ChatLine".into());
        lines.children.push(line);
    }
    doc.register(chat)
}

pub(super) struct Chat {
    host: PanelId,
    input: PanelId,
    prompt: PanelId,
    target: Option<Channel>,
    limit: usize,
    rows: Vec<(PanelId, Option<Message>)>,
}

impl Chat {
    pub fn new(ui: &mut Ui, capacity: usize) -> Result<Self, Error> {
        let host = ui.named("HudChat")?;
        let input = ui.resolve(host, "ChatInput")?;
        let limit = ui
            .panel(input)?
            .attr("maxchars")
            .and_then(|s| s.parse().ok())
            .ok_or(Error::InvalidBinding("missing chat character limit"))?;
        let prompt = ui.resolve(host, "ChatTargetLabel")?;
        ui.set_token(prompt, Some(ui.token("DOTA_ChatTarget_Prompt_Default")?))?;
        let mut rows = Vec::with_capacity(capacity);
        for n in 0..capacity {
            let id = ui.resolve(host, &format!("ChatLine{n}"))?;
            ui.set_visible(id, false)?;
            rows.push((id, None));
        }
        Ok(Self {
            host,
            input,
            prompt,
            target: None,
            limit,
            rows,
        })
    }
    pub fn capacity(&self) -> usize {
        self.rows.len()
    }
    pub fn max_chars(&self) -> usize {
        self.limit
    }
    pub fn validate(&self, view: &ChatView<'_>) -> Result<(), Error> {
        if view.messages.len() > self.rows.len() {
            return Err(Error::Limit("chat window"));
        }
        Ok(())
    }
    pub fn bind(&mut self, ui: &mut Ui, view: &ChatView<'_>) -> Result<(), Error> {
        ui.pointer_active(self.host, view.active)?;
        ui.toggle(self.host, "Active", view.active)?;
        if self.target != Some(view.target) {
            ui.string(self.prompt, "target", UiText::Token(view.target.token(ui)?))?;
            self.target = Some(view.target);
        }
        let draft = match &view.draft {
            Some(text) if text.as_str().chars().count() > self.limit => {
                let truncated: String = text.as_str().chars().take(self.limit).collect();
                Some(UiText::Player(PlayerText::new(&truncated)?))
            }
            Some(text) => Some(UiText::Player(text.clone())),
            None => None,
        };
        ui.native_text(self.input, draft)?;
        ui.bind_action(self.input, view.submit.filter(|_| view.active))?;
        for ((id, old), message) in self.rows.iter_mut().zip(
            view.messages
                .iter()
                .map(Some)
                .chain(std::iter::repeat(None)),
        ) {
            if old.as_ref() == message {
                if message.is_none() {
                    break;
                }
                continue;
            }
            ui.set_visible(*id, message.is_some())?;
            if let Some(message) = message {
                let fresh = old.as_ref().is_none_or(|prev| {
                    (&prev.sender, &prev.body, prev.deed)
                        != (&message.sender, &message.body, message.deed)
                });
                Self::write(ui, *id, message)?;
                ui.toggle(*id, "Expired", message.expired)?;
                if fresh {
                    ui.restart_animation(*id)?;
                }
            } else {
                ui.set_token(*id, None)?;
                for key in ["message", "persona"] {
                    ui.optional(*id, key, None)?;
                }
            }
            *old = message.cloned();
        }
        Ok(())
    }

    fn write(ui: &mut Ui, line: PanelId, message: &Message) -> Result<(), Error> {
        if let Some((deed, seat)) = message.deed {
            let token = ui.token(deed.line())?;
            let locale = ui.locale.clone();
            let seat = seat.map(|seat| format!(" PlayerSlot{seat}"));
            let doer = format!(
                r#"<span class="PlayerColor{}">{{s:persona}}</span>"#,
                seat.unwrap_or_default()
            );
            let told = locale.get(&token).unwrap_or_default().replace(DOER, &doer);
            ui.set_rich_html(line, Some(&told))?;
        } else {
            ui.set_token(line, Some(ui.token("DOTA_ChatMessage_Default")?))?;
            ui.string(line, "target", UiText::Token(message.channel.token(ui)?))?;
            for key in ["event_crest", "battle_cup_icon", "new_player_icon"] {
                ui.string(line, key, UiText::Player(PlayerText::default()))?;
            }
            ui.string(line, "message", UiText::Player(message.body.clone()))?;
        }
        ui.string(line, "persona", UiText::Player(message.sender.clone()))
    }
}

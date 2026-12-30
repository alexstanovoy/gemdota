//! Centered match ready-check modal built from stock `PopupManager` + `PopupLobbyPassword`
//! layouts and stylesheets so match offers appear over BOTH the Dashboard and live Hero Demo.
use super::{
    Controls,
    dashboard::{attr, text_panel},
    lobby::{by_class, include},
    remove,
};
use crate::{
    Document, Error, PanelId, Stock, Target, Ui, UiTime, Viewport, Work,
    stock::{element, root},
};
use heatel::panorama::Panel as Xml;

/// Open match ready-check offer displayed in the centered stock popup modal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MatchOffer {
    pub accepted: u8,
    pub of: u8,
    pub remaining_seconds: u32,
    pub answered: bool,
}

/// Pointer activation produced by [`ReadyCheck`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadyCheckAction {
    Accept,
    Decline,
}

/// Standalone modal overlay presenting match ready-check status and Accept/Decline buttons.
pub struct ReadyCheck {
    pub ui: Ui,
    controls: Controls<ReadyCheckAction>,
    status: PanelId,
    accept_btn: PanelId,
    decline_btn: PanelId,
    bound: Option<MatchOffer>,
}

fn set_text(node: &mut Xml, token: &str) {
    node.attributes.retain(|attribute| attribute.name != "text");
    node.attributes.push(attr("text", token));
}

fn only_label(node: &mut Xml) -> Result<&mut Xml, Error> {
    node.children
        .iter_mut()
        .find(|child| child.kind == "Label")
        .ok_or(Error::NoRoot)
}

impl ReadyCheck {
    /// Mount the centered match ready-check modal from stock `PopupLobbyPassword` + `PopupManager`.
    pub fn mount(mut stock: Stock<'_>) -> Result<Self, Error> {
        let mut layout = stock.layout("PopupLobbyPassword")?;
        let tree = root(&mut layout)?;
        tree.classes.retain(|name| name != "Hidden");
        remove(tree, &["PasswordTextEntry", "HidePasswordToggle"]);
        set_text(by_class(tree, "DialogTitle")?, "#DotaOSS_Offer_Title");

        let accept = element(tree, "OKButton")?;
        accept.id = Some("AcceptMatchButton".into());
        set_text(only_label(accept)?, "#DotaOSS_Offer_Accept");

        let decline = element(tree, "CancelButton")?;
        decline.id = Some("DeclineMatchButton".into());
        set_text(only_label(decline)?, "#DotaOSS_Offer_Decline");

        let status_panel = text_panel(
            "Label",
            Some("MatchOfferStatus"),
            &[],
            Some("#DotaOSS_Offer_Ready"),
        );
        let flow = &mut by_class(tree, "TopBottomFlow")?.children;
        let insert_at = flow
            .iter()
            .position(|child| child.classes.iter().any(|c| c == "ButtonFooter"))
            .unwrap_or(flow.len());
        flow.insert(insert_at, status_panel);

        let doc = if stock.has_asset("panorama/styles/popups/popup_manager.vcss_c") {
            let mut host_styles = vec![include("popups/popup_manager.css")];
            host_styles.append(&mut layout.styles);
            let host = heatel::panorama::Layout {
                styles: host_styles,
                scripts: Vec::new(),
                snippets: Vec::new(),
                root: Some(Xml {
                    kind: "PopupManager".into(),
                    id: Some("ReadyCheckPopupHost".into()),
                    children: vec![
                        Xml {
                            kind: "Panel".into(),
                            id: Some("DimBackground".into()),
                            ..Xml::default()
                        },
                        Xml {
                            kind: "PopupLobbyPassword".into(),
                            id: Some("ReadyCheckDialog".into()),
                            ..Xml::default()
                        },
                    ],
                    ..Xml::default()
                }),
            };
            let mut doc = Document::from(host);
            doc.register(layout)?;
            doc
        } else {
            tree.id = Some("ReadyCheckDialog".into());
            Document::from(layout)
        };

        let mut ui = stock.mount(doc)?;
        let status = ui.named("MatchOfferStatus")?;
        let accept_btn = ui.named("AcceptMatchButton")?;
        let decline_btn = ui.named("DeclineMatchButton")?;
        let mut controls = Controls::new();
        controls.bind(&mut ui, accept_btn, ReadyCheckAction::Accept, 0)?;
        controls.bind(&mut ui, decline_btn, ReadyCheckAction::Decline, 0)?;
        ui.number(status, "accepted", 0)?;
        ui.number(status, "of", 0)?;
        ui.number(status, "seconds", 0)?;
        ui.flush();
        Ok(Self {
            ui,
            controls,
            status,
            accept_btn,
            decline_btn,
            bound: None,
        })
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.ui.resize(viewport);
    }

    #[must_use]
    pub fn action(&self, target: Target) -> Option<ReadyCheckAction> {
        self.controls.resolve(&self.ui, target)
    }

    pub fn bind(&mut self, at: UiTime, offer: MatchOffer) -> Result<Work, Error> {
        if at < self.ui.time() {
            return Err(Error::TimeRegression);
        }
        if self.bound != Some(offer) {
            self.ui
                .number(self.status, "accepted", i32::from(offer.accepted))?;
            self.ui.number(self.status, "of", i32::from(offer.of))?;
            self.ui.number(
                self.status,
                "seconds",
                i32::try_from(offer.remaining_seconds).unwrap_or(i32::MAX),
            )?;
            self.ui.set_enabled(self.accept_btn, !offer.answered)?;
            self.ui.set_enabled(self.decline_btn, !offer.answered)?;
            self.bound = Some(offer);
        }
        self.ui.present(at)
    }
}

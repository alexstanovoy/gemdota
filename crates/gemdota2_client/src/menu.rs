//! Menu and hero-selection UI stage (Phase B3 Dashboard/Settings + SelectionScreen).
use crate::{
    ClientError,
    hud::{OffscreenAvailability, UiSurface},
};
use gemdota2_draw::{OverlayFrame, ResidencyKey, overlay::Publication};
use gemdota2_engine::api::{
    Gesture, Input, Instant, LobbyView, PaintRegion, SelectionAction, SelectionScreen,
};
use gemdota2_ui::{Pointer, PointerEvent, Viewport};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct MenuStage {
    selection: Option<(SelectionScreen, UiSurface)>,
}

impl MenuStage {
    #[must_use]
    pub fn has_selection(&self) -> bool {
        self.selection.is_some()
    }

    pub fn mount_selection(
        &mut self,
        screen: SelectionScreen,
        regions: BTreeMap<String, PaintRegion>,
    ) -> Result<(), ClientError> {
        let surface = UiSurface::new(screen.ui(), Vec::new(), regions).map_err(ClientError::Ui)?;
        self.selection = Some((screen, surface));
        Ok(())
    }

    pub fn resize(&mut self, viewport: Viewport) {
        if let Some((screen, _)) = &mut self.selection {
            screen.resize(viewport);
        }
    }

    pub fn invalidate(&mut self) -> Result<(), ClientError> {
        if let Some((screen, surface)) = &mut self.selection {
            surface.invalidate(screen.ui()).map_err(ClientError::Ui)?;
        }
        Ok(())
    }

    #[must_use]
    pub fn publication(&self) -> Option<&Publication> {
        self.selection.as_ref().map(|(_, s)| &s.publication)
    }

    pub fn pointer(
        &mut self,
        at: Instant,
        lobby: LobbyView<'_>,
        source: Pointer,
        gesture: Gesture,
        cursor: [u32; 2],
    ) -> Result<Option<Input>, ClientError> {
        let Some((screen, _)) = self.selection.as_mut() else {
            return Ok(None);
        };
        let pt = screen
            .ui()
            .viewport()
            .point(cursor[0] as i32, cursor[1] as i32);
        let event = match gesture {
            Gesture::Down => PointerEvent::Down(pt),
            Gesture::Up => PointerEvent::Up(pt),
            Gesture::Move | Gesture::Context(_) => PointerEvent::Move(pt),
        };
        match screen
            .pointer(at, lobby, source, event)
            .map_err(|e| ClientError::Ui(format!("selection pointer: {e:?}")))?
        {
            Some(SelectionAction::Submit(input)) => Ok(Some(input)),
            _ => Ok(None),
        }
    }

    pub fn bind_and_refresh(
        &mut self,
        at: Instant,
        lobby: LobbyView<'_>,
        page_keys: &[ResidencyKey],
    ) -> Result<Option<OverlayFrame>, ClientError> {
        let Some((screen, surface)) = &mut self.selection else {
            return Ok(None);
        };
        screen
            .bind(at, lobby)
            .map_err(|e| ClientError::Ui(format!("selection bind: {e:?}")))?;
        let detected = surface
            .refresh_with_offscreen(
                screen.ui(),
                OffscreenAvailability {
                    blur: true,
                    scene_panel: false,
                    particle_scene: false,
                },
            )
            .map_err(ClientError::Ui)?;
        let mut overlay = surface.overlay_frame(page_keys);
        overlay.offscreen.blur = detected.blur;
        Ok(Some(overlay))
    }
}

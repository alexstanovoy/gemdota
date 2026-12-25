//! Standalone boot-time shader precompilation loading screen mounted directly from `Screen::Boot`
//! assets (`dotastyles.vcss_c` + stock `pre_loading_screen.vcss_c` background/vignette), so cold
//! Menu boot, `?mode=demo`/`practice`, and Native/Web Replay deep links all share one in-canvas
//! progress screen without depending on `DOTADashboard`.
use crate::{Document, Error, PanelId, Ratio, Stock, Ui, Viewport, menu::markup::parse_layout_xml};

const BOOT_LOADING_XML: &str = include_str!("../../assets/menu/boot_loading.xml");
const BOOT_LOADING_CSS: &str = include_str!("../../assets/menu/boot_loading.css");

fn embedded_css(path: &str) -> Option<&'static str> {
    match path {
        "panorama/styles/gemdota/boot_loading.vcss_c" => Some(BOOT_LOADING_CSS),
        _ => None,
    }
}

pub struct BootLoading {
    ui: Ui,
    progress_bar: PanelId,
    title: PanelId,
    progress_label: PanelId,
    last_progress: Option<Progress>,
}

/// How many are ready of all that a screen waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    Shaders(u32, u32),
    /// The files of a match that nothing else is shown before.
    Files(u32, u32),
}

impl BootLoading {
    pub fn mount(stock: Stock<'_>) -> Result<Self, Error> {
        let layout = parse_layout_xml(BOOT_LOADING_XML)?;
        let doc = Document::from(layout);
        let ui = stock.mount_with_styles(doc, embedded_css)?;
        let progress_bar = ui.named("BootShaderProgressBar")?;
        let progress_label = ui.named("BootShaderProgressLabel")?;
        let title = ui.named("BootLoadingTitle")?;
        Ok(Self {
            ui,
            progress_bar,
            title,
            progress_label,
            last_progress: None,
        })
    }

    pub fn ui(&self) -> &Ui {
        &self.ui
    }

    pub fn ui_mut(&mut self) -> &mut Ui {
        &mut self.ui
    }

    pub fn resize(&mut self, viewport: Viewport) {
        self.ui.resize(viewport);
    }

    /// Whether anything on the screen changed.
    pub fn sync(&mut self, next: Progress) -> Result<bool, Error> {
        if self.last_progress == Some(next) {
            return Ok(false);
        }
        // The layout has the words for shaders.
        let (words, ready, total) = match next {
            Progress::Shaders(ready, total) => ([None; 2], ready, total),
            Progress::Files(ready, total) => {
                let words = ["DotaOSS_Boot_MatchTitle", "DotaOSS_Boot_LoadingFiles"];
                (words.map(Some), ready, total)
            }
        };
        for (label, words) in [self.title, self.progress_label].into_iter().zip(words) {
            let words = words.map(|words| self.ui.token(words)).transpose()?;
            self.ui.set_token(label, words)?;
        }
        let ratio_raw = if total == 0 {
            1 << 16
        } else {
            ((i64::from(ready.min(total)) << 16) / i64::from(total)).clamp(0, 1 << 16)
        };
        self.ui
            .set_progress(self.progress_bar, Some(Ratio::from_raw(ratio_raw as i32)))?;
        let label = self.progress_label;
        self.ui.number(label, "ready", ready as i32)?;
        self.ui.number(label, "total", total as i32)?;
        self.last_progress = Some(next);
        Ok(true)
    }
}

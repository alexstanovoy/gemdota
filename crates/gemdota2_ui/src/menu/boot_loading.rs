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
    progress_label: PanelId,
    last_progress: Option<(u32, u32)>,
}

impl BootLoading {
    pub fn mount(stock: Stock<'_>) -> Result<Self, Error> {
        let layout = parse_layout_xml(BOOT_LOADING_XML)?;
        let doc = Document::from(layout);
        let ui = stock.mount_with_styles(doc, embedded_css)?;
        let progress_bar = ui.named("BootShaderProgressBar")?;
        let progress_label = ui.named("BootShaderProgressLabel")?;
        Ok(Self {
            ui,
            progress_bar,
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

    pub fn sync(&mut self, compiled: u32, total: u32) -> Result<(), Error> {
        let next = (compiled, total);
        if self.last_progress == Some(next) {
            return Ok(());
        }
        let ratio_raw = if total == 0 {
            1 << 16
        } else {
            ((i64::from(compiled.min(total)) << 16) / i64::from(total)).clamp(0, 1 << 16)
        };
        self.ui
            .set_progress(self.progress_bar, Some(Ratio::from_raw(ratio_raw as i32)))?;
        self.ui
            .number(self.progress_label, "compiled", compiled as i32)?;
        self.ui.number(self.progress_label, "total", total as i32)?;
        self.last_progress = Some(next);
        Ok(())
    }
}

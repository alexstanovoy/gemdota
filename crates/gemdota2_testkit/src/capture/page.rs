//! The page as a player has it: the real `index.html` in a browser, under a real mouse and keyboard.
use super::{
    CaptureError,
    cdp::CdpClient,
    chromium::Browser,
    wait_until,
    web::{EndUserFaultMode, EndUserServer, resolve_web_pkg},
};
use serde_json::{Value, json};
use std::path::Path;

/// Leaves the client where the page can be asked about it, and copies a frame of the canvas for who
/// waits for `__picture`. A browser without a screen shows a WebGPU canvas to nobody else.
const WITNESS: &str = r#"import('./pkg/gemdota2_web.js').then(({ WebClient }) => {
    const wrap = (owner, name, then) => {
        const original = owner.prototype[name];
        owner.prototype[name] = function(...given) {
            const result = original.apply(this, given);
            then(this, result, original);
            return result;
        };
    };
    let device = null, texture = null;
    wrap(WebClient, 'present', client => { window.__client = client; });
    wrap(GPUDevice, 'createCommandEncoder', used => { device = used; });
    wrap(GPUCanvasContext, 'getCurrentTexture', (_, current) => { texture = current; });
    wrap(GPUQueue, 'submit', (queue, _, submit) => {
        const [shown, wanted] = [texture, window.__picture];
        texture = null;
        if (!shown || !wanted) return;
        window.__picture = null;
        const { width, height, format } = shown;
        const bytesPerRow = Math.ceil(width * 4 / 256) * 256;
        const usage = GPUBufferUsage.COPY_DST | GPUBufferUsage.MAP_READ;
        const buffer = device.createBuffer({ size: bytesPerRow * height, usage });
        const encoder = device.createCommandEncoder();
        encoder.copyTextureToBuffer({ texture: shown }, { buffer, bytesPerRow }, [width, height]);
        submit.call(queue, [encoder.finish()]);
        buffer.mapAsync(GPUMapMode.READ).then(() => {
            const rows = new Uint8Array(buffer.getMappedRange());
            const pixels = new ImageData(width, height);
            const isBlueFirst = format.startsWith('bgra');
            for (let y = 0; y < height; y++) {
                for (let x = 0; x < width; x++) {
                    const [from, to] = [y * bytesPerRow + x * 4, (y * width + x) * 4];
                    pixels.data[to] = rows[from + (isBlueFirst ? 2 : 0)];
                    pixels.data[to + 1] = rows[from + 1];
                    pixels.data[to + 2] = rows[from + (isBlueFirst ? 0 : 2)];
                    pixels.data[to + 3] = 255;
                }
            }
            buffer.destroy();
            const sheet = new OffscreenCanvas(width, height);
            sheet.getContext('2d').putImageData(pixels, 0, 0);
            return sheet.convertToBlob({ type: 'image/png' });
        }).then(file => {
            const reader = new FileReader();
            reader.onload = () => wanted(reader.result.split(',')[1]);
            reader.readAsDataURL(file);
        });
    });
    return true;
})"#;

/// Whether the page draws a screen that a player can use.
const IS_READY: &str = "document.body?.dataset.screenReady === '1' \
     && !document.getElementById('notice').classList.contains('visible') \
     && window.__gemdotaCanvasSpy?.pumpTicks >= 10 || null";

pub struct PlayedPage {
    page: CdpClient,
    // Fields drop in this order: the browser ends before the server that it asks.
    browser: Browser,
    _server: EndUserServer,
}

impl PlayedPage {
    /// Open the page with this query and wait for its first screen.
    pub fn open(
        pack_dir: &Path,
        query: &str,
        [width, height]: [u32; 2],
    ) -> Result<Self, CaptureError> {
        let pkg_dir = resolve_web_pkg()?;
        let mode = EndUserFaultMode::IndexHtmlCanvas;
        let server = EndUserServer::spawn(pack_dir, &pkg_dir, "", &[], mode)?;
        let address = format!("127.0.0.1:{}/index.html", server.port());
        let url = format!("http://{address}?pack=/pack{query}");
        let window = format!("--window-size={width},{height}");
        let flags = [
            "--remote-debugging-port=0",
            "--remote-allow-origins=*",
            &window,
        ];
        let browser = Browser::open(&url, &flags)?;
        let page = CdpClient::connect_page(browser.profile(), &address)?;
        let mut played = Self {
            page,
            browser,
            _server: server,
        };
        played.set_display([width, height], 1.0)?;
        played.wait_for(IS_READY)?;
        played.watch()?;
        Ok(played)
    }

    fn watch(&mut self) -> Result<(), CaptureError> {
        self.page.eval_async_json(WITNESS)?;
        self.wait_for("Boolean(window.__client)").map(drop)
    }

    /// Load the page anew, as a player does, and wait for its first screen.
    pub fn reload(&mut self) -> Result<(), CaptureError> {
        self.eval("window.__isLeft = true")?;
        self.page.call("Page.reload", json!({}))?;
        let is_new = format!("!window.__isLeft && ({IS_READY}) || null");
        let page = &mut self.page;
        // Nobody answers for a page that is on its way out.
        let found = wait_until(|| {
            let shown = page.eval_json(&is_new).unwrap_or_default();
            Ok((shown == true).then_some(()))
        })?;
        found.ok_or_else(|| CaptureError::Web("the page never came back".into()))?;
        self.watch()
    }

    /// Show the page on a display of so many pixels of a page, each of which has `density` of its own.
    pub fn set_display(
        &mut self,
        [width, height]: [u32; 2],
        density: f64,
    ) -> Result<(), CaptureError> {
        self.page.call(
            "Emulation.setDeviceMetricsOverride",
            json!({
                "width": width,
                "height": height,
                "deviceScaleFactor": density,
                "mobile": false,
            }),
        )?;
        Ok(())
    }

    /// What this expression is once it is something.
    pub fn wait_for(&mut self, expression: &str) -> Result<Value, CaptureError> {
        let page = &mut self.page;
        let found = wait_until(|| {
            let value = page.eval_json(expression)?;
            Ok((!value.is_null() && value != false).then_some(value))
        })?;
        if let Some(found) = found {
            return Ok(found);
        }
        let notes = "[...document.querySelectorAll('[role]')].map(note => note.textContent).join()";
        let shown = self.eval(notes)?;
        Err(CaptureError::Web(format!(
            "{expression} never came, the page says {shown}\n{}",
            self.browser.said()
        )))
    }

    pub fn eval(&mut self, expression: &str) -> Result<Value, CaptureError> {
        self.page.eval_json(expression)
    }

    /// Let the page draw so many frames.
    pub fn frames(&mut self, count: u32) -> Result<(), CaptureError> {
        let ticks = "window.__gemdotaCanvasSpy.pumpTicks";
        let now = self.eval(ticks)?.as_u64().unwrap_or(0);
        let due = now + u64::from(count);
        self.wait_for(&format!("{ticks} >= {due}")).map(drop)
    }

    /// Put the pointer over a pixel and let the page answer.
    pub fn point(&mut self, [x, y]: [u32; 2]) -> Result<(), CaptureError> {
        let [x, y] = [x, y].map(f64::from);
        self.page.dispatch_mouse("mouseMoved", x, y, "none", 0, 0)?;
        self.frames(3)
    }

    pub fn click(&mut self, pixel: [u32; 2]) -> Result<(), CaptureError> {
        self.press("left", 1, pixel)
    }

    /// The other button of the mouse, which orders in a match.
    pub fn right_click(&mut self, pixel: [u32; 2]) -> Result<(), CaptureError> {
        self.press("right", 2, pixel)
    }

    fn press(&mut self, button: &str, held: i32, pixel: [u32; 2]) -> Result<(), CaptureError> {
        self.point(pixel)?;
        let [x, y] = pixel.map(f64::from);
        for (kind, buttons) in [("mousePressed", held), ("mouseReleased", 0)] {
            self.page.dispatch_mouse(kind, x, y, button, buttons, 1)?;
            self.frames(2)?;
        }
        Ok(())
    }

    /// Hold what is under one pixel with the button of the mouse, and let go of it over another.
    pub fn drag(&mut self, from: [u32; 2], to: [u32; 2]) -> Result<(), CaptureError> {
        self.point(from)?;
        let steps = [
            ("mousePressed", from, 1),
            ("mouseMoved", to, 1),
            ("mouseReleased", to, 0),
        ];
        for (kind, pixel, buttons) in steps {
            let [x, y] = pixel.map(f64::from);
            self.page.dispatch_mouse(kind, x, y, "left", buttons, 1)?;
            self.frames(2)?;
        }
        Ok(())
    }

    /// Press and let go of a key by its `code`, such as `KeyA`, that writes this text.
    pub fn key(&mut self, code: &str, text: &str) -> Result<(), CaptureError> {
        for kind in ["keyDown", "keyUp"] {
            self.page.dispatch_key(kind, code, text, 0, 0)?;
        }
        self.frames(3)
    }

    /// Choose a file where the page asks for one.
    pub fn choose_file(&mut self, input: &str, file: &Path) -> Result<(), CaptureError> {
        let expression = format!("document.getElementById({input:?})");
        let found = self
            .page
            .call("Runtime.evaluate", json!({ "expression": expression }))?;
        let input = &found["result"]["objectId"];
        self.page.call(
            "DOM.setFileInputFiles",
            json!({ "objectId": input, "files": [file] }),
        )?;
        self.frames(2)
    }

    /// Drag a file onto the page and let go of it over a pixel.
    pub fn drop_file(&mut self, [x, y]: [u32; 2], file: &Path) -> Result<(), CaptureError> {
        let data = json!({ "items": [], "files": [file], "dragOperationsMask": 1 });
        for kind in ["dragEnter", "dragOver", "drop"] {
            self.page.call(
                "Input.dispatchDragEvent",
                json!({ "type": kind, "x": x, "y": y, "data": data }),
            )?;
        }
        self.frames(2)
    }

    /// What the client says is on, such as `Offline` or `Playing`.
    pub fn phase(&mut self) -> Result<String, CaptureError> {
        Ok(serde_json::from_value(
            self.eval("window.__client.phase()")?,
        )?)
    }

    /// The canvas as a PNG file.
    pub fn picture(&mut self) -> Result<Vec<u8>, CaptureError> {
        let shown = "new Promise(resolve => { window.__picture = resolve; })";
        let shown = self.page.eval_async_json(shown)?;
        let text = shown.as_str().unwrap_or_default();
        base64(text).ok_or_else(|| CaptureError::Web("the canvas gave no picture".into()))
    }

    /// The name and the style of the cursor over the canvas.
    pub fn cursor(&mut self) -> Result<[String; 2], CaptureError> {
        let shown = "(canvas => [canvas.dataset.cursor ?? '', getComputedStyle(canvas).cursor])\
                     (document.getElementById('canvas'))";
        Ok(serde_json::from_value(self.eval(shown)?)?)
    }

    /// What the page has told of trouble, which is nothing for one that is well.
    pub fn errors(&mut self) -> Result<Vec<String>, CaptureError> {
        let told = "(spy => [...spy.consoleErrors, ...spy.pageErrors].map(String))\
                    (window.__gemdotaCanvasSpy)";
        Ok(serde_json::from_value(self.eval(told)?)?)
    }
}

fn base64(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: u8| match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let text = text.trim_end_matches('=').as_bytes();
    let mut bytes = Vec::with_capacity(text.len() / 4 * 3 + 3);
    for group in text.chunks(4) {
        let mut bits = 0_u32;
        for &byte in group {
            bits = bits << 6 | u32::from(digit(byte)?);
        }
        bits <<= 6 * (4 - group.len());
        bytes.extend(&bits.to_be_bytes()[1..group.len()]);
    }
    (!bytes.is_empty()).then_some(bytes)
}

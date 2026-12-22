//! Minimal synchronous Chrome DevTools Protocol (CDP) WebSocket client used by headless
//! Chromium end-user E2E checks (Web Audio unlock/playback and trusted edge-pan input).
use super::CaptureError;
use std::{
    fs,
    io::{BufRead, BufReader, ErrorKind, Read, Write},
    net::TcpStream,
    path::Path,
    thread,
    time::Duration,
};

/// Longest wait for one reply. On a busy host the page's main thread can compile shaders for many
/// seconds before it answers, so this only catches a page that hangs.
const REPLY_LIMIT: Duration = Duration::from_secs(60);

/// Name the call behind a read timeout, which the plain I/O error does not.
fn unanswered(method: &str, error: CaptureError) -> CaptureError {
    match error {
        CaptureError::Io(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            CaptureError::Web(format!(
                "Chromium did not answer {method} within {} s",
                REPLY_LIMIT.as_secs()
            ))
        }
        other => other,
    }
}

pub(super) struct CdpClient {
    stream: TcpStream,
    next_id: u64,
    target_id: Option<String>,
}

impl CdpClient {
    fn read_active_port(profile_dir: &Path) -> Result<(u16, String), CaptureError> {
        let port_file = profile_dir.join("DevToolsActivePort");
        for _ in 0..200 {
            if let Ok(text) = fs::read_to_string(&port_file) {
                let mut lines = text.lines();
                if let Some(first) = lines.next()
                    && let Ok(parsed) = first.trim().parse::<u16>()
                {
                    let browser_path = lines.next().unwrap_or("").trim().to_owned();
                    return Ok((parsed, browser_path));
                }
            }
            thread::sleep(Duration::from_millis(50));
        }
        Err(CaptureError::Web(
            "Chromium DevToolsActivePort not created".into(),
        ))
    }

    fn connect_ws(cdp_port: u16, ws_path: &str) -> Result<Self, CaptureError> {
        let mut stream = TcpStream::connect(("127.0.0.1", cdp_port))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(REPLY_LIMIT))?;
        stream.set_write_timeout(Some(REPLY_LIMIT))?;
        write!(
            stream,
            "GET {ws_path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{cdp_port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        )?;
        stream.flush()?;

        let mut hdr_buf = Vec::with_capacity(512);
        let mut byte = [0_u8; 1];
        while hdr_buf.len() < 8192 {
            stream.read_exact(&mut byte)?;
            hdr_buf.push(byte[0]);
            if hdr_buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let hdr_text = String::from_utf8_lossy(&hdr_buf);
        if !hdr_text.starts_with("HTTP/1.1 101") {
            return Err(CaptureError::Web(format!(
                "CDP WebSocket handshake failed: {hdr_text}"
            )));
        }
        Ok(Self {
            stream,
            next_id: 0,
            target_id: None,
        })
    }

    pub(super) fn target_id(&self) -> Option<&str> {
        self.target_id.as_deref()
    }

    pub(super) fn connect_browser(profile_dir: &Path) -> Result<Self, CaptureError> {
        let (cdp_port, browser_path) = Self::read_active_port(profile_dir)?;
        if browser_path.starts_with("/devtools/") {
            return Self::connect_ws(cdp_port, &browser_path);
        }
        let version = Self::http_get_json(cdp_port, "/json/version")?;
        let ws_url = version
            .get("webSocketDebuggerUrl")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                CaptureError::Web("CDP /json/version missing webSocketDebuggerUrl".into())
            })?;
        let idx = ws_url
            .find("/devtools/")
            .ok_or_else(|| CaptureError::Web(format!("unexpected browser ws url: {ws_url}")))?;
        Self::connect_ws(cdp_port, &ws_url[idx..])
    }

    pub(super) fn connect_page(
        profile_dir: &Path,
        expected_url_substr: &str,
    ) -> Result<Self, CaptureError> {
        let (cdp_port, _) = Self::read_active_port(profile_dir)?;

        let mut ws_path = None;
        let mut target_id = None;
        for _ in 0..200 {
            if let Ok(targets) = Self::http_get_json(cdp_port, "/json/list")
                && let Some(arr) = targets.as_array()
            {
                for target in arr {
                    let is_page = target.get("type").and_then(|v| v.as_str()) == Some("page");
                    let url = target.get("url").and_then(|v| v.as_str()).unwrap_or("");
                    if is_page
                        && url.contains(expected_url_substr)
                        && let Some(ws_url) =
                            target.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
                        && let Some(idx) = ws_url.find("/devtools/")
                    {
                        ws_path = Some(ws_url[idx..].to_owned());
                        target_id = target.get("id").and_then(|v| v.as_str()).map(str::to_owned);
                        break;
                    }
                }
            }
            if ws_path.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let ws_path = ws_path.ok_or_else(|| {
            CaptureError::Web(format!(
                "CDP page target matching {expected_url_substr:?} not found"
            ))
        })?;
        let mut client = Self::connect_ws(cdp_port, &ws_path)?;
        client.target_id = target_id;
        Ok(client)
    }

    fn http_get_json(port: u16, path: &str) -> Result<serde_json::Value, CaptureError> {
        let mut stream = TcpStream::connect(("127.0.0.1", port))?;
        stream.set_read_timeout(Some(Duration::from_secs(5)))?;
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )?;
        stream.flush()?;
        let mut reader = BufReader::new(stream);
        let mut content_length: Option<usize> = None;
        loop {
            let mut line = String::new();
            let n = reader.read_line(&mut line)?;
            if n == 0 || line == "\r\n" || line == "\n" {
                break;
            }
            if let Some((k, v)) = line.split_once(':')
                && k.eq_ignore_ascii_case("content-length")
            {
                content_length = v.trim().parse::<usize>().ok();
            }
        }
        let body = if let Some(len) = content_length {
            let mut buf = vec![0_u8; len.min(4 << 20)];
            reader.read_exact(&mut buf)?;
            buf
        } else {
            let mut buf = Vec::new();
            reader.read_to_end(&mut buf)?;
            buf
        };
        serde_json::from_slice(&body).map_err(|e| CaptureError::Web(format!("CDP JSON parse: {e}")))
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), CaptureError> {
        let mask = [0x13_u8, 0x37, 0x42, 0x55];
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(0x80 | (opcode & 0x0f));
        let len = payload.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= 0xffff {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        Ok(())
    }

    fn recv_text(&mut self) -> Result<String, CaptureError> {
        let mut message = Vec::new();
        loop {
            let mut hdr = [0_u8; 2];
            self.stream.read_exact(&mut hdr)?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0f;
            let masked = (hdr[1] & 0x80) != 0;
            let len7 = u64::from(hdr[1] & 0x7f);
            let payload_len = if len7 == 126 {
                let mut ext = [0_u8; 2];
                self.stream.read_exact(&mut ext)?;
                u64::from(u16::from_be_bytes(ext))
            } else if len7 == 127 {
                let mut ext = [0_u8; 8];
                self.stream.read_exact(&mut ext)?;
                u64::from_be_bytes(ext)
            } else {
                len7
            };
            if payload_len > 16 << 20 {
                return Err(CaptureError::Web("CDP frame exceeds 16 MiB".into()));
            }
            let mask = if masked {
                let mut m = [0_u8; 4];
                self.stream.read_exact(&mut m)?;
                Some(m)
            } else {
                None
            };
            let mut chunk = vec![0_u8; payload_len as usize];
            self.stream.read_exact(&mut chunk)?;
            if let Some(m) = mask {
                for (i, b) in chunk.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }
            match opcode {
                0x09 => {
                    self.send_frame(0x0a, &chunk)?;
                    continue;
                }
                0x0a => continue,
                0x08 => return Err(CaptureError::Web("CDP WebSocket closed".into())),
                0x01 | 0x00 => {
                    message.extend_from_slice(&chunk);
                    if fin {
                        return String::from_utf8(message)
                            .map_err(|e| CaptureError::Web(format!("CDP UTF-8: {e}")));
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, CaptureError> {
        self.next_id += 1;
        let id = self.next_id;
        let req = serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        });
        let text = serde_json::to_string(&req)?;
        self.send_frame(0x01, text.as_bytes())?;
        for _ in 0..512 {
            let reply_text = self.recv_text().map_err(|e| unanswered(method, e))?;
            let val: serde_json::Value = serde_json::from_str(&reply_text)?;
            if val.get("id").and_then(|v| v.as_u64()) == Some(id) {
                if let Some(err) = val.get("error") {
                    return Err(CaptureError::Web(format!("CDP {method} error: {err}")));
                }
                return Ok(val
                    .get("result")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null));
            }
        }
        Err(CaptureError::Web(format!(
            "CDP {method} did not receive matching reply"
        )))
    }

    pub(super) fn eval_json(
        &mut self,
        expression: &str,
    ) -> Result<serde_json::Value, CaptureError> {
        self.eval_json_opts(expression, false)
    }

    pub(super) fn eval_async_json(
        &mut self,
        expression: &str,
    ) -> Result<serde_json::Value, CaptureError> {
        self.eval_json_opts(expression, true)
    }

    fn eval_json_opts(
        &mut self,
        expression: &str,
        await_promise: bool,
    ) -> Result<serde_json::Value, CaptureError> {
        let res = self.call(
            "Runtime.evaluate",
            serde_json::json!({
                "expression": expression,
                "returnByValue": true,
                "awaitPromise": await_promise,
            }),
        )?;
        if let Some(exc) = res.get("exceptionDetails") {
            return Err(CaptureError::Web(format!("CDP evaluate exception: {exc}")));
        }
        Ok(res
            .get("result")
            .and_then(|r| r.get("value"))
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    }

    pub(super) fn dispatch_mouse(
        &mut self,
        kind: &str,
        x: f64,
        y: f64,
        button: &str,
        buttons: i32,
        click_count: i32,
    ) -> Result<(), CaptureError> {
        let _ = self.call(
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": kind,
                "x": x,
                "y": y,
                "button": button,
                "buttons": buttons,
                "clickCount": click_count,
            }),
        )?;
        Ok(())
    }

    pub(super) fn dispatch_key(
        &mut self,
        kind: &str,
        code: &str,
        key: &str,
        vk: i32,
        modifiers: i32,
    ) -> Result<(), CaptureError> {
        let _ = self.call(
            "Input.dispatchKeyEvent",
            serde_json::json!({
                "type": kind,
                "code": code,
                "key": key,
                "windowsVirtualKeyCode": vk,
                "nativeVirtualKeyCode": vk,
                "modifiers": modifiers,
            }),
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_timeout_names_the_unanswered_call_and_other_errors_pass_through() {
        for kind in [ErrorKind::WouldBlock, ErrorKind::TimedOut] {
            let error = unanswered("Runtime.evaluate", CaptureError::Io(kind.into()));
            assert_eq!(
                error.to_string(),
                "browser WebGPU harness error: Chromium did not answer Runtime.evaluate within 60 s"
            );
        }
        let reset = CaptureError::Io(ErrorKind::ConnectionReset.into());
        assert!(matches!(
            unanswered("Runtime.evaluate", reset),
            CaptureError::Io(e) if e.kind() == ErrorKind::ConnectionReset
        ));
    }
}

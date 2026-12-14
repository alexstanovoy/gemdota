//! Bounded Panorama XML parser for embedded custom menu pages (`<root>`, `<styles>`,
//! `<snippets>`, and nested panels), producing standard `heatel::panorama::Layout`.
use crate::Error;
use heatel::panorama::{
    Attribute, Layout, MAX_LAYOUT_DEPTH, MAX_PANELS, Panel as Xml, Snippet, StyleInclude,
};

pub(crate) fn parse_layout_xml(src: &str) -> Result<Layout, Error> {
    let mut parser = Parser {
        bytes: src.as_bytes(),
        pos: 0,
        panels: 0,
    };
    parser.skip_ws_and_comments()?;
    let root_el = parser
        .parse_element(0)?
        .ok_or(Error::InvalidBinding("empty menu XML"))?;
    if root_el.kind != "root" {
        return Err(Error::InvalidBinding("menu XML must start with <root>"));
    }
    let mut layout = Layout::default();
    for child in root_el.children {
        match child.kind.as_str() {
            "styles" => {
                for inc in child.children {
                    if inc.kind == "include"
                        && let Some(path) = inc.attr("src")
                    {
                        layout.styles.push(StyleInclude {
                            path: path.to_owned(),
                        });
                    }
                }
            }
            "snippets" => {
                for snip in child.children {
                    if snip.kind == "snippet"
                        && let Some(name) = snip.attr("name").map(str::to_owned)
                        && let Some(panel) = snip.children.into_iter().next()
                    {
                        layout.snippets.push(Snippet { name, panel });
                    }
                }
            }
            _ => {
                if layout.root.is_none() {
                    layout.root = Some(child);
                }
            }
        }
    }
    Ok(layout)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
    panels: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a [u8] {
        &self.bytes[self.pos..]
    }

    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), Error> {
        loop {
            self.skip_ws();
            if self.rest().starts_with(b"<!--") {
                self.pos += 4;
                let end = self
                    .rest()
                    .windows(3)
                    .position(|w| w == b"-->")
                    .ok_or(Error::InvalidBinding("unterminated XML comment"))?;
                self.pos += end + 3;
            } else {
                return Ok(());
            }
        }
    }

    fn parse_ident(&mut self) -> Result<String, Error> {
        let start = self.pos;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err(Error::InvalidBinding("expected XML identifier"));
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .map(str::to_owned)
            .map_err(|_| Error::InvalidBinding("invalid UTF-8 in XML identifier"))
    }

    fn parse_attr_value(&mut self) -> Result<String, Error> {
        let quote = *self
            .bytes
            .get(self.pos)
            .filter(|&&b| b == b'"' || b == b'\'')
            .ok_or(Error::InvalidBinding("expected quoted XML attribute"))?;
        self.pos += 1;
        let start = self.pos;
        while self.pos < self.bytes.len() && self.bytes[self.pos] != quote {
            self.pos += 1;
        }
        if self.pos >= self.bytes.len() {
            return Err(Error::InvalidBinding("unterminated XML attribute value"));
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| Error::InvalidBinding("invalid UTF-8 in XML attribute"))?;
        self.pos += 1;
        Ok(unescape_entities(raw))
    }

    fn parse_element(&mut self, depth: usize) -> Result<Option<Xml>, Error> {
        if depth > MAX_LAYOUT_DEPTH {
            return Err(Error::Limit("menu XML depth"));
        }
        self.skip_ws_and_comments()?;
        if !self.rest().starts_with(b"<") || self.rest().starts_with(b"</") {
            return Ok(None);
        }
        self.pos += 1;
        let kind = self.parse_ident()?;
        self.panels += 1;
        if self.panels > MAX_PANELS {
            return Err(Error::Limit("menu XML panel count"));
        }
        let mut id = None;
        let mut classes = Vec::new();
        let mut attributes = Vec::new();
        let self_closing = loop {
            self.skip_ws();
            if self.rest().starts_with(b"/>") {
                self.pos += 2;
                break true;
            }
            if self.rest().starts_with(b">") {
                self.pos += 1;
                break false;
            }
            let name = self.parse_ident()?;
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'=') {
                return Err(Error::InvalidBinding("expected '=' after XML attribute"));
            }
            self.pos += 1;
            self.skip_ws();
            let value = self.parse_attr_value()?;
            match name.as_str() {
                "id" => id = Some(value),
                "class" => {
                    classes.extend(value.split_ascii_whitespace().map(str::to_owned));
                }
                _ => attributes.push(Attribute { name, value }),
            }
        };
        let mut children = Vec::new();
        if !self_closing {
            loop {
                self.skip_ws_and_comments()?;
                if self.rest().starts_with(b"</") {
                    self.pos += 2;
                    let close = self.parse_ident()?;
                    self.skip_ws();
                    if self.bytes.get(self.pos) != Some(&b'>') || close != kind {
                        return Err(Error::InvalidBinding("mismatched XML closing tag"));
                    }
                    self.pos += 1;
                    break;
                }
                let Some(child) = self.parse_element(depth + 1)? else {
                    return Err(Error::InvalidBinding(
                        "unexpected content inside XML element",
                    ));
                };
                children.push(child);
            }
        }
        Ok(Some(Xml {
            kind,
            id,
            classes,
            attributes,
            children,
        }))
    }
}

fn unescape_entities(raw: &str) -> String {
    if !raw.contains('&') {
        return raw.to_owned();
    }
    raw.replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_styles_snippets_and_nested_panels() {
        let xml = r#"
            <!-- comment -->
            <root>
                <styles>
                    <include src="s2r://panorama/styles/dotastyles.vcss" />
                </styles>
                <snippets>
                    <snippet name="Card">
                        <Panel class="QueueCard"><Label id="Name" text="A &amp; B" /></Panel>
                    </snippet>
                </snippets>
                <Panel id="Page" class="One Two">
                    <Button id="Go" text="Go" />
                </Panel>
            </root>
        "#;
        let layout = parse_layout_xml(xml).unwrap();
        assert_eq!(layout.styles.len(), 1);
        assert_eq!(layout.snippets.len(), 1);
        assert_eq!(layout.snippets[0].name, "Card");
        let root = layout.root.unwrap();
        assert_eq!(root.id.as_deref(), Some("Page"));
        assert_eq!(root.classes, ["One", "Two"]);
        assert_eq!(root.children.len(), 1);
        assert_eq!(root.children[0].id.as_deref(), Some("Go"));
        assert_eq!(
            layout.snippets[0].panel.children[0].attr("text"),
            Some("A & B")
        );
    }
}

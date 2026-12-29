//! Bounded reader for the CUIFontFilePackagePB and CUIFontFilePB envelopes.
//! An authorized asset provider opens the encrypted member bodies. No names
//! from the package are ever used for filesystem access.
use crate::{Error, FontId, Fonts};

const MAX_PACKAGE: usize = 64 << 20;
const MAX_MEMBERS: usize = 256;

#[derive(Debug)]
pub struct UiFontPackage<'a> {
    members: Vec<&'a [u8]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageFace {
    pub name: String,
    pub id: FontId,
}

fn integer(data: &mut &[u8]) -> Result<u32, Error> {
    let mut result = 0;
    for shift in (0..32).step_by(7) {
        let (&byte, tail) = data
            .split_first()
            .ok_or(Error::Font("truncated uifont integer"))?;
        if shift == 28 && byte > 15 {
            return Err(Error::Font("uifont integer overflow"));
        }
        result |= u32::from(byte & 127) << shift;
        *data = tail;
        if byte < 128 {
            return Ok(result);
        }
    }
    Err(Error::Font("invalid uifont integer"))
}

fn field<'a>(bytes: &mut &'a [u8]) -> Result<&'a [u8], Error> {
    let n = integer(bytes)? as usize;
    let (part, rest) = bytes
        .split_at_checked(n)
        .ok_or(Error::Font("truncated uifont field"))?;
    *bytes = rest;
    Ok(part)
}

impl<'a> UiFontPackage<'a> {
    pub fn parse(mut bytes: &'a [u8]) -> Result<Self, Error> {
        if bytes.len() > MAX_PACKAGE {
            return Err(Error::Limit("uifont bytes"));
        }
        let mut version = None;
        let mut members = Vec::new();
        while !bytes.is_empty() {
            match integer(&mut bytes)? {
                8 if version.is_none() => version = Some(integer(&mut bytes)?),
                18 => {
                    if members.len() >= MAX_MEMBERS {
                        return Err(Error::Limit("uifont members"));
                    }
                    let mut nested = field(&mut bytes)?;
                    if integer(&mut nested)? != 10 {
                        return Err(Error::Font("invalid uifont member field"));
                    }
                    let body = field(&mut nested)?;
                    if !nested.is_empty() || body.len() < 32 || !body.len().is_multiple_of(16) {
                        return Err(Error::Font("invalid uifont member length"));
                    }
                    members.push(body);
                }
                _ => return Err(Error::Font("invalid uifont package field")),
            }
        }
        if version != Some(1) {
            return Err(Error::Font("unsupported uifont package version"));
        }
        if members.is_empty() {
            return Err(Error::Font("empty uifont package"));
        }
        Ok(Self { members })
    }

    pub fn members(&self) -> &[&'a [u8]] {
        &self.members
    }

    /// The callback returns a decoded CUIFontFilePB message, not a file path.
    /// Registration is atomic even if the last face is unavailable or invalid.
    pub fn register(
        &self,
        fonts: &mut Fonts,
        mut open: impl FnMut(&[u8]) -> Result<Vec<u8>, Error>,
    ) -> Result<Vec<PackageFace>, Error> {
        let mut decoded = Fonts::default();
        let mut faces = Vec::with_capacity(self.members.len());
        let mut total = 0;
        for member in &self.members {
            let bytes = open(member)?;
            total += bytes.len();
            if total > MAX_PACKAGE {
                return Err(Error::Limit("decoded uifont bytes"));
            }
            let (name, font) = font_file(&bytes)?;
            let id = decoded.add_opentype(font.into())?;
            let id = id.offset(fonts.len())?;
            faces.push(PackageFace {
                name: name.into(),
                id,
            });
        }
        fonts.append(decoded);
        Ok(faces)
    }
}

fn font_file(mut bytes: &[u8]) -> Result<(&str, &[u8]), Error> {
    let (mut name, mut data) = (None, None);
    while !bytes.is_empty() {
        match integer(&mut bytes)? {
            10 if name.is_none() => {
                name = Some(
                    std::str::from_utf8(field(&mut bytes)?)
                        .map_err(|_| Error::Font("uifont name"))?,
                )
            }
            18 if data.is_none() => data = Some(field(&mut bytes)?),
            _ => return Err(Error::Font("invalid uifont face field")),
        }
    }
    let data = data.ok_or(Error::Font("missing uifont outline data"))?;
    Ok((name.unwrap_or_default(), data))
}

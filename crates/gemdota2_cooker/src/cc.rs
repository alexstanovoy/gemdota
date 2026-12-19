//! Generic Source 2 DMX KV2 `.vcc` (`DmeColorCorrectionOperatorList`) parser
//! and deterministic 16x16x16 RGBA8 3D LUT baker (`libm`-only).
use super::math::{fadd, fdiv, fmul, fsub, mix};
use crate::{Error, Result};
use gemdota2_assets::world::COLOR_LUT_SIZE;

const MAX_TOKENS: usize = 16_384;
const MAX_OPERATORS: usize = 64;
const MAX_ARRAY_ITEMS: usize = 256;
const INV_15: f64 = 1.0 / 15.0;
const INV_60: f64 = 1.0 / 60.0;
const INV_180: f64 = 1.0 / 180.0;
const INV_360: f64 = 1.0 / 360.0;

#[derive(Debug)]
enum Operator {
    Curves {
        blend: f64,
        channel_mask: u32,
        points: Vec<[f64; 2]>,
    },
    Levels {
        blend: f64,
        channel_mask: u32,
        min_in: f64,
        mid_in: f64,
        max_in: f64,
        min_out: f64,
        max_out: f64,
    },
    SelectedHsv {
        blend: f64,
        colorize: bool,
        invert: bool,
        delta_hsv: [f64; 3],
        fuzziness: f64,
        tolerance: f64,
        selection_method: u32,
        selected_hsvs: Vec<[f64; 3]>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Token<'a> {
    Str(&'a str),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
}

fn tokenize(text: &str) -> Result<Vec<Token<'_>>> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() || b == b',' {
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            let Some(rel) = text[i + 4..].find("-->") else {
                return Err(Error::Invalid("vcc comment"));
            };
            i += 4 + rel + 3;
            continue;
        }
        if tokens.len() >= MAX_TOKENS {
            return Err(Error::Limit("vcc tokens"));
        }
        match b {
            b'{' => {
                tokens.push(Token::LBrace);
                i += 1;
            }
            b'}' => {
                tokens.push(Token::RBrace);
                i += 1;
            }
            b'[' => {
                tokens.push(Token::LBracket);
                i += 1;
            }
            b']' => {
                tokens.push(Token::RBracket);
                i += 1;
            }
            b'"' => {
                i += 1;
                let start = i;
                while i < bytes.len() && bytes[i] != b'"' {
                    i += 1;
                }
                if i >= bytes.len() {
                    return Err(Error::Invalid("vcc unterminated string"));
                }
                tokens.push(Token::Str(&text[start..i]));
                i += 1;
            }
            _ => return Err(Error::Invalid("vcc syntax")),
        }
    }
    Ok(tokens)
}

struct Parser<'a> {
    tokens: Vec<Token<'a>>,
    pos: usize,
    unknown_ops: u32,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<&Token<'a>> {
        self.tokens.get(self.pos)
    }

    fn next(&mut self) -> Result<Token<'a>> {
        let tok = self
            .tokens
            .get(self.pos)
            .cloned()
            .ok_or(Error::Invalid("vcc unexpected eof"))?;
        self.pos += 1;
        Ok(tok)
    }

    fn expect_str(&mut self) -> Result<&'a str> {
        match self.next()? {
            Token::Str(s) => Ok(s),
            _ => Err(Error::Invalid("vcc expected string")),
        }
    }

    fn expect(&mut self, expected: Token<'a>) -> Result<()> {
        if self.next()? == expected {
            Ok(())
        } else {
            Err(Error::Invalid("vcc unexpected token"))
        }
    }

    fn skip_value(&mut self) -> Result<()> {
        match self.next()? {
            Token::Str(_) => Ok(()),
            Token::LBracket => {
                let mut depth = 1usize;
                while depth > 0 {
                    match self.next()? {
                        Token::LBracket => depth += 1,
                        Token::RBracket => depth -= 1,
                        Token::LBrace => self.skip_brace_body()?,
                        _ => {}
                    }
                }
                Ok(())
            }
            Token::LBrace => self.skip_brace_body(),
            _ => Err(Error::Invalid("vcc skip value")),
        }
    }

    fn skip_brace_body(&mut self) -> Result<()> {
        let mut depth = 1usize;
        while depth > 0 {
            match self.next()? {
                Token::LBrace => depth += 1,
                Token::RBrace => depth -= 1,
                _ => {}
            }
        }
        Ok(())
    }

    fn parse_vec3_array(&mut self) -> Result<Vec<[f64; 3]>> {
        self.expect(Token::LBracket)?;
        let mut out = Vec::new();
        while !matches!(self.peek(), Some(Token::RBracket)) {
            if out.len() >= MAX_ARRAY_ITEMS {
                return Err(Error::Limit("vcc array"));
            }
            out.push(parse_vec3(self.expect_str()?)?);
        }
        self.expect(Token::RBracket)?;
        Ok(out)
    }

    fn parse_operator(&mut self, class: &str) -> Result<Option<Operator>> {
        self.expect(Token::LBrace)?;
        let mut enabled = true;
        let mut blend = 1.0_f64;
        let mut channel_mask = 7_u32;
        let mut control_points: Vec<[f64; 3]> = Vec::new();
        let mut min_in = 0.0_f64;
        let mut mid_in = 0.5_f64;
        let mut max_in = 1.0_f64;
        let mut min_out = 0.0_f64;
        let mut max_out = 1.0_f64;
        let mut colorize = false;
        let mut invert = false;
        let mut delta_hsv = [0.0_f64; 3];
        let mut fuzziness = 0.0_f64;
        let mut tolerance = 0.0_f64;
        let mut selection_method = 7_u32;
        let mut selected_hsvs: Vec<[f64; 3]> = Vec::new();

        while !matches!(self.peek(), Some(Token::RBrace)) {
            let key = self.expect_str()?;
            let _ty = self.expect_str()?;
            match key {
                "enabled" => enabled = parse_bool(self.expect_str()?)?,
                "blendFactor" => blend = parse_f64(self.expect_str()?)?,
                "channelMask" => channel_mask = parse_u32(self.expect_str()?)?,
                "controlPoints" => control_points = self.parse_vec3_array()?,
                "minInputLevel" => min_in = parse_f64(self.expect_str()?)?,
                "midInputLevel" => mid_in = parse_f64(self.expect_str()?)?,
                "maxInputLevel" => max_in = parse_f64(self.expect_str()?)?,
                "minOutputLevel" => min_out = parse_f64(self.expect_str()?)?,
                "maxOutputLevel" => max_out = parse_f64(self.expect_str()?)?,
                "colorize" => colorize = parse_bool(self.expect_str()?)?,
                "invertSelection" => invert = parse_bool(self.expect_str()?)?,
                "deltaHSV" => delta_hsv = parse_vec3(self.expect_str()?)?,
                "fuzziness" => fuzziness = parse_f64(self.expect_str()?)?,
                "tolerance" => tolerance = parse_f64(self.expect_str()?)?,
                "selectionMethod" => selection_method = parse_u32(self.expect_str()?)?,
                "selectedHSVs" => selected_hsvs = self.parse_vec3_array()?,
                _ => self.skip_value()?,
            }
        }
        self.expect(Token::RBrace)?;
        let blend = blend.clamp(0.0, 1.0);
        if !enabled || blend <= 0.0 {
            return Ok(None);
        }
        match class {
            "CDmeColorCorrectionCurvesOp" => {
                let mut points: Vec<[f64; 2]> = control_points
                    .into_iter()
                    .map(|p| [p[0].clamp(0.0, 1.0), p[1].clamp(0.0, 1.0)])
                    .collect();
                points.sort_by(|a, b| a[0].total_cmp(&b[0]));
                points.dedup_by(|a, b| libm::fabs(fsub(a[0], b[0])) < 1e-7);
                if points.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Operator::Curves {
                        blend,
                        channel_mask,
                        points,
                    }))
                }
            }
            "CDmeColorCorrectionLevelsOp" => Ok(Some(Operator::Levels {
                blend,
                channel_mask,
                min_in,
                mid_in,
                max_in,
                min_out,
                max_out,
            })),
            "CDmeColorCorrectionSelectedHSVOp" => {
                if selected_hsvs.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(Operator::SelectedHsv {
                        blend,
                        colorize,
                        invert,
                        delta_hsv,
                        fuzziness: fuzziness.max(0.0),
                        tolerance: tolerance.max(0.0),
                        selection_method,
                        selected_hsvs,
                    }))
                }
            }
            _ => {
                self.unknown_ops = self.unknown_ops.saturating_add(1);
                Ok(None)
            }
        }
    }

    fn parse_root(&mut self) -> Result<Vec<Operator>> {
        let root_type = self.expect_str()?;
        if root_type != "DmeColorCorrectionOperatorList" {
            return Err(Error::Invalid("vcc root type"));
        }
        self.expect(Token::LBrace)?;
        let mut ops = Vec::new();
        while !matches!(self.peek(), Some(Token::RBrace)) {
            let key = self.expect_str()?;
            let _ty = self.expect_str()?;
            if key == "operators" {
                self.expect(Token::LBracket)?;
                while !matches!(self.peek(), Some(Token::RBracket)) {
                    if ops.len() >= MAX_OPERATORS {
                        return Err(Error::Limit("vcc operators"));
                    }
                    let class = self.expect_str()?;
                    if let Some(op) = self.parse_operator(class)? {
                        ops.push(op);
                    }
                }
                self.expect(Token::RBracket)?;
            } else {
                self.skip_value()?;
            }
        }
        self.expect(Token::RBrace)?;
        Ok(ops)
    }
}

fn parse_f64(s: &str) -> Result<f64> {
    let v: f64 = s.trim().parse().map_err(|_| Error::Invalid("vcc float"))?;
    if !v.is_finite() {
        return Err(Error::Invalid("vcc non-finite float"));
    }
    Ok(v)
}

fn parse_u32(s: &str) -> Result<u32> {
    s.trim().parse().map_err(|_| Error::Invalid("vcc int"))
}

fn parse_bool(s: &str) -> Result<bool> {
    match s.trim() {
        "0" | "false" => Ok(false),
        "1" | "true" => Ok(true),
        _ => Err(Error::Invalid("vcc bool")),
    }
}

fn parse_vec3(s: &str) -> Result<[f64; 3]> {
    let mut parts = s.split_ascii_whitespace();
    let x = parse_f64(parts.next().ok_or(Error::Invalid("vcc vec3"))?)?;
    let y = parse_f64(parts.next().ok_or(Error::Invalid("vcc vec3"))?)?;
    let z = parse_f64(parts.next().ok_or(Error::Invalid("vcc vec3"))?)?;
    if parts.next().is_some() {
        return Err(Error::Invalid("vcc vec3"));
    }
    Ok([x, y, z])
}

/// Evaluate monotone cubic Hermite (Fritsch-Carlson PCHIP) curve through sorted `(x, y)` knots.
fn eval_curve(points: &[[f64; 2]], x: f64) -> f64 {
    let n = points.len();
    if n == 0 {
        return x;
    }
    if x <= points[0][0] {
        return points[0][1];
    }
    if x >= points[n - 1][0] {
        return points[n - 1][1];
    }
    let mut seg = 0usize;
    while seg + 1 < n && x > points[seg + 1][0] {
        seg += 1;
    }
    if n == 2 {
        let h = fsub(points[1][0], points[0][0]);
        let t = fdiv(fsub(x, points[0][0]), h).clamp(0.0, 1.0);
        return mix(points[0][1], points[1][1], t).clamp(0.0, 1.0);
    }
    let mut delta = Vec::with_capacity(n - 1);
    for k in 0..n - 1 {
        let dx = fsub(points[k + 1][0], points[k][0]).max(1e-9);
        delta.push(fdiv(fsub(points[k + 1][1], points[k][1]), dx));
    }
    let mut m = vec![0.0_f64; n];
    m[0] = delta[0];
    m[n - 1] = delta[n - 2];
    for k in 1..n - 1 {
        if fmul(delta[k - 1], delta[k]) > 0.0 {
            m[k] = fmul(0.5, fadd(delta[k - 1], delta[k]));
        }
    }
    for k in 0..n - 1 {
        if libm::fabs(delta[k]) < 1e-12 {
            m[k] = 0.0;
            m[k + 1] = 0.0;
            continue;
        }
        let a = fdiv(m[k], delta[k]);
        let b = fdiv(m[k + 1], delta[k]);
        let r2 = fadd(fmul(a, a), fmul(b, b));
        if r2 > 9.0 {
            let tau = fdiv(3.0, libm::sqrt(r2));
            m[k] = fmul(fmul(tau, a), delta[k]);
            m[k + 1] = fmul(fmul(tau, b), delta[k]);
        }
    }
    let h = fsub(points[seg + 1][0], points[seg][0]).max(1e-9);
    let t = fdiv(fsub(x, points[seg][0]), h).clamp(0.0, 1.0);
    let t2 = fmul(t, t);
    let t3 = fmul(t2, t);
    let h00 = fadd(fsub(fmul(2.0, t3), fmul(3.0, t2)), 1.0);
    let h10 = fadd(fsub(t3, fmul(2.0, t2)), t);
    let h01 = fadd(fmul(-2.0, t3), fmul(3.0, t2));
    let h11 = fsub(t3, t2);
    let y = fadd(
        fadd(fmul(h00, points[seg][1]), fmul(h10, fmul(h, m[seg]))),
        fadd(
            fmul(h01, points[seg + 1][1]),
            fmul(h11, fmul(h, m[seg + 1])),
        ),
    );
    y.clamp(0.0, 1.0)
}

fn rgb_to_hsv([r, g, b]: [f64; 3]) -> [f64; 3] {
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let d = fsub(max_c, min_c);
    let h = if d <= 1e-9 {
        0.0
    } else if max_c == r {
        let mut seg = fdiv(fsub(g, b), d);
        if seg < 0.0 {
            seg = fadd(seg, 6.0);
        }
        fmul(60.0, seg)
    } else if max_c == g {
        fmul(60.0, fadd(fdiv(fsub(b, r), d), 2.0))
    } else {
        fmul(60.0, fadd(fdiv(fsub(r, g), d), 4.0))
    };
    let s = if max_c <= 1e-9 { 0.0 } else { fdiv(d, max_c) };
    [wrap_360(h), s.clamp(0.0, 1.0), max_c.clamp(0.0, 1.0)]
}

fn hsv_to_rgb([h, s, v]: [f64; 3]) -> [f64; 3] {
    let h = wrap_360(h);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = fmul(v, s);
    let sector = fmul(h, INV_60);
    let frac = libm::fmod(sector, 2.0);
    let x = fmul(c, fsub(1.0, libm::fabs(fsub(frac, 1.0))));
    let m = fsub(v, c);
    let [r1, g1, b1] = if sector < 1.0 {
        [c, x, 0.0]
    } else if sector < 2.0 {
        [x, c, 0.0]
    } else if sector < 3.0 {
        [0.0, c, x]
    } else if sector < 4.0 {
        [0.0, x, c]
    } else if sector < 5.0 {
        [x, 0.0, c]
    } else {
        [c, 0.0, x]
    };
    [
        fadd(r1, m).clamp(0.0, 1.0),
        fadd(g1, m).clamp(0.0, 1.0),
        fadd(b1, m).clamp(0.0, 1.0),
    ]
}

fn wrap_360(deg: f64) -> f64 {
    let turns = libm::floor(fmul(deg, INV_360));
    let wrapped = fsub(deg, fmul(turns, 360.0));
    if wrapped >= 360.0 {
        0.0
    } else {
        wrapped.max(0.0)
    }
}

fn apply_operator(rgb: [f64; 3], op: &Operator) -> [f64; 3] {
    match op {
        Operator::Curves {
            blend,
            channel_mask,
            points,
        } => {
            let mut out = rgb;
            for (c, slot) in out.iter_mut().enumerate() {
                if (channel_mask & (1_u32 << c)) != 0 {
                    let mapped = eval_curve(points, *slot);
                    *slot = mix(*slot, mapped, *blend).clamp(0.0, 1.0);
                }
            }
            out
        }
        Operator::Levels {
            blend,
            channel_mask,
            min_in,
            mid_in,
            max_in,
            min_out,
            max_out,
        } => {
            let span_in = fsub(*max_in, *min_in).max(1e-6);
            let mid_norm = fdiv(fsub(*mid_in, *min_in), span_in).clamp(0.01, 0.99);
            let gamma = fdiv(libm::log(0.5), libm::log(mid_norm));
            let span_out = fsub(*max_out, *min_out);
            let mut out = rgb;
            for (c, slot) in out.iter_mut().enumerate() {
                if (channel_mask & (1_u32 << c)) != 0 {
                    let t = fdiv(fsub(*slot, *min_in), span_in).clamp(0.0, 1.0);
                    let curved = if t <= 0.0 { 0.0 } else { libm::pow(t, gamma) };
                    let mapped = fadd(*min_out, fmul(curved, span_out)).clamp(0.0, 1.0);
                    *slot = mix(*slot, mapped, *blend).clamp(0.0, 1.0);
                }
            }
            out
        }
        Operator::SelectedHsv {
            blend,
            colorize,
            invert,
            delta_hsv,
            fuzziness,
            tolerance,
            selection_method,
            selected_hsvs,
        } => {
            let [h, s, v] = rgb_to_hsv(rgb);
            let use_h = (selection_method & 1) != 0;
            let use_s = (selection_method & 2) != 0;
            let use_v = (selection_method & 4) != 0;
            if !(use_h || use_s || use_v) {
                return rgb;
            }
            let mut min_dist = f64::INFINITY;
            for &[sh, ss, sv] in selected_hsvs {
                let mut sum_sq = 0.0_f64;
                if use_h {
                    let raw = libm::fabs(fsub(h, wrap_360(sh)));
                    let dh = fmul(raw.min(fsub(360.0, raw)), INV_180);
                    sum_sq = fadd(sum_sq, fmul(dh, dh));
                }
                if use_s {
                    let ds = libm::fabs(fsub(s, ss));
                    sum_sq = fadd(sum_sq, fmul(ds, ds));
                }
                if use_v {
                    let dv = libm::fabs(fsub(v, sv));
                    sum_sq = fadd(sum_sq, fmul(dv, dv));
                }
                let dist = libm::sqrt(sum_sq);
                if dist < min_dist {
                    min_dist = dist;
                }
            }
            let mut sel = if min_dist <= *tolerance {
                1.0
            } else if *fuzziness > 1e-6 && min_dist < fadd(*tolerance, *fuzziness) {
                let u = fdiv(fsub(min_dist, *tolerance), *fuzziness).clamp(0.0, 1.0);
                let smooth = fmul(fmul(u, u), fsub(3.0, fmul(2.0, u)));
                fsub(1.0, smooth)
            } else {
                0.0
            };
            if *invert {
                sel = fsub(1.0, sel);
            }
            let w = fmul(sel, *blend).clamp(0.0, 1.0);
            if w <= 0.0 {
                return rgb;
            }
            let shifted = if *colorize {
                [
                    wrap_360(delta_hsv[0]),
                    delta_hsv[1].clamp(0.0, 1.0),
                    fadd(v, delta_hsv[2]).clamp(0.0, 1.0),
                ]
            } else {
                [
                    wrap_360(fadd(h, delta_hsv[0])),
                    fadd(s, delta_hsv[1]).clamp(0.0, 1.0),
                    fadd(v, delta_hsv[2]).clamp(0.0, 1.0),
                ]
            };
            let target = hsv_to_rgb(shifted);
            [
                mix(rgb[0], target[0], w).clamp(0.0, 1.0),
                mix(rgb[1], target[1], w).clamp(0.0, 1.0),
                mix(rgb[2], target[2], w).clamp(0.0, 1.0),
            ]
        }
    }
}

/// Parse a Source 2 DMX KV2 `.vcc` file and bake a deterministic `16x16x16` RGBA8
/// 3D LUT (`16,384` bytes, indexed `((b * 16 + g) * 16 + r) * 4`), returning the LUT
/// bytes alongside the count of unrecognized operator classes skipped.
pub(super) fn bake_vcc_lut_counted(bytes: &[u8]) -> Result<(Vec<u8>, u32)> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::Invalid("vcc utf8"))?;
    let tokens = tokenize(text)?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        unknown_ops: 0,
    };
    let ops = parser.parse_root()?;
    let side = COLOR_LUT_SIZE as usize;
    let mut out = Vec::with_capacity(side * side * side * 4);
    for b in 0..side {
        let bf = fmul(b as f64, INV_15);
        for g in 0..side {
            let gf = fmul(g as f64, INV_15);
            for r in 0..side {
                let mut rgb = [fmul(r as f64, INV_15), gf, bf];
                for op in &ops {
                    rgb = apply_operator(rgb, op);
                }
                out.push(libm::round(fmul(rgb[0].clamp(0.0, 1.0), 255.0)) as u8);
                out.push(libm::round(fmul(rgb[1].clamp(0.0, 1.0), 255.0)) as u8);
                out.push(libm::round(fmul(rgb[2].clamp(0.0, 1.0), 255.0)) as u8);
                out.push(255);
            }
        }
    }
    Ok((out, parser.unknown_ops))
}

#[cfg(test)]
fn bake_vcc_lut(bytes: &[u8]) -> Result<Vec<u8>> {
    Ok(bake_vcc_lut_counted(bytes)?.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gemdota2_assets::world::COLOR_LUT_BYTES;

    #[test]
    fn empty_vcc_bakes_exact_identity_lut() {
        let src = br#"<!-- dmx encoding keyvalues2 1 format dmx 1 -->
"DmeColorCorrectionOperatorList"
{
    "operators" "element_array" []
}"#;
        let lut = bake_vcc_lut(src).expect("identity lut");
        assert_eq!(lut.len(), COLOR_LUT_BYTES);
        for b in 0..16usize {
            for g in 0..16usize {
                for r in 0..16usize {
                    let i = ((b * 16 + g) * 16 + r) * 4;
                    assert_eq!(lut[i], (r * 17) as u8);
                    assert_eq!(lut[i + 1], (g * 17) as u8);
                    assert_eq!(lut[i + 2], (b * 17) as u8);
                    assert_eq!(lut[i + 3], 255);
                }
            }
        }
    }

    #[test]
    fn curves_levels_and_hsv_transform_lut_deterministically() {
        let src = br#"<!-- dmx encoding keyvalues2 1 format dmx 1 -->
"DmeColorCorrectionOperatorList"
{
    "operators" "element_array"
    [
        "CDmeColorCorrectionCurvesOp"
        {
            "blendFactor" "float" "1"
            "channelMask" "int" "1"
            "controlPoints" "vector3_array"
            [
                "0 0 0",
                "0.5 0.4 0",
                "1 1 0"
            ]
            "enabled" "bool" "1"
        },
        "CDmeColorCorrectionLevelsOp"
        {
            "blendFactor" "float" "1"
            "channelMask" "int" "7"
            "enabled" "bool" "1"
            "maxInputLevel" "float" "1"
            "maxOutputLevel" "float" "1"
            "midInputLevel" "float" "0.55"
            "minInputLevel" "float" "0.05"
            "minOutputLevel" "float" "0"
        },
        "CDmeColorCorrectionSelectedHSVOp"
        {
            "blendFactor" "float" "1"
            "colorize" "bool" "0"
            "deltaHSV" "vector3" "6 0.22 0.04"
            "enabled" "bool" "1"
            "fuzziness" "float" "0.03"
            "invertSelection" "bool" "0"
            "selectedHSVs" "vector3_array" [ "201.7 0.85 0.27" ]
            "selectionMethod" "int" "7"
            "tolerance" "float" "0.2"
        }
    ]
}"#;
        let first = bake_vcc_lut(src).expect("first lut");
        let second = bake_vcc_lut(src).expect("second lut");
        assert_eq!(first, second);
        assert_eq!(first.len(), COLOR_LUT_BYTES);
        // Black stays black (levels minInput=0.05 crushes blacks to 0).
        assert_eq!(&first[0..4], &[0, 0, 0, 255]);
        // White stays near white.
        let last = first.len() - 4;
        assert_eq!(&first[last..last + 4], &[255, 255, 255, 255]);
        // Mid-grey (r=g=b=8) is darkened by levels + red curve lowers R below G.
        let mid = ((8 * 16 + 8) * 16 + 8) * 4;
        assert!(first[mid] < first[mid + 1]);
        assert!(first[mid + 1] < 136);
    }

    #[test]
    fn selected_hsv_uses_euclidean_distance_without_bleeding_into_neutral_dire_ground() {
        let op = Operator::SelectedHsv {
            blend: 1.0,
            colorize: false,
            invert: false,
            delta_hsv: [6.0, 0.2235, 0.0353],
            fuzziness: 0.0275,
            tolerance: 0.20,
            selection_method: 7,
            selected_hsvs: vec![[201.724, 0.8529, 0.2667]],
        };
        // Low-saturation cool slate (HSV ≈ 201°, 0.52, 0.32; dist ≈ 0.34 > 0.2275) stays unchanged.
        let dire_slate = [39.0 / 255.0, 66.0 / 255.0, 81.0 / 255.0];
        assert_eq!(apply_operator(dire_slate, &op), dire_slate);
        // Deep saturated teal inside tolerance (HSV ≈ 201.7°, 0.85, 0.27) receives the boost.
        let water_teal = [0.0392, 0.1843, 0.2667];
        let shifted = apply_operator(water_teal, &op);
        assert!(shifted[2] > water_teal[2] + 0.02 && shifted[0] < water_teal[0]);
    }

    #[test]
    fn unknown_vcc_operator_is_counted_explicitly() {
        let src = br#"<!-- dmx encoding keyvalues2 1 format dmx 1 -->
"DmeColorCorrectionOperatorList"
{
    "operators" "element_array"
    [
        "CDmeColorCorrectionFutureOp"
        {
            "enabled" "bool" "1"
            "blend" "float" "1.0"
        }
    ]
}"#;
        let (lut, dropped) = bake_vcc_lut_counted(src).expect("unknown op counted");
        assert_eq!(lut.len(), COLOR_LUT_BYTES);
        assert_eq!(dropped, 1);
    }

    #[test]
    fn real_stock_vcc_bakes_cleanly_with_zero_unknown_ops() {
        let Some(root) = std::env::var_os("DOTA_DIR").filter(|v| !v.is_empty()) else {
            return;
        };
        let install = crate::Install::open(root).expect("open install");
        let bytes = install
            .read("materials/correction/cc_global.vcc")
            .expect("read cc_global.vcc");
        let (lut, dropped) = bake_vcc_lut_counted(&bytes).expect("bake cc_global.vcc");
        assert_eq!(lut.len(), COLOR_LUT_BYTES);
        assert_eq!(dropped, 0);
        let mut non_identity = 0usize;
        for b in 0..16usize {
            for g in 0..16usize {
                for r in 0..16usize {
                    let idx = ((b * 16 + g) * 16 + r) * 4;
                    if lut[idx] != (r * 17) as u8
                        || lut[idx + 1] != (g * 17) as u8
                        || lut[idx + 2] != (b * 17) as u8
                    {
                        non_identity += 1;
                    }
                }
            }
        }
        assert!(non_identity > 1000, "changed={non_identity}");
    }
}

//! Deterministic minimal SVG parser + rasterizer for local CS2 `.vsvg_c`
//! death-notice/equipment icons (no external SVG/image/XML crates).
//!
//! Supports the subset present in Valve's panorama icon SVGs: `<svg>`, `<g>`,
//! `<path>` (M/L/H/V/C/S/Z absolute/relative), `<polygon>`, `<rect>`,
//! transforms (`matrix`, `translate`, `scale`, `rotate`), even-odd/nonzero
//! fills, fill luminance and element opacity. Strokes/gradients are skipped
//! like the Python diagnostic extractor. Rasterization is deterministic and
//! uses Pillow-compatible Lanczos3 mask/RGBA resampling.

use super::icon::{resample_rgba_lanczos, GrayImage};
use std::collections::BTreeMap;
use std::fmt;

/// Default supersampling factor for SVG rasterization.
pub const DEFAULT_SUPERSAMPLE: u32 = 4;

/// SVG rasterization error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SvgRasterError {
    /// Malformed/unsupported SVG input.
    Invalid(String),
}

impl fmt::Display for SvgRasterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(m) => write!(f, "invalid SVG: {m}"),
        }
    }
}

impl std::error::Error for SvgRasterError {}

/// Tight-cropped RGBA image (white/gray shape + alpha), row-major RGBA8.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// Row-major RGBA bytes (`width * height * 4`).
    pub pixels: Vec<u8>,
}

impl RgbaImage {
    /// Construct and validate an RGBA8 image.
    pub fn new(width: u32, height: u32, pixels: Vec<u8>) -> Result<Self, SvgRasterError> {
        let expected = width as usize * height as usize * 4;
        if width == 0 || height == 0 || pixels.len() != expected {
            return Err(SvgRasterError::Invalid(format!(
                "dimensions {width}x{height} require {expected} RGBA bytes, got {}",
                pixels.len()
            )));
        }
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Pixel at `(x, y)` as `[r,g,b,a]`.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let idx = ((y * self.width + x) * 4) as usize;
        [
            self.pixels[idx],
            self.pixels[idx + 1],
            self.pixels[idx + 2],
            self.pixels[idx + 3],
        ]
    }

    /// RGBA pixel data (interleaved bytes).
    pub fn as_rgba_bytes(&self) -> &[u8] {
        &self.pixels
    }

    /// Alpha channel bytes.
    pub fn alpha_bytes(&self) -> Vec<u8> {
        self.pixels.chunks_exact(4).map(|px| px[3]).collect()
    }

    /// Grayscale template on black: Pillow BT.601 luminance premultiplied by
    /// alpha (`round(lum * a / 255)`), matching the Python extractor.
    pub fn gray_on_black(&self) -> Vec<u8> {
        self.pixels
            .chunks_exact(4)
            .map(|px| {
                let r = px[0] as u32;
                let g = px[1] as u32;
                let b = px[2] as u32;
                let lum = ((r * 19595 + g * 38470 + b * 7471 + 0x8000) >> 16).min(255) as f64;
                let a = px[3] as f64;
                (lum * a / 255.0).round_ties_even().clamp(0.0, 255.0) as u8
            })
            .collect()
    }

    /// Pillow-compatible premultiplied Lanczos3 RGBA resize.
    pub fn resize_lanczos(&self, width: u32, height: u32) -> Result<Self, SvgRasterError> {
        if width == 0 || height == 0 {
            return Err(SvgRasterError::Invalid("zero target size".to_string()));
        }
        let pixels = resample_rgba_lanczos(&self.pixels, self.width, self.height, width, height);
        Ok(Self {
            width,
            height,
            pixels,
        })
    }

    /// Pillow LANCZOS RGBA bytes for a target size (helper for parity tests).
    pub fn resized_rgba_lanczos(&self, width: u32, height: u32) -> Vec<u8> {
        resample_rgba_lanczos(&self.pixels, self.width, self.height, width, height)
    }
}

#[derive(Clone, Debug)]
struct XmlNode {
    name: String,
    attrs: BTreeMap<String, String>,
    children: Vec<XmlNode>,
}

impl XmlNode {
    fn local_name(&self) -> &str {
        let n = self.name.rsplit('}').next().unwrap_or(&self.name);
        n.rsplit(':').next().unwrap_or(n)
    }

    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.get(name).map(|s| s.as_str())
    }
}

fn decode_xml_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos + 1..];
        if let Some(end) = rest.find(';') {
            let ent = &rest[..end];
            let decoded = match ent {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &rest[end + 1..];
            } else {
                out.push('&');
            }
        } else {
            out.push('&');
        }
    }
    out.push_str(rest);
    out
}

fn parse_xml_document(text: &str) -> Result<XmlNode, SvgRasterError> {
    // The element parser above needs a self-closing aware loop; use a
    // recursive scanner directly here instead.
    let mut pos = 0usize;
    skip_prolog_at(text, &mut pos)?;
    let (node, _end) = parse_element_at(text, pos)?;
    Ok(node)
}

fn skip_prolog_at(text: &str, pos: &mut usize) -> Result<(), SvgRasterError> {
    let bytes = text.as_bytes();
    loop {
        while *pos < bytes.len() && bytes[*pos].is_ascii_whitespace() {
            *pos += 1;
        }
        if *pos >= bytes.len() {
            return Err(SvgRasterError::Invalid("no XML element found".to_string()));
        }
        if text[*pos..].starts_with("<?") {
            let rel = text[*pos..]
                .find("?>")
                .ok_or_else(|| SvgRasterError::Invalid("unterminated PI".to_string()))?;
            *pos += rel + 2;
        } else if text[*pos..].starts_with("<!--") {
            let rel = text[*pos..]
                .find("-->")
                .ok_or_else(|| SvgRasterError::Invalid("unterminated comment".to_string()))?;
            *pos += rel + 3;
        } else if text[*pos..].starts_with("<!") {
            let mut quote: Option<u8> = None;
            let mut bracket = 0usize;
            *pos += 2;
            let mut closed = false;
            while *pos < bytes.len() {
                let b = bytes[*pos];
                *pos += 1;
                if let Some(q) = quote {
                    if b == q {
                        quote = None;
                    }
                    continue;
                }
                match b {
                    b'"' | b'\'' => quote = Some(b),
                    b'[' => bracket += 1,
                    b']' => bracket = bracket.saturating_sub(1),
                    b'>' if bracket == 0 => {
                        closed = true;
                        break;
                    }
                    _ => {}
                }
            }
            if !closed {
                return Err(SvgRasterError::Invalid(
                    "unterminated declaration".to_string(),
                ));
            }
        } else if bytes[*pos] == b'<' {
            return Ok(());
        } else if let Some(rel) = text[*pos..].find('<') {
            *pos += rel;
        } else {
            return Err(SvgRasterError::Invalid("no XML element found".to_string()));
        }
    }
}

fn read_xml_name(text: &str, pos: &mut usize) -> Result<String, SvgRasterError> {
    let bytes = text.as_bytes();
    let start = *pos;
    while *pos < bytes.len() {
        let b = bytes[*pos];
        if b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'=') {
            break;
        }
        *pos += 1;
    }
    if *pos == start {
        return Err(SvgRasterError::Invalid("empty XML name".to_string()));
    }
    Ok(text[start..*pos].to_string())
}

fn parse_element_at(text: &str, start_pos: usize) -> Result<(XmlNode, usize), SvgRasterError> {
    let bytes = text.as_bytes();
    let mut pos = start_pos;
    if pos >= bytes.len() || bytes[pos] != b'<' {
        return Err(SvgRasterError::Invalid("expected '<'".to_string()));
    }
    pos += 1;
    if pos < bytes.len() && bytes[pos] == b'/' {
        return Err(SvgRasterError::Invalid(
            "unexpected closing tag".to_string(),
        ));
    }
    let name = read_xml_name(text, &mut pos)?;
    let mut attrs: BTreeMap<String, String> = BTreeMap::new();
    let self_closing;
    loop {
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= bytes.len() {
            return Err(SvgRasterError::Invalid(format!(
                "unterminated start tag <{name}>"
            )));
        }
        if bytes[pos] == b'>' {
            pos += 1;
            self_closing = false;
            break;
        }
        if bytes[pos] == b'/' {
            if pos + 1 < bytes.len() && bytes[pos + 1] == b'>' {
                pos += 2;
                self_closing = true;
                break;
            }
            return Err(SvgRasterError::Invalid(format!(
                "malformed '/' in <{name}>"
            )));
        }
        let attr_name = read_xml_name(text, &mut pos)?;
        while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
            pos += 1;
        }
        let mut value = String::new();
        if pos < bytes.len() && bytes[pos] == b'=' {
            pos += 1;
            while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                pos += 1;
            }
            if pos >= bytes.len() {
                return Err(SvgRasterError::Invalid(format!(
                    "missing attribute value for {attr_name}"
                )));
            }
            let q = bytes[pos];
            if q == b'"' || q == b'\'' {
                pos += 1;
                let val_start = pos;
                while pos < bytes.len() && bytes[pos] != q {
                    pos += 1;
                }
                if pos >= bytes.len() {
                    return Err(SvgRasterError::Invalid(format!(
                        "unterminated attribute value for {attr_name}"
                    )));
                }
                value = decode_xml_entities(&text[val_start..pos]);
                pos += 1;
            } else {
                let val_start = pos;
                while pos < bytes.len()
                    && !bytes[pos].is_ascii_whitespace()
                    && !matches!(bytes[pos], b'>' | b'/' | b'?')
                {
                    pos += 1;
                }
                value = decode_xml_entities(&text[val_start..pos]);
            }
        }
        attrs.insert(attr_name, value);
    }
    let mut children = Vec::new();
    if !self_closing {
        loop {
            // Skip whitespace/text until next markup.
            while pos < bytes.len() && bytes[pos] != b'<' {
                pos += 1;
            }
            if pos >= bytes.len() {
                return Err(SvgRasterError::Invalid(format!(
                    "unclosed element <{name}>"
                )));
            }
            if text[pos..].starts_with("<!--") {
                let rel = text[pos..]
                    .find("-->")
                    .ok_or_else(|| SvgRasterError::Invalid("unterminated comment".to_string()))?;
                pos += rel + 3;
                continue;
            }
            if text[pos..].starts_with("<?") {
                let rel = text[pos..]
                    .find("?>")
                    .ok_or_else(|| SvgRasterError::Invalid("unterminated PI".to_string()))?;
                pos += rel + 2;
                continue;
            }
            if text[pos..].starts_with("<![CDATA[") {
                let rel = text[pos..]
                    .find("]]>")
                    .ok_or_else(|| SvgRasterError::Invalid("unterminated CDATA".to_string()))?;
                pos += rel + 3;
                continue;
            }
            if text[pos..].starts_with("<!") {
                let mut q: Option<u8> = None;
                let mut bracket = 0usize;
                pos += 2;
                let mut closed = false;
                while pos < bytes.len() {
                    let b = bytes[pos];
                    pos += 1;
                    if let Some(qq) = q {
                        if b == qq {
                            q = None;
                        }
                        continue;
                    }
                    match b {
                        b'"' | b'\'' => q = Some(b),
                        b'[' => bracket += 1,
                        b']' => bracket = bracket.saturating_sub(1),
                        b'>' if bracket == 0 => {
                            closed = true;
                            break;
                        }
                        _ => {}
                    }
                }
                if !closed {
                    return Err(SvgRasterError::Invalid(
                        "unterminated declaration".to_string(),
                    ));
                }
                continue;
            }
            if text[pos..].starts_with("</") {
                pos += 2;
                let close_name = read_xml_name(text, &mut pos)?;
                while pos < bytes.len() && bytes[pos].is_ascii_whitespace() {
                    pos += 1;
                }
                if pos >= bytes.len() || bytes[pos] != b'>' {
                    return Err(SvgRasterError::Invalid(format!(
                        "malformed closing tag </{close_name}>"
                    )));
                }
                pos += 1;
                if close_name != name {
                    return Err(SvgRasterError::Invalid(format!(
                        "mismatched closing tag: <{name}> vs </{close_name}>"
                    )));
                }
                break;
            }
            let (child, next_pos) = parse_element_at(text, pos)?;
            children.push(child);
            pos = next_pos;
        }
    }
    Ok((
        XmlNode {
            name,
            attrs,
            children,
        },
        pos,
    ))
}

// --- transforms -------------------------------------------------------------

type Matrix = (f64, f64, f64, f64, f64, f64);

fn mat_mul(a: Matrix, b: Matrix) -> Matrix {
    let (a1, b1, c1, d1, e1, f1) = a;
    let (a2, b2, c2, d2, e2, f2) = b;
    (
        a1 * a2 + c1 * b2,
        b1 * a2 + d1 * b2,
        a1 * c2 + c1 * d2,
        b1 * c2 + d1 * d2,
        a1 * e2 + c1 * f2 + e1,
        b1 * e2 + d1 * f2 + f1,
    )
}

fn apply_tf(tf: Matrix, p: (f64, f64)) -> (f64, f64) {
    let (a, b, c, d, e, f) = tf;
    (a * p.0 + c * p.1 + e, b * p.0 + d * p.1 + f)
}

fn split_numbers(s: &str) -> Vec<f64> {
    s.split(|c: char| c == ',' || c.is_whitespace())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse::<f64>().ok())
        .collect()
}

fn parse_transform(s: &str) -> Result<Matrix, SvgRasterError> {
    let mut res: Matrix = (1.0, 0.0, 0.0, 1.0, 0.0, 0.0);
    let mut rest = s;
    loop {
        let trimmed = rest.trim_start();
        if trimmed.is_empty() {
            break;
        }
        let kinds = ["matrix", "translate", "scale", "rotate"];
        let Some((kind, offset)) = kinds
            .iter()
            .filter_map(|k| trimmed.find(*k).map(|o| (*k, o)))
            .min_by_key(|(_, o)| *o)
        else {
            break;
        };
        rest = &trimmed[offset + kind.len()..];
        let rest_trim = rest.trim_start();
        if !rest_trim.starts_with('(') {
            // Python regex requires '(' after kind; skip if absent.
            rest = rest_trim;
            continue;
        }
        let Some(close) = rest_trim.find(')') else {
            return Err(SvgRasterError::Invalid(format!(
                "unterminated transform {kind}"
            )));
        };
        let inner = &rest_trim[1..close];
        rest = &rest_trim[close + 1..];
        let vals = split_numbers(inner);
        let t: Matrix = match kind {
            "matrix" => {
                if vals.len() != 6 {
                    return Err(SvgRasterError::Invalid(format!(
                        "matrix transform requires 6 values, got {}",
                        vals.len()
                    )));
                }
                (vals[0], vals[1], vals[2], vals[3], vals[4], vals[5])
            }
            "translate" => {
                if vals.is_empty() {
                    return Err(SvgRasterError::Invalid(
                        "translate transform requires values".to_string(),
                    ));
                }
                (1.0, 0.0, 0.0, 1.0, vals[0], *vals.get(1).unwrap_or(&0.0))
            }
            "scale" => {
                if vals.is_empty() {
                    return Err(SvgRasterError::Invalid(
                        "scale transform requires values".to_string(),
                    ));
                }
                (
                    vals[0],
                    0.0,
                    0.0,
                    *vals.get(1).unwrap_or(&vals[0]),
                    0.0,
                    0.0,
                )
            }
            "rotate" => {
                if vals.is_empty() {
                    return Err(SvgRasterError::Invalid(
                        "rotate transform requires values".to_string(),
                    ));
                }
                let a = vals[0].to_radians();
                let (ca, sa) = (a.cos(), a.sin());
                let mut t: Matrix = (ca, sa, -sa, ca, 0.0, 0.0);
                if vals.len() >= 3 {
                    let (cx, cy) = (vals[1], vals[2]);
                    t = mat_mul(
                        (1.0, 0.0, 0.0, 1.0, cx, cy),
                        mat_mul(t, (1.0, 0.0, 0.0, 1.0, -cx, -cy)),
                    );
                }
                t
            }
            _ => unreachable!(),
        };
        res = mat_mul(res, t);
    }
    Ok(res)
}

// --- path parser ------------------------------------------------------------

#[derive(Clone, Debug)]
enum PathToken {
    Cmd(char),
    Num(f64),
}

fn is_path_command(c: char) -> bool {
    matches!(
        c,
        'M' | 'm'
            | 'L'
            | 'l'
            | 'H'
            | 'h'
            | 'V'
            | 'v'
            | 'C'
            | 'c'
            | 'S'
            | 's'
            | 'Q'
            | 'q'
            | 'T'
            | 't'
            | 'A'
            | 'a'
            | 'Z'
            | 'z'
    )
}

fn try_parse_number(s: &str, start: usize) -> Option<(f64, usize)> {
    let bytes = s.as_bytes();
    let mut i = start;
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
    }
    let mut digits_before = 0usize;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
        digits_before += 1;
    }
    let mut digits_after = 0usize;
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
            digits_after += 1;
        }
    }
    if digits_before == 0 && digits_after == 0 {
        return None;
    }
    let mantissa_end = i;
    // Optional exponent only consumed when syntactically complete.
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        } else {
            i = mantissa_end;
        }
    }
    let substr = &s[start..i];
    substr.parse::<f64>().ok().map(|v| (v, i))
}

fn tokenize_path(d: &str) -> Vec<PathToken> {
    let mut tokens = Vec::new();
    let chars: Vec<(usize, char)> = d.char_indices().collect();
    let mut byte_pos = 0usize;
    while byte_pos < d.len() {
        let ch = d[byte_pos..].chars().next().unwrap();
        if is_path_command(ch) {
            tokens.push(PathToken::Cmd(ch));
            byte_pos += ch.len_utf8();
        } else if ch == '+' || ch == '-' || ch == '.' || ch.is_ascii_digit() {
            if let Some((v, end)) = try_parse_number(d, byte_pos) {
                tokens.push(PathToken::Num(v));
                byte_pos = end;
            } else {
                byte_pos += ch.len_utf8();
            }
        } else {
            byte_pos += ch.len_utf8();
        }
    }
    let _ = chars;
    tokens
}

fn parse_path(d: &str) -> Result<Vec<Vec<(f64, f64)>>, SvgRasterError> {
    let tokens = tokenize_path(d);
    let mut i = 0usize;
    let mut cmd: Option<char> = None;
    let mut x = 0.0f64;
    let mut y = 0.0f64;
    let mut sx = 0.0f64;
    let mut sy = 0.0f64;
    let mut lcx: Option<f64> = None;
    let mut lcy: Option<f64> = None;
    let mut last_cmd: Option<char> = None;
    let mut subpaths: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    let take_num = |i: &mut usize| -> Result<f64, SvgRasterError> {
        match tokens.get(*i) {
            Some(PathToken::Num(v)) => {
                let val = *v;
                *i += 1;
                Ok(val)
            }
            _ => Err(SvgRasterError::Invalid(format!(
                "malformed SVG path near token {i}"
            ))),
        }
    };
    while i < tokens.len() {
        if let Some(PathToken::Cmd(c)) = tokens.get(i) {
            cmd = Some(*c);
            i += 1;
        }
        let Some(c) = cmd else { break };
        match c {
            'M' | 'm' => {
                if !cur.is_empty() {
                    subpaths.push(std::mem::take(&mut cur));
                }
                let x0 = take_num(&mut i)?;
                let y0 = take_num(&mut i)?;
                if c == 'm' {
                    x += x0;
                    y += y0;
                } else {
                    x = x0;
                    y = y0;
                }
                sx = x;
                sy = y;
                cur.push((x, y));
                last_cmd = Some('M');
                cmd = Some(if c == 'm' { 'l' } else { 'L' });
                lcx = None;
                lcy = None;
            }
            'L' | 'l' => {
                let x0 = take_num(&mut i)?;
                let y0 = take_num(&mut i)?;
                if c == 'l' {
                    x += x0;
                    y += y0;
                } else {
                    x = x0;
                    y = y0;
                }
                cur.push((x, y));
                lcx = None;
                lcy = None;
                last_cmd = Some('L');
            }
            'H' | 'h' => {
                let x0 = take_num(&mut i)?;
                x = if c == 'h' { x + x0 } else { x0 };
                cur.push((x, y));
                lcx = None;
                lcy = None;
                last_cmd = Some('L');
            }
            'V' | 'v' => {
                let y0 = take_num(&mut i)?;
                y = if c == 'v' { y + y0 } else { y0 };
                cur.push((x, y));
                lcx = None;
                lcy = None;
                last_cmd = Some('L');
            }
            'C' | 'c' => {
                let p0 = take_num(&mut i)?;
                let p1 = take_num(&mut i)?;
                let p2 = take_num(&mut i)?;
                let p3 = take_num(&mut i)?;
                let p4 = take_num(&mut i)?;
                let p5 = take_num(&mut i)?;
                let (x1, y1, x2, y2, x3, y3) = if c == 'c' {
                    (x + p0, y + p1, x + p2, y + p3, x + p4, y + p5)
                } else {
                    (p0, p1, p2, p3, p4, p5)
                };
                for k in 1..=16 {
                    let tt = k as f64 / 16.0;
                    let mt = 1.0 - tt;
                    let bx = mt.powi(3) * x
                        + 3.0 * mt * mt * tt * x1
                        + 3.0 * mt * tt * tt * x2
                        + tt.powi(3) * x3;
                    let by = mt.powi(3) * y
                        + 3.0 * mt * mt * tt * y1
                        + 3.0 * mt * tt * tt * y2
                        + tt.powi(3) * y3;
                    cur.push((bx, by));
                }
                lcx = Some(x2);
                lcy = Some(y2);
                x = x3;
                y = y3;
                last_cmd = Some('C');
            }
            'S' | 's' => {
                let p0 = take_num(&mut i)?;
                let p1 = take_num(&mut i)?;
                let p2 = take_num(&mut i)?;
                let p3 = take_num(&mut i)?;
                let (x2, y2, x3, y3) = if c == 's' {
                    (x + p0, y + p1, x + p2, y + p3)
                } else {
                    (p0, p1, p2, p3)
                };
                let (x1, y1) = if matches!(last_cmd, Some('C') | Some('S')) && lcx.is_some() {
                    (2.0 * x - lcx.unwrap_or(x), 2.0 * y - lcy.unwrap_or(y))
                } else {
                    (x, y)
                };
                for k in 1..=16 {
                    let tt = k as f64 / 16.0;
                    let mt = 1.0 - tt;
                    let bx = mt.powi(3) * x
                        + 3.0 * mt * mt * tt * x1
                        + 3.0 * mt * tt * tt * x2
                        + tt.powi(3) * x3;
                    let by = mt.powi(3) * y
                        + 3.0 * mt * mt * tt * y1
                        + 3.0 * mt * tt * tt * y2
                        + tt.powi(3) * y3;
                    cur.push((bx, by));
                }
                lcx = Some(x2);
                lcy = Some(y2);
                x = x3;
                y = y3;
                last_cmd = Some('S');
            }
            'Z' | 'z' => {
                if !cur.is_empty() {
                    if (x, y) != (sx, sy) {
                        cur.push((sx, sy));
                    }
                    subpaths.push(std::mem::take(&mut cur));
                }
                x = sx;
                y = sy;
                lcx = None;
                lcy = None;
                last_cmd = Some('Z');
                cmd = None;
            }
            'Q' | 'q' | 'T' | 't' | 'A' | 'a' => {
                return Err(SvgRasterError::Invalid(format!(
                    "unsupported SVG path command {c:?}"
                )));
            }
            _ => {}
        }
    }
    if !cur.is_empty() {
        subpaths.push(cur);
    }
    Ok(subpaths)
}

// --- fill mask / rasterizer -------------------------------------------------

struct Edge {
    y0: f64,
    y1: f64,
    x0: f64,
    slope: f64,
    dir: i32,
}

fn fill_mask(polys: &[Vec<(f64, f64)>], width: usize, height: usize, rule: &str) -> Vec<bool> {
    let mut mask = vec![false; width * height];
    let mut edges: Vec<Edge> = Vec::new();
    for poly in polys {
        let n = poly.len();
        if n < 2 {
            continue;
        }
        for i in 0..n {
            let (x0, y0) = poly[i];
            let (x1, y1) = poly[(i + 1) % n];
            if y0 == y1 {
                continue;
            }
            if y0 < y1 {
                edges.push(Edge {
                    y0,
                    y1,
                    x0,
                    slope: (x1 - x0) / (y1 - y0),
                    dir: 1,
                });
            } else {
                edges.push(Edge {
                    y0: y1,
                    y1: y0,
                    x0: x1,
                    slope: (x0 - x1) / (y0 - y1),
                    dir: -1,
                });
            }
        }
    }
    if edges.is_empty() || width == 0 || height == 0 {
        return mask;
    }
    let min_y = edges.iter().map(|e| e.y0).fold(f64::INFINITY, f64::min);
    let max_y = edges.iter().map(|e| e.y1).fold(f64::NEG_INFINITY, f64::max);
    let ymin = (min_y.floor() as i64).max(0);
    let ymax = (max_y.ceil() as i64).min(height as i64 - 1);
    if ymax < ymin {
        return mask;
    }
    for y in ymin..=ymax {
        let yc = y as f64 + 0.5;
        let mut xs: Vec<(f64, i32)> = edges
            .iter()
            .filter(|e| e.y0 <= yc && yc < e.y1)
            .map(|e| (e.x0 + (yc - e.y0) * e.slope, e.dir))
            .collect();
        if xs.is_empty() {
            continue;
        }
        xs.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        let row = y as usize * width;
        if rule == "evenodd" {
            let mut k = 0usize;
            while k + 1 < xs.len() {
                let xa = xs[k].0;
                let xb = xs[k + 1].0;
                let ia = (xa - 0.5).ceil() as i64;
                let ib = (xb - 0.5).floor() as i64;
                let ia = ia.max(0);
                let ib = ib.min(width as i64 - 1);
                if ib >= ia {
                    for x in ia..=ib {
                        mask[row + x as usize] = true;
                    }
                }
                k += 2;
            }
        } else {
            let mut wind = 0i32;
            let mut start: Option<f64> = None;
            for (x, dir) in &xs {
                let prev = wind;
                wind += *dir;
                if prev == 0 && wind != 0 {
                    start = Some(*x);
                } else if prev != 0 && wind == 0 {
                    if let Some(start_x) = start {
                        let ia = (start_x - 0.5).ceil() as i64;
                        let ib = (*x - 0.5).floor() as i64;
                        let ia = ia.max(0);
                        let ib = ib.min(width as i64 - 1);
                        if ib >= ia {
                            for xx in ia..=ib {
                                mask[row + xx as usize] = true;
                            }
                        }
                    }
                    start = None;
                }
            }
        }
    }
    mask
}

fn parse_fill_luma(fill: Option<&str>) -> f64 {
    let Some(fill) = fill else { return 255.0 };
    if fill.is_empty() || fill == "none" {
        return 255.0;
    }
    let fill = fill.trim();
    if let Some(hex) = fill.strip_prefix('#') {
        let hex = if hex.len() == 3 {
            hex.chars().flat_map(|c| [c, c]).collect::<String>()
        } else {
            hex.to_string()
        };
        if hex.len() >= 6 {
            if let (Ok(r), Ok(g), Ok(b)) = (
                u8::from_str_radix(&hex[0..2], 16),
                u8::from_str_radix(&hex[2..4], 16),
                u8::from_str_radix(&hex[4..6], 16),
            ) {
                return (r as f64 * 299.0 + g as f64 * 587.0 + b as f64 * 114.0) / 1000.0;
            }
        }
        return 255.0;
    }
    if fill.starts_with("url(") {
        return 255.0;
    }
    if fill == "white" {
        return 255.0;
    }
    255.0
}

fn parse_attr_f64(node: &XmlNode, name: &str, default: f64) -> Result<f64, SvgRasterError> {
    match node.attr(name) {
        Some(v) => v
            .trim()
            .parse::<f64>()
            .map_err(|_| SvgRasterError::Invalid(format!("invalid number for {name}: {v}"))),
        None => Ok(default),
    }
}

/// Rasterize SVG XML to a tightly-cropped RGBA image at `target_height`.
pub fn rasterize_svg(
    xml_text: &str,
    target_height: u32,
    supersample: u32,
) -> Result<RgbaImage, SvgRasterError> {
    if target_height == 0 || supersample == 0 {
        return Err(SvgRasterError::Invalid(
            "target height and supersample must be positive".to_string(),
        ));
    }
    let root = parse_xml_document(xml_text)?;
    let (vx, vy, vw, vh) = if let Some(vb) = root.attr("viewBox") {
        let nums: Vec<f64> = vb
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter(|p| !p.is_empty())
            .map(|p| p.parse::<f64>())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| SvgRasterError::Invalid("invalid SVG viewBox number".to_string()))?;
        if nums.len() != 4 {
            return Err(SvgRasterError::Invalid(
                "SVG viewBox must have 4 numbers".to_string(),
            ));
        }
        (nums[0], nums[1], nums[2], nums[3])
    } else {
        let width_str = root.attr("width").unwrap_or("32").replace("px", "");
        let height_str = root.attr("height").unwrap_or("32").replace("px", "");
        let w = width_str
            .trim()
            .parse::<f64>()
            .map_err(|_| SvgRasterError::Invalid("invalid SVG width".to_string()))?;
        let h = height_str
            .trim()
            .parse::<f64>()
            .map_err(|_| SvgRasterError::Invalid("invalid SVG height".to_string()))?;
        (0.0, 0.0, w, h)
    };
    if vw <= 0.0 || vh <= 0.0 {
        return Err(SvgRasterError::Invalid("invalid SVG viewBox".to_string()));
    }
    let out_h = target_height;
    let out_w = (vw * out_h as f64 / vh).round_ties_even().max(1.0) as u32;
    let big_w = out_w
        .checked_mul(supersample)
        .ok_or_else(|| SvgRasterError::Invalid("raster width overflow".to_string()))?;
    let big_h = out_h
        .checked_mul(supersample)
        .ok_or_else(|| SvgRasterError::Invalid("raster height overflow".to_string()))?;
    let mut acc_rgb = vec![0.0f64; (out_w * out_h) as usize];
    let mut acc_a = vec![0.0f64; (out_w * out_h) as usize];

    fn walk(
        node: &XmlNode,
        tf: Matrix,
        opacity: f64,
        vx: f64,
        vy: f64,
        vw: f64,
        vh: f64,
        big_w: u32,
        big_h: u32,
        out_w: u32,
        out_h: u32,
        acc_rgb: &mut [f64],
        acc_a: &mut [f64],
    ) -> Result<(), SvgRasterError> {
        let tag = node.local_name();
        let mytf = mat_mul(tf, parse_transform(node.attr("transform").unwrap_or(""))?);
        let op = opacity * parse_attr_f64(node, "opacity", 1.0)?;
        if tag == "svg" || tag == "g" {
            for child in &node.children {
                walk(
                    child, mytf, op, vx, vy, vw, vh, big_w, big_h, out_w, out_h, acc_rgb, acc_a,
                )?;
            }
            return Ok(());
        }
        let fill = node.attr("fill").unwrap_or("#000000");
        if fill == "none" {
            return Ok(());
        }
        let luma = parse_fill_luma(Some(fill));
        let polys: Vec<Vec<(f64, f64)>> = match tag {
            "path" => {
                let to_px = |p: (f64, f64)| -> (f64, f64) {
                    let q = apply_tf(mytf, p);
                    (
                        (q.0 - vx) * big_w as f64 / vw,
                        (q.1 - vy) * big_h as f64 / vh,
                    )
                };
                let mut out_polys = Vec::new();
                for sub in parse_path(node.attr("d").unwrap_or(""))? {
                    out_polys.push(sub.into_iter().map(to_px).collect());
                }
                out_polys
            }
            "polygon" => {
                let nums: Vec<f64> = node
                    .attr("points")
                    .unwrap_or("")
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|p| !p.is_empty())
                    .map(|p| p.parse::<f64>())
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|_| SvgRasterError::Invalid("invalid polygon point".to_string()))?;
                if nums.len() % 2 != 0 {
                    return Err(SvgRasterError::Invalid(
                        "odd polygon point count".to_string(),
                    ));
                }
                let mut poly = Vec::with_capacity(nums.len() / 2);
                for i in (0..nums.len()).step_by(2) {
                    let p = apply_tf(mytf, (nums[i], nums[i + 1]));
                    poly.push((
                        (p.0 - vx) * big_w as f64 / vw,
                        (p.1 - vy) * big_h as f64 / vh,
                    ));
                }
                vec![poly]
            }
            "rect" => {
                let x = parse_attr_f64(node, "x", 0.0)?;
                let y = parse_attr_f64(node, "y", 0.0)?;
                let w = parse_attr_f64(node, "width", 0.0)?;
                let h = parse_attr_f64(node, "height", 0.0)?;
                let corners = [(x, y), (x + w, y), (x + w, y + h), (x, y + h)];
                let mut poly = Vec::with_capacity(4);
                for c in corners {
                    let p = apply_tf(mytf, c);
                    poly.push((
                        (p.0 - vx) * big_w as f64 / vw,
                        (p.1 - vy) * big_h as f64 / vh,
                    ));
                }
                vec![poly]
            }
            _ => return Ok(()),
        };
        let rule = node.attr("fill-rule").unwrap_or("nonzero");
        let mask = fill_mask(&polys, big_w as usize, big_h as usize, rule);
        // Resample supersampled mask to output resolution with Pillow LANCZOS.
        let pixels: Vec<u8> = mask.iter().map(|v| if *v { 255 } else { 0 }).collect();
        let mask_img = GrayImage {
            width: big_w,
            height: big_h,
            pixels,
        };
        let cover = mask_img
            .resample_lanczos(out_w, out_h)
            .map_err(|e| SvgRasterError::Invalid(e.to_string()))?;
        let opacity_clamped = op.clamp(0.0, 1.0);
        for (i, &c) in cover.pixels.iter().enumerate() {
            if c == 0 {
                continue;
            }
            let sa = (c as f64 / 255.0) * opacity_clamped;
            if sa <= 0.0 {
                continue;
            }
            let da = acc_a[i];
            let out_a = sa + da * (1.0 - sa);
            if out_a > 0.0 {
                acc_rgb[i] = (luma * sa + acc_rgb[i] * da * (1.0 - sa)) / out_a;
                acc_a[i] = out_a;
            }
        }
        Ok(())
    }

    walk(
        &root,
        (1.0, 0.0, 0.0, 1.0, 0.0, 0.0),
        1.0,
        vx,
        vy,
        vw,
        vh,
        big_w,
        big_h,
        out_w,
        out_h,
        &mut acc_rgb,
        &mut acc_a,
    )?;
    let n = (out_w * out_h) as usize;
    let mut full = Vec::with_capacity(n * 4);
    for i in 0..n {
        let a = acc_a[i].clamp(0.0, 1.0);
        let rgb = if acc_rgb[i] <= 0.0 { 255.0 } else { acc_rgb[i] };
        let rgb_b = rgb.round_ties_even().clamp(0.0, 255.0) as u8;
        let a_b = (a * 255.0).round_ties_even().clamp(0.0, 255.0) as u8;
        full.extend_from_slice(&[rgb_b, rgb_b, rgb_b, a_b]);
    }
    let mut min_x = out_w;
    let mut min_y = out_h;
    let mut max_x = 0u32;
    let mut max_y = 0u32;
    let mut any = false;
    for y in 0..out_h {
        for x in 0..out_w {
            let idx = ((y * out_w + x) * 4 + 3) as usize;
            if full[idx] > 0 {
                any = true;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if !any {
        return Err(SvgRasterError::Invalid(
            "SVG rendered fully transparent".to_string(),
        ));
    }
    let cw = max_x - min_x + 1;
    let ch = max_y - min_y + 1;
    let mut cropped = Vec::with_capacity((cw * ch * 4) as usize);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            let idx = ((y * out_w + x) * 4) as usize;
            cropped.extend_from_slice(&full[idx..idx + 4]);
        }
    }
    RgbaImage::new(cw, ch, cropped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn sha256_hex(data: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(data);
        hex::encode(h.finalize())
    }

    #[test]
    fn rasterizes_synthetic_svg_matches_pillow_reference() {
        let svg = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"32\" height=\"20\" viewBox=\"0 0 32 20\">",
            "<rect x=\"2\" y=\"2\" width=\"28\" height=\"16\" fill=\"#FFFFFF\"/>",
            "<path fill=\"#FFFFFF\" fill-rule=\"evenodd\" d=\"M8 6 H24 V14 H8 Z M12 9 H20 V11 H12 Z\"/>",
            "</svg>"
        );
        let im = rasterize_svg(svg, 40, 4).unwrap();
        assert_eq!((im.width, im.height), (62, 38));
        assert_eq!(
            sha256_hex(im.as_rgba_bytes()),
            "0bd3e4b84e19e5c8a170bb81551fd2c7e92ba623780c1f736c2c349747356280"
        );
        assert_eq!(
            sha256_hex(&im.alpha_bytes()),
            "0a7ef37fa2e4de2c1ad269345907a360dcdcc237a4dea7870b738e27de3d7592"
        );
        assert_eq!(
            sha256_hex(&im.gray_on_black()),
            "0a7ef37fa2e4de2c1ad269345907a360dcdcc237a4dea7870b738e27de3d7592"
        );
        let scaled = im.resize_lanczos(26, 16).unwrap();
        assert_eq!((scaled.width, scaled.height), (26, 16));
        assert_eq!(
            sha256_hex(&scaled.pixels),
            "5dd072e51186f2688f5b8497fd4d7c9da711f842f9d25bec7f4988c8bf9ac5d7"
        );
        // Deterministic repeat.
        assert_eq!(rasterize_svg(svg, 40, 4).unwrap(), im);
        // Fully transparent SVG rejected.
        assert!(rasterize_svg(
            "<svg width=\"4\" height=\"4\"><rect x=\"1\" y=\"1\" width=\"1\" height=\"1\" fill=\"none\"/></svg>",
            8,
            4
        )
        .is_err());
    }

    #[test]
    fn parses_transforms_polygons_and_xml_prolog() {
        let svg = concat!(
            "<?xml version=\"1.0\"?>",
            "<!-- synthetic comment -->",
            "<!DOCTYPE svg PUBLIC \"-//W3C//DTD SVG 1.1//EN\" \"http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd\">",
            "<svg viewBox=\"0 0 20 10\"><g transform=\"translate(2,1) rotate(20)\">",
            "<polygon points=\"1,1 8,1 8,8 1,8\" fill=\"#808080\"/>",
            "</g></svg>"
        );
        let im = rasterize_svg(svg, 32, 4).unwrap();
        assert_eq!((im.width, im.height), (32, 27));
        assert_eq!(
            sha256_hex(im.as_rgba_bytes()),
            "04ce115fe42b824eedd1b47902262e73667370511d39c2d40b1d1bc7895b455b"
        );
        let subs = parse_path("M0 0 L10 0 L10 10 z").unwrap();
        assert_eq!(subs.len(), 1);
        assert_eq!(subs[0].len(), 4);
        assert!(parse_path("M0 0 Q1 1 2 2").is_err());
        assert!(parse_xml_document("<svg><g></svg>").is_err());
        assert!(parse_transform("matrix(1 0 0 1 0 0)").is_ok());
    }

    #[test]
    fn element_and_group_opacity_composite_like_pillow() {
        let svg = concat!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"16\" height=\"16\" viewBox=\"0 0 16 16\">",
            "<rect x=\"1\" y=\"1\" width=\"10\" height=\"10\" fill=\"#FFFFFF\"/>",
            "<rect x=\"6\" y=\"6\" width=\"8\" height=\"8\" fill=\"#808080\" opacity=\"0.5\"/>",
            "<g opacity=\"0.5\"><rect x=\"10\" y=\"1\" width=\"5\" height=\"4\" fill=\"#FFFFFF\"/></g>",
            "</svg>"
        );
        let im = rasterize_svg(svg, 24, 4).unwrap();
        assert_eq!((im.width, im.height), (22, 21));
        assert_eq!(
            sha256_hex(im.as_rgba_bytes()),
            "75e672eb6efde22ae1366b035c445f00dd7a36849fdcd827ff6c737f7eda1e4f"
        );
    }

    #[test]
    fn rgba_premult_resize_matches_pillow_reference() {
        let mut pixels = Vec::new();
        for y in 0..5u32 {
            for x in 0..7u32 {
                pixels.extend_from_slice(&[
                    ((x * 37 + y * 53 + 11) % 256) as u8,
                    ((x * 41 + y * 31 + 7) % 256) as u8,
                    ((x * 29 + y * 71 + 3) % 256) as u8,
                    ((x * 23 + y * 59 + 5) % 256) as u8,
                ]);
            }
        }
        let img = RgbaImage::new(7, 5, pixels).unwrap();
        let scaled = img.resize_lanczos(4, 3).unwrap();
        // Pillow 12.1.1 `resize(..., LANCZOS)` RGBA reference bytes.
        assert_eq!(
            scaled.pixels,
            vec![
                16, 24, 0, 31, 100, 85, 119, 66, 205, 196, 161, 123, 168, 177, 204, 168, 141, 86,
                181, 139, 190, 170, 159, 193, 95, 189, 85, 190, 59, 40, 107, 112, 215, 121, 140,
                162, 154, 215, 65, 117, 39, 129, 76, 77, 189, 72, 179, 74
            ]
        );
    }
}

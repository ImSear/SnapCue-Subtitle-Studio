//! Full model of an ASS style and management operations on a document's styles
//! (rename, duplicate, delete with reassignment, move, import). Pure logic, no UI.

use super::styles::STYLE_FORMAT;
use searsub_contracts::{AssSection, Document, Result, error, t, tf};

/// ASS color with alpha. `a = 0` is opaque (as in ASS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssColor {
    pub a: u8,
    pub b: u8,
    pub g: u8,
    pub r: u8,
}

impl AssColor {
    pub const WHITE: AssColor = AssColor { a: 0, b: 255, g: 255, r: 255 };
    pub const BLACK: AssColor = AssColor { a: 0, b: 0, g: 0, r: 0 };

    pub fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { a: 0, b, g, r }
    }
}

/// Parses `&HAABBGGRR&`, `&HBBGGRR&` (leading zeros may be missing), `$AABBGGRR` and
/// the decimal integer that some older styles use.
pub fn parse_ass_color(text: &str) -> Option<AssColor> {
    let t = text.trim();
    let value: u64 = if let Some(hex) = t.strip_prefix("&H").or_else(|| t.strip_prefix("&h")).or_else(|| t.strip_prefix('$')) {
        let hex = hex.trim_end_matches('&');
        if hex.is_empty() || hex.len() > 8 {
            return None;
        }
        u64::from_str_radix(hex, 16).ok()?
    } else if let Ok(n) = t.parse::<i64>() {
        (n as u64) & 0xFFFF_FFFF
    } else {
        return None;
    };
    Some(AssColor {
        a: (value >> 24) as u8,
        b: (value >> 16) as u8,
        g: (value >> 8) as u8,
        r: value as u8,
    })
}

/// Format of the `Style:` lines: `&HAABBGGRR`.
pub fn format_ass_color(c: AssColor) -> String {
    format!("&H{:02X}{:02X}{:02X}{:02X}", c.a, c.b, c.g, c.r)
}

/// Format of the override tags: `&HBBGGRR&`.
pub fn format_ass_override(c: AssColor) -> String {
    format!("&H{:02X}{:02X}{:02X}&", c.b, c.g, c.r)
}

/// A style from `[V4+ Styles]`.
#[derive(Debug, Clone, PartialEq)]
pub struct StyleDef {
    pub name: String,
    pub fontname: String,
    pub fontsize: f32,
    pub primary: AssColor,
    pub secondary: AssColor,
    pub outline_color: AssColor,
    pub back: AssColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    pub scale_x: f32,
    pub scale_y: f32,
    pub spacing: f32,
    pub angle: f32,
    /// 1 = outline and shadow, 3 = opaque box.
    pub border_style: u8,
    pub outline: f32,
    pub shadow: f32,
    pub alignment: u8,
    pub margin_l: i32,
    pub margin_r: i32,
    pub margin_v: i32,
    pub encoding: i32,
}

impl StyleDef {
    /// Arial 48, white, border 2, shadow 1, alignment 2, margins 20/20/30.
    pub fn default_style() -> Self {
        Self {
            name: "Default".to_owned(),
            fontname: "Arial".to_owned(),
            fontsize: 48.0,
            primary: AssColor::WHITE,
            secondary: AssColor { a: 0, b: 0, g: 0, r: 255 },
            outline_color: AssColor::BLACK,
            back: AssColor { a: 0x80, b: 0, g: 0, r: 0 },
            bold: false,
            italic: false,
            underline: false,
            strikeout: false,
            scale_x: 100.0,
            scale_y: 100.0,
            spacing: 0.0,
            angle: 0.0,
            border_style: 1,
            outline: 2.0,
            shadow: 1.0,
            alignment: 2,
            margin_l: 20,
            margin_r: 20,
            margin_v: 30,
            encoding: 1,
        }
    }

    /// Parses `Name,Font,…` (without the `Style:` prefix) according to the order of `format`.
    pub fn parse(line: &str, format: &[String]) -> Result<Self> {
        let fields: Vec<&str> = line.splitn(format.len().max(1), ',').collect();
        let mut style = Self::default_style();
        let mut named = false;
        for (index, key) in format.iter().enumerate() {
            let Some(raw) = fields.get(index) else { break };
            let value = raw.trim();
            let num = |default: f32| value.parse::<f32>().unwrap_or(default);
            let int = |default: i32| value.parse::<f32>().map(|v| v.round() as i32).unwrap_or(default);
            let flag = |default: bool| value.parse::<f32>().map(|v| v != 0.0).unwrap_or(default);
            let color = |default: AssColor| parse_ass_color(value).unwrap_or(default);
            match key.trim().to_ascii_lowercase().as_str() {
                "name" => {
                    style.name = value.to_owned();
                    named = true;
                }
                "fontname" => style.fontname = value.to_owned(),
                "fontsize" => style.fontsize = num(style.fontsize),
                "primarycolour" | "primarycolor" => style.primary = color(style.primary),
                "secondarycolour" | "secondarycolor" => style.secondary = color(style.secondary),
                "outlinecolour" | "outlinecolor" | "tertiarycolour" => style.outline_color = color(style.outline_color),
                "backcolour" | "backcolor" => style.back = color(style.back),
                "bold" => style.bold = flag(false),
                "italic" => style.italic = flag(false),
                "underline" => style.underline = flag(false),
                "strikeout" => style.strikeout = flag(false),
                "scalex" => style.scale_x = num(100.0),
                "scaley" => style.scale_y = num(100.0),
                "spacing" => style.spacing = num(0.0),
                "angle" => style.angle = num(0.0),
                "borderstyle" => style.border_style = int(1).clamp(0, 255) as u8,
                "outline" => style.outline = num(style.outline),
                "shadow" => style.shadow = num(style.shadow),
                "alignment" => style.alignment = int(2).clamp(1, 11) as u8,
                "marginl" => style.margin_l = int(0),
                "marginr" => style.margin_r = int(0),
                "marginv" => style.margin_v = int(0),
                "encoding" => style.encoding = int(1),
                _ => {}
            }
        }
        if !named || style.name.is_empty() {
            return Err(error(t!("Estilo sin nombre")));
        }
        Ok(style)
    }

    /// Serializes as `Name,Font,…` (without `Style:`) in the order of `format`.
    pub fn to_line(&self, format: &[String]) -> String {
        let flag = |v: bool| if v { "-1" } else { "0" }.to_owned();
        format
            .iter()
            .map(|key| match key.trim().to_ascii_lowercase().as_str() {
                "name" => self.name.clone(),
                "fontname" => self.fontname.clone(),
                "fontsize" => fmt_f(self.fontsize),
                "primarycolour" | "primarycolor" => format_ass_color(self.primary),
                "secondarycolour" | "secondarycolor" => format_ass_color(self.secondary),
                "outlinecolour" | "outlinecolor" | "tertiarycolour" => format_ass_color(self.outline_color),
                "backcolour" | "backcolor" => format_ass_color(self.back),
                "bold" => flag(self.bold),
                "italic" => flag(self.italic),
                "underline" => flag(self.underline),
                "strikeout" => flag(self.strikeout),
                "scalex" => fmt_f(self.scale_x),
                "scaley" => fmt_f(self.scale_y),
                "spacing" => fmt_f(self.spacing),
                "angle" => fmt_f(self.angle),
                "borderstyle" => self.border_style.to_string(),
                "outline" => fmt_f(self.outline),
                "shadow" => fmt_f(self.shadow),
                "alignment" => self.alignment.to_string(),
                "marginl" => self.margin_l.to_string(),
                "marginr" => self.margin_r.to_string(),
                "marginv" => self.margin_v.to_string(),
                "encoding" => self.encoding.to_string(),
                _ => "0".to_owned(),
            })
            .collect::<Vec<_>>()
            .join(",")
    }
}

/// Number without extra trailing zeros (`48`, `2.5`).
pub fn fmt_f(value: f32) -> String {
    let rounded = (value * 1000.0).round() / 1000.0;
    if (rounded - rounded.round()).abs() < 1e-6 {
        format!("{}", rounded.round() as i64)
    } else {
        let s = format!("{rounded:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    }
}

/// Default format of the `Style:` lines.
pub fn default_style_format() -> Vec<String> {
    STYLE_FORMAT.split(',').map(|s| s.trim().to_owned()).collect()
}

fn is_styles_section(section: &AssSection) -> bool {
    section.name.eq_ignore_ascii_case("V4+ Styles") || section.name.eq_ignore_ascii_case("V4 Styles")
}

/// Fields of the `Format:` line of the document's styles section.
pub fn style_format(doc: &Document) -> Vec<String> {
    doc.sections
        .iter()
        .filter(|s| is_styles_section(s))
        .flat_map(|s| s.lines.iter())
        .find_map(|l| l.strip_prefix("Format:"))
        .map(|f| f.split(',').map(|s| s.trim().to_owned()).collect())
        .unwrap_or_else(default_style_format)
}

/// All the document's styles, in order.
pub fn styles_of(doc: &Document) -> Vec<StyleDef> {
    let format = style_format(doc);
    doc.sections
        .iter()
        .filter(|s| is_styles_section(s))
        .flat_map(|s| s.lines.iter())
        .filter_map(|l| l.strip_prefix("Style:"))
        .filter_map(|l| StyleDef::parse(l.trim(), &format).ok())
        .collect()
}

/// How many lines of the document use the style `name`.
pub fn style_usage(doc: &Document, name: &str) -> usize {
    doc.lines.iter().filter(|l| l.style.eq_ignore_ascii_case(name)).count()
}

fn style_line_name(line: &str) -> Option<&str> {
    line.strip_prefix("Style:").map(|r| r.split(',').next().unwrap_or("").trim())
}

fn styles_section_mut(doc: &mut Document) -> Option<&mut AssSection> {
    doc.sections.iter_mut().find(|s| is_styles_section(s))
}

fn has_style(doc: &Document, name: &str) -> bool {
    doc.sections
        .iter()
        .filter(|s| is_styles_section(s))
        .flat_map(|s| s.lines.iter())
        .any(|l| style_line_name(l).is_some_and(|n| n.eq_ignore_ascii_case(name.trim())))
}

/// Replaces `\r<old>` with `\r<new>` in a dialogue text (style resets).
fn rename_resets(text: &str, old: &str, new: &str) -> String {
    let needle = format!("\\r{old}");
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(&needle) {
        let after = &rest[at + needle.len()..];
        // Only if the name ends there (next tag or end of block).
        if after.starts_with('\\') || after.starts_with('}') || after.is_empty() {
            out.push_str(&rest[..at]);
            out.push_str(&format!("\\r{new}"));
        } else {
            out.push_str(&rest[..at + needle.len()]);
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Renames a style and updates the lines (and the `\r<style>`) that use it. Returns the dialogue
/// lines that changed.
pub fn rename_style(doc: &mut Document, old: &str, new: &str) -> Result<usize> {
    let (old, new) = (old.trim(), new.trim());
    if new.is_empty() || new.contains(',') {
        return Err(error(t!("Nombre de estilo inválido (vacío o con comas)")));
    }
    if !has_style(doc, old) {
        return Err(error(tf!("El estilo «{old}» no existe", old = old)));
    }
    if !old.eq_ignore_ascii_case(new) && has_style(doc, new) {
        return Err(error(tf!("Ya existe un estilo «{new}»", new = new)));
    }
    for section in doc.sections.iter_mut().filter(|s| is_styles_section(s)) {
        for line in &mut section.lines {
            if style_line_name(line).is_some_and(|n| n.eq_ignore_ascii_case(old)) {
                let rest = line["Style:".len()..].trim_start().splitn(2, ',').nth(1).unwrap_or("").to_owned();
                *line = format!("Style: {new},{rest}");
            }
        }
    }
    let mut changed = 0;
    for line in &mut doc.lines {
        let mut touched = false;
        if line.style.eq_ignore_ascii_case(old) {
            line.style = new.to_owned();
            touched = true;
        }
        let text = rename_resets(&line.text, old, new);
        if text != line.text {
            line.text = text;
            touched = true;
        }
        if touched {
            changed += 1;
        }
    }
    doc.revision += 1;
    Ok(changed)
}

/// Copies a style under a new unique name ("X copy", "X copy 2"…). Returns that name.
pub fn duplicate_style(doc: &mut Document, name: &str) -> Result<String> {
    let format = style_format(doc);
    let source = styles_of(doc)
        .into_iter()
        .find(|s| s.name.eq_ignore_ascii_case(name.trim()))
        .ok_or_else(|| error(tf!("El estilo «{name}» no existe", name = name)))?;
    let mut candidate = format!("{} copy", source.name);
    let mut n = 2;
    while has_style(doc, &candidate) {
        candidate = format!("{} copy {n}", source.name);
        n += 1;
    }
    let mut copy = source;
    copy.name = candidate.clone();
    let line = format!("Style: {}", copy.to_line(&format));
    match styles_section_mut(doc) {
        Some(section) => section.lines.push(line),
        None => doc.sections.push(AssSection {
            name: "V4+ Styles".into(),
            lines: vec![format!("Format: {}", format.join(", ")), line],
        }),
    }
    doc.revision += 1;
    Ok(candidate)
}

/// Deletes the style `name` and moves its lines to `replacement`. Returns the reassigned lines.
pub fn delete_style_reassign(doc: &mut Document, name: &str, replacement: &str) -> Result<usize> {
    if name.trim().eq_ignore_ascii_case(replacement.trim()) {
        return Err(error(t!("El estilo de reemplazo debe ser otro distinto")));
    }
    if !has_style(doc, name) {
        return Err(error(tf!("El estilo «{name}» no existe", name = name)));
    }
    if !has_style(doc, replacement) {
        return Err(error(tf!("El estilo de reemplazo «{replacement}» no existe", replacement = replacement)));
    }
    let mut moved = 0;
    for line in &mut doc.lines {
        if line.style.eq_ignore_ascii_case(name.trim()) {
            line.style = replacement.trim().to_owned();
            moved += 1;
        }
    }
    super::styles::remove_style(&mut doc.sections, name)?;
    doc.revision += 1;
    Ok(moved)
}

/// Moves the style `name` to position `new_index` (among the styles).
pub fn move_style(doc: &mut Document, name: &str, new_index: usize) -> Result<()> {
    let section = styles_section_mut(doc).ok_or_else(|| error(t!("El guion no tiene estilos")))?;
    let style_positions: Vec<usize> = section
        .lines
        .iter()
        .enumerate()
        .filter(|(_, l)| l.starts_with("Style:"))
        .map(|(i, _)| i)
        .collect();
    let from = style_positions
        .iter()
        .position(|&i| style_line_name(&section.lines[i]).is_some_and(|n| n.eq_ignore_ascii_case(name.trim())))
        .ok_or_else(|| error(tf!("El estilo «{name}» no existe", name = name)))?;
    let mut lines: Vec<String> = style_positions.iter().map(|&i| section.lines[i].clone()).collect();
    let moved = lines.remove(from);
    lines.insert(new_index.min(lines.len()), moved);
    for (slot, line) in style_positions.iter().zip(lines) {
        section.lines[*slot] = line;
    }
    doc.revision += 1;
    Ok(())
}

/// What to do when an imported style already exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    Skip,
    Overwrite,
    Rename,
}

/// Result of importing styles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportReport {
    pub added: Vec<String>,
    pub overwritten: Vec<String>,
    pub skipped: Vec<String>,
    /// `(original name, new name)`.
    pub renamed: Vec<(String, String)>,
}

/// Adds `other` to the document, applying `policy` to names that already exist.
pub fn import_styles(doc: &mut Document, other: &[StyleDef], policy: ConflictPolicy) -> ImportReport {
    let format = style_format(doc);
    let mut report = ImportReport::default();
    for style in other {
        let mut style = style.clone();
        if has_style(doc, &style.name) {
            match policy {
                ConflictPolicy::Skip => {
                    report.skipped.push(style.name.clone());
                    continue;
                }
                ConflictPolicy::Overwrite => {
                    let line = format!("Style: {}", style.to_line(&format));
                    if let Some(section) = styles_section_mut(doc) {
                        for existing in &mut section.lines {
                            if style_line_name(existing).is_some_and(|n| n.eq_ignore_ascii_case(&style.name)) {
                                *existing = line.clone();
                            }
                        }
                    }
                    report.overwritten.push(style.name.clone());
                    continue;
                }
                ConflictPolicy::Rename => {
                    let original = style.name.clone();
                    let mut n = 2;
                    let mut candidate = format!("{original} copy");
                    while has_style(doc, &candidate) {
                        candidate = format!("{original} copy {n}");
                        n += 1;
                    }
                    style.name = candidate.clone();
                    report.renamed.push((original, candidate));
                }
            }
        }
        let line = format!("Style: {}", style.to_line(&format));
        match styles_section_mut(doc) {
            Some(section) => section.lines.push(line),
            None => doc.sections.push(AssSection {
                name: "V4+ Styles".into(),
                lines: vec![format!("Format: {}", format.join(", ")), line],
            }),
        }
        report.added.push(style.name.clone());
    }
    if !(report.added.is_empty() && report.overwritten.is_empty()) {
        doc.revision += 1;
    }
    report
}


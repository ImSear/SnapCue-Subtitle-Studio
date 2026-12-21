//! Full model of an ASS style and management operations on a document's styles
//! (rename, duplicate, delete with reassignment, move, import). Pure logic, no UI.

use super::styles::STYLE_FORMAT;
use snapcue_contracts::{AssSection, Document, Result, error, t, tf};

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

#[cfg(test)]
mod tests {
    use super::*;
    use snapcue_contracts::SubtitleLine;

    fn doc() -> Document {
        let mut doc = Document::default();
        doc.sections = vec![AssSection {
            name: "V4+ Styles".into(),
            lines: vec![
                format!("Format: {STYLE_FORMAT}"),
                "Style: Default,Arial,48,&H00FFFFFF,&H000000FF,&H00000000,&H80000000,0,0,0,0,100,100,0,0,1,2,1,2,20,20,30,1".into(),
                "Style: Sign,Impact,60,&H0000FFFF,&H000000FF,&H00101010,&H00000000,-1,0,0,0,90,110,2,15,1,3,0,8,10,10,15,0".into(),
            ],
        }];
        let mk = |id, style: &str, text: &str| SubtitleLine { id, style: style.into(), text: text.into(), ..SubtitleLine::default() };
        doc.lines = vec![mk(1, "Default", "Hola"), mk(2, "Sign", r"{\rSign}Cartel"), mk(3, "Sign", r"{\r}x"), mk(4, "Default", r"{\rSigns}y")];
        doc
    }

    #[test]
    fn colors_parse_every_notation_and_format_back() {
        assert_eq!(parse_ass_color("&H00FFFFFF"), Some(AssColor::WHITE));
        assert_eq!(parse_ass_color("&H80000000"), Some(AssColor { a: 0x80, b: 0, g: 0, r: 0 }));
        assert_eq!(parse_ass_color("&HFF&"), Some(AssColor { a: 0, b: 0, g: 0, r: 255 }));
        assert_eq!(parse_ass_color("&H0000ff&"), Some(AssColor { a: 0, b: 0, g: 0, r: 255 }));
        assert_eq!(parse_ass_color("$00FF0000"), Some(AssColor { a: 0, b: 255, g: 0, r: 0 }));
        assert_eq!(parse_ass_color("16777215"), Some(AssColor::WHITE));
        assert_eq!(parse_ass_color("rojo"), None);
        assert_eq!(parse_ass_color("&H123456789&"), None, "más de 8 dígitos");
        assert_eq!(format_ass_color(AssColor { a: 0x80, b: 1, g: 2, r: 3 }), "&H80010203");
        assert_eq!(format_ass_override(AssColor { a: 0, b: 1, g: 2, r: 3 }), "&H010203&");
    }

    #[test]
    fn a_style_line_round_trips_without_loss() {
        let format = default_style_format();
        for line in styles_of(&doc()).iter().map(|s| s.to_line(&format)) {
            let again = StyleDef::parse(&line, &format).unwrap();
            assert_eq!(again.to_line(&format), line);
        }
        let sign = styles_of(&doc()).into_iter().find(|s| s.name == "Sign").unwrap();
        assert_eq!((sign.fontsize, sign.bold, sign.scale_x, sign.scale_y, sign.angle), (60.0, true, 90.0, 110.0, 15.0));
        assert_eq!((sign.alignment, sign.margin_l, sign.margin_v, sign.encoding), (8, 10, 15, 0));
        assert_eq!(sign.primary, AssColor::rgb(255, 255, 0));
        assert_eq!(sign.to_line(&format), "Sign,Impact,60,&H0000FFFF,&H000000FF,&H00101010,&H00000000,-1,0,0,0,90,110,2,15,1,3,0,8,10,10,15,0");
    }

    #[test]
    fn parsing_respects_a_custom_format_order_and_rejects_nameless_styles() {
        let format: Vec<String> = ["Fontname", "Name", "Fontsize"].iter().map(|s| s.to_string()).collect();
        let style = StyleDef::parse("Verdana, Titulo ,33", &format).unwrap();
        assert_eq!((style.name.as_str(), style.fontname.as_str(), style.fontsize), ("Titulo", "Verdana", 33.0));
        assert!(StyleDef::parse("Verdana,,33", &format).is_err());
        assert_eq!(style.to_line(&format), "Verdana,Titulo,33");
    }

    #[test]
    fn default_style_is_the_documented_one() {
        let s = StyleDef::default_style();
        assert_eq!((s.name.as_str(), s.fontname.as_str(), s.fontsize, s.alignment), ("Default", "Arial", 48.0, 2));
        assert_eq!((s.outline, s.shadow, s.margin_l, s.margin_r, s.margin_v), (2.0, 1.0, 20, 20, 30));
    }

    #[test]
    fn rename_updates_the_lines_and_the_style_resets() {
        let mut d = doc();
        let changed = rename_style(&mut d, "Sign", "Cartel").unwrap();
        assert_eq!(changed, 2, "las dos líneas que usan el estilo (una además lleva \\rSign)");
        assert_eq!(d.lines[1].style, "Cartel");
        assert_eq!(d.lines[1].text, r"{\rCartel}Cartel");
        assert_eq!(d.lines[2].text, r"{\r}x", "un reinicio sin nombre no se toca");
        assert_eq!(d.lines[3].text, r"{\rSigns}y", "otro estilo con el mismo prefijo no se toca");
        assert!(styles_of(&d).iter().any(|s| s.name == "Cartel"));
        assert!(rename_style(&mut d, "Cartel", "default").is_err(), "choca con otro (sin distinguir mayúsculas)");
        assert!(rename_style(&mut d, "Nada", "X").is_err());
        assert!(rename_style(&mut d, "Cartel", "A,B").is_err());
        // Changing only the case of the same style is valid.
        assert!(rename_style(&mut d, "Cartel", "CARTEL").is_ok());
    }

    #[test]
    fn duplicates_get_unique_names() {
        let mut d = doc();
        assert_eq!(duplicate_style(&mut d, "Default").unwrap(), "Default copy");
        assert_eq!(duplicate_style(&mut d, "Default").unwrap(), "Default copy 2");
        assert_eq!(duplicate_style(&mut d, "default copy").unwrap(), "Default copy copy");
        assert_eq!(styles_of(&d).len(), 5);
        assert!(duplicate_style(&mut d, "Nada").is_err());
        assert_eq!(styles_of(&d).iter().find(|s| s.name == "Default copy").unwrap().fontsize, 48.0);
    }

    #[test]
    fn deleting_reassigns_the_lines() {
        let mut d = doc();
        assert_eq!(style_usage(&d, "Sign"), 2);
        assert_eq!(delete_style_reassign(&mut d, "Sign", "Default").unwrap(), 2);
        assert_eq!(style_usage(&d, "Default"), 4);
        assert!(styles_of(&d).iter().all(|s| s.name != "Sign"));
        assert!(delete_style_reassign(&mut d, "Default", "Default").is_err());
        assert!(delete_style_reassign(&mut d, "Default", "Nada").is_err());
    }

    #[test]
    fn styles_can_be_reordered() {
        let mut d = doc();
        move_style(&mut d, "Sign", 0).unwrap();
        assert_eq!(styles_of(&d).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Sign", "Default"]);
        move_style(&mut d, "Sign", 99).unwrap();
        assert_eq!(styles_of(&d).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["Default", "Sign"]);
        assert!(move_style(&mut d, "Nada", 0).is_err());
    }

    #[test]
    fn importing_follows_the_conflict_policy() {
        let mut other = StyleDef::default_style();
        other.fontsize = 99.0;
        let fresh = StyleDef { name: "Nuevo".into(), ..StyleDef::default_style() };
        let mut d = doc();
        let skip = import_styles(&mut d, &[other.clone(), fresh.clone()], ConflictPolicy::Skip);
        assert_eq!((skip.added.as_slice(), skip.skipped.as_slice()), (&["Nuevo".to_owned()][..], &["Default".to_owned()][..]));
        assert_eq!(styles_of(&d)[0].fontsize, 48.0);
        let over = import_styles(&mut d, &[other.clone()], ConflictPolicy::Overwrite);
        assert_eq!(over.overwritten, ["Default"]);
        assert_eq!(styles_of(&d)[0].fontsize, 99.0);
        let renamed = import_styles(&mut d, &[other], ConflictPolicy::Rename);
        assert_eq!(renamed.renamed, [("Default".to_owned(), "Default copy".to_owned())]);
        assert_eq!(styles_of(&d).len(), 4);
    }
}

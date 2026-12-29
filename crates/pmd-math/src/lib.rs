//! Native rendering of LaTeX math in the Portable Markdown.
//!
//! A formula is composed once from its LaTeX source with RaTeX: the source is
//! parsed, laid out, checked against the output budget and flattened to
//! drawing items. Everything is measured in the document's units, thousandths
//! of a point, when the formula is laid out; no per-formula image is produced.
//!
//! Drawing items use RaTeX's coordinates: `x` grows to the right, `y` grows
//! downward, and the baseline of a formula is at `y == above`.

#![forbid(unsafe_code)]

use pmd_style::{Rgb, Units, div_round};
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_parser::parse;
use ratex_types::{Color, DisplayItem, MathStyle, PathCommand};

/// A composed formula: its size and its drawing items, in units.
#[derive(Clone, Debug, PartialEq)]
pub struct Formula {
    /// The width of the formula.
    pub width: Units,
    /// How far the formula rises above the baseline.
    pub above: Units,
    /// How far the formula sinks below the baseline.
    pub below: Units,
    /// The drawing items. `y` grows downward from the top of the formula, so
    /// the baseline is at `y == above`.
    pub items: Vec<Draw>,
}

/// One drawing item of a formula, in units.
#[derive(Clone, Debug, PartialEq)]
pub enum Draw {
    /// A glyph of a KaTeX font, drawn `scale` times as large as the font size.
    Glyph {
        x: Units,
        y: Units,
        scale: f64,
        /// The font within the KaTeX family, e.g. `Main-Regular`.
        font: String,
        char_code: u32,
        color: Rgb,
    },
    /// A horizontal line, e.g. a fraction bar.
    Line {
        x: Units,
        y: Units,
        width: Units,
        thickness: Units,
        dashed: bool,
        color: Rgb,
    },
    /// A filled rectangle, e.g. the background of a \colorbox.
    Rect {
        x: Units,
        y: Units,
        width: Units,
        height: Units,
        color: Rgb,
    },
    /// An SVG-style path, e.g. a large delimiter.
    Path {
        x: Units,
        y: Units,
        commands: Vec<Path>,
        fill: bool,
        color: Rgb,
    },
}

/// One command of a [`Draw::Path`], in units.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Path {
    MoveTo {
        x: Units,
        y: Units,
    },
    LineTo {
        x: Units,
        y: Units,
    },
    CubicTo {
        x1: Units,
        y1: Units,
        x2: Units,
        y2: Units,
        x: Units,
        y: Units,
    },
    QuadTo {
        x1: Units,
        y1: Units,
        x: Units,
        y: Units,
    },
    Close,
}

/// Why a formula could not be composed.
#[derive(Clone, Debug, PartialEq)]
pub enum MathError {
    /// The LaTeX source does not parse.
    Parse(String),
    /// The laid-out formula breaks the output budget or has invalid geometry.
    Layout(String),
    /// A coordinate or a scale is not a finite number.
    NonFinite,
    /// A color is not plain opaque RGB.
    BadColor,
    /// A glyph's font is not one of the embedded KaTeX fonts.
    MissingFont(String),
}

impl std::fmt::Display for MathError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MathError::Parse(message) => write!(f, "invalid LaTeX math: {message}"),
            MathError::Layout(message) => write!(f, "math layout refused: {message}"),
            MathError::NonFinite => write!(f, "math has a non-finite coordinate"),
            MathError::BadColor => write!(f, "math color is not opaque RGB"),
            MathError::MissingFont(font) => write!(f, "no embedded font for {font}"),
        }
    }
}

impl std::error::Error for MathError {}

/// Composes the formula written in `tex` at the font size `size` in `color`.
/// `display` picks the display style of `$$…$$` over the text style of `$…$`.
pub fn compose(tex: &str, display: bool, size: Units, color: Rgb) -> Result<Formula, MathError> {
    let nodes = parse(tex).map_err(|error| MathError::Parse(error.to_string()))?;
    let style = match display {
        true => MathStyle::Display,
        false => MathStyle::Text,
    };
    let options = LayoutOptions {
        style,
        color: ratex_color(color),
        ..LayoutOptions::default()
    };
    let root = layout(&nodes, &options);
    validate_layout(&root).map_err(MathError::Layout)?;
    let list = to_display_list(&root);
    let width = em(list.width, size)?;
    let above = em(list.height, size)?;
    let below = em(list.depth, size)?;
    let mut items = Vec::with_capacity(list.items.len());
    for item in &list.items {
        items.push(draw(item, size)?);
    }
    Ok(Formula {
        width,
        above,
        below,
        items,
    })
}

/// Converts `value` em (a fraction of the font size `size`) to units.
/// Refuses values that are not finite or too large to represent.
fn em(value: f64, size: Units) -> Result<Units, MathError> {
    if !value.is_finite() {
        return Err(MathError::NonFinite);
    }
    let scaled = (value * 1e9).round();
    if !scaled.is_finite() || scaled.abs() >= 1e18 {
        return Err(MathError::NonFinite);
    }
    Ok(div_round(scaled as i128 * i128::from(size), 1_000_000_000))
}

/// Converts a PMD color to a RaTeX color.
fn ratex_color([r, g, b]: Rgb) -> Color {
    Color::new(
        f32::from(r) / 255.0,
        f32::from(g) / 255.0,
        f32::from(b) / 255.0,
        1.0,
    )
}

/// Converts a RaTeX color to a PMD color. PMD paints with plain RGB, so a
/// color that is not fully opaque or out of range is refused.
fn rgb(color: Color) -> Result<Rgb, MathError> {
    if color.a != 1.0 {
        return Err(MathError::BadColor);
    }
    let channel = |value: f32| {
        if (0.0..=1.0).contains(&value) {
            Ok((value * 255.0).round() as u8)
        } else {
            Err(MathError::BadColor)
        }
    };
    Ok([channel(color.r)?, channel(color.g)?, channel(color.b)?])
}

/// The name of the TTF file a KaTeX font is embedded as, e.g.
/// `KaTeX_Main-Regular.ttf` for `Main-Regular`.
fn font_file(font: &str) -> String {
    format!("KaTeX_{font}.ttf")
}

/// Converts one of RaTeX's display items into a [`Draw`].
fn draw(item: &DisplayItem, size: Units) -> Result<Draw, MathError> {
    match item {
        DisplayItem::GlyphPath {
            x,
            y,
            scale,
            font,
            char_code,
            color,
        } => {
            if !scale.is_finite() {
                return Err(MathError::NonFinite);
            }
            if ratex_katex_fonts::ttf_bytes(&font_file(font)).is_none() {
                return Err(MathError::MissingFont(font.clone()));
            }
            Ok(Draw::Glyph {
                x: em(*x, size)?,
                y: em(*y, size)?,
                scale: *scale,
                font: font.clone(),
                char_code: *char_code,
                color: rgb(*color)?,
            })
        }
        DisplayItem::Line {
            x,
            y,
            width,
            thickness,
            color,
            dashed,
        } => Ok(Draw::Line {
            x: em(*x, size)?,
            y: em(*y, size)?,
            width: em(*width, size)?,
            thickness: em(*thickness, size)?,
            dashed: *dashed,
            color: rgb(*color)?,
        }),
        DisplayItem::Rect {
            x,
            y,
            width,
            height,
            color,
        } => Ok(Draw::Rect {
            x: em(*x, size)?,
            y: em(*y, size)?,
            width: em(*width, size)?,
            height: em(*height, size)?,
            color: rgb(*color)?,
        }),
        DisplayItem::Path {
            x,
            y,
            commands,
            fill,
            color,
        } => Ok(Draw::Path {
            x: em(*x, size)?,
            y: em(*y, size)?,
            commands: path_commands(commands, size)?,
            fill: *fill,
            color: rgb(*color)?,
        }),
    }
}

/// Converts RaTeX's path commands into [`Path`]s.
fn path_commands(commands: &[PathCommand], size: Units) -> Result<Vec<Path>, MathError> {
    commands.iter().map(|c| path_command(c, size)).collect()
}

/// Converts one of RaTeX's path commands into a [`Path`].
fn path_command(command: &PathCommand, size: Units) -> Result<Path, MathError> {
    match command {
        PathCommand::MoveTo { x, y } => Ok(Path::MoveTo {
            x: em(*x, size)?,
            y: em(*y, size)?,
        }),
        PathCommand::LineTo { x, y } => Ok(Path::LineTo {
            x: em(*x, size)?,
            y: em(*y, size)?,
        }),
        PathCommand::CubicTo {
            x1,
            y1,
            x2,
            y2,
            x,
            y,
        } => Ok(Path::CubicTo {
            x1: em(*x1, size)?,
            y1: em(*y1, size)?,
            x2: em(*x2, size)?,
            y2: em(*y2, size)?,
            x: em(*x, size)?,
            y: em(*y, size)?,
        }),
        PathCommand::QuadTo { x1, y1, x, y } => Ok(Path::QuadTo {
            x1: em(*x1, size)?,
            y1: em(*y1, size)?,
            x: em(*x, size)?,
            y: em(*y, size)?,
        }),
        PathCommand::Close => Ok(Path::Close),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLACK: Rgb = [0, 0, 0];
    const SIZE: Units = 12 * pmd_style::PT;

    #[test]
    fn inline_formula_has_glyphs_and_a_size() {
        let formula = compose("x+1", false, SIZE, BLACK).unwrap();
        assert!(formula.width > 0);
        assert!(formula.above > 0);
        assert!(formula.below >= 0);
        assert!(
            formula
                .items
                .iter()
                .any(|i| matches!(i, Draw::Glyph { .. }))
        );
    }

    #[test]
    fn a_fraction_has_a_bar() {
        let formula = compose("\\frac{1}{2}", true, SIZE, BLACK).unwrap();
        assert!(formula.items.iter().any(|i| matches!(i, Draw::Line { .. })));
    }

    #[test]
    fn a_surd_has_a_glyph_and_a_vinculum() {
        let formula = compose("\\sqrt{x}", false, SIZE, BLACK).unwrap();
        assert!(
            formula
                .items
                .iter()
                .any(|i| matches!(i, Draw::Glyph { .. }))
        );
        assert!(formula.items.iter().any(|i| matches!(i, Draw::Line { .. })));
    }

    #[test]
    fn broken_source_is_a_parse_error() {
        let result = compose("\\frac{1", false, SIZE, BLACK);
        assert!(matches!(result, Err(MathError::Parse(_))));
    }

    #[test]
    fn every_glyph_font_is_embedded() {
        let formula = compose("A+\\alpha", true, SIZE, BLACK).unwrap();
        for item in &formula.items {
            if let Draw::Glyph { font, .. } = item {
                assert!(ratex_katex_fonts::ttf_bytes(&font_file(font)).is_some());
            }
        }
    }

    #[test]
    fn a_missing_font_is_refused() {
        let item = DisplayItem::GlyphPath {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
            font: String::from("CJK-Regular"),
            char_code: '中' as u32,
            color: Color::BLACK,
        };
        let expected = Err(MathError::MissingFont(String::from("CJK-Regular")));
        assert_eq!(draw(&item, SIZE), expected);
    }

    #[test]
    fn a_translucent_color_is_refused() {
        let item = DisplayItem::Rect {
            x: 0.0,
            y: 0.0,
            width: 1.0,
            height: 1.0,
            color: Color::new(0.0, 0.0, 0.0, 0.5),
        };
        assert_eq!(draw(&item, SIZE), Err(MathError::BadColor));
    }

    #[test]
    fn a_non_finite_coordinate_is_refused() {
        assert!(em(f64::NAN, SIZE).is_err());
        assert!(em(f64::INFINITY, SIZE).is_err());
        assert_eq!(em(0.5, SIZE), Ok(6 * pmd_style::PT));
        let item = DisplayItem::Line {
            x: f64::NAN,
            y: 0.0,
            width: 1.0,
            thickness: 0.1,
            color: Color::BLACK,
            dashed: false,
        };
        assert_eq!(draw(&item, SIZE), Err(MathError::NonFinite));
    }

    #[test]
    fn path_commands_are_converted() {
        let commands = [
            PathCommand::MoveTo { x: 0.0, y: 0.0 },
            PathCommand::CubicTo {
                x1: 1.0,
                y1: 0.0,
                x2: 0.0,
                y2: 1.0,
                x: 1.0,
                y: 1.0,
            },
            PathCommand::Close,
        ];
        let path = path_commands(&commands, SIZE).unwrap();
        assert_eq!(path.len(), 3);
        assert_eq!(path[0], Path::MoveTo { x: 0, y: 0 });
        assert_eq!(
            path[1],
            Path::CubicTo {
                x1: SIZE,
                y1: 0,
                x2: 0,
                y2: SIZE,
                x: SIZE,
                y: SIZE,
            }
        );
        assert_eq!(path[2], Path::Close);
    }
}

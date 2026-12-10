//! LaTeX in markdown text: `$…$` inside a line and `$$…$$` on its own lines
//! are drawn as formulas, with the RaTeX engine crates. Two
//! `MarkdownPlugin`s claim the math nodes and draw each formula as an image
//! (`examples/spike3.rs` is where this was tried out; docs/research.md).
//!
//! Pipeline: parse → layout → display list → PNG (CPU, `tiny-skia`) → BGRA
//! `RenderImage`. A formula is drawn in the text's colour on a transparent
//! background, and its baseline comes from the layout box. A formula that
//! doesn't parse is shown as its source text. A literal dollar sign is
//! written `\$`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext,
    MarkdownPlugin, markdown_ast as mdast,
};
use gpui_kit::*;
use image::Frame;
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_render::{RenderOptions, render_to_png};
use ratex_types::color::Color;
use ratex_types::math_style::MathStyle;

/// Logical px of empty space around the formula ink, so anti-aliasing and
/// italic overhang are not clipped.
const PAD: f32 = 1.0;

/// The cache is emptied when it holds more entries than this.
const CACHE_LIMIT: usize = 500;

/// LaTeX source carried by a parsed math node.
struct Latex(String);

/// A rendered formula; sizes are logical px.
struct Formula {
    image: Arc<RenderImage>,
    width: f32,
    height: f32,
    /// Distance from the top of the image to the baseline.
    baseline: f32,
}

/// Cache key: latex, display style, font size, scale factor, colour (RGBA).
type Key = (String, bool, u32, u32, u32);

/// Formulas by key. `None` = rendering failed (shown as raw text). Kept by
/// the owner of the text view, because the plugins are rebuilt on every
/// frame. Clones share the same cache.
#[derive(Clone, Default)]
pub(crate) struct MathCache(Arc<Mutex<HashMap<Key, Option<Arc<Formula>>>>>);

impl MathCache {
    fn get(
        &self,
        latex: &str,
        display: bool,
        font_size: f32,
        dpr: f32,
        color: Hsla,
    ) -> Option<Arc<Formula>> {
        let rgba: Rgba = color.into();
        let key: Key = (
            latex.to_string(),
            display,
            font_size.to_bits(),
            dpr.to_bits(),
            pack(rgba),
        );
        // A poisoned lock only means another render panicked; the map is
        // still usable.
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(hit) = map.get(&key) {
            return hit.clone();
        }
        let made = rasterize(latex, display, font_size, dpr, rgba).map(Arc::new);
        if map.len() > CACHE_LIMIT {
            map.clear();
        }
        map.insert(key, made.clone());
        made
    }
}

fn pack(c: Rgba) -> u32 {
    let byte = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u32;
    byte(c.r) << 24 | byte(c.g) << 16 | byte(c.b) << 8 | byte(c.a)
}

/// LaTeX → image. `None` if it fails to parse, lay out or render.
fn rasterize(latex: &str, display: bool, font_size: f32, dpr: f32, color: Rgba) -> Option<Formula> {
    let nodes = ratex_parser::parse(latex).ok()?;
    let options = LayoutOptions {
        style: if display {
            MathStyle::Display
        } else {
            MathStyle::Text
        },
        color: Color::new(color.r, color.g, color.b, color.a),
        ..LayoutOptions::default()
    };
    let tree = layout(&nodes, &options);
    validate_layout(&tree).ok()?;
    let list = to_display_list(&tree);
    let png = render_to_png(
        &list,
        &RenderOptions {
            font_size,
            padding: PAD,
            // Alpha 0: only the glyphs are painted, in the colour set above.
            background_color: Color::new(0.0, 0.0, 0.0, 0.0),
            device_pixel_ratio: dpr,
            ..RenderOptions::default()
        },
    )
    .ok()?;
    // The PNG is straight (not premultiplied) RGBA; gpui's `RenderImage`
    // wants BGRA.
    let mut pixels = image::load_from_memory(&png).ok()?.into_rgba8();
    let (w, h) = pixels.dimensions();
    for p in pixels.pixels_mut() {
        p.0.swap(0, 2);
    }
    Some(Formula {
        image: Arc::new(RenderImage::new(vec![Frame::new(pixels)])),
        width: w as f32 / dpr,
        height: h as f32 / dpr,
        baseline: PAD + list.height as f32 * font_size,
    })
}

fn formula_image(f: &Formula) -> Img {
    img(f.image.clone()).w(px(f.width)).h(px(f.height))
}

/// The markdown extensions that draw math, for `TextView::markdown_extensions`.
pub(crate) fn extensions(cache: &MathCache) -> MarkdownExtensions {
    MarkdownExtensions::default()
        .plugin(InlineMath {
            cache: cache.clone(),
        })
        .plugin(BlockMath {
            cache: cache.clone(),
        })
}

/// `$…$` inside a line of text.
struct InlineMath {
    cache: MathCache,
}

impl MarkdownPlugin for InlineMath {
    fn name(&self) -> &str {
        "math-inline"
    }

    fn parse(&self, node: &mdast::Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let mdast::Node::InlineMath(math) = node else {
            return None;
        };
        // `text` is what gets copied, and what shows if `render_inline`
        // gives `None`.
        Some(
            MarkdownNode::new("math-inline", Latex(math.value.clone()))
                .text(format!("${}$", math.value)),
        )
    }

    fn render_inline(
        &self,
        node: &MarkdownNode,
        context: &InlineRenderContext,
        window: &mut Window,
        _: &mut App,
    ) -> Option<InlineElement> {
        let latex = &node.data::<Latex>()?.0;
        let formula = self.cache.get(
            latex,
            false,
            f32::from(context.font_size()),
            window.scale_factor(),
            context.text_style().color,
        )?;
        Some(InlineElement::new(formula_image(&formula)).with_baseline(px(formula.baseline)))
    }
}

/// `$$…$$` on its own lines.
struct BlockMath {
    cache: MathCache,
}

impl MarkdownPlugin for BlockMath {
    fn is_block(&self) -> bool {
        true
    }

    fn name(&self) -> &str {
        "math-block"
    }

    fn parse(&self, node: &mdast::Node, _: &MarkdownParseContext<'_>) -> Option<MarkdownNode> {
        let mdast::Node::Math(math) = node else {
            return None;
        };
        Some(
            MarkdownNode::new("math-block", Latex(math.value.clone()))
                .text(format!("$${}$$", math.value)),
        )
    }

    fn render(&self, node: &MarkdownNode, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let latex = node
            .data::<Latex>()
            .map(|l| l.0.clone())
            .unwrap_or_default();
        let color = cx.theme().foreground;
        // No surrounding text style is passed to block renderers: use the
        // root size (a guess that looked right in spike 3).
        let font_size = f32::from(window.rem_size()) * 1.25;
        match self
            .cache
            .get(&latex, true, font_size, window.scale_factor(), color)
        {
            Some(formula) => div()
                .flex()
                .justify_center()
                .py_2()
                .child(formula_image(&formula))
                .into_any_element(),
            None => div()
                .py_2()
                .child(node.as_text().to_string())
                .into_any_element(),
        }
    }
}

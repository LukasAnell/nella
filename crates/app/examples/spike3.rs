//! Spike 3: inline LaTeX in the markdown preview, with the RaTeX engine crates.
//!
//! Same layout as spike 1 (text box left, live markdown preview right). `$…$` and
//! `$$…$$` are claimed by two `MarkdownPlugin`s that draw each formula as an image.
//!
//! Pipeline: parse → layout → display list → PNG (CPU, `tiny-skia`) → BGRA
//! `RenderImage`. The formula is drawn in the theme's text colour on a transparent
//! background. The baseline comes from the layout box (`DisplayList::height`).
//!
//! Run: `cargo run -p nella-app --example spike3`. Each formula that is not yet cached
//! prints its render time on stderr.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::text::{
    InlineElement, InlineRenderContext, MarkdownExtensions, MarkdownNode, MarkdownParseContext,
    MarkdownPlugin, TextView, markdown_ast as mdast,
};
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;
use image::Frame;
use ratex_layout::{LayoutOptions, layout, to_display_list, validate_layout};
use ratex_render::{RenderOptions, render_to_png};
use ratex_types::color::Color;
use ratex_types::math_style::MathStyle;

const SAMPLE: &str = r"# Spike 3 — inline LaTeX

Inline: $E = mc^2$ sits in a sentence, and so do $\frac{a}{b}$ (tall) and $x_i^2$ (sub and super). The baseline should line up with the words around them.

A longer line that has to wrap: the sum $\sum_{i=1}^{n} \frac{1}{i^2}$ converges, and $\int_0^\infty e^{-x^2}\,dx = \frac{\sqrt{\pi}}{2}$ is the Gaussian integral, plus enough extra words to push this line past the edge of the pane.

Display math:

$$
\int_0^1 x^2 \, dx = \frac{1}{3}
$$

- a list item with $\alpha + \beta$
- **bold with $\gamma$ inside**

Bad LaTeX should show as plain text: $\frac{1$ and $\foo{x}$.

Dollar signs that are not math: it costs $5 and $10, or escaped: \$5 and \$10.
";

/// Logical px of empty space around the formula ink, so anti-aliasing and italic
/// overhang are not clipped.
const PAD: f32 = 1.0;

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

/// Cache key: latex, display style, font size, scale factor, colour (RGBA bytes).
type Key = (String, bool, u32, u32, u32);

/// Formulas by key. `None` = rendering failed (shown as raw text). Lives in `Spike`,
/// because the plugins are rebuilt on every frame.
#[derive(Clone, Default)]
struct MathCache(Arc<Mutex<HashMap<Key, Option<Arc<Formula>>>>>);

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
        if let Some(hit) = self.0.lock().unwrap().get(&key) {
            return hit.clone();
        }
        let started = Instant::now();
        let made = rasterize(latex, display, font_size, dpr, rgba).map(Arc::new);
        eprintln!(
            "math: {:>6.1} ms  {}  {latex:?}",
            started.elapsed().as_secs_f64() * 1000.0,
            if made.is_some() { "ok    " } else { "FAILED" },
        );
        let mut map = self.0.lock().unwrap();
        // Typing makes a new key per keystroke; keep the spike's memory bounded.
        if map.len() > 500 {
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
    // The PNG is straight (not premultiplied) RGBA; gpui's `RenderImage` wants BGRA.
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
        // `text` is what gets copied, and what shows if `render_inline` gives `None`.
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
        // No surrounding text style is passed to block renderers: use the root size.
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

struct Spike {
    editor: Entity<TextareaState>,
    cache: MathCache,
    _subscriptions: Vec<Subscription>,
}

impl Spike {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Explain a concept from memory…")
                .default_value(SAMPLE)
        });
        // Re-render (and so re-parse the preview) whenever the text changes.
        let _subscriptions = vec![cx.subscribe(&editor, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })];
        Self {
            editor,
            cache: MathCache::default(),
            _subscriptions,
        }
    }
}

impl Render for Spike {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.editor.read(cx).value();
        let extensions = MarkdownExtensions::default()
            .plugin(InlineMath {
                cache: self.cache.clone(),
            })
            .plugin(BlockMath {
                cache: self.cache.clone(),
            });
        h_flex()
            .size_full()
            .gap_4()
            .p_4()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .flex_1()
                    .h_full()
                    .child(Textarea::new(&self.editor).size_full()),
            )
            .child(
                v_flex().flex_1().h_full().child(
                    TextView::markdown("preview", source)
                        .markdown_extensions(extensions)
                        .selectable(true)
                        .scrollable(true)
                        .size_full(),
                ),
            )
    }
}

fn main() {
    // `Assets` bundles the icons components draw; without it they render blank.
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("nella — spike 3".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Spike::new(window, cx))
            })
            .detach_and_log_err(cx);
        });
}

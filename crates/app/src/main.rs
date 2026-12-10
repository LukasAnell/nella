use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme as _, h_flex, v_flex};
use gpui_kit::*;

const SAMPLE: &str = "\
# Spike 1

Type on the left; this side renders it as **markdown**.

- lists
- `inline code`
- *emphasis*

```rust
fn main() {}
```

> A quote, and a [link](https://example.com).
";

struct Spike {
    editor: Entity<TextareaState>,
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
            _subscriptions,
        }
    }
}

impl Render for Spike {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let source = self.editor.read(cx).value();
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
                    title: Some("nella — spike 1".into()),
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

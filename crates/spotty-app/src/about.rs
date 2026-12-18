//! The About window, opened from the notification area icon's menu (the
//! menu bar icon's on macOS): which Spotty this is, and where it comes from.

use std::path::Path;
use std::sync::Arc;

use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Root, Sizable, StyledExt, h_flex, v_flex};

use crate::i18n::t;

const HOMEPAGE: &str = "https://github.com/wonkyungup/spotty";
const RELEASES: &str = "https://github.com/wonkyungup/spotty/releases/latest";

/// The open window, so the menu brings it back instead of opening another.
#[derive(Default)]
struct OpenAbout(Option<AnyWindowHandle>);

impl Global for OpenAbout {}

pub struct About {
    focus: FocusHandle,
    icon: Arc<Image>,
}

/// Opens the window, or brings it to the front if it is open.
pub fn open(cx: &mut App) {
    if !cx.has_global::<OpenAbout>() {
        cx.set_global(OpenAbout::default());
    }
    if let Some(handle) = cx.global::<OpenAbout>().0
        && handle.update(cx, |_, window, _| window.activate_window()).is_ok()
    {
        return;
    }
    let bounds = Bounds::centered(None, size(px(380.), px(330.)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("Spotty · {}", t().about_title).into()),
                ..Default::default()
            }),
            is_resizable: false,
            ..Default::default()
        },
        |window, cx| {
            let view = cx.new(|cx| About {
                focus: cx.focus_handle(),
                icon: Arc::new(Image::from_bytes(ImageFormat::Svg, include_bytes!("../assets/spotty.svg").to_vec())),
            });
            window.focus(&view.read(cx).focus.clone(), cx);
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    cx.spawn(async move |cx| {
        if let Ok(handle) = opening.await {
            cx.update(|cx| cx.global_mut::<OpenAbout>().0 = Some(handle.into()));
            handle.update(cx, |_, window, _| window.activate_window()).ok();
        }
    })
    .detach();
}

/// Opens a web page in the default browser.
fn open_link(url: &'static str, cx: &mut App) {
    cx.spawn(async move |_| crate::open_path(Path::new(url), false)).detach();
}

impl Render for About {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = t();
        v_flex()
            .track_focus(&self.focus)
            .on_key_down(|e: &KeyDownEvent, window, _| {
                if matches!(e.keystroke.key.as_str(), "escape" | "enter") {
                    window.remove_window();
                }
            })
            .size_full()
            .p_5()
            .gap_1()
            .items_center()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(img(self.icon.clone()).size(px(72.)).mb_2())
            .child(div().text_xl().font_semibold().child("Spotty"))
            .child(div().text_sm().text_color(theme.muted_foreground).child(format!(
                "{} {}",
                t.about_version,
                env!("CARGO_PKG_VERSION")
            )))
            .child(div().mt_2().text_sm().text_center().child(t.about_tagline))
            .child(div().text_xs().text_color(theme.muted_foreground).child(t.about_license))
            .child(div().flex_1())
            .child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(Button::new("homepage").small().label("GitHub").on_click(|_, _, cx| open_link(HOMEPAGE, cx)))
                    .child(
                        Button::new("releases")
                            .small()
                            .label(t.about_releases)
                            .on_click(|_, _, cx| open_link(RELEASES, cx)),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("close")
                            .primary()
                            .small()
                            .label(t.about_close)
                            .on_click(|_, window, _| window.remove_window()),
                    ),
            )
    }
}

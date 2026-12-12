//! The small window for choosing the global hotkey, opened from the
//! notification area icon's menu (the menu bar icon's on macOS).

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{ActiveTheme, Root, Sizable, StyledExt, h_flex, v_flex};

use crate::hotkey::{self, Hotkey};
use crate::i18n::t;
use crate::settings;
use crate::tray;

/// The open dialog, so the menu brings it back instead of opening another.
#[derive(Default)]
struct OpenDialog(Option<AnyWindowHandle>);

impl Global for OpenDialog {}

pub struct HotkeyDialog {
    focus: FocusHandle,
    /// What the dialog would save: None for no hotkey.
    chosen: Option<Hotkey>,
    /// Something to tell the user: a lone key pressed, or the hotkey taken.
    problem: Option<&'static str>,
    saving: bool,
}

/// Opens the dialog, or brings it to the front if it is open.
pub fn open(cx: &mut App) {
    if !cx.has_global::<OpenDialog>() {
        cx.set_global(OpenDialog::default());
    }
    if let Some(handle) = cx.global::<OpenDialog>().0 {
        if handle.update(cx, |_, window, _| window.activate_window()).is_ok() {
            return;
        }
    }
    let bounds = Bounds::centered(None, size(px(460.), px(250.)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some(format!("Spotty · {}", t().hotkey_title).into()),
                ..Default::default()
            }),
            is_resizable: false,
            ..Default::default()
        },
        |window, cx| {
            let view = cx.new(|cx| HotkeyDialog {
                focus: cx.focus_handle(),
                chosen: hotkey::current(),
                problem: None,
                saving: false,
            });
            window.focus(&view.read(cx).focus.clone(), cx);
            cx.new(|cx| Root::new(view, window, cx))
        },
    );
    cx.spawn(async move |cx| {
        if let Ok(handle) = opening.await {
            cx.update(|cx| cx.global_mut::<OpenDialog>().0 = Some(handle.into()));
            handle.update(cx, |_, window, _| window.activate_window()).ok();
        }
    })
    .detach();
}

impl HotkeyDialog {
    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let ks = &event.keystroke;
        let m = &ks.modifiers;
        let plain = !(m.control || m.alt || m.shift || m.platform);
        match ks.key.as_str() {
            "escape" if plain => window.remove_window(),
            "enter" if plain => self.save(window, cx),
            // Modifiers alone: the user is still pressing the combination.
            "control" | "alt" | "shift" | "platform" | "super" | "win" | "cmd" => {}
            _ => match Hotkey::from_keystroke(ks) {
                Some(h) => {
                    self.chosen = Some(h);
                    self.problem = None;
                }
                None => {
                    self.problem = Some(if cfg!(target_os = "macos") { t().mac_hotkey_need_mod } else { t().hotkey_need_mod })
                }
            },
        }
        cx.stop_propagation();
        cx.notify();
    }

    /// Saves the choice and registers it; closes unless another program
    /// already holds the combination.
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let text = self.chosen.as_ref().map(Hotkey::to_text).unwrap_or_default();
        settings::update(|s| s.hotkey = text);
        tray::reload_hotkey();
        if self.chosen.is_none() {
            window.remove_window();
            return;
        }
        self.saving = true;
        // The tray thread registers it: look at the outcome in a moment.
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            this.update_in(cx, |this, window, cx| {
                this.saving = false;
                if tray::hotkey_state() == tray::HotkeyState::Taken {
                    this.problem = Some(t().hotkey_taken);
                    cx.notify();
                } else {
                    window.remove_window();
                }
            })
            .ok();
        })
        .detach();
    }
}

impl Render for HotkeyDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let t = t();
        let shown = match &self.chosen {
            Some(h) => h.label(),
            None => t.hotkey_off.to_string(),
        };
        v_flex()
            .track_focus(&self.focus)
            // Before the widgets: Root takes Escape and Enter for itself.
            .capture_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .p_5()
            .gap_3()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(div().text_base().font_semibold().child(t.hotkey_title))
            .child(div().text_sm().text_color(theme.muted_foreground).child(t.hotkey_desc))
            // The combination, as a key cap the user can see change as they press.
            .child(
                div()
                    .h(px(48.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme.ring)
                    .bg(theme.secondary)
                    .text_lg()
                    .font_semibold()
                    .when(self.chosen.is_none(), |d| d.text_color(theme.muted_foreground))
                    .child(shown),
            )
            .child(
                div()
                    .h(px(18.))
                    .text_xs()
                    .text_color(if self.problem.is_some() { theme.danger } else { theme.muted_foreground })
                    .child(self.problem.unwrap_or(t.hotkey_press)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .justify_end()
                    .child(
                        Button::new("off")
                            .ghost()
                            .small()
                            .label(t.hotkey_turn_off)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.chosen = None;
                                this.problem = None;
                                cx.notify();
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("cancel")
                            .small()
                            .label(t.cancel)
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        Button::new("save")
                            .primary()
                            .small()
                            .label(t.save)
                            .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
                    ),
            )
    }
}

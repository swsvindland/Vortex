//! The updater on screen (upstream `src/renderer/src/extensions/updater`):
//! the update notice (`index.ts`'s notifications, one at a time, as a card
//! in the corner), What's New (`whats_new_dialog/WhatsNewDialog.tsx`) and
//! Settings → Updates (`SettingsUpdate.tsx`, with its two confirmations).

use std::sync::Arc;
use std::sync::atomic::Ordering;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::text::TextView;
use gpui_kit::component::{Disableable as _, IconName, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::engine::Level;
use vortex_core::updater::{CURRENT_VERSION, Offer, TAG_PREFIX, UpdateChannel, UpdateState, UpdateStatus};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::pages::settings::section;
use crate::theme::palette;
use crate::widgets::{icon, icon_button, progress_bar};

/// What the notice shows, worked out from the updater's state.
enum Notice {
    Checking,
    Available(Arc<Offer>),
    Downloading(Arc<Offer>, f32),
    Ready(Arc<Offer>),
    Failed(String, Option<Arc<Offer>>),
    Updated,
}

fn notice(status: &UpdateStatus) -> Option<Notice> {
    if status.dismissed {
        return None;
    }
    let n = match &status.state {
        UpdateState::Checking { manual: true } => Notice::Checking,
        UpdateState::Available(o) => Notice::Available(o.clone()),
        // A patch found in the background downloads without a word.
        UpdateState::Downloading { offer, progress, visible: true } => {
            let total = progress.total.load(Ordering::Relaxed);
            let got = progress.received.load(Ordering::Relaxed);
            Notice::Downloading(offer.clone(), if total > 0 { got as f32 / total as f32 } else { 0.0 })
        }
        UpdateState::Ready { offer, .. } => Notice::Ready(offer.clone()),
        UpdateState::Failed { error, retry } => Notice::Failed(error.clone(), retry.clone()),
        _ if status.updated_from.is_some() => Notice::Updated,
        _ => return None,
    };
    Some(n)
}

/// The release page of the running version (for "View changes").
fn own_release_page() -> String {
    format!("https://github.com/{}/releases/tag/{TAG_PREFIX}{CURRENT_VERSION}", vortex_core::updater::DEFAULT_REPO)
}

impl MainView {
    /// About how tall the toasts in `render_toasts` stand (same filter; a line
    /// of 12 px text is about 100 characters at their 640 px width).
    fn toast_stack_height(&self) -> f32 {
        let s = self.engine.snapshot();
        s.notifications
            .iter()
            .filter(|n| vortex_core::notifications::is_popup(n, std::time::Instant::now()))
            .rev()
            .take(4)
            .map(|n| 16. + 18. * n.text.chars().count().div_ceil(100).max(1) as f32 + 8.)
            .sum()
    }

    /// "Restart Now": run the installer and quit so it can replace the files.
    pub fn restart_and_install(&mut self, cx: &mut Context<Self>) {
        match self.engine.install_update() {
            Ok(()) => cx.quit(),
            Err(e) => self.engine.notify(Level::Error, format!("{e:#}")),
        }
        cx.notify();
    }

    /// The update notice in the bottom right corner, over every page.
    pub fn render_update_notice(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let n = notice(&self.engine.snapshot().update)?;
        let (ic, color) = match &n {
            Notice::Failed(..) => ("circle-alert", p.danger),
            Notice::Updated => ("circle-check", p.success),
            Notice::Checking | Notice::Downloading(..) => ("refresh-cw", p.info_strong),
            _ => ("download", p.primary),
        };
        let title = match &n {
            Notice::Checking => t("Checking for updates..."),
            Notice::Available(o) => tr("Vortex RS {{version}} is available to download", &[("version", o.version.to_string())]),
            Notice::Downloading(o, f) => tr("Downloading Vortex RS {{version}} ({{percent}}%)", &[("version", o.version.to_string()), ("percent", ((f * 100.0).floor() as u32).to_string())]),
            Notice::Ready(o) => tr("Vortex RS {{version}} is ready to install", &[("version", o.version.to_string())]),
            Notice::Failed(..) => t("Vortex RS update failed"),
            Notice::Updated => tr("Vortex RS was updated to {{version}}", &[("version", CURRENT_VERSION.to_string())]),
        };
        let whats_new = |offer: &Arc<Offer>| {
            let offer = offer.clone();
            nav::button("update-whats-new").small().ghost().label(t("What's New")).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.whats_new = Some(offer.clone());
                cx.notify();
            }))
        };
        let download = || {
            nav::button("update-download").small().primary().label(t("Download")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.engine.download_update();
                cx.notify();
            }))
        };
        let mut buttons = div().flex().flex_row().justify_end().gap_2();
        let mut body: Option<AnyElement> = None;
        match &n {
            Notice::Checking => {}
            Notice::Available(o) => buttons = buttons.child(whats_new(o)).child(download()),
            Notice::Downloading(_, f) => body = Some(progress_bar(*f, p.legacy_orange).into_any_element()),
            Notice::Ready(o) => {
                buttons = buttons.child(whats_new(o)).child(
                    nav::button("update-restart")
                        .small()
                        .primary()
                        .label(t("Restart Now"))
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.restart_and_install(cx))),
                )
            }
            Notice::Failed(error, retry) => {
                body = Some(div().text_size(px(12.)).text_color(p.text_subdued).child(error.clone()).into_any_element());
                if let Some(o) = retry {
                    buttons = buttons.child(whats_new(o)).child(download());
                }
            }
            Notice::Updated => {
                buttons = buttons.child(nav::button("update-view-changes").small().ghost().label(t("View changes")).on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        cx.open_url(&own_release_page());
                        this.engine.dismiss_updated_notice();
                        cx.notify();
                    },
                )))
            }
        }
        let is_download = matches!(n, Notice::Downloading(..));
        let is_updated = matches!(n, Notice::Updated);
        // Closing a running download cancels it (upstream: the one control while it runs).
        let close = icon_button("update-close", "x", 22.)
            .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(if is_download { t("Cancel the download") } else { t("Close") }).build(window, cx))
            .nav().on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if is_download {
                    this.engine.cancel_update_download();
                } else if is_updated {
                    this.engine.dismiss_updated_notice();
                } else {
                    this.engine.dismiss_update();
                }
                cx.notify();
            }));
        // Sit above the toasts (bottom centre, up to 640 px wide) rather than
        // under them.
        let bottom = 24. + self.toast_stack_height();
        Some(
            div()
                .id("update-notice")
                .absolute()
                .right(px(24.))
                .bottom(px(bottom))
                .w(px(400.))
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .rounded(px(8.))
                .bg(p.surface_high)
                .border_1()
                .border_color(p.stroke_subdued)
                .shadow_lg()
                .occlude()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .child(icon(ic).with_size(px(18.)).text_color(color))
                        .child(div().flex_1().min_w_0().text_size(px(13.)).text_color(p.text_strong).child(title))
                        .child(close),
                )
                .when_some(body, |d, b| d.child(b))
                .child(buttons)
                .into_any_element(),
        )
    }

    /// What's New: the notes of every version the update spans.
    pub fn render_whats_new(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let offer = self.whats_new.clone().expect("only rendered while open");
        let state = self.engine.snapshot().update.state.clone();
        // The dialog's own button acts on the update it shows.
        let action = match &state {
            UpdateState::Ready { offer: o, .. } if o.version == offer.version => Some("Restart Now"),
            UpdateState::Available(o) | UpdateState::Failed { retry: Some(o), .. } if o.version == offer.version => Some("Download"),
            _ => None,
        };
        let close = |this: &mut MainView, _: &ClickEvent, _: &mut Window, cx: &mut Context<MainView>| {
            this.whats_new = None;
            cx.notify();
        };
        let page = offer.page.clone();
        let dialog = div()
            .id("whats-new")
            .w(px(680.))
            .max_h(relative(0.8))
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.stroke_weak)
            .shadow_xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(tr("What's New in {{version}}", &[("version", offer.version.to_string())])))
            .child(
                div()
                    .id("whats-new-notes")
                    .flex_1()
                    .min_h(px(120.))
                    .max_h(px(480.))
                    .overflow_y_scroll().nav_scroll()
                    .pr_2()
                    .text_size(px(13.))
                    .child(TextView::markdown("whats-new-markdown", offer.notes_markdown()).selectable(true)),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(
                        nav::button("whats-new-page")
                            .ghost()
                            .icon(IconName::ExternalLink)
                            .label(t("Release page"))
                            .on_click(move |_, _, cx| cx.open_url(&page)),
                    )
                    .child(div().flex_1())
                    .child(nav::button("whats-new-close").map(|b| if action.is_some() { b.ghost() } else { b.outline() }).label(t("Close")).on_click(cx.listener(close)))
                    .when_some(action, |d, label| {
                        d.child(nav::button("whats-new-confirm").primary().label(t(label)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.whats_new = None;
                            if label == "Restart Now" {
                                this.restart_and_install(cx);
                            } else {
                                this.engine.download_update();
                            }
                            cx.notify();
                        })))
                    }),
            );
        scrim("whats-new-scrim", dialog)
    }

    /// Switching to Beta or turning updates off asks first (upstream's two dialogs).
    pub fn render_confirm_channel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let channel = self.confirm_channel.expect("only rendered while open");
        let (title, text, confirm): (&str, &[&str], &str) = match channel {
            UpdateChannel::Beta => (
                "Switching to Beta update channel",
                &[
                    "Development versions of Vortex RS can be unstable and cause irreparable damage to your modding environment.",
                    "We recommend using the Beta channel only if you are comfortable with the risks and are willing to report any issues you encounter. We don't recommend downgrading back from beta to stable.",
                    "Are you sure you want to switch to the Beta update channel?",
                ],
                "Switch to Beta",
            ),
            _ => (
                "Turning off updates",
                &[
                    "This will stop notifications about Vortex RS updates.",
                    "This is not recommended as important security and stability updates are released regularly.",
                    "Are you sure you want to turn off updates?",
                ],
                "Turn off updates",
            ),
        };
        let dialog = div()
            .id("confirm-channel")
            .w(px(520.))
            .flex()
            .flex_col()
            .gap_4()
            .p_6()
            .rounded(px(8.))
            .bg(p.panel)
            .border_1()
            .border_color(p.stroke_weak)
            .shadow_xl()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t(title)))
            .child(div().flex().flex_col().gap_2().text_size(px(14.)).text_color(p.text_moderate).children(text.iter().map(|line| div().child(t(line)))))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(nav::button("confirm-channel-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.confirm_channel = None;
                        cx.notify();
                    })))
                    .child(nav::button("confirm-channel-ok").primary().label(t(confirm)).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.confirm_channel = None;
                        this.set_update_channel(channel, cx);
                    }))),
            );
        scrim("confirm-channel-scrim", dialog)
    }

    fn set_update_channel(&mut self, channel: UpdateChannel, cx: &mut Context<Self>) {
        if let Err(e) = self.engine.update_settings(|s| s.update_channel = channel) {
            self.engine.notify(Level::Error, tr("Could not save the settings: {{error}}", &[("error", format!("{e:#}"))]));
        }
        // "None" withdraws what is on offer (a running download finishes).
        if channel == UpdateChannel::Off {
            self.engine.dismiss_update();
        }
        cx.notify();
    }

    /// Settings → Updates.
    pub fn render_update_settings(&mut self, cx: &mut Context<Self>) -> Div {
        let p = palette();
        let (status, channel) = {
            let s = self.engine.snapshot();
            (s.update.clone(), s.settings.update_channel)
        };
        let callout = |text: &str, color: Hsla| {
            div()
                .flex()
                .flex_row()
                .gap_2()
                .p_3()
                .rounded(px(4.))
                .bg(p.surface_mid)
                .border_l_2()
                .border_color(color)
                .text_size(px(12.))
                .text_color(p.text_moderate)
                .child(t(text))
        };
        let section = section(
            "Updates",
            "You can choose to either receive automatic updates only after they went through some community testing (Stable) or to always get the newest features (Beta). Manual checking for updates is restricted to once per minute.",
        )
        .child(crate::widgets::label_value(t("Version"), CURRENT_VERSION));
        if !status.active {
            return section.child(callout(
                "Updates are off: this copy of Vortex RS was not installed with its installer (a build from source, for example). Set VORTEX_RS_DEV_UPDATER=1 before starting Vortex RS to turn them on.",
                p.info_strong,
            ));
        }
        let section = section.when(!status.installed, |d| {
            d.child(callout(
                "Vortex RS is running in development mode. Updates will be checked and downloaded but can't be installed.",
                p.info_strong,
            ))
        });
        let choice = |id: &'static str, value: UpdateChannel| {
            nav::button(id).small().map(|b| if channel == value { b.primary() } else { b.outline() }).label(t(value.label())).on_click(cx.listener(
                move |this, _: &ClickEvent, _, cx| {
                    if this.engine.snapshot().settings.update_channel == value {
                        return;
                    }
                    match value {
                        UpdateChannel::Stable => this.set_update_channel(value, cx),
                        _ => {
                            this.confirm_channel = Some(value);
                            cx.notify();
                        }
                    }
                },
            ))
        };
        let busy = status.busy();
        let can_check = status.can_check_now();
        let state_text = match &status.state {
            UpdateState::Idle => match status.last_check {
                Some(at) => tr("Up to date. Last checked {{ago}}.", &[("ago", crate::fmt::ago(at))]),
                None => t("Not checked yet."),
            },
            UpdateState::Checking { .. } => t("Checking for updates..."),
            UpdateState::Available(o) => tr("Vortex RS {{version}} is available to download", &[("version", o.version.to_string())]),
            UpdateState::Downloading { offer, progress, .. } => {
                let (got, total) = (progress.received.load(Ordering::Relaxed), progress.total.load(Ordering::Relaxed));
                tr("Downloading Vortex RS {{version}} ({{received}} of {{total}}).", &[("version", offer.version.to_string()), ("received", crate::fmt::bytes(got)), ("total", crate::fmt::bytes(total))])
            }
            UpdateState::Ready { offer, .. } => tr("Vortex RS {{version}} is ready to install", &[("version", offer.version.to_string())]),
            UpdateState::Failed { error, .. } => tr("The last update attempt failed: {{error}}", &[("error", error.to_string())]),
        };
        let offer_buttons = match &status.state {
            UpdateState::Available(o) | UpdateState::Failed { retry: Some(o), .. } => Some((o.clone(), "Download")),
            UpdateState::Ready { offer, .. } => Some((offer.clone(), "Restart Now")),
            _ => None,
        };
        section
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(120.)).text_size(px(12.)).text_color(p.text_subdued).child(t("Update Channel")))
                    .child(choice("channel-stable", UpdateChannel::Stable))
                    .child(choice("channel-beta", UpdateChannel::Beta))
                    .child(choice("channel-none", UpdateChannel::Off))
                    .child(div().w(px(12.)))
                    .child(
                        nav::button("check-now")
                            .small()
                            .outline()
                            .icon(IconName::RefreshCw)
                            .label(t(busy.unwrap_or("Check now")))
                            .loading(busy.is_some())
                            .disabled(!can_check)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.engine.check_for_update(true);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(div().w(px(120.)).text_size(px(12.)).text_color(p.text_subdued).child(t("Status")))
                    .child(div().flex_1().min_w_0().text_size(px(12.)).text_color(p.text_strong).child(state_text))
                    .when_some(offer_buttons, |d, (offer, label)| {
                        d.child(nav::button("settings-whats-new").xsmall().ghost().label(t("What's New")).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.whats_new = Some(offer.clone());
                                cx.notify();
                            },
                        )))
                        .child(nav::button("settings-update-action").xsmall().primary().label(t(label)).on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                if label == "Restart Now" {
                                    this.restart_and_install(cx);
                                } else {
                                    this.engine.download_update();
                                    cx.notify();
                                }
                            },
                        )))
                    }),
            )
            .when(channel == UpdateChannel::Off, |d| {
                d.child(callout(
                    "Vortex RS won't look for updates on its own. Updates bring fixes and support for new game versions, so please do keep Vortex RS up-to-date.",
                    p.warning,
                ))
            })
    }
}

//! Tools (upstream `views/pages/Tools`, `ToolEditDialog`, the menu's
//! `GameActions` and the "Pending deployment" question of
//! `preStartDeployHook`): the default launcher Play starts, the tools pinned
//! to the menu, every other tool, editing and adding tools, and starting them.

use std::path::PathBuf;

use gpui_kit::component::button::ButtonVariants as _;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::radio::Radio;
use gpui_kit::component::{Disableable as _, Sizable as _};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use vortex_core::starter::{MAX_PINNED_TOOLS, ToolEdit};
use vortex_core::tools::{OnStart, ToolView, join_command_line, split_command_line};

use crate::app::MainView;
use crate::i18n::{t, tr};
use crate::nav::{self, Nav as _};
use crate::pages::collection_dialogs::scrim;
use crate::pages::{page_body, page_header};
use crate::theme::palette;
use crate::widgets::{icon, icon_button};

/// What a launch starts: Play (the default launcher or the game) or a tool.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LaunchTarget {
    Play,
    Tool(String),
}

/// The edit dialog's state (upstream `ToolEditDialog`).
pub struct ToolEditor {
    /// `None`: a new tool.
    pub id: Option<String>,
    pub title: String,
    pub name: Entity<InputState>,
    pub target: Entity<InputState>,
    pub command_line: Entity<InputState>,
    pub start_in: Entity<InputState>,
    /// `NAME=value`, separated by `;`.
    pub environment: Entity<InputState>,
    pub on_start: OnStart,
    pub shell: bool,
}

/// Where a section of the page lists a tool.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Launcher,
    Pinned { first: bool, last: bool },
    Other { pin_full: bool },
}

const ON_START: [(OnStart, &str); 4] = [
    (OnStart::Nothing, "Nothing"),
    (OnStart::Hide, "Hide Vortex RS"),
    (OnStart::HideRecover, "Hide Vortex RS, restore when closed"),
    (OnStart::Close, "Close Vortex RS"),
];

fn initial(name: &str) -> String {
    name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_else(|| "T".into())
}

impl MainView {
    pub fn render_tools(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let (tools, primary, pinned, has_game) = {
            let s = self.engine.snapshot();
            // The chosen launcher shows even when it is not found (Play then starts the game).
            (s.tools.clone(), s.tools.iter().find(|t| t.primary).map(|t| t.id.clone()), s.pinned_tools.clone(), s.game.is_some())
        };
        let header = page_header("wrench", "Tools", "Tools are external programs or launch options used alongside the game.", div());
        if !has_game {
            return div()
                .size_full()
                .flex()
                .flex_col()
                .child(header)
                .child(crate::widgets::empty_state("gamepad-2", t("No game"), t("When you are managing a game, supported tools will appear here")))
                .into_any_element();
        }
        let visible: Vec<&ToolView> = tools.iter().filter(|t| !t.hidden).collect();
        let launcher = visible.iter().find(|t| primary.as_deref() == Some(t.id.as_str())).copied();
        let pinned_tools: Vec<&ToolView> = pinned
            .iter()
            .filter(|id| primary.as_deref() != Some(id.as_str()))
            .filter_map(|id| visible.iter().find(|t| &t.id == id).copied())
            .collect();
        let others: Vec<&ToolView> = visible
            .iter()
            .filter(|t| primary.as_deref() != Some(t.id.as_str()) && !pinned_tools.iter().any(|p| p.id == t.id))
            .copied()
            .collect();
        let hidden: Vec<(String, String)> = tools.iter().filter(|t| t.hidden).map(|t| (t.id.clone(), t.name.clone())).collect();

        let subdued = |text: &'static str| div().text_size(px(12.)).text_color(p.text_subdued).child(t(text));
        let mut body = page_body("tools-body");
        if launcher.is_some() || !pinned_tools.is_empty() || !others.is_empty() {
            let launcher_rows = match launcher {
                Some(t) => vec![self.render_tool_row(t, Section::Launcher, cx)],
                None => vec![subdued("Runs instead of the game when you hit Play.").into_any_element()],
            };
            body = body.child(tool_panel("zap", t("Default launcher"), "Runs instead of the game when you hit Play", div(), launcher_rows));
            let count = pinned_tools.len();
            let pinned_rows = if pinned_tools.is_empty() {
                vec![subdued("Pin shortcuts to your most used tools in the left menu.").into_any_element()]
            } else {
                pinned_tools
                    .iter()
                    .enumerate()
                    .map(|(i, t)| self.render_tool_row(t, Section::Pinned { first: i == 0, last: i + 1 == count }, cx))
                    .collect()
            };
            body = body.child(tool_panel(
                "pin",
                tr("Pinned tools {{count}}/{{max}}", &[("count", count.to_string()), ("max", MAX_PINNED_TOOLS.to_string())]),
                "Pin shortcuts to your most used tools in the left menu",
                div(),
                pinned_rows,
            ));
        }
        let pin_full = pinned_tools.len() >= MAX_PINNED_TOOLS;
        let other_rows = if others.is_empty() {
            vec![subdued("Use the + button to add a new tool.").into_any_element()]
        } else {
            others.iter().map(|t| self.render_tool_row(t, Section::Other { pin_full }, cx)).collect()
        };
        body = body.child(tool_panel("wrench", t("Tools"), "Use the + button to add a new tool", self.render_add_tool(hidden, cx), other_rows));

        div().size_full().flex().flex_col().child(header).child(body).into_any_element()
    }

    /// "+": a new tool, or (upstream's classic "Add Tool" menu) a deleted
    /// supported tool brought back.
    fn render_add_tool(&mut self, hidden: Vec<(String, String)>, cx: &mut Context<Self>) -> AnyElement {
        let button = nav::icon_button("add-tool", 24.).ghost().small().icon(icon("plus")).tooltip(t("Add tool"));
        if hidden.is_empty() {
            return button
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| this.open_tool_editor(None, window, cx)))
                .into_any_element();
        }
        let view = cx.entity().downgrade();
        let engine = self.engine.clone();
        button
            .dropdown_menu(move |mut menu, _, _| {
                for (id, name) in &hidden {
                    let (engine, id) = (engine.clone(), id.clone());
                    menu = menu.item(PopupMenuItem::new(name.clone()).icon(icon("rotate-ccw")).on_click(move |_, _, _| engine.show_tool(&id)));
                }
                let view = view.clone();
                menu.separator().item(PopupMenuItem::new(t("New...")).icon(icon("plus")).on_click(move |_, window, cx| {
                    let _ = view.update(cx, |this, cx| this.open_tool_editor(None, window, cx));
                }))
            })
            .into_any_element()
    }

    fn render_tool_row(&mut self, tool: &ToolView, section: Section, cx: &mut Context<Self>) -> AnyElement {
        let p = palette();
        let id = tool.id.clone();
        let found = tool.found();
        let is_primary = section == Section::Launcher;
        let key = |what: &str| SharedString::from(format!("tool-{what}-{id}"));

        let mut controls = div().flex().flex_row().items_center().gap_2().flex_shrink_0();
        if let Section::Pinned { first, last } = section {
            let (up, down) = (id.clone(), id.clone());
            controls = controls
                .child(
                    nav::icon_button(key("up"), 24.)
                        .ghost()
                        .small()
                        .icon(icon("arrow-up"))
                        .tooltip(if first { t("Already at the top") } else { t("Move up") })
                        .disabled(first)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.move_pinned_tool(&up, true);
                            cx.notify();
                        })),
                )
                .child(
                    nav::icon_button(key("down"), 24.)
                        .ghost()
                        .small()
                        .icon(icon("arrow-down"))
                        .tooltip(if last { t("Already at the bottom") } else { t("Move down") })
                        .disabled(last)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.engine.move_pinned_tool(&down, false);
                            cx.notify();
                        })),
                )
                .child(divider());
        }
        if !is_primary {
            let pinned = matches!(section, Section::Pinned { .. });
            let full = matches!(section, Section::Other { pin_full: true });
            let pin = id.clone();
            controls = controls.child(
                nav::icon_button(key("pin"), 24.)
                    .ghost()
                    .small()
                    .icon(icon(if pinned { "pin-off" } else { "pin" }))
                    .tooltip(if full {
                        tr("Max pinned tools reached ({{count}}/{{max}})", &[("count", MAX_PINNED_TOOLS.to_string()), ("max", MAX_PINNED_TOOLS.to_string())])
                    } else if pinned {
                        t("Unpin tool")
                    } else {
                        t("Pin tool")
                    })
                    .disabled(full)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.engine.toggle_pinned_tool(&pin);
                        cx.notify();
                    })),
            );
        }
        let view = cx.entity().downgrade();
        let engine = self.engine.clone();
        let menu_id = id.clone();
        let (custom, name) = (tool.custom, tool.name.clone());
        controls = controls
            .child(nav::icon_button(key("menu"), 24.).ghost().small().icon(icon("ellipsis-vertical")).dropdown_menu(move |menu, _, _| {
                let (edit_view, edit_id) = (view.clone(), menu_id.clone());
                let (primary_engine, primary_id) = (engine.clone(), menu_id.clone());
                let (remove_engine, remove_id) = (engine.clone(), menu_id.clone());
                menu.item(PopupMenuItem::new(t("Edit")).icon(icon("pencil")).on_click(move |_, window, cx| {
                    let _ = edit_view.update(cx, |this, cx| this.open_tool_editor(Some(edit_id.clone()), window, cx));
                }))
                .item(
                    PopupMenuItem::new(if is_primary { t("Remove default launcher") } else { t("Set as default launcher") })
                        .icon(icon(if is_primary { "zap-off" } else { "zap" }))
                        .disabled(!is_primary && !found)
                        .on_click(move |_, _, _| {
                            primary_engine.set_primary_tool(if is_primary { None } else { Some(primary_id.as_str()) })
                        }),
                )
                // Built-in tools are only hidden, so upstream asks first and
                // says so; a tool the user added is deleted.
                .item(if custom {
                    PopupMenuItem::new(t("Delete")).icon(icon("trash")).on_click(move |_, _, _| remove_engine.remove_tool(&remove_id))
                } else {
                    let (remove_view, remove_name) = (view.clone(), name.clone());
                    PopupMenuItem::new(t("Remove")).icon(icon("trash")).on_click(move |_, _, cx| {
                        let _ = remove_view.update(cx, |this, cx| {
                            this.removing_tool = Some((remove_id.clone(), remove_name.clone()));
                            cx.notify();
                        });
                    })
                })
            }))
            .child(divider());
        let run = id.clone();
        controls = controls.child(
            nav::icon_button(key("run"), 24.)
                .primary()
                .small()
                .icon(icon("play"))
                .tooltip(t("Launch tool"))
                .disabled(!found)
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.launch(LaunchTarget::Tool(run.clone()), window, cx))),
        );

        div()
            .id(key("row"))
            .w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap_4()
            .pr_3()
            .rounded(px(4.))
            .bg(p.surface_mid)
            .hover(|s| s.bg(p.surface_high))
            .child(
                div()
                    .size(px(48.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_l(px(4.))
                    .bg(p.surface_high)
                    .text_size(px(18.))
                    .text_color(p.text_moderate)
                    // The icon from the tool's exe, else its initial (`exe_icon.rs`).
                    .child(crate::pages::dashboard::tool_picture(&self.engine.snapshot().tool_icons, &tool.id, &initial(&tool.name), 32.)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .text_size(px(14.))
                            .child(div().truncate().child(tool.name.clone()))
                            .when(tool.running, |d| d.child(div().flex_shrink_0().text_color(p.text_subdued).child(t("Running...")))),
                    )
                    .child(div().text_size(px(12.)).text_color(p.text_subdued).truncate().child(match &tool.path {
                        Some(path) => path.display().to_string(),
                        None => t("Not configured"),
                    })),
            )
            .child(controls)
            .into_any_element()
    }

    /// Play or a tool: ask first when changes are waiting to be applied
    /// (upstream's "Pending deployment" question).
    pub fn launch(&mut self, target: LaunchTarget, _window: &mut Window, cx: &mut Context<Self>) {
        // Upstream's start hooks: unresolved file conflicts stop the launch first.
        if self.has_unresolved_conflicts() {
            self.conflicts_ui.launch_check = true;
        } else if self.engine.snapshot().needs_deploy {
            self.pending_launch = Some(target);
        } else {
            self.start_target(target, false);
        }
        cx.notify();
    }

    fn start_target(&self, target: LaunchTarget, deploy_first: bool) {
        match target {
            LaunchTarget::Play => self.engine.play(deploy_first),
            LaunchTarget::Tool(id) => self.engine.start_tool(&id, deploy_first),
        }
    }

    pub fn render_pending_deployment(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        // `None` cancels; `Some(deploy_first)` starts.
        let answer = |deploy: Option<bool>| {
            move |this: &mut MainView, _: &ClickEvent, _: &mut Window, cx: &mut Context<MainView>| {
                if let (Some(target), Some(deploy_first)) = (this.pending_launch.take(), deploy) {
                    this.start_target(target, deploy_first);
                }
                this.pending_launch = None;
                cx.notify();
            }
        };
        let dialog = div()
            .id("pending-deployment")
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
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(t("Pending deployment")))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_size(px(14.))
                    .text_color(p.text_moderate)
                    .child(t("Mod deployment is pending."))
                    .child(
                        t("This means that changes made to mods such as updating, enabling/disabling, as well as newly set mod rules need to be deployed to take effect."),
                    )
                    .child(t("You can skip this step, ignoring (but not reverting) newly made changes to mods and mod rules, or deploy now to commit the changes.")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(nav::button("pending-cancel").ghost().label(t("Cancel")).on_click(cx.listener(answer(None))))
                    .child(nav::button("pending-skip").ghost().label(t("Skip")).on_click(cx.listener(answer(Some(false)))))
                    .child(nav::button("pending-deploy").primary().label(t("Deploy")).on_click(cx.listener(answer(Some(true))))),
            );
        scrim("pending-deployment-scrim", dialog)
    }

    /// Upstream's `RemoveToolDialog` (LAZ-1764): a built-in tool can't be
    /// deleted, only hidden; "+" brings it back.
    pub fn render_remove_tool(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let name = self.removing_tool.as_ref().map(|(_, n)| n.clone()).unwrap_or_default();
        let dialog = div()
            .id("remove-tool")
            .w(px(440.))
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
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).child(tr("Remove {{name}}?", &[("name", name.to_string())])))
            .child(
                div()
                    .text_size(px(14.))
                    .text_color(p.text_moderate)
                    .child(t("This is a built-in tool, so it isn't deleted. You can add it back from Add tool.")),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(nav::button("remove-tool-cancel").ghost().label(t("Cancel")).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.removing_tool = None;
                            cx.notify();
                        },
                    )))
                    .child(nav::button("remove-tool-confirm").primary().label(t("Remove")).on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            if let Some((id, _)) = this.removing_tool.take() {
                                this.engine.remove_tool(&id);
                            }
                            cx.notify();
                        },
                    ))),
            );
        scrim("remove-tool-scrim", dialog)
    }

    /// The menu's pinned tools above Play (upstream `GameActions`).
    pub fn render_pinned_tools(&mut self, collapsed: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = palette();
        let buttons: Vec<(String, String, bool, bool)> = {
            let s = self.engine.snapshot();
            let primary = s.primary_tool.clone();
            s.pinned_tools
                .iter()
                .filter(|id| primary.as_deref() != Some(id.as_str()))
                .filter_map(|id| s.tools.iter().find(|t| &t.id == id && !t.hidden))
                .map(|t| (t.id.clone(), t.name.clone(), t.found(), t.running))
                .collect()
        };
        if buttons.is_empty() {
            return None;
        }
        let mut row = div().w_full().flex().flex_row().flex_wrap().gap_1().pb_3().border_b_1().border_color(p.stroke_weak);
        if collapsed {
            row = row.justify_center();
        }
        for (id, name, found, running) in buttons {
            let tip = if found { name.clone() } else { tr("{{name}} (Not configured)", &[("name", name.to_string())]) };
            let run = id.clone();
            row = row.child(
                div()
                    .id(SharedString::from(format!("pinned-{id}")))
                    .size(px(36.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(4.))
                    .border_1()
                    .border_color(if running { p.stroke_subdued } else { p.surface_low })
                    .bg(p.surface_high)
                    .text_size(px(16.))
                    .text_color(p.text_moderate)
                    .when(!found, |d| d.opacity(0.4))
                    .cursor_pointer()
                    .hover(|s| s.border_color(p.stroke_subdued))
                    .child(if running {
                        icon("loader-circle").with_size(px(18.)).into_any_element()
                    } else {
                        crate::pages::dashboard::tool_picture(&self.engine.snapshot().tool_icons, &id, &initial(&name), 24.)
                    })
                    .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(tip.clone()).build(window, cx))
                    .when(!running, |d| {
                        d.nav().on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.launch(LaunchTarget::Tool(run.clone()), window, cx)))
                    }),
            );
        }
        Some(row.into_any_element())
    }

    pub fn open_tool_editor(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let tool = id.as_ref().and_then(|id| self.engine.snapshot().tools.iter().find(|t| &t.id == id).cloned());
        let exe_hint = id.as_ref().and_then(|id| {
            let game = self.engine.game()?;
            let def = game.tools().iter().find(|d| d.id == id)?;
            def.executables.last().map(|e| e.to_string())
        });
        let text = |s: Option<String>| s.unwrap_or_default();
        let path_text = |p: Option<&PathBuf>| p.map(|p| p.display().to_string());
        let name = cx.new(|cx| InputState::new(window, cx).default_value(text(tool.as_ref().map(|t| t.name.clone()))));
        let target = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(exe_hint.clone().unwrap_or_else(|| t("The program to run")))
                .default_value(text(tool.as_ref().and_then(|t| path_text(t.path.as_ref()))))
        });
        let command_line =
            cx.new(|cx| InputState::new(window, cx).default_value(tool.as_ref().map(|t| join_command_line(&t.parameters)).unwrap_or_default()));
        let start_in = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(
                    tool.as_ref().and_then(|t| t.path.as_ref()?.parent().map(|d| d.display().to_string())).unwrap_or_else(|| t("The program's folder")),
                )
                .default_value(text(tool.as_ref().and_then(|t| path_text(t.working_directory.as_ref()))))
        });
        let environment = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t("NAME=value; OTHER=value")).default_value(
                tool.as_ref().map(|t| t.environment.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("; ")).unwrap_or_default(),
            )
        });
        self.tool_editor = Some(ToolEditor {
            title: tool.as_ref().map(|t| t.name.clone()).unwrap_or_else(|| t("Add tool")),
            id,
            name,
            target,
            command_line,
            start_in,
            environment,
            on_start: tool.as_ref().map(|t| t.on_start).unwrap_or_default(),
            shell: tool.as_ref().is_some_and(|t| t.shell),
        });
        cx.notify();
    }

    fn browse_tool_path(&mut self, directory: bool, window: &mut Window, cx: &mut Context<Self>) {
        let rx = self.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: false,
            prompt: Some(t("Select").into()),
        }, cx);
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(mut paths))) = rx.await
                && let Some(path) = paths.pop()
            {
                let _ = this.update_in(cx, |this, window, cx| this.picked_tool_path(path, directory, window, cx));
            }
        })
        .detach();
    }

    fn picked_tool_path(&mut self, path: PathBuf, directory: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.tool_editor.as_ref() else { return };
        let text = path.display().to_string();
        if directory {
            editor.start_in.update(cx, |s, cx| s.set_value(text, window, cx));
            return;
        }
        editor.target.update(cx, |s, cx| s.set_value(text, window, cx));
        // Upstream names a nameless tool after its program.
        if editor.name.read(cx).value().trim().is_empty() {
            let stem = path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            editor.name.update(cx, |s, cx| s.set_value(stem, window, cx));
        }
        cx.notify();
    }

    fn save_tool_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = self.tool_editor.take() else { return };
        let value = |input: &Entity<InputState>| input.read(cx).value().trim().to_string();
        let path = |text: String| (!text.is_empty()).then(|| PathBuf::from(text));
        let environment = value(&editor.environment)
            .split(';')
            .filter_map(|pair| {
                let (k, v) = pair.split_once('=')?;
                let k = k.trim();
                (!k.is_empty()).then(|| (k.to_string(), v.trim().to_string()))
            })
            .collect();
        let edit = ToolEdit {
            name: value(&editor.name),
            path: path(value(&editor.target)),
            parameters: split_command_line(&value(&editor.command_line)),
            working_directory: path(value(&editor.start_in)),
            environment,
            on_start: editor.on_start,
            shell: editor.shell,
        };
        self.engine.save_tool(editor.id.as_deref(), edit);
        cx.notify();
    }

    pub fn render_tool_editor(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let Some(editor) = self.tool_editor.as_ref() else { return div().into_any_element() };
        let field = |label: &'static str, control: AnyElement| {
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(div().w(px(150.)).flex_shrink_0().text_size(px(13.)).text_color(p.text_subdued).child(t(label)))
                .child(div().flex_1().min_w_0().flex().flex_row().items_center().gap_2().child(control))
        };
        let with_browse = |input: &Entity<InputState>, id: &'static str, directory: bool, cx: &mut Context<Self>| {
            div()
                .flex_1()
                .flex()
                .flex_row()
                .gap_2()
                .child(div().flex_1().min_w_0().child(nav::text_field(Input::new(input))))
                .child(
                    nav::icon_button(id, 32.)
                        .ghost()
                        .icon(icon("folder-open"))
                        .tooltip(t("Browse..."))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| this.browse_tool_path(directory, window, cx))),
                )
                .into_any_element()
        };
        let mut on_start = div().flex().flex_col().gap_1();
        for (value, label) in ON_START {
            on_start = on_start.child(
                nav::control(Radio::new(SharedString::from(format!("tool-on-start-{label}"))).label(t(label)).checked(editor.on_start == value).on_click(cx.listener(
                    move |this, _: &bool, _, cx| {
                        if let Some(e) = this.tool_editor.as_mut() {
                            e.on_start = value;
                        }
                        cx.notify();
                    },
                ))),
            );
        }
        let dialog = div()
            .id("tool-editor")
            .w(px(680.))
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
            .child(div().text_size(px(18.)).font_weight(FontWeight::MEDIUM).truncate().child(editor.title.clone()))
            .child(field("Name", nav::text_field(Input::new(&editor.name)).into_any_element()))
            .child(field("Target", with_browse(&editor.target, "tool-browse-target", false, cx)))
            .child(field("Command Line", nav::text_field(Input::new(&editor.command_line)).into_any_element()))
            .child(field("Start In", with_browse(&editor.start_in, "tool-browse-start", true, cx)))
            .child(field("Environment Variables", nav::text_field(Input::new(&editor.environment)).into_any_element()))
            .child(field("On Start", on_start.into_any_element()))
            .child(field(
                "Run in shell",
                nav::control(Checkbox::new("tool-shell")
                    .checked(editor.shell)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        if let Some(e) = this.tool_editor.as_mut() {
                            e.shell = *checked;
                        }
                        cx.notify();
                    })))
                    .into_any_element(),
            ))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .child(nav::button("tool-cancel").ghost().label(t("Cancel")).on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.tool_editor = None;
                        cx.notify();
                    })))
                    .child(
                        nav::button("tool-save")
                            .primary()
                            .label(t("Save"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.save_tool_editor(cx))),
                    ),
            );
        scrim("tool-editor-scrim", dialog).into_any_element()
    }

    /// The tool's "On Start": minimize or quit once it started, and bring
    /// the window back when a "restore when closed" tool ends.
    pub(crate) fn apply_on_start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (started, tools) = {
            let s = self.engine.snapshot();
            (s.started.clone(), s.tools.clone())
        };
        if let Some(started) = started
            && started.seq != self.started_seen
        {
            self.started_seen = started.seq;
            match started.on_start {
                OnStart::Nothing => {}
                // Upstream hides the window (it stays in the tray).
                OnStart::Hide => crate::tray::hide_or_minimize(window),
                OnStart::HideRecover => {
                    crate::tray::hide_or_minimize(window);
                    self.recover_after = started.tool.clone();
                }
                OnStart::Close => cx.quit(),
            }
        }
        if let Some(id) = &self.recover_after
            && !tools.iter().any(|t| &t.id == id && t.running)
        {
            self.recover_after = None;
            crate::tray::restore(window);
        }
    }
}

fn divider() -> Div {
    div().h(px(28.)).w(px(1.)).bg(palette().stroke_weak)
}

/// Upstream's `Panel`: an icon, a heading with its explanation as a tooltip,
/// actions on the right, and the rows.
fn tool_panel(
    icon_name: &str,
    heading: impl Into<SharedString>,
    tooltip: &'static str,
    actions: impl IntoElement,
    rows: Vec<AnyElement>,
) -> impl IntoElement {
    let p = palette();
    let heading: SharedString = heading.into();
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded(px(8.))
        .bg(p.surface_low)
        .border_1()
        .border_color(p.stroke_weak)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(icon(icon_name).with_size(px(18.)).text_color(p.text_moderate))
                .child(div().text_size(px(16.)).font_weight(FontWeight::MEDIUM).text_color(p.text_moderate).child(heading.clone()))
                .child(
                    icon_button(SharedString::from(format!("panel-info-{heading}")), "info", 20.)
                        .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(t(tooltip)).build(window, cx)),
                )
                .child(div().flex_1())
                .child(actions),
        )
        .child(div().flex().flex_col().gap_2().children(rows))
}



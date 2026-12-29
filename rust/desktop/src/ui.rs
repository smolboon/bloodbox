use crate::state::{
    BrowserOp, CockpitState, Environment, ExecutionMode, GuardVerdict, SandboxState, WorkspaceTab,
};
use gpui::{
    actions, div, prelude::*, px, rgb, size, App, Bounds, Context, Div, FocusHandle, KeyBinding,
    KeyDownEvent, Keystroke, SharedString, TitlebarOptions, Window, WindowBounds, WindowHandle,
    WindowOptions,
};

actions!(
    cockpit,
    [
        SendPrompt,
        TeleportThread,
        ToggleStreamerMode,
        ToggleSideChat,
        CycleHarness,
        SpawnZergSwarm,
        TogglePalette,
    ]
);

// Smortbox obsidian-and-lime native BloodUI palette
const BG_OBSIDIAN: u32 = 0x090b0f;
const BG_PANEL: u32 = 0x0d1017;
const BG_CARD: u32 = 0x11151d;
const BG_ELEVATED: u32 = 0x171d29;
const BG_ALERT_RED: u32 = 0x260c14;
const BG_ALERT_AMBER: u32 = 0x241a08;
const BG_DIFF_ADD: u32 = 0x102212;
const BG_DIFF_DEL: u32 = 0x261018;
const BG_DIFF_HUNK: u32 = 0x0e1d29;
const BORDER_SUBTLE: u32 = 0x222b3a;
const ACCENT_LIME: u32 = 0xbfff00;
const ACCENT_CYAN: u32 = 0x22d3ee;
const ACCENT_AMBER: u32 = 0xf59e0b;
const ACCENT_ROSE: u32 = 0xf43f5e;
const TEXT_PRIMARY: u32 = 0xf1f5f9;
const TEXT_MUTED: u32 = 0x94a3b8;
const TEXT_DIM: u32 = 0x64748b;

pub struct CockpitView {
    pub state: CockpitState,
    pub focus: FocusHandle,
    pub composer_focus: FocusHandle,
    pub terminal_focus: FocusHandle,
    pub side_chat_focus: FocusHandle,
    pub commit_msg_focus: FocusHandle,
    pub claim_code_focus: FocusHandle,
    pub browser_url_focus: FocusHandle,
    pub palette_focus: FocusHandle,
    pub thread_search_focus: FocusHandle,
}

fn is_palette_shortcut(ks: &Keystroke) -> bool {
    ks.key.eq_ignore_ascii_case("k")
        && (ks.modifiers.platform || ks.modifiers.control)
        && !ks.modifiers.alt
}

fn key_down_text(ks: &Keystroke) -> Option<String> {
    if ks.modifiers.control || ks.modifiers.platform || ks.modifiers.alt {
        return None;
    }
    if let Some(ch) = ks.key_char.as_deref() {
        if !ch.is_empty() && !ch.chars().all(char::is_control) {
            return Some(ch.to_string());
        }
    }
    match ks.key.as_str() {
        "space" => Some(" ".to_string()),
        k if k.chars().count() == 1 => {
            let c = k.chars().next()?;
            if c.is_control() {
                None
            } else if ks.modifiers.shift {
                Some(c.to_uppercase().to_string())
            } else {
                Some(c.to_string())
            }
        }
        _ => None,
    }
}

impl CockpitView {
    pub fn new(state: CockpitState, cx: &mut Context<Self>) -> Self {
        Self {
            state,
            focus: cx.focus_handle(),
            composer_focus: cx.focus_handle(),
            terminal_focus: cx.focus_handle(),
            side_chat_focus: cx.focus_handle(),
            commit_msg_focus: cx.focus_handle(),
            claim_code_focus: cx.focus_handle(),
            browser_url_focus: cx.focus_handle(),
            palette_focus: cx.focus_handle(),
            thread_search_focus: cx.focus_handle(),
        }
    }

    fn is_text_input_focused(&self, window: &Window) -> bool {
        self.composer_focus.is_focused(window)
            || self.terminal_focus.is_focused(window)
            || self.side_chat_focus.is_focused(window)
            || self.commit_msg_focus.is_focused(window)
            || self.claim_code_focus.is_focused(window)
            || self.browser_url_focus.is_focused(window)
            || self.palette_focus.is_focused(window)
            || self.thread_search_focus.is_focused(window)
    }

    fn toggle_palette(&mut self, window: &mut Window) {
        if self.state.palette_open {
            self.state.close_palette();
            self.focus.focus(window);
            self.state.last_toast = "Closed Command Palette · shortcuts active".into();
        } else {
            self.state.open_palette();
            self.palette_focus.focus(window);
        }
    }

    fn handle_palette_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.state.close_palette();
            self.focus.focus(window);
            self.state.last_toast = "Closed Command Palette · shortcuts active".into();
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                if self.state.execute_top_palette_entry() {
                    self.focus.focus(window);
                }
                cx.notify();
            }
            "backspace" => {
                self.state.pop_palette_char();
                cx.notify();
            }
            "escape" => {
                if !self.state.palette_query.is_empty() {
                    self.state.clear_palette_query();
                } else {
                    self.state.close_palette();
                    self.focus.focus(window);
                    self.state.last_toast = "Closed Command Palette · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_palette_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn handle_composer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.toggle_palette(window);
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                self.state.submit_prompt();
                cx.notify();
            }
            "backspace" => {
                self.state.pop_prompt_char();
                cx.notify();
            }
            "escape" => {
                if self.state.guard_banner.is_some() {
                    self.state.dismiss_guard_banner();
                } else if !self.state.prompt_draft.is_empty() {
                    self.state.clear_prompt_draft();
                } else {
                    self.focus.focus(window);
                    self.state.last_toast = "Exited composer input · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_prompt_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn handle_terminal_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.toggle_palette(window);
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                self.state.submit_terminal_cmd();
                cx.notify();
            }
            "backspace" => {
                self.state.pop_terminal_char();
                cx.notify();
            }
            "escape" => {
                if self.state.guard_banner.is_some() {
                    self.state.dismiss_guard_banner();
                } else if !self.state.terminal_draft.is_empty() {
                    self.state.clear_terminal_draft();
                } else {
                    self.focus.focus(window);
                    self.state.last_toast = "Exited terminal input · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_terminal_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn handle_side_chat_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.toggle_palette(window);
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                self.state.send_side_chat_note();
                cx.notify();
            }
            "backspace" => {
                self.state.pop_side_chat_char();
                cx.notify();
            }
            "escape" => {
                if !self.state.side_chat_draft.is_empty() {
                    self.state.clear_side_chat_draft();
                } else {
                    self.focus.focus(window);
                    self.state.last_toast = "Exited side-chat input · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_side_chat_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn handle_commit_msg_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.toggle_palette(window);
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                self.state.commit_active_thread_diffs();
                cx.notify();
            }
            "backspace" => {
                self.state.pop_commit_message_char();
                cx.notify();
            }
            "escape" => {
                if !self.state.commit_message_draft.is_empty() {
                    self.state.clear_commit_message_draft();
                } else {
                    self.focus.focus(window);
                    self.state.last_toast = "Exited commit message input · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_commit_message_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn handle_claim_code_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.toggle_palette(window);
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                self.state.submit_cloud_claim(true);
                cx.notify();
            }
            "backspace" => {
                self.state.pop_claim_code_char();
                cx.notify();
            }
            "escape" => {
                if !self.state.claim_code_draft.is_empty() {
                    self.state.clear_claim_code_draft();
                } else {
                    self.focus.focus(window);
                    self.state.last_toast = "Exited claim code input · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_claim_code_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn handle_browser_url_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.toggle_palette(window);
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                self.state.run_blood_browser();
                cx.notify();
            }
            "backspace" => {
                self.state.pop_browser_url_char();
                cx.notify();
            }
            "escape" => {
                if !self.state.browser_url_draft.is_empty() {
                    self.state.clear_browser_url_draft();
                } else {
                    self.focus.focus(window);
                    self.state.last_toast =
                        "Exited Blood Browser URL input · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_browser_url_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn handle_thread_search_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if is_palette_shortcut(&event.keystroke) {
            self.toggle_palette(window);
            cx.notify();
            return;
        }
        match event.keystroke.key.as_str() {
            "enter" | "return" => {
                self.state.submit_thread_search();
                cx.notify();
            }
            "backspace" => {
                self.state.pop_thread_search_char();
                cx.notify();
            }
            "escape" => {
                if !self.state.thread_search_query.is_empty() {
                    self.state.clear_thread_search();
                } else {
                    self.focus.focus(window);
                    self.state.last_toast = "Exited thread search · shortcuts active".into();
                }
                cx.notify();
            }
            _ => {
                if let Some(text) = key_down_text(&event.keystroke) {
                    self.state.push_thread_search_text(&text);
                    cx.notify();
                }
            }
        }
    }

    fn pill_button(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        active: bool,
        accent: u32,
    ) -> Div {
        let bg = if active { accent } else { BG_ELEVATED };
        let fg = if active { BG_OBSIDIAN } else { TEXT_PRIMARY };
        let border = if active { accent } else { BORDER_SUBTLE };
        div()
            .id(id.into())
            .h(px(28.0))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_center()
            .bg(rgb(bg))
            .border_1()
            .border_color(rgb(border))
            .rounded_md()
            .text_color(rgb(fg))
            .text_size(px(12.0))
            .flex_shrink_0()
            .child(label.into())
    }

    fn badge(label: impl Into<SharedString>, fg: u32, bg: u32) -> Div {
        div()
            .px(px(6.0))
            .py(px(2.0))
            .bg(rgb(bg))
            .border_1()
            .border_color(rgb(fg))
            .rounded(px(4.0))
            .text_color(rgb(fg))
            .text_size(px(10.0))
            .flex_shrink_0()
            .child(label.into())
    }

    fn render_sidebar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let mut env_row = div().w_full().flex().flex_row().gap(px(4.0)).flex_shrink_0();
        for env in Environment::ALL {
            let active = self.state.active_env == env;
            let btn_id = format!("env-{}", env.slug());
            env_row = env_row.child(
                div()
                    .id(btn_id)
                    .flex_1()
                    .h(px(28.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(if active { ACCENT_LIME } else { BG_CARD }))
                    .border_1()
                    .border_color(rgb(if active { ACCENT_LIME } else { BORDER_SUBTLE }))
                    .rounded_md()
                    .text_color(rgb(if active { BG_OBSIDIAN } else { TEXT_MUTED }))
                    .text_size(px(11.0))
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.set_environment(env);
                        cx.notify();
                    }))
                    .child(env.label()),
            );
        }

        let actions_row = div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(
                div()
                    .id("new-thread")
                    .flex_1()
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded_md()
                    .text_color(rgb(TEXT_PRIMARY))
                    .text_size(px(12.0))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.state.create_new_thread();
                        cx.notify();
                    }))
                    .child("+ New Thread"),
            )
            .child(
                div()
                    .id("zerg-swarm")
                    .w(px(88.0))
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(ACCENT_LIME))
                    .border_1()
                    .border_color(rgb(ACCENT_LIME))
                    .rounded_md()
                    .text_color(rgb(BG_OBSIDIAN))
                    .text_size(px(12.0))
                    .flex_shrink_0()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.state.spawn_zerg_swarm();
                        cx.notify();
                    }))
                    .child("Zerg 3x"),
            );

        let search_focused = self.thread_search_focus.is_focused(window);
        let search_visible = self.state.redact(&self.state.thread_search_query);
        let search_display = if search_visible.is_empty() && !search_focused {
            "Search threads...".to_string()
        } else if search_focused {
            format!("{search_visible}▌")
        } else {
            search_visible.clone()
        };
        let search_text_color = if search_visible.is_empty() && !search_focused {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        };

        let search_row = div()
            .w_full()
            .h(px(28.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .flex_shrink_0()
            .child(
                div()
                    .id("thread-search-input")
                    .flex_1()
                    .h(px(28.0))
                    .px(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .bg(rgb(BG_OBSIDIAN))
                    .border_1()
                    .border_color(rgb(if search_focused {
                        ACCENT_LIME
                    } else {
                        BORDER_SUBTLE
                    }))
                    .rounded(px(4.0))
                    .text_color(rgb(search_text_color))
                    .text_size(px(11.0))
                    .overflow_hidden()
                    .track_focus(&self.thread_search_focus)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.thread_search_focus.focus(window);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.handle_thread_search_key_down(event, window, cx);
                    }))
                    .child(search_display),
            )
            .child(
                Self::pill_button(
                    "toggle-archived-btn",
                    if self.state.show_archived_threads {
                        "Archived: ON"
                    } else {
                        "Archived"
                    },
                    self.state.show_archived_threads,
                    ACCENT_AMBER,
                )
                .h(px(28.0))
                .px(px(8.0))
                .text_size(px(10.0))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.toggle_show_archived_threads();
                    cx.notify();
                })),
            );

        let active_archived = self.state.active_thread().archived;
        let visible_indices = self.state.visible_thread_indices();
        let visible_total = visible_indices.len();
        let total = self.state.threads.len();
        let max_visible = 8usize;
        let active_pos = visible_indices
            .iter()
            .position(|&idx| idx == self.state.active_thread_idx)
            .unwrap_or(0);
        let start = if visible_total <= max_visible {
            0
        } else if active_pos >= max_visible {
            (active_pos + 1).saturating_sub(max_visible)
        } else {
            0
        };
        let end = (start + max_visible).min(visible_total);

        let mut thread_list = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(6.0))
            .overflow_hidden();

        if visible_indices.is_empty() {
            thread_list = thread_list.child(
                div()
                    .w_full()
                    .p(px(10.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded_md()
                    .text_color(rgb(TEXT_DIM))
                    .text_size(px(11.0))
                    .child("No matching threads"),
            );
        } else {
            for &idx in &visible_indices[start..end] {
                let thread = &self.state.threads[idx];
                let selected = idx == self.state.active_thread_idx;
                let mode_color = match thread.mode {
                    ExecutionMode::Cloud => ACCENT_CYAN,
                    ExecutionMode::Worktree => ACCENT_LIME,
                    ExecutionMode::Local => TEXT_MUTED,
                };
                let title = self.state.redact(&thread.title);
                let status_dot = if thread.archived {
                    "ARCH"
                } else if thread.running {
                    "RUN"
                } else {
                    "IDLE"
                };
                let status_color = if thread.archived {
                    ACCENT_AMBER
                } else if thread.running {
                    ACCENT_LIME
                } else {
                    TEXT_DIM
                };

                let mut badges = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(4.0))
                    .child(Self::badge(thread.mode.badge(), mode_color, BG_OBSIDIAN))
                    .child(Self::badge(
                        thread.harness.short_badge(),
                        ACCENT_CYAN,
                        BG_OBSIDIAN,
                    ));
                if thread.archived {
                    badges = badges.child(Self::badge("ARCHIVED", ACCENT_AMBER, BG_OBSIDIAN));
                }

                thread_list = thread_list.child(
                    div()
                        .id(format!("thread-{idx}"))
                        .w_full()
                        .h(px(62.0))
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .justify_between()
                        .bg(rgb(if selected { BG_ELEVATED } else { BG_CARD }))
                        .border_1()
                        .border_color(rgb(if selected { ACCENT_LIME } else { BORDER_SUBTLE }))
                        .rounded_md()
                        .flex_shrink_0()
                        .overflow_hidden()
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.state.select_thread(idx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .w_full()
                                .text_color(rgb(if thread.archived {
                                    TEXT_MUTED
                                } else {
                                    TEXT_PRIMARY
                                }))
                                .text_size(px(12.0))
                                .overflow_hidden()
                                .child(title),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(4.0))
                                .child(badges)
                                .child(
                                    div()
                                        .text_color(rgb(status_color))
                                        .text_size(px(10.0))
                                        .child(status_dot),
                                ),
                        ),
                );
            }
        }

        let threads_label = if visible_total == total {
            format!("THREADS ({total})")
        } else {
            format!("THREADS ({visible_total}/{total})")
        };

        div()
            .w(px(276.0))
            .h_full()
            .flex()
            .flex_col()
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .p(px(12.0))
            .gap(px(8.0))
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(rgb(ACCENT_LIME))
                            .text_lg()
                            .child("SMORTBOX"),
                    )
                    .child(Self::badge("BLOODUI", ACCENT_CYAN, BG_CARD)),
            )
            .child(env_row)
            .child(actions_row)
            .child(search_row)
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(rgb(TEXT_DIM))
                            .text_size(px(11.0))
                            .child(threads_label),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(
                                Self::pill_button(
                                    "archive-thread-btn",
                                    if active_archived {
                                        "Unarchive"
                                    } else {
                                        "Archive"
                                    },
                                    active_archived,
                                    ACCENT_AMBER,
                                )
                                .h(px(22.0))
                                .px(px(7.0))
                                .text_size(px(10.0))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.state.toggle_active_thread_archived();
                                    cx.notify();
                                })),
                            )
                            .child(
                                div()
                                    .text_color(rgb(TEXT_DIM))
                                    .text_size(px(10.0))
                                    .child(self.state.active_env.region()),
                            ),
                    ),
            )
            .child(thread_list)
    }

    fn render_command_bar(&self, cx: &mut Context<Self>) -> Div {
        let thread = self.state.active_thread();
        let title = self.state.redact(&thread.title);
        let branch = self.state.redact(&thread.branch);
        let mode = thread.mode;
        let harness = thread.harness;
        let sandbox_label = thread
            .sandbox_id
            .as_deref()
            .map(|id| format!("VM: {id}"))
            .unwrap_or_else(|| "HOST: local".into());
        let teleport_label = if mode == ExecutionMode::Cloud {
            "Teleport -> Local"
        } else {
            "Teleport -> Cloud"
        };

        let top_info = div()
            .w_full()
            .h(px(30.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .text_color(rgb(TEXT_PRIMARY))
                            .text_sm()
                            .child(title),
                    )
                    .child(Self::badge(format!("git:{branch}"), ACCENT_CYAN, BG_OBSIDIAN))
                    .child(Self::badge(
                        sandbox_label,
                        if mode == ExecutionMode::Cloud {
                            ACCENT_LIME
                        } else {
                            TEXT_MUTED
                        },
                        BG_OBSIDIAN,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(rgb(TEXT_DIM))
                            .text_size(px(11.0))
                            .flex_shrink_0()
                            .child(format!(
                                "ENV: {} · [⌘K] Palette  [T] Teleport  [S] Streamer",
                                self.state.active_env.label()
                            )),
                    )
                    .child(
                        Self::pill_button(
                            "palette-btn",
                            "Palette (⌘K)",
                            self.state.palette_open,
                            ACCENT_LIME,
                        )
                        .h(px(24.0))
                        .px(px(10.0))
                        .border_color(rgb(ACCENT_LIME))
                        .text_color(rgb(if self.state.palette_open {
                            BG_OBSIDIAN
                        } else {
                            ACCENT_LIME
                        }))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.toggle_palette(window);
                            cx.notify();
                        })),
                    )
                    .child(
                        Self::pill_button("refresh-live", "Refresh Live", false, ACCENT_LIME)
                            .h(px(24.0))
                            .px(px(10.0))
                            .border_color(rgb(if self.state.connection.is_live() {
                                ACCENT_LIME
                            } else {
                                ACCENT_CYAN
                            }))
                            .text_color(rgb(if self.state.connection.is_live() {
                                ACCENT_LIME
                            } else {
                                TEXT_PRIMARY
                            }))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.sync_all();
                                cx.notify();
                            })),
                    ),
            );

        let controls = div()
            .w_full()
            .h(px(32.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .child(
                Self::pill_button(
                    "cycle-harness",
                    format!("Harness: {}", harness.label()),
                    false,
                    ACCENT_CYAN,
                )
                .border_color(rgb(ACCENT_CYAN))
                .text_color(rgb(ACCENT_CYAN))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.cycle_harness();
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button(
                    "mode-local",
                    "Local",
                    mode == ExecutionMode::Local,
                    ACCENT_LIME,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.set_mode(ExecutionMode::Local);
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button(
                    "mode-worktree",
                    "Worktree",
                    mode == ExecutionMode::Worktree,
                    ACCENT_LIME,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.set_mode(ExecutionMode::Worktree);
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button(
                    "mode-cloud",
                    "Cloud",
                    mode == ExecutionMode::Cloud,
                    ACCENT_CYAN,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.set_mode(ExecutionMode::Cloud);
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button(
                    "teleport-btn",
                    teleport_label,
                    mode == ExecutionMode::Cloud,
                    ACCENT_CYAN,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.teleport_active_thread();
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button(
                    "side-chat-btn",
                    if self.state.side_chat_open {
                        "Side Chat: ON"
                    } else {
                        "Side Chat"
                    },
                    self.state.side_chat_open,
                    ACCENT_CYAN,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.toggle_side_chat();
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button(
                    "streamer-btn",
                    if self.state.streamer_mode {
                        "Streamer: ON"
                    } else {
                        "Streamer: OFF"
                    },
                    self.state.streamer_mode,
                    ACCENT_ROSE,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.toggle_streamer_mode();
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button(
                    "access-btn",
                    format!("Access: {}", self.state.computer_access.label()),
                    false,
                    ACCENT_AMBER,
                )
                .border_color(rgb(ACCENT_AMBER))
                .text_color(rgb(ACCENT_AMBER))
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.cycle_computer_access();
                    cx.notify();
                })),
            )
            .child(
                Self::pill_button("export-thread-btn", "Export Markdown", false, ACCENT_CYAN)
                    .border_color(rgb(ACCENT_CYAN))
                    .text_color(rgb(ACCENT_CYAN))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.state.export_active_thread_markdown();
                        cx.notify();
                    })),
            );

        div()
            .w_full()
            .h(px(80.0))
            .px(px(14.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .justify_between()
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .flex_shrink_0()
            .child(top_info)
            .child(controls)
    }

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> Div {
        let mut tabs = div().flex().flex_row().items_center().gap(px(6.0));
        for tab in WorkspaceTab::ALL {
            let active = self.state.active_tab == tab;
            tabs = tabs.child(
                div()
                    .id(tab.element_id())
                    .h(px(28.0))
                    .px(px(12.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(if active { ACCENT_LIME } else { BG_CARD }))
                    .border_1()
                    .border_color(rgb(if active { ACCENT_LIME } else { BORDER_SUBTLE }))
                    .rounded_md()
                    .text_color(rgb(if active { BG_OBSIDIAN } else { TEXT_MUTED }))
                    .text_size(px(12.0))
                    .flex_shrink_0()
                    .on_click(cx.listener(move |view, _, window, cx| {
                        view.state.set_tab(tab);
                        view.focus.focus(window);
                        cx.notify();
                    }))
                    .child(tab.label()),
            );
        }

        let is_live = self.state.connection.is_live();
        let conn_color = if is_live { ACCENT_LIME } else { ACCENT_AMBER };
        let conn_badge = div()
            .id("connection-badge")
            .h(px(26.0))
            .px(px(9.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(rgb(if is_live { BG_OBSIDIAN } else { BG_ALERT_AMBER }))
            .border_1()
            .border_color(rgb(conn_color))
            .rounded_md()
            .text_color(rgb(conn_color))
            .text_size(px(11.0))
            .flex_shrink_0()
            .child(self.state.connection.badge_label());

        let sync_btn = Self::pill_button("sync-btn", "Refresh", false, ACCENT_LIME)
            .border_color(rgb(conn_color))
            .text_color(rgb(TEXT_PRIMARY))
            .on_click(cx.listener(|view, _, _, cx| {
                view.state.sync_all();
                cx.notify();
            }));

        div()
            .w_full()
            .h(px(40.0))
            .px(px(14.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .flex_shrink_0()
            .child(tabs)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .child(conn_badge)
                    .child(sync_btn),
            )
    }

    fn render_guard_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let banner = self.state.guard_banner.as_ref()?;
        let cmd_text = self.state.redact(&banner.command);
        let reason_text = self.state.redact(&banner.reason);

        match banner.verdict {
            GuardVerdict::Block => Some(
                div()
                    .id("guard-banner")
                    .w_full()
                    .h(px(46.0))
                    .px(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .bg(rgb(BG_ALERT_RED))
                    .border_1()
                    .border_color(rgb(ACCENT_ROSE))
                    .rounded_md()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .flex_1()
                            .overflow_hidden()
                            .child(Self::badge("BLOCKED", ACCENT_ROSE, BG_OBSIDIAN))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .text_size(px(12.0))
                                    .child(format!(
                                        "Command Guard blocked `{cmd_text}` — {reason_text}"
                                    )),
                            ),
                    )
                    .child(
                        Self::pill_button("guard-dismiss", "Dismiss", false, ACCENT_ROSE)
                            .border_color(rgb(ACCENT_ROSE))
                            .text_color(rgb(ACCENT_ROSE))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.dismiss_guard_banner();
                                cx.notify();
                            })),
                    ),
            ),
            GuardVerdict::Ask => Some(
                div()
                    .id("guard-banner")
                    .w_full()
                    .h(px(48.0))
                    .px(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .bg(rgb(BG_ALERT_AMBER))
                    .border_1()
                    .border_color(rgb(ACCENT_AMBER))
                    .rounded_md()
                    .flex_shrink_0()
                    .child({
                        let mut left = div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .flex_1()
                            .overflow_hidden()
                            .child(Self::badge("APPROVAL REQUIRED", ACCENT_AMBER, BG_OBSIDIAN));
                        if let Some(ref approval_id) = banner.approval_id {
                            left = left.child(Self::badge(
                                format!("ID: {approval_id}"),
                                ACCENT_CYAN,
                                BG_OBSIDIAN,
                            ));
                        }
                        left.child(
                            div()
                                .text_color(rgb(TEXT_PRIMARY))
                                .text_size(px(12.0))
                                .child(format!(
                                    "Approve `{cmd_text}`? — {reason_text}"
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(
                                Self::pill_button(
                                    "guard-approve",
                                    "Approve & Run",
                                    true,
                                    ACCENT_LIME,
                                )
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.state.approve_guard_command();
                                    cx.notify();
                                })),
                            )
                            .child(
                                Self::pill_button("guard-deny", "Deny", true, ACCENT_ROSE)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.state.deny_guard_command();
                                        cx.notify();
                                    })),
                            ),
                    ),
            ),
            GuardVerdict::Allow => None,
        }
    }

    fn render_checkpoint_fork_bar(&self, cx: &mut Context<Self>) -> Div {
        let count = self.state.checkpoints.len();
        let latest = self.state.checkpoints.last();
        let latest_text = latest
            .map(|c| format!("{} · {}", c.id, self.state.redact(&c.label)))
            .unwrap_or_else(|| "No checkpoints saved yet".to_string());
        let latest_kind = latest
            .map(|c| c.kind.to_ascii_uppercase())
            .unwrap_or_else(|| "NONE".to_string());

        div()
            .id("checkpoint-fork-bar")
            .w_full()
            .h(px(36.0))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_1()
                    .overflow_hidden()
                    .child(Self::badge(
                        format!("CHECKPOINTS ({count})"),
                        ACCENT_LIME,
                        BG_OBSIDIAN,
                    ))
                    .child(Self::badge(latest_kind, ACCENT_CYAN, BG_OBSIDIAN))
                    .child(
                        div()
                            .text_color(rgb(TEXT_MUTED))
                            .text_size(px(11.0))
                            .overflow_hidden()
                            .child(latest_text),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        Self::pill_button("checkpoint-save-btn", "Checkpoint", true, ACCENT_LIME)
                            .h(px(24.0))
                            .px(px(9.0))
                            .text_size(px(11.0))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.save_active_thread_checkpoint();
                                cx.notify();
                            })),
                    )
                    .child(
                        Self::pill_button("checkpoint-restore-btn", "Restore", false, ACCENT_AMBER)
                            .h(px(24.0))
                            .px(px(9.0))
                            .text_size(px(11.0))
                            .border_color(rgb(ACCENT_AMBER))
                            .text_color(rgb(ACCENT_AMBER))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.restore_latest_checkpoint();
                                cx.notify();
                            })),
                    )
                    .child(
                        Self::pill_button("thread-fork-btn", "Fork", false, ACCENT_CYAN)
                            .h(px(24.0))
                            .px(px(9.0))
                            .text_size(px(11.0))
                            .border_color(rgb(ACCENT_CYAN))
                            .text_color(rgb(ACCENT_CYAN))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.fork_active_thread();
                                cx.notify();
                            })),
                    ),
            )
    }

    fn render_chat_tab(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let thread = self.state.active_thread();
        let total_msgs = thread.messages.len();
        let max_msgs = if self.state.guard_banner.is_some() { 3 } else { 4 };
        let start = total_msgs.saturating_sub(max_msgs);

        let mut msg_list = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(8.0))
            .overflow_hidden();

        for msg in &thread.messages[start..] {
            let author_color = match msg.role.as_str() {
                "user" => ACCENT_LIME,
                "system" => ACCENT_AMBER,
                _ => ACCENT_CYAN,
            };
            let body = self.state.redact(&msg.body);

            let mut card = div()
                .w_full()
                .p(px(10.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .bg(rgb(BG_CARD))
                .border_1()
                .border_color(rgb(BORDER_SUBTLE))
                .rounded_md()
                .flex_shrink_0()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_color(rgb(author_color))
                                .text_size(px(12.0))
                                .child(msg.author.clone()),
                        )
                        .child(
                            div()
                                .text_color(rgb(TEXT_DIM))
                                .text_size(px(10.0))
                                .child(msg.timestamp.clone()),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .text_color(rgb(TEXT_PRIMARY))
                        .text_size(px(12.0))
                        .child(body),
                );

            if let Some(tool) = &msg.tool_card {
                let summary = self.state.redact(&tool.summary);
                card = card.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(6.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .bg(rgb(BG_ELEVATED))
                        .border_1()
                        .border_color(rgb(ACCENT_CYAN))
                        .rounded(px(4.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .overflow_hidden()
                                .child(Self::badge(tool.status.clone(), ACCENT_LIME, BG_OBSIDIAN))
                                .child(
                                    div()
                                        .text_color(rgb(ACCENT_CYAN))
                                        .text_size(px(11.0))
                                        .child(tool.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(TEXT_MUTED))
                                        .text_size(px(11.0))
                                        .child(summary),
                                ),
                        )
                        .child(
                            div()
                                .text_color(rgb(TEXT_DIM))
                                .text_size(px(10.0))
                                .flex_shrink_0()
                                .child(format!("{}ms", tool.duration_ms)),
                        ),
                );
            }

            msg_list = msg_list.child(card);
        }

        let composer_focused = self.composer_focus.is_focused(window);
        let draft_visible = self.state.redact(&self.state.prompt_draft);
        let composer_text = if draft_visible.is_empty() && !composer_focused {
            format!(
                "Type prompt for {} ({} mode · {} msgs) or press Enter...",
                thread.harness.label(),
                thread.mode.label(),
                total_msgs
            )
        } else if composer_focused {
            format!("{draft_visible}▌")
        } else {
            draft_visible.clone()
        };
        let composer_text_color = if draft_visible.is_empty() && !composer_focused {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        };

        let composer = div()
            .w_full()
            .h(px(48.0))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(if composer_focused {
                ACCENT_LIME
            } else {
                BORDER_SUBTLE
            }))
            .rounded_md()
            .flex_shrink_0()
            .child(
                div()
                    .id("composer-input")
                    .flex_1()
                    .h(px(32.0))
                    .px(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .bg(rgb(BG_OBSIDIAN))
                    .border_1()
                    .border_color(rgb(if composer_focused {
                        ACCENT_LIME
                    } else {
                        BORDER_SUBTLE
                    }))
                    .rounded(px(4.0))
                    .text_color(rgb(composer_text_color))
                    .text_size(px(12.0))
                    .overflow_hidden()
                    .track_focus(&self.composer_focus)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.composer_focus.focus(window);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.handle_composer_key_down(event, window, cx);
                    }))
                    .child(composer_text),
            )
            .child(
                div()
                    .id("send-prompt")
                    .h(px(32.0))
                    .px(px(14.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(ACCENT_LIME))
                    .border_1()
                    .border_color(rgb(ACCENT_LIME))
                    .rounded_md()
                    .text_color(rgb(BG_OBSIDIAN))
                    .text_size(px(12.0))
                    .flex_shrink_0()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.state.submit_prompt();
                        cx.notify();
                    }))
                    .child("Send Prompt"),
            );

        let main_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .h_full()
            .gap(px(8.0))
            .overflow_hidden()
            .child(self.render_checkpoint_fork_bar(cx))
            .child(msg_list)
            .child(composer);

        let mut layout = div()
            .w_full()
            .h_full()
            .flex()
            .flex_row()
            .gap(px(12.0))
            .overflow_hidden()
            .child(main_col);

        if self.state.side_chat_open {
            let mut side_msgs = div()
                .w_full()
                .flex()
                .flex_col()
                .flex_1()
                .gap(px(8.0))
                .overflow_hidden();

            for entry in thread.side_chat.iter().rev().take(5).rev() {
                let author_color = if entry.author == "You" {
                    ACCENT_LIME
                } else {
                    ACCENT_CYAN
                };
                side_msgs = side_msgs.child(
                    div()
                        .w_full()
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .bg(rgb(BG_CARD))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .rounded(px(4.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .text_color(rgb(author_color))
                                .text_size(px(11.0))
                                .child(entry.author.clone()),
                        )
                        .child(
                            div()
                                .text_color(rgb(TEXT_PRIMARY))
                                .text_size(px(11.0))
                                .child(self.state.redact(&entry.body)),
                        ),
                );
            }

            let side_focused = self.side_chat_focus.is_focused(window);
            let side_draft = self.state.redact(&self.state.side_chat_draft);
            let side_display = if side_draft.is_empty() && !side_focused {
                "Ask sidekick... (Enter to send)".to_string()
            } else if side_focused {
                format!("{side_draft}▌")
            } else {
                side_draft.clone()
            };
            let side_text_color = if side_draft.is_empty() && !side_focused {
                TEXT_MUTED
            } else {
                TEXT_PRIMARY
            };

            let side_input_bar = div()
                .id("side-chat-input")
                .w_full()
                .h(px(32.0))
                .px(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .bg(rgb(BG_OBSIDIAN))
                .border_1()
                .border_color(rgb(if side_focused {
                    ACCENT_LIME
                } else {
                    BORDER_SUBTLE
                }))
                .rounded(px(4.0))
                .text_color(rgb(side_text_color))
                .text_size(px(11.0))
                .flex_shrink_0()
                .overflow_hidden()
                .track_focus(&self.side_chat_focus)
                .on_click(cx.listener(|view, _, window, cx| {
                    view.side_chat_focus.focus(window);
                    cx.notify();
                }))
                .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                    view.handle_side_chat_key_down(event, window, cx);
                }))
                .child(side_display);

            layout = layout.child(
                div()
                    .id("side-chat-panel")
                    .w(px(300.0))
                    .h_full()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .bg(rgb(BG_PANEL))
                    .border_1()
                    .border_color(rgb(ACCENT_CYAN))
                    .rounded_md()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_CYAN))
                                    .text_size(px(12.0))
                                    .child("SIDE CHAT"),
                            )
                            .child(
                                Self::pill_button("side-chat-send", "+ Note", false, ACCENT_CYAN)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.state.send_side_chat_note();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(side_msgs)
                    .child(side_input_bar),
            );
        }

        layout
    }

    fn render_terminal_tab(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let thread = self.state.active_thread();
        let target = thread
            .sandbox_id
            .as_deref()
            .unwrap_or("local-shell (zsh)");

        let mut console = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_1()
            .p(px(12.0))
            .gap(px(6.0))
            .bg(rgb(BG_OBSIDIAN))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .overflow_hidden();

        for line in thread.terminal_logs.iter().rev().take(14).rev() {
            let color = if line.starts_with('$') {
                ACCENT_LIME
            } else if line.starts_with("# DENIED")
                || line.starts_with("# BLOCKED")
                || line.starts_with("stderr:")
                || line.starts_with("[exit ")
            {
                ACCENT_ROSE
            } else {
                TEXT_PRIMARY
            };
            console = console.child(
                div()
                    .w_full()
                    .text_color(rgb(color))
                    .text_size(px(12.0))
                    .child(self.state.redact(line)),
            );
        }

        let term_focused = self.terminal_focus.is_focused(window);
        let term_draft = self.state.redact(&self.state.terminal_draft);
        let term_display = if term_draft.is_empty() && !term_focused {
            "Type shell command (e.g. uname -a, git push --force, rm -rf ~) and press Enter..."
                .to_string()
        } else if term_focused {
            format!("{term_draft}▌")
        } else {
            term_draft.clone()
        };
        let term_text_color = if term_draft.is_empty() && !term_focused {
            TEXT_MUTED
        } else {
            ACCENT_LIME
        };

        let command_input_bar = div()
            .w_full()
            .h(px(46.0))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(if term_focused {
                ACCENT_LIME
            } else {
                BORDER_SUBTLE
            }))
            .rounded_md()
            .flex_shrink_0()
            .child(
                div()
                    .text_color(rgb(ACCENT_LIME))
                    .text_size(px(13.0))
                    .flex_shrink_0()
                    .child("$"),
            )
            .child(
                div()
                    .id("terminal-input")
                    .flex_1()
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .bg(rgb(BG_OBSIDIAN))
                    .border_1()
                    .border_color(rgb(if term_focused {
                        ACCENT_LIME
                    } else {
                        BORDER_SUBTLE
                    }))
                    .rounded(px(4.0))
                    .text_color(rgb(term_text_color))
                    .text_size(px(12.0))
                    .overflow_hidden()
                    .track_focus(&self.terminal_focus)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.terminal_focus.focus(window);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.handle_terminal_key_down(event, window, cx);
                    }))
                    .child(term_display),
            )
            .child(
                div()
                    .id("run-cmd")
                    .h(px(30.0))
                    .px(px(14.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(ACCENT_LIME))
                    .border_1()
                    .border_color(rgb(ACCENT_LIME))
                    .rounded_md()
                    .text_color(rgb(BG_OBSIDIAN))
                    .text_size(px(12.0))
                    .flex_shrink_0()
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.state.submit_terminal_cmd();
                        cx.notify();
                    }))
                    .child("Run Command"),
            );

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .h(px(42.0))
                    .px(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded_md()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(Self::badge("PTY LIVE", ACCENT_LIME, BG_OBSIDIAN))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .text_size(px(12.0))
                                    .child(format!("Target: {target}")),
                            ),
                    )
                    .child(Self::badge(
                        format!("Command Guard: {}", self.state.computer_access.label()),
                        ACCENT_AMBER,
                        BG_OBSIDIAN,
                    )),
            )
            .child(console)
            .child(command_input_bar)
    }

    fn render_diffs_tab(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let thread = self.state.active_thread();
        let total_add: u32 = thread.diffs.iter().map(|d| d.additions).sum();
        let total_del: u32 = thread.diffs.iter().map(|d| d.deletions).sum();
        let staged_count = thread.diffs.iter().filter(|d| d.staged).count();
        let selected_idx = self
            .state
            .selected_diff_idx
            .min(thread.diffs.len().saturating_sub(1));

        let mut file_list = div()
            .w(px(330.0))
            .h_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .flex_shrink_0()
            .overflow_hidden();

        for (idx, diff) in thread.diffs.iter().enumerate().take(8) {
            let is_sel = idx == selected_idx;
            let staged_mark = if diff.staged { "[x]" } else { "[ ]" };
            let staged_color = if diff.staged { ACCENT_LIME } else { TEXT_DIM };
            let path_color = if diff.staged {
                TEXT_PRIMARY
            } else {
                TEXT_MUTED
            };
            file_list = file_list.child(
                div()
                    .id(format!("diff-file-{idx}"))
                    .w_full()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .bg(rgb(if is_sel { BG_ELEVATED } else { BG_CARD }))
                    .border_1()
                    .border_color(rgb(if is_sel {
                        ACCENT_LIME
                    } else if diff.staged {
                        BORDER_SUBTLE
                    } else {
                        BG_ELEVATED
                    }))
                    .rounded_md()
                    .flex_shrink_0()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.toggle_diff_file_staged(idx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .text_color(rgb(staged_color))
                                            .text_size(px(11.0))
                                            .flex_shrink_0()
                                            .child(staged_mark),
                                    )
                                    .child(Self::badge(
                                        diff.status.clone(),
                                        ACCENT_CYAN,
                                        BG_OBSIDIAN,
                                    ))
                                    .child(
                                        div()
                                            .text_color(rgb(path_color))
                                            .text_size(px(12.0))
                                            .overflow_hidden()
                                            .child(diff.path.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap(px(6.0))
                                    .flex_shrink_0()
                                    .child(
                                        div()
                                            .text_color(rgb(ACCENT_LIME))
                                            .text_size(px(11.0))
                                            .child(format!("+{}", diff.additions)),
                                    )
                                    .child(
                                        div()
                                            .text_color(rgb(ACCENT_ROSE))
                                            .text_size(px(11.0))
                                            .child(format!("-{}", diff.deletions)),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_color(rgb(TEXT_MUTED))
                            .text_size(px(11.0))
                            .overflow_hidden()
                            .child(self.state.redact(&diff.summary)),
                    ),
            );
        }

        let mut unified_panel = div()
            .id("diff-unified-view")
            .flex_1()
            .h_full()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(4.0))
            .bg(rgb(BG_OBSIDIAN))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .overflow_hidden();

        if let Some(active_diff) = thread.diffs.get(selected_idx) {
            unified_panel = unified_panel.child(
                div()
                    .w_full()
                    .py(px(4.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(rgb(ACCENT_CYAN))
                            .text_size(px(12.0))
                            .child(format!("UNIFIED DIFF // {}", active_diff.path)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_LIME))
                                    .text_size(px(11.0))
                                    .child(format!("+{}", active_diff.additions)),
                            )
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_ROSE))
                                    .text_size(px(11.0))
                                    .child(format!("-{}", active_diff.deletions)),
                            ),
                    ),
            );

            let synthesized: Vec<String>;
            let diff_lines: &[String] = if !active_diff.lines.is_empty() {
                &active_diff.lines
            } else {
                synthesized = vec![
                    format!(
                        "@@ -1,{} +1,{} @@ {}",
                        active_diff.deletions.max(1),
                        active_diff.additions.max(1),
                        active_diff.path
                    ),
                    format!(" // {}", active_diff.summary),
                    format!("+ // +{} lines added in {}", active_diff.additions, active_diff.path),
                    format!("- // -{} lines removed in {}", active_diff.deletions, active_diff.path),
                ];
                &synthesized
            };

            for raw_line in diff_lines.iter().take(20) {
                let (fg, bg) = if raw_line.starts_with("@@") {
                    (ACCENT_CYAN, BG_DIFF_HUNK)
                } else if raw_line.starts_with('+') && !raw_line.starts_with("+++") {
                    (ACCENT_LIME, BG_DIFF_ADD)
                } else if raw_line.starts_with('-') && !raw_line.starts_with("---") {
                    (ACCENT_ROSE, BG_DIFF_DEL)
                } else {
                    (TEXT_MUTED, BG_OBSIDIAN)
                };
                unified_panel = unified_panel.child(
                    div()
                        .w_full()
                        .px(px(8.0))
                        .py(px(2.0))
                        .bg(rgb(bg))
                        .rounded(px(3.0))
                        .text_color(rgb(fg))
                        .text_size(px(11.0))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(self.state.redact(raw_line)),
                );
            }
        } else {
            unified_panel = unified_panel.child(
                div()
                    .text_color(rgb(TEXT_DIM))
                    .text_size(px(12.0))
                    .child("Working tree clean — no pending diffs."),
            );
        }

        let commit_badge = thread
            .last_commit
            .as_deref()
            .map(|sha| format!("HEAD: {sha}"))
            .unwrap_or_else(|| "Uncommitted".into());

        let commit_focused = self.commit_msg_focus.is_focused(window);
        let commit_draft = self.state.redact(&self.state.commit_message_draft);
        let commit_display = if commit_draft.is_empty() && !commit_focused {
            format!(
                "Type custom commit message for {} and press Enter or click Sign & Commit...",
                thread.branch
            )
        } else if commit_focused {
            format!("{commit_draft}▌")
        } else {
            commit_draft.clone()
        };
        let commit_text_color = if commit_draft.is_empty() && !commit_focused {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        };

        let commit_input_bar = div()
            .w_full()
            .h(px(44.0))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(if commit_focused {
                ACCENT_LIME
            } else {
                BORDER_SUBTLE
            }))
            .rounded_md()
            .flex_shrink_0()
            .child(Self::badge("COMMIT MSG", ACCENT_CYAN, BG_OBSIDIAN))
            .child(
                div()
                    .id("commit-msg-input")
                    .flex_1()
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .bg(rgb(BG_OBSIDIAN))
                    .border_1()
                    .border_color(rgb(if commit_focused {
                        ACCENT_LIME
                    } else {
                        BORDER_SUBTLE
                    }))
                    .rounded(px(4.0))
                    .text_color(rgb(commit_text_color))
                    .text_size(px(12.0))
                    .overflow_hidden()
                    .track_focus(&self.commit_msg_focus)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.commit_msg_focus.focus(window);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.handle_commit_msg_key_down(event, window, cx);
                    }))
                    .child(commit_display),
            );

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .h(px(46.0))
                    .px(px(12.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded_md()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .text_size(px(13.0))
                                    .child(format!("Branch: {}", thread.branch)),
                            )
                            .child(
                                div()
                                    .text_color(rgb(TEXT_MUTED))
                                    .text_size(px(12.0))
                                    .child(format!(
                                        "{staged_count}/{} staged · +{total_add} / -{total_del}",
                                        thread.diffs.len()
                                    )),
                            )
                            .child(Self::badge(commit_badge, ACCENT_CYAN, BG_OBSIDIAN)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(Self::badge(
                                if thread.ssh_signed {
                                    "Server-Side SSH Signed"
                                } else {
                                    "Unsigned Draft"
                                },
                                ACCENT_LIME,
                                BG_OBSIDIAN,
                            ))
                            .child(
                                Self::pill_button("diff-commit", "Sign & Commit", true, ACCENT_LIME)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.state.commit_active_thread_diffs();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(self.render_checkpoint_fork_bar(cx))
            .child(commit_input_bar)
            .when_some(self.state.last_export_preview.clone(), |el, preview| {
                let first_line = preview
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("# Thread Export")
                    .trim()
                    .to_string();
                let line_count = preview.lines().count();
                el.child(
                    div()
                        .id("export-preview-bar")
                        .w_full()
                        .h(px(30.0))
                        .px(px(10.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .bg(rgb(BG_OBSIDIAN))
                        .border_1()
                        .border_color(rgb(ACCENT_CYAN))
                        .rounded(px(4.0))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .overflow_hidden()
                                .child(Self::badge("MARKDOWN EXPORT", ACCENT_CYAN, BG_CARD))
                                .child(
                                    div()
                                        .text_color(rgb(ACCENT_LIME))
                                        .text_size(px(11.0))
                                        .overflow_hidden()
                                        .child(self.state.redact(&first_line)),
                                ),
                        )
                        .child(
                            div()
                                .text_color(rgb(TEXT_DIM))
                                .text_size(px(10.0))
                                .flex_shrink_0()
                                .child(format!("{line_count} lines · {} B", preview.len())),
                        ),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .flex()
                    .flex_row()
                    .gap(px(10.0))
                    .overflow_hidden()
                    .child(file_list)
                    .child(unified_panel),
            )
    }

    fn render_computer_tab(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let vm = self.state.selected_sandbox();
        let owner = if self.state.computer_take_control {
            "HUMAN OPERATOR"
        } else {
            "AGENT HARNESS"
        };
        let control_btn_label = if self.state.computer_take_control {
            "Hand Back"
        } else {
            "Take Control"
        };
        let control_color = if self.state.computer_take_control {
            ACCENT_ROSE
        } else {
            ACCENT_LIME
        };
        let stream_status = if self.state.computer_desktop_running {
            "STREAM LIVE"
        } else {
            "STANDBY"
        };

        let url_focused = self.browser_url_focus.is_focused(window);
        let url_draft = self.state.redact(&self.state.browser_url_draft);
        let url_display = if url_draft.is_empty() && !url_focused {
            "Enter URL (e.g. https://example.com) and press Enter...".to_string()
        } else if url_focused {
            format!("{url_draft}▌")
        } else {
            url_draft.clone()
        };
        let url_text_color = if url_draft.is_empty() && !url_focused {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        };

        let mut op_selector_row = div()
            .w_full()
            .h(px(24.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .flex_shrink_0();

        let mut op_pills = div().flex().flex_row().items_center().gap(px(4.0));
        for op in BrowserOp::ALL {
            let active = self.state.browser_op == op;
            op_pills = op_pills.child(
                div()
                    .id(op.element_id())
                    .h(px(22.0))
                    .px(px(8.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgb(if active { ACCENT_CYAN } else { BG_OBSIDIAN }))
                    .border_1()
                    .border_color(rgb(if active { ACCENT_CYAN } else { BORDER_SUBTLE }))
                    .rounded(px(4.0))
                    .text_color(rgb(if active { BG_OBSIDIAN } else { TEXT_MUTED }))
                    .text_size(px(10.0))
                    .flex_shrink_0()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.set_browser_op(op);
                        cx.notify();
                    }))
                    .child(op.label()),
            );
        }
        op_selector_row = op_selector_row.child(op_pills).child(
            div()
                .text_color(rgb(TEXT_DIM))
                .text_size(px(10.0))
                .flex_shrink_0()
                .child(self.state.browser_engine_label.clone()),
        );

        let mut output_panel = div()
            .id("browser-output-panel")
            .w_full()
            .flex_1()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(3.0))
            .bg(rgb(BG_OBSIDIAN))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .overflow_hidden();

        for line in self.state.browser_output.iter().take(10) {
            let color = if line.starts_with('#') || line.starts_with("LIVE ") {
                ACCENT_LIME
            } else if line.starts_with("PNG ") || line.starts_with("Engine:") || line.starts_with("• ")
            {
                ACCENT_CYAN
            } else {
                TEXT_PRIMARY
            };
            output_panel = output_panel.child(
                div()
                    .w_full()
                    .text_color(rgb(color))
                    .text_size(px(11.0))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(self.state.redact(line)),
            );
        }

        let mut blood_browser_card = div()
            .id("blood-browser-card")
            .w_full()
            .h(px(352.0))
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(if url_focused {
                ACCENT_LIME
            } else {
                ACCENT_CYAN
            }))
            .rounded_md()
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .h(px(28.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_LIME))
                                    .text_size(px(12.0))
                                    .child("BLOOD BROWSER (Headless · Zero Chromium)"),
                            )
                            .child(Self::badge("26 MB ENGINE", ACCENT_CYAN, BG_OBSIDIAN)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(Self::badge(
                                format!(
                                    "Blood Browser · 26 MB · {} ms",
                                    self.state.browser_last_latency_ms
                                ),
                                ACCENT_LIME,
                                BG_OBSIDIAN,
                            ))
                            .child(
                                Self::pill_button(
                                    "browser-daemon-toggle",
                                    if self.state.browser_daemon_running {
                                        "Stop Blood Browser"
                                    } else {
                                        "Start Blood Browser"
                                    },
                                    self.state.browser_daemon_running,
                                    if self.state.browser_daemon_running {
                                        ACCENT_ROSE
                                    } else {
                                        ACCENT_LIME
                                    },
                                )
                                .h(px(26.0))
                                .border_color(rgb(if self.state.browser_daemon_running {
                                    ACCENT_ROSE
                                } else {
                                    ACCENT_LIME
                                }))
                                .text_color(rgb(if self.state.browser_daemon_running {
                                    BG_OBSIDIAN
                                } else {
                                    ACCENT_LIME
                                }))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.state.toggle_blood_browser_daemon();
                                    cx.notify();
                                })),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(34.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("browser-url-input")
                            .flex_1()
                            .h(px(30.0))
                            .px(px(10.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .bg(rgb(BG_OBSIDIAN))
                            .border_1()
                            .border_color(rgb(if url_focused {
                                ACCENT_LIME
                            } else {
                                BORDER_SUBTLE
                            }))
                            .rounded(px(4.0))
                            .text_color(rgb(url_text_color))
                            .text_size(px(12.0))
                            .overflow_hidden()
                            .track_focus(&self.browser_url_focus)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.browser_url_focus.focus(window);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                                view.handle_browser_url_key_down(event, window, cx);
                            }))
                            .child(url_display),
                    )
                    .child(
                        Self::pill_button(
                            "browser-op-cycle",
                            format!("Op: {}", self.state.browser_op.label()),
                            false,
                            ACCENT_CYAN,
                        )
                        .border_color(rgb(ACCENT_CYAN))
                        .text_color(rgb(ACCENT_CYAN))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.state.cycle_browser_op();
                            cx.notify();
                        })),
                    )
                    .child(
                        Self::pill_button("browser-go", "Run Blood Browser", true, ACCENT_LIME)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.run_blood_browser();
                                cx.notify();
                            })),
                    )
                    .child(
                        Self::pill_button("browser-cdp-token", "Mint CDP Token", false, ACCENT_AMBER)
                            .border_color(rgb(ACCENT_AMBER))
                            .text_color(rgb(ACCENT_AMBER))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.mint_browser_cdp_token();
                                cx.notify();
                            })),
                    ),
            )
            .child(op_selector_row)
            .child(output_panel);

        if let Some(ref cdp_url) = self.state.browser_cdp_command {
            blood_browser_card = blood_browser_card.child(
                div()
                    .id("browser-cdp-output")
                    .w_full()
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .bg(rgb(BG_OBSIDIAN))
                    .border_1()
                    .border_color(rgb(ACCENT_AMBER))
                    .rounded(px(4.0))
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(Self::badge("CDP CONNECT", ACCENT_AMBER, BG_CARD))
                    .child(
                        div()
                            .text_color(rgb(ACCENT_LIME))
                            .text_size(px(11.0))
                            .overflow_hidden()
                            .child(self.state.redact(cdp_url)),
                    ),
            );
        }

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .h(px(46.0))
                    .px(px(14.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded_md()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .overflow_hidden()
                            .child(Self::badge(vm.template.label(), ACCENT_CYAN, BG_OBSIDIAN))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .text_size(px(13.0))
                                    .child(format!("{} · {}", vm.name, vm.id)),
                            )
                            .child(Self::badge(
                                format!("Policy: {}", self.state.computer_access.label()),
                                ACCENT_AMBER,
                                BG_OBSIDIAN,
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child(
                                Self::pill_button(
                                    "computer-start",
                                    "Start Desktop",
                                    self.state.computer_desktop_running,
                                    ACCENT_CYAN,
                                )
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.state.start_computer_desktop();
                                    cx.notify();
                                })),
                            )
                            .child(
                                Self::pill_button(
                                    "computer-screenshot",
                                    format!("Screenshot ({})", self.state.computer_screenshot_count),
                                    false,
                                    ACCENT_CYAN,
                                )
                                .border_color(rgb(ACCENT_CYAN))
                                .text_color(rgb(ACCENT_CYAN))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.state.capture_computer_screenshot();
                                    cx.notify();
                                })),
                            )
                            .child(
                                Self::pill_button("computer-click", "Click", false, ACCENT_LIME)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.state.click_computer_desktop(720, 450);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("take-control")
                                    .h(px(28.0))
                                    .px(px(12.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .bg(rgb(control_color))
                                    .border_1()
                                    .border_color(rgb(control_color))
                                    .rounded_md()
                                    .text_color(rgb(BG_OBSIDIAN))
                                    .text_size(px(12.0))
                                    .flex_shrink_0()
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.state.toggle_take_control();
                                        cx.notify();
                                    }))
                                    .child(control_btn_label),
                            ),
                    ),
            )
            .child(blood_browser_card)
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(8.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(if self.state.computer_take_control {
                        ACCENT_ROSE
                    } else {
                        BORDER_SUBTLE
                    }))
                    .rounded_md()
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_color(rgb(ACCENT_CYAN))
                                            .text_sm()
                                            .child(format!(
                                                "SANDBOX VIEWPORT // {} ({})",
                                                vm.template.label(),
                                                vm.id
                                            )),
                                    )
                                    .child(Self::badge(
                                        stream_status,
                                        if self.state.computer_desktop_running {
                                            ACCENT_LIME
                                        } else {
                                            TEXT_MUTED
                                        },
                                        BG_OBSIDIAN,
                                    )),
                            )
                            .child(Self::badge(owner, control_color, BG_OBSIDIAN)),
                    )
                    .child(
                        div()
                            .id("computer-canvas")
                            .w_full()
                            .flex_1()
                            .p(px(12.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(6.0))
                            .bg(rgb(BG_OBSIDIAN))
                            .border_1()
                            .border_color(rgb(BORDER_SUBTLE))
                            .rounded_md()
                            .overflow_hidden()
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.click_computer_desktop(720, 450);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .text_sm()
                                    .child(format!(
                                        "Live Desktop / Blood Browser / Android Stream · {}",
                                        vm.name
                                    )),
                            )
                            .child(
                                div()
                                    .text_color(rgb(TEXT_MUTED))
                                    .text_size(px(11.0))
                                    .child(format!(
                                        "1440x900 @ 60fps · {} vCPU · {} MB RAM · Active Controller: {owner}",
                                        vm.vcpu, vm.ram_mb
                                    )),
                            )
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_CYAN))
                                    .text_size(px(11.0))
                                    .child(format!("Preview Tunnel: {}", vm.preview_url)),
                            )
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_LIME))
                                    .text_size(px(11.0))
                                    .child(self.state.redact(&self.state.computer_last_event)),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_color(rgb(TEXT_DIM))
                                    .text_size(px(11.0))
                                    .child(
                                        "Zero-trust display stream · outbound credentials stripped before frame encode",
                                    ),
                            )
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_LIME))
                                    .text_size(px(11.0))
                                    .child("RTT 12ms"),
                            ),
                    ),
            )
    }

    fn render_cluster_metrics_strip(&self) -> Div {
        let m = &self.state.cluster_metrics;
        let service_pill = |name: &str, up: bool, requests: u64| {
            let color = if up { ACCENT_LIME } else { ACCENT_ROSE };
            let status = if up { "UP" } else { "DOWN" };
            div()
                .h(px(22.0))
                .px(px(8.0))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .bg(rgb(BG_OBSIDIAN))
                .border_1()
                .border_color(rgb(color))
                .rounded(px(4.0))
                .flex_shrink_0()
                .child(
                    div()
                        .text_color(rgb(color))
                        .text_size(px(10.0))
                        .child(format!("{name}: {status}")),
                )
                .child(
                    div()
                        .text_color(rgb(TEXT_MUTED))
                        .text_size(px(10.0))
                        .child(format!("{requests} req")),
                )
        };

        div()
            .id("cluster-metrics-strip")
            .w_full()
            .h(px(34.0))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(Self::badge("CLUSTER METRICS", ACCENT_CYAN, BG_OBSIDIAN))
                    .child(service_pill("Node", m.node_up, m.node_requests))
                    .child(service_pill("Cloud", m.cloud_up, m.cloud_requests))
                    .child(service_pill("Runner", m.runner_up, m.runner_requests)),
            )
            .child(
                div()
                    .text_color(rgb(TEXT_DIM))
                    .text_size(px(10.0))
                    .flex_shrink_0()
                    .child("Prometheus /metrics · 3-service mesh"),
            )
    }

    fn render_cloud_templates_panel(&self, cx: &mut Context<Self>) -> Div {
        let mut cards_row = div()
            .w_full()
            .flex()
            .flex_row()
            .gap(px(8.0))
            .flex_1()
            .overflow_hidden();

        for (idx, tpl) in self.state.cloud_templates.iter().enumerate().take(3) {
            let mut title_row = div()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_color(rgb(TEXT_PRIMARY))
                        .text_size(px(11.0))
                        .overflow_hidden()
                        .child(self.state.redact(&tpl.name)),
                );
            if tpl.blood_browser {
                title_row = title_row.child(Self::badge("BLOOD BROWSER", ACCENT_LIME, BG_OBSIDIAN));
            }

            cards_row = cards_row.child(
                div()
                    .flex_1()
                    .h_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .flex()
                    .flex_col()
                    .justify_between()
                    .gap(px(4.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .child(title_row)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_MUTED))
                                    .text_size(px(10.0))
                                    .overflow_hidden()
                                    .child(format!(
                                        "{} · {} vCPU · {} MB",
                                        tpl.image, tpl.cpus, tpl.memory_mb
                                    )),
                            )
                            .child(
                                Self::pill_button(
                                    format!("template-launch-{idx}"),
                                    "Launch",
                                    true,
                                    ACCENT_LIME,
                                )
                                .h(px(22.0))
                                .px(px(9.0))
                                .text_size(px(10.0))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.state.launch_cloud_template(idx);
                                    cx.notify();
                                })),
                            ),
                    ),
            );
        }

        div()
            .id("cloud-templates-panel")
            .w_full()
            .h(px(102.0))
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(rgb(ACCENT_LIME))
                            .text_size(px(11.0))
                            .child(format!(
                                "CLOUD TEMPLATES QUICK-LAUNCH ({})",
                                self.state.cloud_templates.len()
                            )),
                    )
                    .child(Self::badge("POST /v1/sandboxes", ACCENT_CYAN, BG_OBSIDIAN)),
            )
            .child(cards_row)
    }

    fn render_fleet_tab(&self, cx: &mut Context<Self>) -> Div {
        let selected = self.state.selected_sandbox();
        let pause_label = match selected.state {
            SandboxState::Running => "Pause VM",
            SandboxState::Paused => "Resume VM",
        };

        let header = div()
            .w_full()
            .h(px(46.0))
            .px(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_color(rgb(TEXT_PRIMARY))
                            .text_size(px(13.0))
                            .child(format!(
                                "Firecracker Fleet ({}/{} running) · Selected: {}",
                                self.state.running_sandbox_count(),
                                self.state.sandboxes.len(),
                                selected.name
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        Self::pill_button("fleet-toggle-pause", pause_label, true, ACCENT_AMBER)
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.toggle_selected_sandbox_pause();
                                cx.notify();
                            })),
                    )
                    .child(
                        Self::pill_button("fleet-fork", "Fork VM", true, ACCENT_LIME).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.state.fork_selected_sandbox();
                                cx.notify();
                            }),
                        ),
                    )
                    .child(
                        Self::pill_button("fleet-snapshot", "Snapshot", false, ACCENT_CYAN)
                            .border_color(rgb(ACCENT_CYAN))
                            .text_color(rgb(ACCENT_CYAN))
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.state.snapshot_selected_sandbox();
                                cx.notify();
                            })),
                    ),
            );

        let mut list = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(8.0))
            .overflow_hidden();

        for (idx, vm) in self.state.sandboxes.iter().enumerate().take(6) {
            let is_sel = idx == self.state.selected_sandbox_idx;
            let state_color = match vm.state {
                SandboxState::Running => ACCENT_LIME,
                SandboxState::Paused => ACCENT_AMBER,
            };
            list = list.child(
                div()
                    .id(format!("fleet-vm-{idx}"))
                    .w_full()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .bg(rgb(if is_sel { BG_ELEVATED } else { BG_CARD }))
                    .border_1()
                    .border_color(rgb(if is_sel { ACCENT_LIME } else { BORDER_SUBTLE }))
                    .rounded_md()
                    .flex_shrink_0()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.select_sandbox(idx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_color(rgb(TEXT_PRIMARY))
                                            .text_size(px(13.0))
                                            .child(format!("{} ({})", vm.name, vm.id)),
                                    )
                                    .child(Self::badge(
                                        vm.template.label(),
                                        ACCENT_CYAN,
                                        BG_OBSIDIAN,
                                    ))
                                    .child(Self::badge(
                                        vm.state.label().to_ascii_uppercase(),
                                        state_color,
                                        BG_OBSIDIAN,
                                    )),
                            )
                            .child(
                                div()
                                    .text_color(rgb(TEXT_MUTED))
                                    .text_size(px(12.0))
                                    .child(format!(
                                        "{} vCPU · {} MB RAM · {} GB disk · {} snaps",
                                        vm.vcpu,
                                        vm.ram_mb,
                                        vm.disk_gb,
                                        vm.snapshots.len()
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .text_color(rgb(ACCENT_CYAN))
                            .text_size(px(11.0))
                            .child(format!("Preview URL: {}", vm.preview_url)),
                    ),
            );
        }

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .overflow_hidden()
            .child(header)
            .child(self.render_cluster_metrics_strip())
            .child(self.render_cloud_templates_panel(cx))
            .child(list)
    }

    fn render_loops_tab(&self, cx: &mut Context<Self>) -> Div {
        let selected = self.state.selected_loop();
        let header = div()
            .w_full()
            .h(px(46.0))
            .px(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .flex_shrink_0()
            .child(
                div()
                    .text_color(rgb(TEXT_PRIMARY))
                    .text_size(px(13.0))
                    .child(format!(
                        "Scheduled Automations ({}) · Selected: {}",
                        self.state.loops.len(),
                        selected.name
                    )),
            )
            .child(
                Self::pill_button("loop-run", "Run Now", true, ACCENT_LIME).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.state.trigger_selected_loop();
                        cx.notify();
                    }),
                ),
            );

        let mut list = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_1()
            .gap(px(8.0))
            .overflow_hidden();

        for (idx, item) in self.state.loops.iter().enumerate() {
            let is_sel = idx == self.state.selected_loop_idx;
            list = list.child(
                div()
                    .id(format!("loop-item-{idx}"))
                    .w_full()
                    .p(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .bg(rgb(if is_sel { BG_ELEVATED } else { BG_CARD }))
                    .border_1()
                    .border_color(rgb(if is_sel { ACCENT_LIME } else { BORDER_SUBTLE }))
                    .rounded_md()
                    .flex_shrink_0()
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.state.select_loop(idx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_color(rgb(TEXT_PRIMARY))
                                            .text_size(px(13.0))
                                            .child(item.name.clone()),
                                    )
                                    .child(Self::badge(
                                        item.cadence.clone(),
                                        ACCENT_CYAN,
                                        BG_OBSIDIAN,
                                    ))
                                    .child(Self::badge(
                                        item.harness.label(),
                                        ACCENT_LIME,
                                        BG_OBSIDIAN,
                                    )),
                            )
                            .child(
                                div()
                                    .text_color(rgb(TEXT_MUTED))
                                    .text_size(px(12.0))
                                    .child(format!("{} · {} runs", item.last_status, item.run_count)),
                            ),
                    )
                    .child(
                        div()
                            .text_color(rgb(TEXT_DIM))
                            .text_size(px(11.0))
                            .child(self.state.redact(&item.last_summary)),
                    ),
            );
        }

        let mut runs_panel = div()
            .id("automation-runs-panel")
            .w_full()
            .h(px(250.0))
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .flex_shrink_0()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(rgb(ACCENT_CYAN))
                            .text_size(px(12.0))
                            .child(format!(
                                "AUTOMATION RUN HISTORY · {} ({})",
                                selected.name,
                                self.state.automation_runs.len()
                            )),
                    )
                    .child(Self::badge(
                        format!("GET /v1/automations/{}/runs", selected.id),
                        TEXT_MUTED,
                        BG_OBSIDIAN,
                    )),
            );

        if self.state.automation_runs.is_empty() {
            runs_panel = runs_panel.child(
                div()
                    .p(px(8.0))
                    .text_color(rgb(TEXT_DIM))
                    .text_size(px(11.0))
                    .child("No execution runs recorded yet. Click Run Now to trigger."),
            );
        } else {
            for (idx, run) in self.state.automation_runs.iter().enumerate().take(6) {
                let trigger_color = if run.trigger.eq_ignore_ascii_case("manual") {
                    ACCENT_CYAN
                } else {
                    TEXT_MUTED
                };
                let is_ok = run.status.eq_ignore_ascii_case("ok")
                    || run.status.to_ascii_lowercase().contains("pass");
                let status_color = if is_ok { ACCENT_LIME } else { ACCENT_ROSE };
                let detail = match run.error.as_deref() {
                    Some(err) if !err.trim().is_empty() => {
                        format!("{} · err: {}", run.id, self.state.redact(err))
                    }
                    _ => format!("{} ({})", run.id, run.automation_id),
                };

                runs_panel = runs_panel.child(
                    div()
                        .id(format!("automation-run-{idx}"))
                        .w_full()
                        .h(px(30.0))
                        .px(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .bg(rgb(BG_CARD))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .rounded(px(4.0))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .flex_1()
                                .overflow_hidden()
                                .child(Self::badge(
                                    run.trigger.clone(),
                                    trigger_color,
                                    BG_OBSIDIAN,
                                ))
                                .child(Self::badge(
                                    run.status.clone(),
                                    status_color,
                                    BG_OBSIDIAN,
                                ))
                                .child(
                                    div()
                                        .text_color(rgb(if is_ok {
                                            TEXT_PRIMARY
                                        } else {
                                            ACCENT_ROSE
                                        }))
                                        .text_size(px(11.0))
                                        .overflow_hidden()
                                        .child(detail),
                                ),
                        )
                        .child(
                            div()
                                .text_color(rgb(TEXT_DIM))
                                .text_size(px(10.0))
                                .flex_shrink_0()
                                .child(run.started_at.clone()),
                        ),
                );
            }
        }

        div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .overflow_hidden()
            .child(header)
            .child(list)
            .child(runs_panel)
    }

    fn render_cloud_tab(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let org = &self.state.cloud_org;
        let selected_vm = self.state.selected_sandbox();
        let cloud_badge_color = if self.state.cloud_live {
            ACCENT_LIME
        } else {
            ACCENT_AMBER
        };
        let cloud_badge_label = if self.state.cloud_live {
            "CLOUD LIVE"
        } else {
            "CLOUD DEMO"
        };

        let org_header = div()
            .w_full()
            .h(px(50.0))
            .px(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(Self::badge(
                        cloud_badge_label,
                        cloud_badge_color,
                        BG_OBSIDIAN,
                    ))
                    .child(
                        div()
                            .text_color(rgb(TEXT_PRIMARY))
                            .text_size(px(13.0))
                            .child(format!("Org: {}", self.state.redact(&org.org_id))),
                    )
                    .child(Self::badge(
                        org.plan.to_ascii_uppercase(),
                        ACCENT_CYAN,
                        BG_OBSIDIAN,
                    ))
                    .child(
                        div()
                            .text_color(rgb(ACCENT_LIME))
                            .text_size(px(12.0))
                            .child(format!("${:.2} credits", org.credit_balance_usd)),
                    )
                    .child(
                        div()
                            .text_color(rgb(TEXT_MUTED))
                            .text_size(px(12.0))
                            .child(format!(
                                "{}/{} machines running",
                                org.running_machines, org.total_machines
                            )),
                    ),
            )
            .child(
                Self::pill_button(
                    "mint-ssh-token",
                    format!("Mint SSH Token ({})", selected_vm.name),
                    true,
                    ACCENT_LIME,
                )
                .on_click(cx.listener(|view, _, _, cx| {
                    view.state.mint_selected_sandbox_ssh_token();
                    cx.notify();
                })),
            );

        let ssh_strip = div()
            .id("cloud-ssh-output")
            .w_full()
            .h(px(36.0))
            .px(px(12.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .bg(rgb(BG_OBSIDIAN))
            .border_1()
            .border_color(rgb(if self.state.last_ssh_command.is_some() {
                ACCENT_CYAN
            } else {
                BORDER_SUBTLE
            }))
            .rounded_md()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .child(Self::badge("EPHEMERAL SSH", ACCENT_CYAN, BG_CARD))
                    .child(
                        div()
                            .text_color(rgb(if self.state.last_ssh_command.is_some() {
                                ACCENT_LIME
                            } else {
                                TEXT_DIM
                            }))
                            .text_size(px(12.0))
                            .overflow_hidden()
                            .child(
                                self.state
                                    .last_ssh_command
                                    .as_deref()
                                    .map(|cmd| self.state.redact(cmd))
                                    .unwrap_or_else(|| {
                                        format!(
                                            "Click Mint SSH Token to issue Ed25519 SSH command for {}",
                                            selected_vm.id
                                        )
                                    }),
                            ),
                    ),
            );

        let claim_focused = self.claim_code_focus.is_focused(window);
        let claim_draft = self.state.redact(&self.state.claim_code_draft);
        let claim_display = if claim_draft.is_empty() && !claim_focused {
            "Enter agent claim code (e.g. ABCD-1234) and press Enter...".to_string()
        } else if claim_focused {
            format!("{claim_draft}▌")
        } else {
            claim_draft.clone()
        };
        let claim_text_color = if claim_draft.is_empty() && !claim_focused {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        };

        let claim_bar = div()
            .w_full()
            .h(px(48.0))
            .px(px(10.0))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .bg(rgb(BG_CARD))
            .border_1()
            .border_color(rgb(if claim_focused {
                ACCENT_LIME
            } else {
                BORDER_SUBTLE
            }))
            .rounded_md()
            .flex_shrink_0()
            .child(Self::badge("AGENT CLAIM", ACCENT_AMBER, BG_OBSIDIAN))
            .child(
                div()
                    .id("claim-code-input")
                    .flex_1()
                    .h(px(30.0))
                    .px(px(10.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .bg(rgb(BG_OBSIDIAN))
                    .border_1()
                    .border_color(rgb(if claim_focused {
                        ACCENT_LIME
                    } else {
                        BORDER_SUBTLE
                    }))
                    .rounded(px(4.0))
                    .text_color(rgb(claim_text_color))
                    .text_size(px(12.0))
                    .overflow_hidden()
                    .track_focus(&self.claim_code_focus)
                    .on_click(cx.listener(|view, _, window, cx| {
                        view.claim_code_focus.focus(window);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                        view.handle_claim_code_key_down(event, window, cx);
                    }))
                    .child(claim_display),
            )
            .child(
                Self::pill_button("claim-approve", "Approve Claim", true, ACCENT_LIME).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.state.submit_cloud_claim(true);
                        cx.notify();
                    }),
                ),
            )
            .child(
                Self::pill_button("claim-deny", "Deny Claim", true, ACCENT_ROSE).on_click(
                    cx.listener(|view, _, _, cx| {
                        view.state.submit_cloud_claim(false);
                        cx.notify();
                    }),
                ),
            );

        let mut nodes_col = div()
            .flex_1()
            .h_full()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .overflow_hidden()
            .child(
                div()
                    .text_color(rgb(ACCENT_CYAN))
                    .text_size(px(12.0))
                    .flex_shrink_0()
                    .child(format!("FLEET NODES ({})", self.state.cloud_nodes.len())),
            );

        for node in self.state.cloud_nodes.iter().take(5) {
            let status_color = match node.status.to_ascii_lowercase().as_str() {
                "online" => ACCENT_LIME,
                "draining" => ACCENT_AMBER,
                _ => ACCENT_ROSE,
            };
            nodes_col = nodes_col.child(
                div()
                    .w_full()
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded_md()
                    .flex_shrink_0()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_color(rgb(TEXT_PRIMARY))
                                            .text_size(px(12.0))
                                            .child(node.id.clone()),
                                    )
                                    .child(Self::badge(
                                        node.region.clone(),
                                        ACCENT_CYAN,
                                        BG_OBSIDIAN,
                                    )),
                            )
                            .child(Self::badge(
                                node.status.to_ascii_uppercase(),
                                status_color,
                                BG_OBSIDIAN,
                            )),
                    )
                    .child(
                        div()
                            .text_color(rgb(TEXT_MUTED))
                            .text_size(px(11.0))
                            .child(format!(
                                "CPU: {}/{} vCPU · RAM: {}/{} MB",
                                node.used_cpus,
                                node.total_cpus,
                                node.used_memory_mb,
                                node.total_memory_mb
                            )),
                    )
                    .child(
                        div()
                            .text_color(rgb(TEXT_DIM))
                            .text_size(px(10.0))
                            .overflow_hidden()
                            .child(self.state.redact(&node.url)),
                    ),
            );
        }

        let mut audit_col = div()
            .flex_1()
            .h_full()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .overflow_hidden()
            .child(
                div()
                    .text_color(rgb(ACCENT_LIME))
                    .text_size(px(12.0))
                    .flex_shrink_0()
                    .child(format!(
                        "IMMUTABLE AUDIT LOG ({})",
                        self.state.cloud_audit_logs.len()
                    )),
            );

        for entry in self.state.cloud_audit_logs.iter().take(8) {
            let action_color = if entry.action.contains("denied") || entry.action.contains("revoked")
            {
                ACCENT_ROSE
            } else if entry.action.contains("approved") || entry.action.contains("ssh") {
                ACCENT_LIME
            } else {
                ACCENT_CYAN
            };
            let target_part = entry
                .target_id
                .as_deref()
                .map(|t| format!(" -> {t}"))
                .unwrap_or_default();
            audit_col = audit_col.child(
                div()
                    .w_full()
                    .px(px(8.0))
                    .py(px(6.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded(px(4.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .overflow_hidden()
                            .child(Self::badge(entry.action.clone(), action_color, BG_OBSIDIAN))
                            .child(
                                div()
                                    .text_color(rgb(TEXT_PRIMARY))
                                    .text_size(px(11.0))
                                    .overflow_hidden()
                                    .child(self.state.redact(&format!(
                                        "{}{}",
                                        entry.actor, target_part
                                    ))),
                            ),
                    )
                    .child(
                        div()
                            .text_color(rgb(TEXT_DIM))
                            .text_size(px(10.0))
                            .flex_shrink_0()
                            .child(entry.created_at.clone()),
                    ),
            );
        }

        let mut root = div()
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .overflow_hidden()
            .child(org_header)
            .child(self.render_cluster_metrics_strip())
            .child(ssh_strip)
            .child(claim_bar)
            .child(self.render_cloud_templates_panel(cx));

        if let Some(ref status) = self.state.last_claim_status {
            root = root.child(
                div()
                    .w_full()
                    .px(px(10.0))
                    .py(px(4.0))
                    .bg(rgb(BG_ELEVATED))
                    .border_1()
                    .border_color(rgb(ACCENT_LIME))
                    .rounded(px(4.0))
                    .text_color(rgb(ACCENT_LIME))
                    .text_size(px(11.0))
                    .flex_shrink_0()
                    .child(self.state.redact(status)),
            );
        }

        let mut byos_col = div()
            .id("byos-vault-panel")
            .flex_1()
            .h_full()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .rounded_md()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .text_color(rgb(ACCENT_AMBER))
                            .text_size(px(12.0))
                            .child(format!(
                                "BYOS VAULT ({})",
                                self.state.byos_credentials.len()
                            )),
                    )
                    .child(
                        Self::pill_button(
                            "byos-add-claude",
                            "+ Add Demo BYOS Key",
                            false,
                            ACCENT_LIME,
                        )
                        .h(px(24.0))
                        .px(px(8.0))
                        .border_color(rgb(ACCENT_LIME))
                        .text_color(rgb(ACCENT_LIME))
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.state.add_demo_byos_credential(
                                "claude_code",
                                "Claude Code · Host Vault",
                            );
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .text_color(rgb(TEXT_DIM))
                    .text_size(px(10.0))
                    .flex_shrink_0()
                    .child("AES-256-GCM host vault · plaintext keys never shown"),
            );

        if self.state.byos_credentials.is_empty() {
            byos_col = byos_col.child(
                div()
                    .p(px(8.0))
                    .text_color(rgb(TEXT_DIM))
                    .text_size(px(11.0))
                    .child("No BYOS credentials vaulted yet."),
            );
        } else {
            for (idx, cred) in self.state.byos_credentials.iter().enumerate().take(6) {
                byos_col = byos_col.child(
                    div()
                        .w_full()
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .bg(rgb(BG_CARD))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                        .rounded(px(4.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .gap(px(6.0))
                                        .overflow_hidden()
                                        .child(Self::badge(
                                            cred.provider.to_ascii_uppercase(),
                                            ACCENT_CYAN,
                                            BG_OBSIDIAN,
                                        ))
                                        .child(Self::badge("ENCRYPTED", ACCENT_LIME, BG_OBSIDIAN)),
                                )
                                .child(
                                    Self::pill_button(
                                        format!("byos-delete-{idx}"),
                                        "Revoke",
                                        false,
                                        ACCENT_ROSE,
                                    )
                                    .h(px(22.0))
                                    .px(px(8.0))
                                    .border_color(rgb(ACCENT_ROSE))
                                    .text_color(rgb(ACCENT_ROSE))
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.state.revoke_byos_credential(idx);
                                        cx.notify();
                                    })),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_row()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_color(rgb(TEXT_PRIMARY))
                                        .text_size(px(11.0))
                                        .overflow_hidden()
                                        .child(self.state.redact(&cred.label)),
                                )
                                .child(
                                    div()
                                        .text_color(rgb(TEXT_DIM))
                                        .text_size(px(10.0))
                                        .flex_shrink_0()
                                        .child(cred.updated_at.clone()),
                                ),
                        ),
                );
            }
        }

        root.child(
            div()
                .w_full()
                .flex_1()
                .flex()
                .flex_row()
                .gap(px(10.0))
                .overflow_hidden()
                .child(nodes_col)
                .child(byos_col)
                .child(audit_col),
        )
    }

    fn render_command_palette(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let matches = self.state.filtered_palette_entries();
        let match_count = matches.len();
        let focused = self.palette_focus.is_focused(window);
        let query_visible = self.state.redact(&self.state.palette_query);
        let input_display = if query_visible.is_empty() && !focused {
            "Search actions, tabs, or threads... (Enter to run, Esc to close)".to_string()
        } else if focused {
            format!("{query_visible}▌")
        } else {
            query_visible.clone()
        };
        let input_color = if query_visible.is_empty() && !focused {
            TEXT_MUTED
        } else {
            TEXT_PRIMARY
        };

        let mut results_list = div()
            .w_full()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .overflow_hidden();

        if matches.is_empty() {
            results_list = results_list.child(
                div()
                    .w_full()
                    .p(px(12.0))
                    .bg(rgb(BG_CARD))
                    .border_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .rounded_md()
                    .text_color(rgb(TEXT_DIM))
                    .text_size(px(12.0))
                    .child(format!(
                        "No commands match '{}'",
                        self.state.redact(&self.state.palette_query)
                    )),
            );
        } else {
            for (idx, entry) in matches.into_iter().take(8).enumerate() {
                let is_top = idx == 0;
                let cat_color = match entry.category.as_str() {
                    "Action" => ACCENT_LIME,
                    "Tab" => ACCENT_CYAN,
                    _ => ACCENT_AMBER,
                };
                let action = entry.action.clone();
                let label = self.state.redact(&entry.label);
                let category = entry.category.clone();
                let entry_id = entry.id.clone();

                results_list = results_list.child(
                    div()
                        .id(format!("palette-item-{idx}"))
                        .w_full()
                        .h(px(36.0))
                        .px(px(10.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .bg(rgb(if is_top { BG_ELEVATED } else { BG_CARD }))
                        .border_1()
                        .border_color(rgb(if is_top { ACCENT_LIME } else { BORDER_SUBTLE }))
                        .rounded(px(4.0))
                        .flex_shrink_0()
                        .overflow_hidden()
                        .on_click(cx.listener(move |view, _, window, cx| {
                            view.state.execute_palette_action(action.clone());
                            view.focus.focus(window);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(8.0))
                                .overflow_hidden()
                                .child(Self::badge(
                                    category.to_ascii_uppercase(),
                                    cat_color,
                                    BG_OBSIDIAN,
                                ))
                                .child(
                                    div()
                                        .text_color(rgb(TEXT_PRIMARY))
                                        .text_size(px(12.0))
                                        .overflow_hidden()
                                        .child(label),
                                ),
                        )
                        .child(if is_top {
                            Self::badge("ENTER ↵", ACCENT_LIME, BG_OBSIDIAN)
                        } else {
                            div()
                                .text_color(rgb(TEXT_DIM))
                                .text_size(px(10.0))
                                .flex_shrink_0()
                                .child(entry_id)
                        }),
                );
            }
        }

        div()
            .w_full()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .bg(rgb(BG_OBSIDIAN))
            .overflow_hidden()
            .child(
                div()
                    .id("command-palette")
                    .w(px(680.0))
                    .h(px(470.0))
                    .p(px(14.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .bg(rgb(BG_PANEL))
                    .border_1()
                    .border_color(rgb(ACCENT_LIME))
                    .rounded_md()
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .h(px(28.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_color(rgb(ACCENT_LIME))
                                            .text_sm()
                                            .child("COMMAND PALETTE"),
                                    )
                                    .child(Self::badge(
                                        format!("{match_count} matches"),
                                        ACCENT_CYAN,
                                        BG_OBSIDIAN,
                                    )),
                            )
                            .child(
                                Self::pill_button("palette-close", "Esc · Close", false, TEXT_MUTED)
                                    .h(px(24.0))
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.state.close_palette();
                                        view.focus.focus(window);
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("palette-input")
                            .w_full()
                            .h(px(36.0))
                            .px(px(12.0))
                            .flex()
                            .flex_row()
                            .items_center()
                            .bg(rgb(BG_OBSIDIAN))
                            .border_1()
                            .border_color(rgb(if focused { ACCENT_LIME } else { ACCENT_CYAN }))
                            .rounded(px(4.0))
                            .text_color(rgb(input_color))
                            .text_size(px(13.0))
                            .flex_shrink_0()
                            .overflow_hidden()
                            .track_focus(&self.palette_focus)
                            .on_click(cx.listener(|view, _, window, cx| {
                                view.palette_focus.focus(window);
                                cx.notify();
                            }))
                            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                                view.handle_palette_key_down(event, window, cx);
                            }))
                            .child(input_display),
                    )
                    .child(results_list)
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .text_color(rgb(TEXT_DIM))
                                    .text_size(px(10.0))
                                    .child("Type to filter actions, tabs, and threads"),
                            )
                            .child(
                                div()
                                    .text_color(rgb(ACCENT_CYAN))
                                    .text_size(px(10.0))
                                    .child("[Enter] Run top match · [Esc] Clear / Close · [⌘K] Toggle"),
                            ),
                    ),
            )
    }

    fn render_status_bar(&self) -> Div {
        let toast = self.state.redact(&self.state.last_toast);
        let is_live = self.state.connection.is_live();
        let conn_color = if is_live { ACCENT_LIME } else { ACCENT_AMBER };

        div()
            .w_full()
            .h(px(30.0))
            .px(px(14.0))
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .bg(rgb(BG_PANEL))
            .border_1()
            .border_color(rgb(BORDER_SUBTLE))
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .child(Self::badge(
                        self.state.connection.badge_label(),
                        conn_color,
                        BG_OBSIDIAN,
                    ))
                    .child(
                        div()
                            .text_color(rgb(conn_color))
                            .text_size(px(11.0))
                            .child(self.state.connection.label()),
                    )
                    .child(
                        div()
                            .text_color(rgb(ACCENT_CYAN))
                            .text_size(px(11.0))
                            .child(format!(
                                "microVMs: {}/{} running",
                                self.state.running_sandbox_count(),
                                self.state.sandboxes.len()
                            )),
                    )
                    .child(
                        div()
                            .text_color(rgb(TEXT_DIM))
                            .text_size(px(11.0))
                            .child(format!(
                                "{:.1}k tok · ${:.2} credits",
                                self.state.token_usage_k, self.state.credits_remaining_usd
                            )),
                    ),
            )
            .child(
                div()
                    .text_color(rgb(TEXT_MUTED))
                    .text_size(px(11.0))
                    .child(toast),
            )
    }
}

impl Render for CockpitView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let input_focused = self.is_text_input_focused(window);
        let guard_banner = self.render_guard_banner(cx);
        let workspace_pane = match self.state.active_tab {
            WorkspaceTab::Chat => self.render_chat_tab(window, cx),
            WorkspaceTab::Terminal => self.render_terminal_tab(window, cx),
            WorkspaceTab::Diffs => self.render_diffs_tab(window, cx),
            WorkspaceTab::Computer => self.render_computer_tab(window, cx),
            WorkspaceTab::Fleet => self.render_fleet_tab(cx),
            WorkspaceTab::Loops => self.render_loops_tab(cx),
            WorkspaceTab::Cloud => self.render_cloud_tab(window, cx),
        };

        let mut workspace_shell = div()
            .w_full()
            .flex()
            .flex_col()
            .flex_1()
            .p(px(14.0))
            .gap(px(10.0))
            .overflow_hidden();

        if let Some(banner) = guard_banner {
            workspace_shell = workspace_shell.child(banner);
        }
        if self.state.palette_open {
            workspace_shell = workspace_shell.child(self.render_command_palette(window, cx));
        } else {
            workspace_shell = workspace_shell.child(workspace_pane);
        }

        div()
            .id("cockpit-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(BG_OBSIDIAN))
            .text_color(rgb(TEXT_PRIMARY))
            .text_size(px(13.0))
            .track_focus(&self.focus)
            .when(!input_focused, |el| el.key_context("Cockpit"))
            .on_action(cx.listener(|view, _: &SendPrompt, _, cx| {
                if view.state.active_tab == WorkspaceTab::Terminal {
                    view.state.submit_terminal_cmd();
                } else {
                    view.state.submit_prompt();
                }
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &TeleportThread, _, cx| {
                view.state.teleport_active_thread();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &ToggleStreamerMode, _, cx| {
                view.state.toggle_streamer_mode();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &ToggleSideChat, _, cx| {
                view.state.toggle_side_chat();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &CycleHarness, _, cx| {
                view.state.cycle_harness();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &SpawnZergSwarm, _, cx| {
                view.state.spawn_zerg_swarm();
                cx.notify();
            }))
            .on_action(cx.listener(|view, _: &TogglePalette, window, cx| {
                view.toggle_palette(window);
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.render_sidebar(window, cx))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .h_full()
                            .overflow_hidden()
                            .child(self.render_command_bar(cx))
                            .child(self.render_tab_bar(cx))
                            .child(workspace_shell),
                    ),
            )
            .child(self.render_status_bar())
    }
}

pub fn bind_cockpit_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", SendPrompt, Some("Cockpit")),
        KeyBinding::new("t", TeleportThread, Some("Cockpit")),
        KeyBinding::new("s", ToggleStreamerMode, Some("Cockpit")),
        KeyBinding::new("c", ToggleSideChat, Some("Cockpit")),
        KeyBinding::new("h", CycleHarness, Some("Cockpit")),
        KeyBinding::new("z", SpawnZergSwarm, Some("Cockpit")),
        KeyBinding::new("cmd-k", TogglePalette, Some("Cockpit")),
        KeyBinding::new("ctrl-k", TogglePalette, Some("Cockpit")),
    ]);
}

pub fn open_cockpit(cx: &mut App, state: CockpitState) -> WindowHandle<CockpitView> {
    bind_cockpit_keys(cx);
    let bounds = Bounds::centered(None, size(px(1360.0), px(860.0)), cx);
    cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(TitlebarOptions {
                title: Some("Smortbox Desktop Cockpit — BloodUI".into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        |window, cx| {
            let entity = cx.new(|cx| CockpitView::new(state, cx));
            let focus = entity.read(cx).focus.clone();
            window.focus(&focus);
            entity
        },
    )
    .expect("open Smortbox Desktop Cockpit window")
}

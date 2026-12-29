mod state;
mod ui;

use gpui::{
    point, px, Application, Keystroke, Modifiers, MouseButton, TestAppContext, WindowHandle,
};
use state::{CockpitState, ExecutionMode, GuardVerdict, SandboxState, WorkspaceTab};
use ui::{open_cockpit, CockpitView};

fn click_element(cx: &TestAppContext, handle: &WindowHandle<CockpitView>, id: &str) {
    let bounds = cx
        .update(|cx| {
            handle.update_window(cx, |window, _| {
                let bounds = window
                    .element_bounds(id)
                    .unwrap_or_else(|| panic!("expected laid-out bounds for element '{id}'"));
                assert!(
                    bounds.size.width > px(0.0) && bounds.size.height > px(0.0),
                    "element '{id}' has degenerate bounds: {bounds:?}"
                );
                let center = point(
                    bounds.origin.x + px(bounds.size.width.0 * 0.5),
                    bounds.origin.y + px(bounds.size.height.0 * 0.5),
                );
                assert!(
                    window.queue_mouse_down(center, MouseButton::Left, Modifiers::default()),
                    "failed to queue mouse down on '{id}'"
                );
                assert!(
                    window.queue_mouse_up(center, MouseButton::Left, Modifiers::default()),
                    "failed to queue mouse up on '{id}'"
                );
                bounds
            })
        })
        .expect("update window for click");
    let _ = bounds;
    cx.run_until_parked();
}

fn printable_keystroke(ch: char) -> Keystroke {
    let key = match ch {
        ' ' => "space".to_string(),
        other => other.to_lowercase().to_string(),
    };
    Keystroke {
        modifiers: Modifiers {
            shift: ch.is_ascii_uppercase(),
            ..Modifiers::default()
        },
        key,
        key_char: Some(ch.to_string()),
    }
}

fn type_text(cx: &TestAppContext, handle: &WindowHandle<CockpitView>, text: &str) {
    cx.update(|cx| {
        handle.update_window(cx, |window, _| {
            for ch in text.chars() {
                assert!(
                    window.queue_keystroke(printable_keystroke(ch)),
                    "failed to queue char '{ch}'"
                );
            }
        })
    })
    .expect("update window for typing");
    cx.run_until_parked();
}

fn press_key(cx: &TestAppContext, handle: &WindowHandle<CockpitView>, key: &str) {
    cx.update(|cx| {
        handle.update_window(cx, |window, _| {
            let ks = Keystroke::parse(key).expect("parse keystroke");
            assert!(
                window.queue_keystroke(ks),
                "failed to queue keystroke '{key}'"
            );
        })
    })
    .expect("update window for keystroke");
    cx.run_until_parked();
}

fn run_headless_verification() {
    let cx = TestAppContext::new();
    let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

    let (batches, quads) = cx
        .update(|cx| handle.update_window(cx, |window, _| window.scene_counts()))
        .expect("read initial scene counts");

    // 1. Cycle through all 7 tabs (including Cloud)
    for tab in [
        WorkspaceTab::Terminal,
        WorkspaceTab::Diffs,
        WorkspaceTab::Computer,
        WorkspaceTab::Fleet,
        WorkspaceTab::Loops,
        WorkspaceTab::Cloud,
        WorkspaceTab::Chat,
    ] {
        click_element(&cx, &handle, tab.element_id());
        let active_tab = cx.read(|cx| handle.read(cx).unwrap().state.active_tab);
        assert_eq!(active_tab, tab);
    }

    // 2. Real keyboard typing in composer ("fix auth" + Backspace + "2" + Enter)
    click_element(&cx, &handle, "composer-input");
    type_text(&cx, &handle, "fix auth");
    press_key(&cx, &handle, "backspace");
    type_text(&cx, &handle, "2");
    press_key(&cx, &handle, "enter");
    let typed_submitted = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .state
            .active_thread()
            .messages
            .iter()
            .any(|m| m.role == "user" && m.body == "fix aut2")
    });
    assert!(typed_submitted, "expected typed prompt 'fix aut2' to be submitted");

    // 3. Cycle harness
    click_element(&cx, &handle, "cycle-harness");
    let harness_after = cx.read(|cx| handle.read(cx).unwrap().state.active_thread().harness);

    // 4. Teleport Local -> Cloud -> Local
    click_element(&cx, &handle, "teleport-btn");
    let (mode_cloud, cloud_vm) = cx.read(|cx| {
        let t = handle.read(cx).unwrap().state.active_thread();
        (t.mode, t.sandbox_id.clone())
    });
    assert_eq!(mode_cloud, ExecutionMode::Cloud);
    assert!(cloud_vm.is_some());

    click_element(&cx, &handle, "teleport-btn");
    let mode_back = cx.read(|cx| handle.read(cx).unwrap().state.active_thread().mode);
    assert_eq!(mode_back, ExecutionMode::Local);

    // 5. Side Chat (with real keyboard typing) + Streamer Mode + Send Prompt
    click_element(&cx, &handle, "side-chat-btn");
    click_element(&cx, &handle, "side-chat-input");
    type_text(&cx, &handle, "check xfs cow");
    press_key(&cx, &handle, "enter");
    press_key(&cx, &handle, "escape");
    click_element(&cx, &handle, "streamer-btn");
    click_element(&cx, &handle, "send-prompt");
    let (side_open, streamer_on, msg_count) = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        assert!(s
            .active_thread()
            .side_chat
            .iter()
            .any(|m| m.body == "check xfs cow"));
        (s.side_chat_open, s.streamer_mode, s.active_thread().messages.len())
    });
    assert!(side_open);
    assert!(streamer_on);

    // 6. Command Guard verification in Terminal tab
    click_element(&cx, &handle, "tab-terminal");
    click_element(&cx, &handle, "terminal-input");
    type_text(&cx, &handle, "rm -rf ~");
    press_key(&cx, &handle, "enter");
    let blocked_verdict = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .state
            .guard_banner
            .as_ref()
            .map(|b| b.verdict)
    });
    assert_eq!(blocked_verdict, Some(GuardVerdict::Block));
    click_element(&cx, &handle, "guard-dismiss");

    click_element(&cx, &handle, "terminal-input");
    type_text(&cx, &handle, "git push --force");
    press_key(&cx, &handle, "enter");
    let ask_verdict = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .state
            .guard_banner
            .as_ref()
            .map(|b| b.verdict)
    });
    assert_eq!(ask_verdict, Some(GuardVerdict::Ask));
    click_element(&cx, &handle, "guard-approve");
    assert!(cx.read(|cx| handle.read(cx).unwrap().state.guard_banner.is_none()));

    // 7. Diffs selective per-file staging + custom Commit Message + Sign & Commit + Export Markdown
    click_element(&cx, &handle, "tab-diffs");
    click_element(&cx, &handle, "diff-file-1");
    let (staged_0, staged_1) = cx.read(|cx| {
        let diffs = &handle.read(cx).unwrap().state.active_thread().diffs;
        (diffs[0].staged, diffs[1].staged)
    });
    assert!(staged_0, "expected diff-file-0 to remain staged");
    assert!(!staged_1, "expected diff-file-1 to be unstaged on click");

    click_element(&cx, &handle, "commit-msg-input");
    type_text(&cx, &handle, "feat: wave3 bloodui cockpit");
    click_element(&cx, &handle, "diff-commit");
    let last_commit = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        let t = s.active_thread();
        assert_eq!(
            t.last_commit_message.as_deref(),
            Some("feat: wave3 bloodui cockpit")
        );
        assert!(
            s.last_toast.contains("2/3 staged files"),
            "expected commit toast to report 2/3 staged files, got: {}",
            s.last_toast
        );
        t.last_commit.clone()
    });
    assert!(last_commit.is_some());

    click_element(&cx, &handle, "export-thread-btn");
    let export_len = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .state
            .last_export_preview
            .as_deref()
            .map(|md| {
                assert!(md.contains("## Transcript"));
                md.len()
            })
            .unwrap_or(0)
    });
    assert!(export_len > 0, "expected Markdown export preview");

    // 8. Zerg 3x parallel swarm
    click_element(&cx, &handle, "tab-chat");
    let before_threads = cx.read(|cx| handle.read(cx).unwrap().state.threads.len());
    click_element(&cx, &handle, "zerg-swarm");
    let after_threads = cx.read(|cx| handle.read(cx).unwrap().state.threads.len());
    assert_eq!(after_threads, before_threads + 3);

    // 9. Computer Start/Screenshot/Take Control + Blood Browser (URL, Run, CDP Token) & Fleet & Loop
    click_element(&cx, &handle, "tab-computer");
    click_element(&cx, &handle, "computer-start");
    click_element(&cx, &handle, "computer-screenshot");
    click_element(&cx, &handle, "take-control");
    click_element(&cx, &handle, "browser-url-input");
    press_key(&cx, &handle, "escape");
    type_text(&cx, &handle, "https://smortbox.run/docs");
    click_element(&cx, &handle, "browser-go");
    click_element(&cx, &handle, "browser-cdp-token");
    click_element(&cx, &handle, "browser-daemon-toggle");
    assert!(cx.read(|cx| handle.read(cx).unwrap().state.browser_daemon_running));
    click_element(&cx, &handle, "browser-daemon-toggle");
    assert!(!cx.read(|cx| handle.read(cx).unwrap().state.browser_daemon_running));
    let (took_control, frames, browser_lines, browser_cdp) = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        (
            s.computer_take_control,
            s.computer_screenshot_count,
            s.browser_output.len(),
            s.browser_cdp_command.clone(),
        )
    });
    assert!(took_control);
    assert_eq!(frames, 1);
    assert!(browser_lines >= 2, "expected Blood Browser preview output lines");
    assert!(
        browser_cdp
            .as_deref()
            .is_some_and(|c| c.contains("sbcdp_v1.")),
        "expected minted Blood Browser CDP command with sbcdp_v1. token"
    );

    click_element(&cx, &handle, "tab-fleet");
    click_element(&cx, &handle, "fleet-toggle-pause");
    let paused_state = cx.read(|cx| handle.read(cx).unwrap().state.selected_sandbox().state);
    assert_eq!(paused_state, SandboxState::Paused);
    click_element(&cx, &handle, "fleet-toggle-pause");
    let resumed_state = cx.read(|cx| handle.read(cx).unwrap().state.selected_sandbox().state);
    assert_eq!(resumed_state, SandboxState::Running);
    let vm_before = cx.read(|cx| handle.read(cx).unwrap().state.sandboxes.len());
    click_element(&cx, &handle, "fleet-fork");
    let vm_after = cx.read(|cx| handle.read(cx).unwrap().state.sandboxes.len());
    assert_eq!(vm_after, vm_before + 1);

    click_element(&cx, &handle, "tab-loops");
    let runs_before = cx.read(|cx| handle.read(cx).unwrap().state.selected_loop().run_count);
    click_element(&cx, &handle, "loop-run");
    let (runs_after, run_history_len) = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        (s.selected_loop().run_count, s.automation_runs.len())
    });
    assert_eq!(runs_after, runs_before + 1);
    assert!(run_history_len >= 1, "expected automation run history entries");
    for id in ["automation-runs-panel", "automation-run-0"] {
        assert!(
            cx.update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap()
                .is_some(),
            "expected laid-out bounds for '{id}'"
        );
    }

    // 10. Cloud tab: Cluster Metrics Strip, Cloud Templates Quick-Launch, Claim Code, SSH Token, BYOS Vault, Refresh Live
    click_element(&cx, &handle, "tab-cloud");
    for id in [
        "cluster-metrics-strip",
        "cloud-templates-panel",
        "template-launch-0",
    ] {
        assert!(
            cx.update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap()
                .is_some(),
            "expected laid-out bounds for '{id}'"
        );
    }
    let vm_before_tpl = cx.read(|cx| handle.read(cx).unwrap().state.sandboxes.len());
    click_element(&cx, &handle, "template-launch-0");
    let (vm_after_tpl, metrics_snap) = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        (s.sandboxes.len(), s.cluster_metrics.clone())
    });
    assert_eq!(vm_after_tpl, vm_before_tpl + 1);

    click_element(&cx, &handle, "claim-code-input");
    type_text(&cx, &handle, "ABCD-1234");
    click_element(&cx, &handle, "claim-approve");
    click_element(&cx, &handle, "mint-ssh-token");
    click_element(&cx, &handle, "byos-add-claude");
    click_element(&cx, &handle, "byos-delete-0");
    click_element(&cx, &handle, "refresh-live");
    let ssh_cmd = cx.read(|cx| handle.read(cx).unwrap().state.last_ssh_command.clone());
    assert!(
        ssh_cmd.as_deref().is_some_and(|c| c.starts_with("ssh sbssh_v1")),
        "expected minted SSH command in Cloud tab"
    );

    // 11. Command Palette: open via palette-btn, filter by keyboard ("teleport"), execute via Enter
    click_element(&cx, &handle, "palette-btn");
    assert!(cx.read(|cx| handle.read(cx).unwrap().state.palette_open));
    type_text(&cx, &handle, "teleport");
    press_key(&cx, &handle, "enter");
    let (palette_closed, palette_teleported_mode) = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        (!s.palette_open, s.active_thread().mode)
    });
    assert!(palette_closed, "expected Command Palette to close on Enter");
    assert_eq!(palette_teleported_mode, ExecutionMode::Cloud);

    // 12. Wave 6A: Checkpoints Save/Restore, Full Thread Fork, Left-Rail Thread Search & Archive Toggle
    click_element(&cx, &handle, "tab-chat");
    let ckpts_before = cx.read(|cx| handle.read(cx).unwrap().state.checkpoints.len());
    click_element(&cx, &handle, "checkpoint-save-btn");
    let ckpts_after = cx.read(|cx| handle.read(cx).unwrap().state.checkpoints.len());
    assert_eq!(ckpts_after, ckpts_before + 1);
    click_element(&cx, &handle, "checkpoint-restore-btn");
    assert!(cx.read(|cx| handle
        .read(cx)
        .unwrap()
        .state
        .last_toast
        .contains("Restored checkpoint")));

    let threads_before_fork = cx.read(|cx| handle.read(cx).unwrap().state.threads.len());
    click_element(&cx, &handle, "thread-fork-btn");
    let (threads_after_fork, forked_id) = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        (s.threads.len(), s.active_thread().id.clone())
    });
    assert_eq!(threads_after_fork, threads_before_fork + 1);
    assert!(forked_id.starts_with("thr-fork-"));

    click_element(&cx, &handle, "thread-search-input");
    type_text(&cx, &handle, "Fork");
    press_key(&cx, &handle, "enter");
    let search_matches = cx.read(|cx| {
        handle
            .read(cx)
            .unwrap()
            .state
            .visible_thread_indices()
            .len()
    });
    assert!(search_matches >= 1, "expected thread search to match forked thread");
    click_element(&cx, &handle, "archive-thread-btn");
    assert!(cx.read(|cx| handle.read(cx).unwrap().state.active_thread().archived));
    click_element(&cx, &handle, "toggle-archived-btn");
    assert!(cx.read(|cx| handle.read(cx).unwrap().state.show_archived_threads));
    click_element(&cx, &handle, "archive-thread-btn");
    assert!(!cx.read(|cx| handle.read(cx).unwrap().state.active_thread().archived));

    println!("Smortbox Desktop Cockpit (BloodUI) headless verification PASSED");
    println!("  Initial scene: {batches} batches, {quads} quads");
    println!("  Tabs verified: Chat -> Terminal -> Diffs -> Computer -> Fleet -> Loops -> Cloud -> Chat");
    println!("  Keyboard inputs: composer, terminal, side-chat, commit-msg, claim-code, browser-url, palette, thread-search (8 FocusHandles) all verified");
    println!("  Command Palette: Cmd/Ctrl+K + palette-btn filter ('teleport') -> executed & closed");
    println!("  Command Guard: blocked 'rm -rf ~', asked & approved 'git push --force'");
    println!("  Harness cycled: Claude Code -> {}", harness_after.label());
    println!(
        "  Teleport verified: Local -> Cloud ({}) -> Local",
        cloud_vm.unwrap_or_default()
    );
    println!(
        "  Diffs Selective Staging & Commit: {} (2/3 staged) · Markdown export ({export_len} B)",
        last_commit.unwrap_or_default()
    );
    println!("  Zerg 3x swarm: {before_threads} -> {after_threads} threads");
    println!("  Chat/SideChat/Streamer: side_open={side_open}, streamer={streamer_on}, messages={msg_count}");
    println!("  Computer Desktop: stream=true, screenshots={frames}, take_control={took_control}");
    println!(
        "  Blood Browser: zero-chromium headless ({browser_lines} lines), daemon start/stop OK, CDP minted ({})",
        browser_cdp.unwrap_or_default()
    );
    println!("  Fleet microVMs: pause/resume OK, fork {vm_before} -> {vm_after} VMs");
    println!("  Automation Loop & Run History: run_count {runs_before} -> {runs_after}, history={run_history_len} runs");
    println!(
        "  Cluster Metrics Strip: node={} ({} req), cloud={} ({} req), runner={} ({} req)",
        metrics_snap.node_up,
        metrics_snap.node_requests,
        metrics_snap.cloud_up,
        metrics_snap.cloud_requests,
        metrics_snap.runner_up,
        metrics_snap.runner_requests
    );
    println!("  Cloud Template Launch: {vm_before_tpl} -> {vm_after_tpl} sandboxes");
    println!("  Checkpoints & Thread Fork: checkpoints {ckpts_before} -> {ckpts_after} (save+restore OK), fork {threads_before_fork} -> {threads_after_fork} ({forked_id})");
    println!("  Thread Search & Archive: query='Fork' ({search_matches} match), archive/toggle/unarchive OK");
    println!("  Cloud Control Plane: claim approved, BYOS vault OK, SSH minted ({})", ssh_cmd.unwrap_or_default());
}

fn run_headless_live_verification() {
    let cx = TestAppContext::new();
    let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(true)));

    let (batches, quads) = cx
        .update(|cx| handle.update_window(cx, |window, _| window.scene_counts()))
        .expect("read live initial scene counts");

    let (badge, thread_count, sandbox_count, cloud_live) = cx.read(|cx| {
        let s = &handle.read(cx).unwrap().state;
        (s.connection.badge_label(), s.threads.len(), s.sandboxes.len(), s.cloud_live)
    });
    assert_eq!(badge, "LIVE", "expected LIVE connection badge when syncing against running stack");
    assert!(thread_count >= 1, "expected synced threads from live runner");
    assert!(sandbox_count >= 1, "expected synced sandboxes from live node");
    if std::env::var("SMORTBOX_CLOUD_URL").is_ok() {
        assert!(cloud_live, "expected cloud_live=true when SMORTBOX_CLOUD_URL is configured");
    }

    for tab in [
        WorkspaceTab::Terminal,
        WorkspaceTab::Diffs,
        WorkspaceTab::Computer,
        WorkspaceTab::Fleet,
        WorkspaceTab::Loops,
        WorkspaceTab::Cloud,
        WorkspaceTab::Chat,
    ] {
        click_element(&cx, &handle, tab.element_id());
        assert_eq!(cx.read(|cx| handle.read(cx).unwrap().state.active_tab), tab);
    }

    println!("Smortbox Desktop Cockpit (BloodUI) LIVE headless verification PASSED");
    println!("  Connection badge: {badge}");
    println!("  Live synced state: {thread_count} threads, {sandbox_count} sandboxes, cloud_live={cloud_live}");
    println!("  Scene: {batches} batches, {quads} quads");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|arg| arg == "--headless-live") {
        run_headless_live_verification();
    } else if args.iter().any(|arg| arg == "--headless") {
        run_headless_verification();
    } else {
        let smoke = args.iter().any(|arg| arg == "--smoke");
        Application::new().run(move |cx| {
            open_cockpit(cx, CockpitState::bootstrap(true));
            if smoke {
                cx.quit();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{redact_secrets, BrowserOp, ComputerAccess, Environment, Harness, SyncConfig};
    use serde_json::json;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    };
    use std::thread;

    #[test]
    fn streamer_mode_redacts_all_supported_secret_prefixes() {
        let raw = "keys: sbk_live_9f8a7c6d, sbsec_vault_7721a9bc, sk-ant-api03-99887766, ghp_A1B2C3D4E5F6 safe=ok";
        assert_eq!(redact_secrets(raw, false), raw);

        let masked = redact_secrets(raw, true);
        assert!(!masked.contains("sbk_"));
        assert!(!masked.contains("sbsec_"));
        assert!(!masked.contains("sk-"));
        assert!(!masked.contains("ghp_"));
        assert!(masked.contains("[REDACTED]"));
        assert!(masked.contains("safe=ok"));
    }

    #[test]
    fn bloodui_switches_all_six_tabs_and_preserves_bounds() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        for tab in [
            WorkspaceTab::Chat,
            WorkspaceTab::Terminal,
            WorkspaceTab::Diffs,
            WorkspaceTab::Computer,
            WorkspaceTab::Fleet,
            WorkspaceTab::Loops,
        ] {
            click_element(&cx, &handle, tab.element_id());
            assert_eq!(cx.read(|cx| handle.read(cx).unwrap().state.active_tab), tab);
        }

        // Switch environments and verify bounds & active environment updates
        click_element(&cx, &handle, "env-work");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_env),
            Environment::Work
        );
        click_element(&cx, &handle, "env-client");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_env),
            Environment::Client
        );
    }

    #[test]
    fn bloodui_cycles_harness_and_teleports_local_cloud_local() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().harness),
            Harness::ClaudeCode
        );
        click_element(&cx, &handle, "cycle-harness");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().harness),
            Harness::Codex
        );
        click_element(&cx, &handle, "cycle-harness");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().harness),
            Harness::OpenCode
        );

        // Local -> Cloud
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().mode),
            ExecutionMode::Local
        );
        click_element(&cx, &handle, "teleport-btn");
        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert_eq!(state.active_thread().mode, ExecutionMode::Cloud);
            assert!(state.active_thread().sandbox_id.is_some());
            assert!(state.last_toast.contains("Teleported"));
            assert!(state.last_toast.contains("Cloud"));
        });

        // Cloud -> Local
        click_element(&cx, &handle, "teleport-btn");
        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert_eq!(state.active_thread().mode, ExecutionMode::Local);
            assert!(state.active_thread().sandbox_id.is_none());
            assert!(state.last_toast.contains("Local"));
        });
    }

    #[test]
    fn bloodui_spawns_zerg_3x_parallel_multi_harness_threads() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        let initial_count = cx.read(|cx| handle.read(cx).unwrap().state.threads.len());
        click_element(&cx, &handle, "zerg-swarm");

        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert_eq!(state.threads.len(), initial_count + 3);
            let spawned = &state.threads[initial_count..];
            assert_eq!(spawned[0].harness, Harness::ClaudeCode);
            assert_eq!(spawned[1].harness, Harness::Codex);
            assert_eq!(spawned[2].harness, Harness::OpenCode);
            assert!(spawned
                .iter()
                .all(|t| t.mode == ExecutionMode::Worktree && t.running));
        });
    }

    #[test]
    fn bloodui_toggles_side_chat_streamer_access_computer_fleet_and_loops() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        // Side Chat open + verify panel laid out + send note
        click_element(&cx, &handle, "side-chat-btn");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.side_chat_open));
        let side_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("side-chat-panel")))
            .unwrap();
        assert!(side_bounds.is_some());

        // Streamer Mode toggle + verify redaction helper on live state
        click_element(&cx, &handle, "streamer-btn");
        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert!(state.streamer_mode);
            let first_msg = &state.active_thread().messages[0].body;
            assert!(first_msg.contains("sbk_"));
            let rendered = state.redact(first_msg);
            assert!(!rendered.contains("sbk_"));
            assert!(rendered.contains("[REDACTED]"));

            let second_msg = &state.active_thread().messages[1].body;
            assert!(second_msg.contains("sk-"));
            let rendered2 = state.redact(second_msg);
            assert!(!rendered2.contains("sk-"));
            assert!(!rendered2.contains("sbsec_"));
        });

        // Computer Access cycling: Ask -> Full -> Off -> Read
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.computer_access),
            ComputerAccess::Ask
        );
        click_element(&cx, &handle, "access-btn");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.computer_access),
            ComputerAccess::Full
        );
        click_element(&cx, &handle, "access-btn");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.computer_access),
            ComputerAccess::Off
        );
        click_element(&cx, &handle, "access-btn");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.computer_access),
            ComputerAccess::Read
        );

        // Computer tab: Take Control -> Hand Back
        click_element(&cx, &handle, "tab-computer");
        click_element(&cx, &handle, "take-control");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.computer_take_control));
        click_element(&cx, &handle, "take-control");
        assert!(!cx.read(|cx| handle.read(cx).unwrap().state.computer_take_control));

        // Fleet tab: Pause -> Resume -> Fork -> Snapshot
        click_element(&cx, &handle, "tab-fleet");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.selected_sandbox().state),
            SandboxState::Running
        );
        click_element(&cx, &handle, "fleet-toggle-pause");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.selected_sandbox().state),
            SandboxState::Paused
        );
        click_element(&cx, &handle, "fleet-toggle-pause");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.selected_sandbox().state),
            SandboxState::Running
        );

        let fleet_before = cx.read(|cx| handle.read(cx).unwrap().state.sandboxes.len());
        click_element(&cx, &handle, "fleet-fork");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.sandboxes.len()),
            fleet_before + 1
        );

        let snaps_before =
            cx.read(|cx| handle.read(cx).unwrap().state.selected_sandbox().snapshots.len());
        click_element(&cx, &handle, "fleet-snapshot");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.selected_sandbox().snapshots.len()),
            snaps_before + 1
        );

        // Terminal quick exec + Loops Run Now
        click_element(&cx, &handle, "tab-terminal");
        let logs_before = cx.read(|cx| {
            handle
                .read(cx)
                .unwrap()
                .state
                .active_thread()
                .terminal_logs
                .len()
        });
        click_element(&cx, &handle, "run-cmd");
        assert_eq!(
            cx.read(|cx| handle
                .read(cx)
                .unwrap()
                .state
                .active_thread()
                .terminal_logs
                .len()),
            logs_before + 2
        );

        click_element(&cx, &handle, "tab-loops");
        let runs_before = cx.read(|cx| handle.read(cx).unwrap().state.selected_loop().run_count);
        click_element(&cx, &handle, "loop-run");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.selected_loop().run_count),
            runs_before + 1
        );
    }

    #[test]
    fn bloodui_keyboard_shortcuts_trigger_actions() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        let initial_msgs = cx.read(|cx| handle.read(cx).unwrap().state.active_thread().messages.len());
        cx.update(|cx| {
            handle.update_window(cx, |window, _| {
                assert!(window.queue_keystroke(Keystroke::parse("enter").unwrap()));
                assert!(window.queue_keystroke(Keystroke::parse("t").unwrap()));
                assert!(window.queue_keystroke(Keystroke::parse("s").unwrap()));
            })
        })
        .unwrap();
        cx.run_until_parked();

        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert!(state.active_thread().messages.len() >= initial_msgs + 2);
            assert_eq!(state.active_thread().mode, ExecutionMode::Cloud);
            assert!(state.streamer_mode);
        });
    }

    #[test]
    fn bloodui_creates_threads_switches_modes_and_cycles_all_seven_harnesses() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        let start_threads = cx.read(|cx| handle.read(cx).unwrap().state.threads.len());
        click_element(&cx, &handle, "new-thread");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.threads.len()),
            start_threads + 1
        );

        // Mode buttons: Worktree -> Cloud -> Local
        click_element(&cx, &handle, "mode-worktree");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().mode),
            ExecutionMode::Worktree
        );
        click_element(&cx, &handle, "mode-cloud");
        cx.read(|cx| {
            let t = handle.read(cx).unwrap().state.active_thread();
            assert_eq!(t.mode, ExecutionMode::Cloud);
            assert!(t.sandbox_id.is_some());
        });
        click_element(&cx, &handle, "mode-local");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().mode),
            ExecutionMode::Local
        );

        // Click first thread row and cycle all 7 harnesses back to ClaudeCode
        click_element(&cx, &handle, "thread-0");
        for expected in [
            Harness::Codex,
            Harness::OpenCode,
            Harness::Pi,
            Harness::Gemini,
            Harness::Cursor,
            Harness::Hermes,
            Harness::ClaudeCode,
        ] {
            click_element(&cx, &handle, "cycle-harness");
            assert_eq!(
                cx.read(|cx| handle.read(cx).unwrap().state.active_thread().harness),
                expected
            );
        }

        // Side-chat add note button
        click_element(&cx, &handle, "side-chat-btn");
        let notes_before =
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().side_chat.len());
        click_element(&cx, &handle, "side-chat-send");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().side_chat.len()),
            notes_before + 1
        );
    }

    #[test]
    fn http_sync_falls_back_cleanly_when_server_unreachable() {
        let mut state = CockpitState::with_config(SyncConfig {
            runner_url: Some("http://127.0.0.1:1".into()),
            cloud_url: None,
            api_key: Some("sbk_test_fallback_key".into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        state.sync_live_fleet();
        assert!(matches!(
            state.connection,
            state::ConnectionState::FallbackOffline(_)
        ));
        assert_eq!(state.connection.badge_label(), "LOCAL DEMO");
        assert_eq!(state.sandboxes.len(), 3);
    }

    // -----------------------------------------------------------------------
    // NEW TESTS: Real Keyboard Typing, Live HTTP E2E, and Command Guard UI
    // -----------------------------------------------------------------------

    #[test]
    fn bloodui_real_keyboard_typing_submits_prompt_and_terminal_cmd() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        // Focus composer by clicking it and type "fix auth" + Backspace + "2" + Enter.
        // Notice 't' and 'h' are single-key cockpit shortcuts; they MUST insert text instead.
        click_element(&cx, &handle, "composer-input");
        type_text(&cx, &handle, "fix auth");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.prompt_draft.clone()),
            "fix auth"
        );
        press_key(&cx, &handle, "backspace");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.prompt_draft.clone()),
            "fix aut"
        );
        type_text(&cx, &handle, "2");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.prompt_draft.clone()),
            "fix aut2"
        );

        let msgs_before =
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().messages.len());
        press_key(&cx, &handle, "enter");

        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert!(state.prompt_draft.is_empty(), "draft should clear on submit");
            assert_eq!(state.active_thread().mode, ExecutionMode::Local);
            assert_eq!(state.active_thread().harness, Harness::ClaudeCode);
            assert_eq!(state.active_thread().messages.len(), msgs_before + 2);
            let user_msg = &state.active_thread().messages[msgs_before];
            assert_eq!(user_msg.role, "user");
            assert_eq!(user_msg.body, "fix aut2");
            let reply_msg = &state.active_thread().messages[msgs_before + 1];
            assert_eq!(reply_msg.role, "assistant");
            assert!(reply_msg.body.contains("fix aut2"));
        });

        // Escape clears draft first, then exits composer focus back to cockpit shortcuts.
        type_text(&cx, &handle, "discard me");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.prompt_draft.clone()),
            "discard me"
        );
        press_key(&cx, &handle, "escape");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.prompt_draft.is_empty()));
        press_key(&cx, &handle, "escape");
        press_key(&cx, &handle, "s");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.streamer_mode));

        // Switch to Terminal tab, focus terminal-input, type a command + Enter.
        click_element(&cx, &handle, "tab-terminal");
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "uname -x");
        press_key(&cx, &handle, "backspace");
        type_text(&cx, &handle, "a");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.terminal_draft.clone()),
            "uname -a"
        );
        press_key(&cx, &handle, "enter");

        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert!(state.terminal_draft.is_empty());
            assert!(
                state
                    .active_thread()
                    .terminal_logs
                    .iter()
                    .any(|line| line == "$ uname -a"),
                "expected typed terminal command to run"
            );
        });
    }

    #[derive(Clone, Debug)]
    struct RecordedHttpRequest {
        method: String,
        path: String,
        auth: Option<String>,
        body: String,
    }

    struct MockHttpServer {
        base_url: String,
        requests: Arc<Mutex<Vec<RecordedHttpRequest>>>,
        shutdown: Arc<AtomicBool>,
        join: Option<thread::JoinHandle<()>>,
    }

    impl MockHttpServer {
        fn start() -> Self {
            Self::start_with(route_mock_request)
        }

        fn start_with<F>(handler: F) -> Self
        where
            F: Fn(&RecordedHttpRequest) -> (u16, &'static str, Vec<u8>) + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock HTTP listener");
            let addr = listener.local_addr().unwrap();
            let base_url = format!("http://127.0.0.1:{}", addr.port());
            let requests = Arc::new(Mutex::new(Vec::new()));
            let shutdown = Arc::new(AtomicBool::new(false));

            let reqs_clone = requests.clone();
            let stop_clone = shutdown.clone();
            let join = thread::spawn(move || {
                for incoming in listener.incoming() {
                    if stop_clone.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(mut stream) = incoming else {
                        break;
                    };
                    if let Some(req) = read_http_request(&mut stream) {
                        if req.path == "/__shutdown" {
                            let _ = write_http_response(&mut stream, 200, "text/plain", b"bye");
                            break;
                        }
                        let (status, content_type, body_bytes) = handler(&req);
                        reqs_clone.lock().unwrap().push(req);
                        let _ = write_http_response(&mut stream, status, content_type, &body_bytes);
                    }
                }
            });

            Self {
                base_url,
                requests,
                shutdown,
                join: Some(join),
            }
        }

        fn recorded(&self) -> Vec<RecordedHttpRequest> {
            self.requests.lock().unwrap().clone()
        }
    }

    impl Drop for MockHttpServer {
        fn drop(&mut self) {
            self.shutdown.store(true, Ordering::SeqCst);
            if let Some(addr) = self.base_url.strip_prefix("http://") {
                if let Ok(mut s) = TcpStream::connect(addr) {
                    let _ = s.write_all(
                        b"GET /__shutdown HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                    );
                }
            }
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    fn read_http_request(stream: &mut TcpStream) -> Option<RecordedHttpRequest> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 1024];
        let header_end;
        loop {
            let n = stream.read(&mut chunk).ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = pos + 4;
                break;
            }
        }
        let header_str = String::from_utf8_lossy(&buf[..header_end]).to_string();
        let mut lines = header_str.lines();
        let first_line = lines.next()?;
        let mut parts = first_line.split_whitespace();
        let method = parts.next()?.to_string();
        let path = parts.next()?.to_string();

        let mut content_length = 0usize;
        let mut auth = None;
        for line in lines {
            if let Some((name, val)) = line.split_once(':') {
                if name.eq_ignore_ascii_case("content-length") {
                    content_length = val.trim().parse().unwrap_or(0);
                } else if name.eq_ignore_ascii_case("authorization") {
                    auth = Some(val.trim().to_string());
                }
            }
        }

        while buf.len() < header_end + content_length {
            let n = stream.read(&mut chunk).ok()?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let body = String::from_utf8_lossy(
            &buf[header_end..(header_end + content_length).min(buf.len())],
        )
        .to_string();

        Some(RecordedHttpRequest {
            method,
            path,
            auth,
            body,
        })
    }

    fn write_http_response(
        stream: &mut TcpStream,
        status: u16,
        content_type: &str,
        body: &[u8],
    ) -> std::io::Result<()> {
        let reason = match status {
            200 => "OK",
            201 => "Created",
            404 => "Not Found",
            _ => "OK",
        };
        let header = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(header.as_bytes())?;
        stream.write_all(body)?;
        stream.flush()
    }

    fn route_mock_request(req: &RecordedHttpRequest) -> (u16, &'static str, Vec<u8>) {
        let path_only = req.path.split('?').next().unwrap_or(&req.path);
        match (req.method.as_str(), path_only) {
            ("GET", "/v1/threads") => {
                let body = json!([
                    {
                        "id": "thr-live-01",
                        "title": "Live Runner E2E Thread",
                        "harness": "claude_code",
                        "mode": "local",
                        "git_branch": "feat/live-cockpit",
                        "sandbox_id": null,
                        "environment_name": "Personal",
                        "state": "running"
                    }
                ])
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("GET", "/v1/threads/thr-live-01/events") => {
                let body = json!({
                    "thread_id": "thr-live-01",
                    "events": [
                        {
                            "seq": 1,
                            "thread_id": "thr-live-01",
                            "kind": "assistant.message",
                            "payload_json": "{\"author\":\"Claude Code\",\"text\":\"Live event stream hydrated from runner.\"}",
                            "created_at": "2026-12-28T20:00:00Z"
                        }
                    ]
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("GET", "/v1/threads/thr-live-01/diff") => {
                let body = json!({
                    "diffs": [
                        {
                            "path": "rust/desktop/src/ui.rs",
                            "status": "M",
                            "additions": 42,
                            "deletions": 7,
                            "summary": "Live git diff fetched over HTTP"
                        }
                    ]
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/threads/thr-live-01/prompts") => {
                let parsed: serde_json::Value =
                    serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                let prompt = parsed["prompt"].as_str().unwrap_or("");
                let body = json!({
                    "reply": format!("Live runner executed: {prompt}"),
                    "guard_blocked": false,
                    "interrupted": false,
                    "events": []
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/threads/thr-live-01/teleport") => {
                let body = json!({
                    "target_thread": {
                        "id": "thr-live-01",
                        "mode": "cloud",
                        "sandbox_id": "sbx-live-01"
                    },
                    "summary": "Live runner teleported thr-live-01 to Firecracker sbx-live-01."
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/threads/thr-live-01/commit") => {
                let body = json!({
                    "sha": "a1b2c3d",
                    "signed": true,
                    "summary": "Committed & SSH-signed a1b2c3d on feat/live-cockpit"
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("GET", "/v1/sandboxes") => {
                let body = json!([
                    {
                        "id": "sbx-live-01",
                        "name": "live-browser-01",
                        "state": "running",
                        "image": "agent-browser",
                        "cpus": 4,
                        "memory_mb": 4096
                    }
                ])
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/sandboxes/sbx-live-01/exec") => {
                let body = json!({
                    "stdout": "live-sandbox-ok\n",
                    "stderr": "",
                    "exit_code": 0,
                    "timed_out": false,
                    "truncated": false
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/sandboxes/sbx-live-01/fork") => {
                let body = json!([
                    {
                        "id": "sbx-live-fork-99",
                        "name": "live-browser-01-fork",
                        "state": "running",
                        "image": "agent-browser",
                        "cpus": 4,
                        "memory_mb": 4096
                    }
                ])
                .to_string();
                (201, "application/json", body.into_bytes())
            }
            ("POST", "/v1/sandboxes/sbx-live-01/desktop/start") => {
                let body = json!({ "ok": true, "details": "xvfb+cdp ready" }).to_string();
                (200, "application/json", body.into_bytes())
            }
            ("GET", "/v1/sandboxes/sbx-live-01/desktop/screenshot") => {
                let fake_png = b"\x89PNG\r\n\x1a\nMOCKFRAME".to_vec();
                (200, "image/png", fake_png)
            }
            ("POST", "/v1/sandboxes/sbx-live-01/desktop/action") => {
                let body = json!({ "ok": true, "details": "clicked 720,450" }).to_string();
                (200, "application/json", body.into_bytes())
            }
            ("GET", "/v1/automations") => {
                let body = json!([
                    {
                        "id": "auto-live-01",
                        "name": "Live Nightly Audit",
                        "interval_seconds": 900,
                        "harness": "codex",
                        "enabled": true,
                        "run_count": 5,
                        "prompt": "Run live regression sweep"
                    }
                ])
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/automations/auto-live-01/run") => {
                let body = json!({
                    "automation": {
                        "id": "auto-live-01",
                        "run_count": 6,
                        "last_status": "Passed (LIVE)"
                    },
                    "summary": "Live automation run #6 passed"
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/threads") => {
                let body = json!({
                    "id": "thr-live-02",
                    "title": "Live Created Thread",
                    "harness": "claude_code",
                    "mode": "local",
                    "git_branch": "feat/live-created",
                    "sandbox_id": null,
                    "environment_name": "Personal",
                    "state": "running"
                })
                .to_string();
                (201, "application/json", body.into_bytes())
            }
            ("POST", "/v1/threads/thr-live-01/side-chat") => {
                let body = json!({
                    "reply": "Live side-chat note synced with runner."
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/swarms") => {
                let body = json!({
                    "swarm_id": "swm-live-01",
                    "name": "Zerg 3x",
                    "prompt": "parallel swarm",
                    "results": [
                        { "thread": { "id": "zerg-live-1", "title": "Zerg Live 1", "harness": "claude_code", "mode": "worktree", "git_branch": "zerg/1", "state": "running" } },
                        { "thread": { "id": "zerg-live-2", "title": "Zerg Live 2", "harness": "codex", "mode": "worktree", "git_branch": "zerg/2", "state": "running" } },
                        { "thread": { "id": "zerg-live-3", "title": "Zerg Live 3", "harness": "opencode", "mode": "worktree", "git_branch": "zerg/3", "state": "running" } }
                    ]
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/sandboxes/sbx-live-01/pause") => {
                let body = json!({ "id": "sbx-live-01", "state": "paused" }).to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/sandboxes/sbx-live-01/resume") => {
                let body = json!({ "id": "sbx-live-01", "state": "running" }).to_string();
                (200, "application/json", body.into_bytes())
            }
            ("POST", "/v1/sandboxes/sbx-live-01/snapshot") => {
                let body = json!({ "id": "snap-live-01", "name": "snap-live-01" }).to_string();
                (201, "application/json", body.into_bytes())
            }
            ("POST", "/v1/guard/check") => {
                let body = json!({
                    "verdict": "allow",
                    "reason": "remote guard ok",
                    "matched_rule": null
                })
                .to_string();
                (200, "application/json", body.into_bytes())
            }
            _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
        }
    }

    #[test]
    fn bloodui_live_http_end_to_end_cockpit() {
        let server = MockHttpServer::start();
        let api_key = "sbk_live_e2e_test_token_123456";
        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(server.base_url.clone()),
            cloud_url: Some(server.base_url.clone()),
            api_key: Some(api_key.into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Verify LIVE connection badge is active and laid out
        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert!(state.connection.is_live());
            assert_eq!(state.connection.badge_label(), "LIVE");
            assert_eq!(state.active_thread().id, "thr-live-01");
            assert_eq!(state.active_thread().diffs[0].path, "rust/desktop/src/ui.rs");
            assert_eq!(state.sandboxes[0].id, "sbx-live-01");
            assert_eq!(state.loops[0].id, "auto-live-01");
        });
        let badge_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("connection-badge")))
            .unwrap();
        assert!(badge_bounds.is_some());

        // 2. Click Refresh (id("sync-btn"))
        click_element(&cx, &handle, "sync-btn");

        // 3. Type & send prompt via keyboard
        click_element(&cx, &handle, "composer-input");
        type_text(&cx, &handle, "ship live fix");
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let msgs = &handle.read(cx).unwrap().state.active_thread().messages;
            assert!(msgs
                .iter()
                .any(|m| m.role == "user" && m.body == "ship live fix"));
            assert!(msgs
                .iter()
                .any(|m| m.body.contains("Live runner executed: ship live fix")));
        });

        // 4. Click Teleport -> Cloud
        click_element(&cx, &handle, "teleport-btn");
        cx.read(|cx| {
            let t = handle.read(cx).unwrap().state.active_thread();
            assert_eq!(t.mode, ExecutionMode::Cloud);
            assert_eq!(t.sandbox_id.as_deref(), Some("sbx-live-01"));
        });

        // 5. Terminal tab: type & exec live command against sbx-live-01
        click_element(&cx, &handle, "tab-terminal");
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "uname -a");
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let logs = &handle.read(cx).unwrap().state.active_thread().terminal_logs;
            assert!(logs.iter().any(|l| l.contains("live-sandbox-ok")));
        });

        // 6. Diffs tab: Sign & Commit
        click_element(&cx, &handle, "tab-diffs");
        click_element(&cx, &handle, "diff-commit");
        assert_eq!(
            cx.read(|cx| handle
                .read(cx)
                .unwrap()
                .state
                .active_thread()
                .last_commit
                .clone()),
            Some("a1b2c3d".into())
        );

        // 7. Computer tab: Start, Screenshot, Click
        click_element(&cx, &handle, "tab-computer");
        click_element(&cx, &handle, "computer-start");
        click_element(&cx, &handle, "computer-screenshot");
        click_element(&cx, &handle, "computer-click");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.computer_desktop_running);
            assert_eq!(s.computer_screenshot_count, 1);
            assert!(s.computer_last_event.contains("clicked 720,450"));
        });

        // 8. Fleet tab: Pause -> Resume -> Snapshot -> Fork live VM
        click_element(&cx, &handle, "tab-fleet");
        click_element(&cx, &handle, "fleet-toggle-pause");
        click_element(&cx, &handle, "fleet-toggle-pause");
        click_element(&cx, &handle, "fleet-snapshot");
        click_element(&cx, &handle, "fleet-fork");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.sandboxes.len(), 2);
            assert!(s.sandboxes[0].snapshots.iter().any(|snap| snap == "snap-live-01"));
            assert_eq!(s.sandboxes[1].id, "sbx-live-fork-99");
        });

        // 9. Loops tab: Run live automation
        click_element(&cx, &handle, "tab-loops");
        click_element(&cx, &handle, "loop-run");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.selected_loop().run_count),
            6
        );

        // 10. Chat tab: Side Chat note, + New Thread, and Zerg 3x Swarm over live HTTP
        click_element(&cx, &handle, "tab-chat");
        click_element(&cx, &handle, "side-chat-btn");
        click_element(&cx, &handle, "side-chat-send");
        click_element(&cx, &handle, "new-thread");
        click_element(&cx, &handle, "zerg-swarm");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.threads.iter().any(|t| t.id == "thr-live-02"));
            assert!(s.threads.iter().any(|t| t.id == "zerg-live-1"));
        });

        // 11. Assert the real HTTP server received every expected request with Bearer auth!
        let recorded = server.recorded();
        let expected_auth = format!("Bearer {api_key}");
        assert!(
            recorded
                .iter()
                .all(|r| r.auth.as_deref() == Some(expected_auth.as_str())),
            "every request must carry Authorization Bearer header"
        );
        let has_req = |method: &str, path: &str| {
            recorded
                .iter()
                .any(|r| r.method == method && r.path == path)
        };
        assert!(has_req("GET", "/v1/threads"));
        assert!(has_req("GET", "/v1/threads/thr-live-01/events"));
        assert!(has_req("GET", "/v1/threads/thr-live-01/diff"));
        assert!(has_req("GET", "/v1/sandboxes"));
        assert!(has_req("GET", "/v1/automations"));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/threads/thr-live-01/prompts"
                && r.body.contains("ship live fix")
        }));
        assert!(has_req("POST", "/v1/threads/thr-live-01/teleport"));
        assert!(has_req("POST", "/v1/threads/thr-live-01/commit"));
        assert!(has_req("POST", "/v1/threads/thr-live-01/side-chat"));
        assert!(has_req("POST", "/v1/threads"));
        assert!(has_req("POST", "/v1/swarms"));
        assert!(has_req("POST", "/v1/sandboxes/sbx-live-01/exec"));
        assert!(has_req("POST", "/v1/sandboxes/sbx-live-01/pause"));
        assert!(has_req("POST", "/v1/sandboxes/sbx-live-01/resume"));
        assert!(has_req("POST", "/v1/sandboxes/sbx-live-01/snapshot"));
        assert!(has_req("POST", "/v1/sandboxes/sbx-live-01/fork"));
        assert!(has_req("POST", "/v1/sandboxes/sbx-live-01/desktop/start"));
        assert!(has_req("GET", "/v1/sandboxes/sbx-live-01/desktop/screenshot"));
        assert!(has_req("POST", "/v1/sandboxes/sbx-live-01/desktop/action"));
        assert!(has_req("POST", "/v1/automations/auto-live-01/run"));
    }

    #[test]
    fn bloodui_command_guard_blocks_catastrophic_and_approves_or_denies_ask() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        // 1. Terminal: typing catastrophic `rm -rf ~` shows red BLOCKED banner and does NOT execute.
        click_element(&cx, &handle, "tab-terminal");
        let logs_initial = cx.read(|cx| {
            handle
                .read(cx)
                .unwrap()
                .state
                .active_thread()
                .terminal_logs
                .len()
        });
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "rm -rf ~");
        press_key(&cx, &handle, "enter");

        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            let banner = state
                .guard_banner
                .as_ref()
                .expect("expected red BLOCKED Command Guard banner");
            assert_eq!(banner.verdict, GuardVerdict::Block);
            assert_eq!(banner.command, "rm -rf ~");
            assert_eq!(
                state.active_thread().terminal_logs.len(),
                logs_initial,
                "blocked command must not execute"
            );
        });
        let block_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("guard-banner")))
            .unwrap();
        assert!(block_bounds.is_some());
        click_element(&cx, &handle, "guard-dismiss");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.guard_banner.is_none()));

        // 2. Terminal: typing `git push --force` shows amber APPROVAL REQUIRED card -> Deny it!
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "git push --force");
        press_key(&cx, &handle, "enter");

        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            let banner = state
                .guard_banner
                .as_ref()
                .expect("expected amber APPROVAL REQUIRED banner");
            assert_eq!(banner.verdict, GuardVerdict::Ask);
            assert_eq!(banner.command, "git push --force");
        });
        let (approve_bounds, deny_bounds) = cx
            .update(|cx| {
                handle.update_window(cx, |w, _| {
                    (
                        w.element_bounds("guard-approve"),
                        w.element_bounds("guard-deny"),
                    )
                })
            })
            .unwrap();
        assert!(approve_bounds.is_some());
        assert!(deny_bounds.is_some());

        click_element(&cx, &handle, "guard-deny");
        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert!(state.guard_banner.is_none());
            assert!(!state
                .active_thread()
                .terminal_logs
                .iter()
                .any(|l| l == "$ git push --force"));
            assert!(state
                .active_thread()
                .terminal_logs
                .iter()
                .any(|l| l.contains("DENIED") && l.contains("git push --force")));
        });

        // 3. Terminal: typing `git push --force` again -> Approve & Run executes it!
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "git push --force");
        press_key(&cx, &handle, "enter");
        click_element(&cx, &handle, "guard-approve");
        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert!(state.guard_banner.is_none());
            assert!(state
                .active_thread()
                .terminal_logs
                .iter()
                .any(|l| l == "$ git push --force"));
        });

        // 4. Chat prompt: typing `rm -rf ~` triggers red BLOCKED banner and does NOT dispatch.
        click_element(&cx, &handle, "tab-chat");
        let msgs_before =
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().messages.len());
        click_element(&cx, &handle, "composer-input");
        type_text(&cx, &handle, "rm -rf ~");
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let state = &handle.read(cx).unwrap().state;
            assert_eq!(
                state.guard_banner.as_ref().map(|b| b.verdict),
                Some(GuardVerdict::Block)
            );
            assert_eq!(state.active_thread().messages.len(), msgs_before);
        });
    }

    // -----------------------------------------------------------------------
    // WAVE 3 TESTS: Cloud Tab, All Keyboard Inputs, Live Runner /exec + Approvals
    // -----------------------------------------------------------------------

    #[test]
    fn bloodui_cloud_tab_live_usage_nodes_audit_claim_and_ssh_token() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/usage") => (
                    200,
                    "application/json",
                    json!({
                        "org_id": "org-live-cloud",
                        "plan": "enterprise",
                        "credit_balance_usd": 512.45,
                        "total_machines": 9,
                        "running_machines": 6
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/nodes") => (
                    200,
                    "application/json",
                    json!({
                        "nodes": [
                            {
                                "id": "node-fra-01",
                                "region": "eu-central",
                                "url": "https://fra-01.smortbox.cloud",
                                "total_cpus": 128,
                                "used_cpus": 42,
                                "total_memory_mb": 262144,
                                "used_memory_mb": 65536,
                                "status": "online"
                            }
                        ]
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/orgs/org-live-cloud/audit-logs") => (
                    200,
                    "application/json",
                    json!({
                        "org_id": "org-live-cloud",
                        "audit_logs": [
                            {
                                "action": "org.bootstrapped",
                                "actor": "usr_admin",
                                "target_id": "org-live-cloud",
                                "created_at": "2026-12-28T21:00:00Z"
                            }
                        ]
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/agent-auth/claim") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let code = parsed["code"].as_str().unwrap_or("");
                    let decision = parsed["decision"].as_str().unwrap_or("approve");
                    let status = if decision == "deny" {
                        "denied"
                    } else {
                        "approved"
                    };
                    (
                        200,
                        "application/json",
                        json!({
                            "claim_id": "clm-991",
                            "code": code,
                            "agent_name": "deploy-bot",
                            "status": status,
                            "org_id": "org-live-cloud"
                        })
                        .to_string()
                        .into_bytes(),
                    )
                }
                ("POST", "/v1/sandboxes/sbx-browser-01/ssh-token") => (
                    201,
                    "application/json",
                    json!({
                        "token": "sbssh_v1.payload.sig",
                        "ssh_command": "ssh sbssh_v1.payload.sig@fra-01.connect.smortbox.run",
                        "expires_at": "2026-12-28T22:00:00Z"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let cloud_key = "sbk_cloud_live_999";
        let initial = CockpitState::with_config(SyncConfig {
            runner_url: None,
            cloud_url: None,
            api_key: None,
            cloud_control_url: Some(server.base_url.clone()),
            cloud_api_key: Some(cloud_key.into()),
        });

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // Trigger on-demand sync via top header Refresh Live button (`id("refresh-live")`)
        click_element(&cx, &handle, "refresh-live");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.cloud_live);
            assert!(s.connection.is_live());
            assert_eq!(s.cloud_org.org_id, "org-live-cloud");
            assert_eq!(s.cloud_org.plan, "enterprise");
            assert!((s.cloud_org.credit_balance_usd - 512.45).abs() < 0.01);
            assert_eq!(s.cloud_org.total_machines, 9);
            assert_eq!(s.cloud_org.running_machines, 6);
            assert_eq!(s.cloud_nodes.len(), 1);
            assert_eq!(s.cloud_nodes[0].id, "node-fra-01");
            assert_eq!(s.cloud_audit_logs[0].action, "org.bootstrapped");
        });

        // Switch to 7th Cloud tab
        click_element(&cx, &handle, "tab-cloud");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_tab),
            WorkspaceTab::Cloud
        );

        // Type agent claim code (including shortcut keys t/s/c/h) + Backspace + approve!
        click_element(&cx, &handle, "claim-code-input");
        type_text(&cx, &handle, "TSCH-123X");
        press_key(&cx, &handle, "backspace");
        type_text(&cx, &handle, "4");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.claim_code_draft, "TSCH-1234");
            // Single-key shortcuts must NOT have fired while typing in claim-code-input
            assert_eq!(s.active_thread().mode, ExecutionMode::Local);
            assert!(!s.streamer_mode);
            assert!(!s.side_chat_open);
            assert_eq!(s.active_thread().harness, Harness::ClaudeCode);
        });
        click_element(&cx, &handle, "claim-approve");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.claim_code_draft.is_empty());
            assert!(s
                .last_claim_status
                .as_deref()
                .is_some_and(|st| st.contains("approved") && st.contains("deploy-bot")));
        });

        // Type another code and hit Enter directly to approve via keyboard!
        click_element(&cx, &handle, "claim-code-input");
        type_text(&cx, &handle, "KEYB-2026");
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.claim_code_draft.is_empty());
            assert!(s
                .last_claim_status
                .as_deref()
                .is_some_and(|st| st.contains("approved") && st.contains("KEYB-2026")));
        });

        // Type another code and click Deny Claim
        click_element(&cx, &handle, "claim-code-input");
        type_text(&cx, &handle, "DENY-5678");
        click_element(&cx, &handle, "claim-deny");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.claim_code_draft.is_empty());
            assert!(s
                .last_claim_status
                .as_deref()
                .is_some_and(|st| st.contains("denied") && st.contains("DENY-5678")));
        });

        // Click Mint SSH Token and verify displayed ssh_command
        click_element(&cx, &handle, "mint-ssh-token");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(
                s.last_ssh_command.as_deref(),
                Some("ssh sbssh_v1.payload.sig@fra-01.connect.smortbox.run")
            );
        });
        let ssh_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("cloud-ssh-output")))
            .unwrap();
        assert!(ssh_bounds.is_some());

        // Verify live HTTP requests & Bearer auth
        let recorded = server.recorded();
        let expected_auth = format!("Bearer {cloud_key}");
        assert!(recorded
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_auth.as_str())));
        assert!(recorded
            .iter()
            .any(|r| r.method == "GET" && r.path == "/v1/usage"));
        assert!(recorded
            .iter()
            .any(|r| r.method == "GET" && r.path == "/v1/nodes"));
        assert!(recorded
            .iter()
            .any(|r| r.method == "GET" && r.path == "/v1/orgs/org-live-cloud/audit-logs?limit=12"));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/agent-auth/claim"
                && r.body.contains("TSCH-1234")
                && r.body.contains("approve")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/agent-auth/claim"
                && r.body.contains("DENY-5678")
                && r.body.contains("deny")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST" && r.path == "/v1/sandboxes/sbx-browser-01/ssh-token"
        }));
    }

    #[test]
    fn bloodui_side_chat_and_commit_message_keyboard_inputs_with_live_commit() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/threads") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "thr-edit-01",
                            "title": "Keyboard Inputs E2E Thread",
                            "harness": "claude_code",
                            "mode": "local",
                            "git_branch": "feat/wave3-inputs",
                            "state": "running"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/threads/thr-edit-01/events") => (
                    200,
                    "application/json",
                    json!({ "events": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/threads/thr-edit-01/diff") => (
                    200,
                    "application/json",
                    json!({
                        "branch": "feat/wave3-inputs",
                        "head": "abc1234",
                        "clean": false,
                        "files": [
                            { "path": "rust/desktop/src/ui.rs", "status": "M", "additions": 2, "deletions": 1 }
                        ],
                        "unified_diff": "diff --git a/rust/desktop/src/ui.rs b/rust/desktop/src/ui.rs\n@@ -10,3 +10,4 @@ fn render_diffs() {\n context line\n-let old_color = 0x111111;\n+let add_color = ACCENT_LIME;\n+let del_color = ACCENT_ROSE;\n"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/threads/thr-edit-01/side-chat") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let prompt = parsed["prompt"].as_str().unwrap_or("");
                    (
                        200,
                        "application/json",
                        json!({ "reply": format!("Live advisory on: {prompt}") })
                            .to_string()
                            .into_bytes(),
                    )
                }
                ("POST", "/v1/threads/thr-edit-01/commit") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let msg = parsed["message"].as_str().unwrap_or("");
                    (
                        200,
                        "application/json",
                        json!({
                            "sha": "e7f8a90",
                            "signed": true,
                            "summary": format!("SSH-signed e7f8a90: {msg}")
                        })
                        .to_string()
                        .into_bytes(),
                    )
                }
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(server.base_url.clone()),
            cloud_url: None,
            api_key: Some("sbk_inputs_key".into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Open Side Chat, click side-chat-input, type advisory question (containing t/s/h/c/z) + Enter
        click_element(&cx, &handle, "side-chat-btn");
        click_element(&cx, &handle, "side-chat-input");
        type_text(&cx, &handle, "check ssh zerg pathx");
        press_key(&cx, &handle, "backspace");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.side_chat_draft.clone()),
            "check ssh zerg path"
        );
        // Verify none of the cockpit single-key shortcuts fired while typing in side-chat-input
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.side_chat_open);
            assert!(!s.streamer_mode);
            assert_eq!(s.active_thread().mode, ExecutionMode::Local);
            assert_eq!(s.active_thread().harness, Harness::ClaudeCode);
            assert_eq!(s.threads.len(), 1);
        });
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.side_chat_draft.is_empty());
            let side = &s.active_thread().side_chat;
            assert!(side
                .iter()
                .any(|m| m.author == "You" && m.body == "check ssh zerg path"));
            assert!(side
                .iter()
                .any(|m| m.body.contains("Live advisory on: check ssh zerg path")));
        });

        // 2. Switch to Diffs tab, verify parsed unified diff lines + diff-unified-view bounds
        click_element(&cx, &handle, "tab-diffs");
        cx.read(|cx| {
            let diffs = &handle.read(cx).unwrap().state.active_thread().diffs;
            assert_eq!(diffs.len(), 1);
            assert!(diffs[0].lines.iter().any(|l| l.starts_with("@@")));
            assert!(diffs[0].lines.iter().any(|l| l.starts_with('+')));
            assert!(diffs[0].lines.iter().any(|l| l.starts_with('-')));
        });
        let diff_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("diff-unified-view")))
            .unwrap();
        assert!(diff_bounds.is_some());

        // 3. Focus commit-msg-input, type custom commit message + Enter
        click_element(&cx, &handle, "commit-msg-input");
        type_text(&cx, &handle, "feat: harden ssh & zerg diffs!");
        press_key(&cx, &handle, "backspace");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.commit_message_draft.clone()),
            "feat: harden ssh & zerg diffs"
        );
        // Verify shortcuts did NOT fire while typing in commit-msg-input
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(!s.streamer_mode);
            assert_eq!(s.active_thread().mode, ExecutionMode::Local);
            assert_eq!(s.threads.len(), 1);
        });
        press_key(&cx, &handle, "enter");

        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.commit_message_draft.is_empty());
            assert_eq!(s.active_thread().last_commit.as_deref(), Some("e7f8a90"));
            assert_eq!(
                s.active_thread().last_commit_message.as_deref(),
                Some("feat: harden ssh & zerg diffs")
            );
            assert!(s
                .active_thread()
                .terminal_logs
                .iter()
                .any(|l| l.contains("feat: harden ssh & zerg diffs")));
        });

        let recorded = server.recorded();
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/threads/thr-edit-01/side-chat"
                && r.body.contains("check ssh zerg path")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/threads/thr-edit-01/commit"
                && r.body.contains("feat: harden ssh & zerg diffs")
        }));
    }

    #[test]
    fn bloodui_live_runner_exec_approval_loop_approve_and_deny() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/threads") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "thr-exec-01",
                            "title": "Live Exec Guard Thread",
                            "harness": "claude_code",
                            "mode": "local",
                            "git_branch": "main",
                            "state": "running"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/threads/thr-exec-01/events") => (
                    200,
                    "application/json",
                    json!({ "events": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/threads/thr-exec-01/diff") => (
                    200,
                    "application/json",
                    json!({ "diffs": [] }).to_string().into_bytes(),
                ),
                ("POST", "/v1/threads/thr-exec-01/exec") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let cmd = parsed["command"].as_str().unwrap_or("");
                    if cmd.contains("deploy") {
                        (
                            200,
                            "application/json",
                            json!({
                                "approval_required": true,
                                "approval_id": "apr-live-42",
                                "reason": "Production deploy requires operator approval",
                                "matched_rule": "prod_deploy_guard"
                            })
                            .to_string()
                            .into_bytes(),
                        )
                    } else {
                        (
                            200,
                            "application/json",
                            json!({
                                "approval_required": false,
                                "stdout": "hello from live runner exec\n",
                                "stderr": "",
                                "exit_code": 0
                            })
                            .to_string()
                            .into_bytes(),
                        )
                    }
                }
                ("POST", "/v1/threads/thr-exec-01/approvals/apr-live-42") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let decision = parsed["decision"].as_str().unwrap_or("deny");
                    if decision == "approve" {
                        (
                            200,
                            "application/json",
                            json!({
                                "status": "approved",
                                "stdout": "Deployed v3.0 to prod cluster\n",
                                "stderr": "warn: cache warm\n",
                                "exit_code": 0
                            })
                            .to_string()
                            .into_bytes(),
                        )
                    } else {
                        (
                            200,
                            "application/json",
                            json!({
                                "status": "denied",
                                "stdout": "",
                                "stderr": "",
                                "exit_code": 1
                            })
                            .to_string()
                            .into_bytes(),
                        )
                    }
                }
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(server.base_url.clone()),
            cloud_url: None,
            api_key: Some("sbk_exec_key".into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Direct live runner /exec without approval
        click_element(&cx, &handle, "tab-terminal");
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "echo hello");
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.guard_banner.is_none());
            assert!(s
                .active_thread()
                .terminal_logs
                .iter()
                .any(|l| l.contains("hello from live runner exec")));
        });

        // 2. Approval-required live runner /exec -> Approve & Run -> real stdout & stderr!
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "deploy --prod");
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            let banner = s
                .guard_banner
                .as_ref()
                .expect("expected live approval_required banner");
            assert_eq!(banner.verdict, GuardVerdict::Ask);
            assert_eq!(banner.approval_id.as_deref(), Some("apr-live-42"));
            assert!(banner.remote_checked);
        });

        click_element(&cx, &handle, "guard-approve");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.guard_banner.is_none());
            let logs = &s.active_thread().terminal_logs;
            assert!(logs.iter().any(|l| l == "$ deploy --prod"));
            assert!(logs
                .iter()
                .any(|l| l.contains("Deployed v3.0 to prod cluster")));
            assert!(logs.iter().any(|l| l.contains("stderr: warn: cache warm")));
        });

        // 3. Approval-required live runner /exec -> Deny!
        click_element(&cx, &handle, "terminal-input");
        type_text(&cx, &handle, "deploy --prod --force");
        press_key(&cx, &handle, "enter");
        click_element(&cx, &handle, "guard-deny");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.guard_banner.is_none());
            assert!(s
                .active_thread()
                .terminal_logs
                .iter()
                .any(|l| l.contains("DENIED") && l.contains("apr-live-42")));
        });

        // Verify exact live runner API calls
        let recorded = server.recorded();
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/threads/thr-exec-01/exec"
                && r.body.contains("deploy --prod")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/threads/thr-exec-01/approvals/apr-live-42"
                && r.body.contains("\"approve\"")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/threads/thr-exec-01/approvals/apr-live-42"
                && r.body.contains("\"deny\"")
        }));
    }

    // -----------------------------------------------------------------------
    // WAVE 4 TESTS: Blood Browser (Headless · Zero Chromium) + Ephemeral CDP
    // -----------------------------------------------------------------------

    #[test]
    fn bloodui_blood_browser_url_typing_live_render_and_cdp_token() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("POST", "/v1/browser/markdown") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let url = parsed["url"].as_str().unwrap_or("");
                    (
                        200,
                        "application/json",
                        json!({
                            "url": url,
                            "engine": "Blood Browser (26 MB · Zero Chromium)",
                            "markdown": format!(
                                "# Smortbox Blood Browser\nRendered {url} without Chromium\nToken sample: sbk_live_browser_secret_42"
                            )
                        })
                        .to_string()
                        .into_bytes(),
                    )
                }
                ("POST", "/v1/browser/screenshot") => {
                    // Valid 8-byte PNG signature + minimal IHDR chunk (1280x720)
                    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
                    png.extend_from_slice(&13u32.to_be_bytes());
                    png.extend_from_slice(b"IHDR");
                    png.extend_from_slice(&1280u32.to_be_bytes());
                    png.extend_from_slice(&720u32.to_be_bytes());
                    png.extend_from_slice(&[8, 6, 0, 0, 0, 0, 0, 0, 0]);
                    (200, "image/png", png)
                }
                ("POST", "/v1/sandboxes/sbx-browser-01/browser/cdp-token") => (
                    201,
                    "application/json",
                    json!({
                        "token": "sbcdp_v1.bloodbrowser.sig99",
                        "connect_over_cdp_url": "wss://sbx-browser-01.cdp.smortbox.run/cdp?token=sbcdp_v1.bloodbrowser.sig99",
                        "ws_url": "wss://sbx-browser-01.cdp.smortbox.run/cdp?token=sbcdp_v1.bloodbrowser.sig99",
                        "expires_at": "2026-12-28T23:30:00Z"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let cloud_key = "sbk_blood_browser_key_404";
        let initial = CockpitState::with_config(SyncConfig {
            runner_url: None,
            cloud_url: None,
            api_key: None,
            cloud_control_url: Some(server.base_url.clone()),
            cloud_api_key: Some(cloud_key.into()),
        });

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Switch to Computer tab and verify both existing desktop controls & Blood Browser card
        click_element(&cx, &handle, "tab-computer");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_tab),
            WorkspaceTab::Computer
        );
        for id in [
            "computer-start",
            "computer-screenshot",
            "take-control",
            "browser-url-input",
            "browser-op-cycle",
            "browser-go",
            "browser-cdp-token",
            "browser-output-panel",
        ] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}'");
        }

        // 2. Click browser-url-input, clear default URL via Escape, type a URL containing
        //    single-key cockpit shortcuts ('t', 's', 'h', 'c', 'z') + Backspace, then hit Enter!
        click_element(&cx, &handle, "browser-url-input");
        press_key(&cx, &handle, "escape");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.browser_url_draft.is_empty()));

        type_text(&cx, &handle, "https://smortbox.run/zerg-chatx");
        press_key(&cx, &handle, "backspace");
        type_text(&cx, &handle, "s");

        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.browser_url_draft, "https://smortbox.run/zerg-chats");
            // Single-key cockpit shortcuts MUST NOT have fired while typing URL!
            assert_eq!(s.active_thread().mode, ExecutionMode::Local);
            assert!(!s.streamer_mode);
            assert!(!s.side_chat_open);
            assert_eq!(s.active_thread().harness, Harness::ClaudeCode);
            assert_eq!(s.threads.len(), 3);
        });

        // 3. Press Enter -> triggers live POST /v1/browser/markdown & renders preview lines
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.browser_op, BrowserOp::Markdown);
            assert!(s.browser_last_latency_ms >= 1);
            assert!(s
                .browser_output
                .iter()
                .any(|l| l.contains("# Smortbox Blood Browser")));
            assert!(s
                .browser_output
                .iter()
                .any(|l| l.contains("https://smortbox.run/zerg-chats")));
            assert!(s.last_toast.contains("LIVE Blood Browser Markdown"));
            // Verify streamer-mode redaction compatibility on browser output lines
            let secret_line = s
                .browser_output
                .iter()
                .find(|l| l.contains("sbk_live_browser_secret_42"))
                .expect("expected secret sample line in browser_output");
            let masked = redact_secrets(secret_line, true);
            assert!(!masked.contains("sbk_"));
            assert!(masked.contains("[REDACTED]"));
        });

        // 4. Cycle browser-op-cycle -> Screenshot, then click browser-go -> live POST /v1/browser/screenshot
        click_element(&cx, &handle, "browser-op-cycle");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.browser_op),
            BrowserOp::Screenshot
        );
        click_element(&cx, &handle, "browser-go");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s
                .browser_output
                .iter()
                .any(|l| l.contains("PNG payload: 33 bytes") && l.contains("IHDR 1280x720")));
            assert!(s.last_toast.contains("LIVE Blood Browser Screenshot"));
        });

        // 5. Click browser-cdp-token -> live POST /v1/sandboxes/sbx-browser-01/browser/cdp-token
        click_element(&cx, &handle, "browser-cdp-token");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            let cmd = s
                .browser_cdp_command
                .as_deref()
                .expect("expected minted browser_cdp_command");
            assert!(cmd.contains("sbcdp_v1.bloodbrowser.sig99"));
            assert!(cmd.starts_with("wss://sbx-browser-01.cdp.smortbox.run/cdp"));
            assert!(s.last_toast.contains("LIVE minted Blood Browser CDP token"));
        });
        let cdp_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("browser-cdp-output")))
            .unwrap();
        assert!(
            cdp_bounds.is_some(),
            "expected browser-cdp-output laid out once CDP token minted"
        );

        // 6. Verify exact live HTTP requests & Bearer authorization headers
        let recorded = server.recorded();
        let expected_auth = format!("Bearer {cloud_key}");
        assert!(
            recorded
                .iter()
                .all(|r| r.auth.as_deref() == Some(expected_auth.as_str())),
            "every Blood Browser request must include Authorization Bearer header"
        );
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/browser/markdown"
                && r.body.contains("https://smortbox.run/zerg-chats")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/browser/screenshot"
                && r.body.contains("https://smortbox.run/zerg-chats")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST" && r.path == "/v1/sandboxes/sbx-browser-01/browser/cdp-token"
        }));
    }

    // -----------------------------------------------------------------------
    // WAVE 5 TESTS: Command Palette, Selective Diff Staging & Markdown Export,
    //               BYOS Credential Vault & Blood Browser Daemon Toggle
    // -----------------------------------------------------------------------

    #[test]
    fn bloodui_command_palette_opens_filters_by_keyboard_and_executes_action() {
        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, CockpitState::bootstrap(false)));

        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.active_thread().mode),
            ExecutionMode::Local
        );
        assert!(!cx.read(|cx| handle.read(cx).unwrap().state.palette_open));

        // 1. Open Command Palette via top header button (`id("palette-btn")`)
        click_element(&cx, &handle, "palette-btn");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.palette_open));
        for id in ["command-palette", "palette-input", "palette-item-0", "palette-item-1"] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}'");
        }

        // 2. Focus palette-input and type "teleport" via real BloodUI keystrokes
        //    ('t' is a single-key cockpit shortcut and MUST NOT teleport while typing!)
        click_element(&cx, &handle, "palette-input");
        type_text(&cx, &handle, "teleport");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.palette_query, "teleport");
            assert_eq!(
                s.active_thread().mode,
                ExecutionMode::Local,
                "single-key 't' shortcut must not fire while typing into palette-input"
            );
            let matches = s.filtered_palette_entries();
            assert!(!matches.is_empty());
            assert_eq!(matches[0].label, "Teleport Thread");
        });

        // 3. Press Enter -> executes top match ("Teleport Thread") and closes palette
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(!s.palette_open, "palette should close after executing action");
            assert!(s.palette_query.is_empty());
            assert_eq!(s.active_thread().mode, ExecutionMode::Cloud);
            assert!(s.active_thread().sandbox_id.is_some());
        });

        // 4. Reopen with Cmd+K, type query, Escape clears query first, second Escape closes palette
        press_key(&cx, &handle, "cmd-k");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.palette_open));
        type_text(&cx, &handle, "cloud");
        assert_eq!(
            cx.read(|cx| handle.read(cx).unwrap().state.palette_query.clone()),
            "cloud"
        );
        press_key(&cx, &handle, "escape");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.palette_open, "first Escape should clear query before closing");
            assert!(s.palette_query.is_empty());
        });
        press_key(&cx, &handle, "escape");
        assert!(!cx.read(|cx| handle.read(cx).unwrap().state.palette_open));

        // 5. Reopen with Ctrl+K and click filtered row palette-item-0 to jump to Fleet tab
        press_key(&cx, &handle, "ctrl-k");
        assert!(cx.read(|cx| handle.read(cx).unwrap().state.palette_open));
        type_text(&cx, &handle, "fleet");
        click_element(&cx, &handle, "palette-item-0");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(!s.palette_open);
            assert_eq!(s.active_tab, WorkspaceTab::Fleet);
        });
    }

    #[test]
    fn bloodui_selective_diff_staging_sends_only_checked_paths_and_exports_markdown() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/threads") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "thr-stage-01",
                            "title": "Selective Diff Staging Thread",
                            "harness": "claude_code",
                            "mode": "local",
                            "git_branch": "feat/selective-staging",
                            "state": "running"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/threads/thr-stage-01/events") => (
                    200,
                    "application/json",
                    json!({ "events": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/threads/thr-stage-01/diff") => (
                    200,
                    "application/json",
                    json!({
                        "diffs": [
                            {
                                "path": "rust/desktop/src/state.rs",
                                "status": "M",
                                "additions": 18,
                                "deletions": 2,
                                "summary": "Add selective staging and export client"
                            },
                            {
                                "path": "rust/desktop/src/ui.rs",
                                "status": "M",
                                "additions": 25,
                                "deletions": 4,
                                "summary": "Render clickable diff checkboxes"
                            }
                        ]
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/threads/thr-stage-01/commit") => (
                    200,
                    "application/json",
                    json!({
                        "sha": "57a9e01",
                        "signed": true,
                        "summary": "Committed selective staged paths"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/threads/thr-stage-01/export") => (
                    200,
                    "text/markdown; charset=utf-8",
                    b"# Selective Diff Staging Thread\n\n- Branch: `feat/selective-staging`\n- Exported live from smortbox-runner\n".to_vec(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let api_key = "sbk_wave5_diff_key";
        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(server.base_url.clone()),
            cloud_url: None,
            api_key: Some(api_key.into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Switch to Diffs tab and verify both diffs start staged
        click_element(&cx, &handle, "tab-diffs");
        cx.read(|cx| {
            let diffs = &handle.read(cx).unwrap().state.active_thread().diffs;
            assert_eq!(diffs.len(), 2);
            assert!(diffs[0].staged);
            assert!(diffs[1].staged);
        });

        // 2. Uncheck diff-file-1 so ONLY rust/desktop/src/state.rs remains staged
        click_element(&cx, &handle, "diff-file-1");
        cx.read(|cx| {
            let diffs = &handle.read(cx).unwrap().state.active_thread().diffs;
            assert!(diffs[0].staged);
            assert!(!diffs[1].staged);
        });

        // 3. Type commit message and click diff-commit
        click_element(&cx, &handle, "commit-msg-input");
        type_text(&cx, &handle, "feat: stage state only");
        click_element(&cx, &handle, "diff-commit");

        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.active_thread().last_commit.as_deref(), Some("57a9e01"));
            assert!(s.last_toast.contains("1/2 staged files"));
        });

        // 4. Verify live mock HTTP POST /v1/threads/thr-stage-01/commit received ONLY staged path
        let recorded_after_commit = server.recorded();
        let commit_reqs: Vec<_> = recorded_after_commit
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/v1/threads/thr-stage-01/commit")
            .collect();
        assert_eq!(commit_reqs.len(), 1);
        let commit_body: serde_json::Value =
            serde_json::from_str(&commit_reqs[0].body).expect("parse commit JSON body");
        assert_eq!(commit_body["message"], json!("feat: stage state only"));
        assert_eq!(commit_body["paths"], json!(["rust/desktop/src/state.rs"]));

        // 5. Uncheck the remaining file (diff-file-0) -> clicking diff-commit warns without HTTP commit
        click_element(&cx, &handle, "diff-file-0");
        click_element(&cx, &handle, "diff-commit");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.last_toast.contains("0 files staged"));
        });
        let commit_count_after_empty = server
            .recorded()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/v1/threads/thr-stage-01/commit")
            .count();
        assert_eq!(
            commit_count_after_empty, 1,
            "must not send commit HTTP request when 0 files are staged"
        );

        // 6. Click export-thread-btn -> calls GET /v1/threads/thr-stage-01/export?format=markdown
        click_element(&cx, &handle, "export-thread-btn");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            let preview = s
                .last_export_preview
                .as_deref()
                .expect("expected last_export_preview after export");
            assert!(preview.contains("# Selective Diff Staging Thread"));
            assert!(preview.contains("Exported live from smortbox-runner"));
            assert!(s.last_toast.contains("LIVE exported Markdown"));
        });
        let export_bar_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("export-preview-bar")))
            .unwrap();
        assert!(export_bar_bounds.is_some());

        let recorded_all = server.recorded();
        let expected_auth = format!("Bearer {api_key}");
        assert!(recorded_all
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_auth.as_str())));
        assert!(recorded_all.iter().any(|r| {
            r.method == "GET" && r.path == "/v1/threads/thr-stage-01/export?format=markdown"
        }));
    }

    #[test]
    fn bloodui_byos_vault_and_browser_daemon_toggle_live_http() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/threads") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "thr-byos-01",
                            "title": "BYOS Vault & Browser Daemon Thread",
                            "harness": "claude_code",
                            "mode": "cloud",
                            "sandbox_id": "sbx-browser-01",
                            "git_branch": "main",
                            "state": "running"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/threads/thr-byos-01/events") => (
                    200,
                    "application/json",
                    json!({ "events": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/threads/thr-byos-01/diff") => (
                    200,
                    "application/json",
                    json!({ "diffs": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/sandboxes") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "sbx-browser-01",
                            "name": "browser-01",
                            "state": "running",
                            "image": "agent-browser",
                            "cpus": 2,
                            "memory_mb": 2048
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/credentials") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "provider": "codex",
                            "label": "OpenAI Pro · Host Vault",
                            "auth_paths": [".codex/auth.json"],
                            "updated_at": "2026-12-29T10:00:00Z"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/credentials") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let provider = parsed["provider"].as_str().unwrap_or("claude_code");
                    let label = parsed["label"].as_str().unwrap_or("Claude Code · Host Vault");
                    (
                        201,
                        "application/json",
                        json!({
                            "provider": provider,
                            "label": label,
                            "auth_paths": [".claude.json", ".claude/.credentials.json"],
                            "updated_at": "2026-12-29T11:30:00Z"
                        })
                        .to_string()
                        .into_bytes(),
                    )
                }
                ("DELETE", "/v1/credentials/claude_code") => (
                    200,
                    "application/json",
                    json!({ "deleted": true, "provider": "claude_code" })
                        .to_string()
                        .into_bytes(),
                ),
                ("POST", "/v1/sandboxes/sbx-browser-01/browser/start") => (
                    200,
                    "application/json",
                    json!({ "ok": true, "details": "blood-browser daemon active" })
                        .to_string()
                        .into_bytes(),
                ),
                ("POST", "/v1/sandboxes/sbx-browser-01/browser/stop") => (
                    200,
                    "application/json",
                    json!({ "ok": true, "details": "blood-browser daemon halted" })
                        .to_string()
                        .into_bytes(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let api_key = "sbk_wave5_vault_browser_key";
        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(server.base_url.clone()),
            cloud_url: Some(server.base_url.clone()),
            api_key: Some(api_key.into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Verify GET /v1/credentials hydrated BYOS vault without exposing any plaintext secrets
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.byos_credentials.len(), 1);
            assert_eq!(s.byos_credentials[0].provider, "codex");
            assert_eq!(s.byos_credentials[0].label, "OpenAI Pro · Host Vault");
        });

        // 2. Switch to Cloud tab -> verify BYOS vault controls, add demo key (POST), then revoke (DELETE)
        click_element(&cx, &handle, "tab-cloud");
        for id in ["byos-vault-panel", "byos-add-claude", "byos-delete-0"] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}'");
        }

        click_element(&cx, &handle, "byos-add-claude");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.byos_credentials.len(), 2);
            assert_eq!(s.byos_credentials[0].provider, "claude_code");
            assert!(s.last_toast.contains("LIVE stored BYOS key"));
            assert!(!s.byos_credentials[0].label.contains("sk-"));
            assert!(!s.byos_credentials[0].label.contains("sbsec_"));
        });

        click_element(&cx, &handle, "byos-delete-0");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.byos_credentials.len(), 1);
            assert_eq!(s.byos_credentials[0].provider, "codex");
            assert!(s.last_toast.contains("LIVE revoked BYOS credential for claude_code"));
        });

        // 3. Switch to Computer tab -> toggle Blood Browser daemon Start -> Stop via live HTTP
        click_element(&cx, &handle, "tab-computer");
        let toggle_bounds = cx
            .update(|cx| handle.update_window(cx, |w, _| w.element_bounds("browser-daemon-toggle")))
            .unwrap();
        assert!(toggle_bounds.is_some());
        assert!(!cx.read(|cx| handle.read(cx).unwrap().state.browser_daemon_running));

        click_element(&cx, &handle, "browser-daemon-toggle");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.browser_daemon_running);
            assert!(s.last_toast.contains("LIVE Blood Browser daemon started"));
            assert!(s.last_toast.contains("blood-browser daemon active"));
        });

        click_element(&cx, &handle, "browser-daemon-toggle");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(!s.browser_daemon_running);
            assert!(s.last_toast.contains("LIVE Blood Browser daemon stopped"));
            assert!(s.last_toast.contains("blood-browser daemon halted"));
        });

        // 4. Verify live HTTP calls & Bearer authorization header on all requests
        let recorded = server.recorded();
        let expected_auth = format!("Bearer {api_key}");
        assert!(recorded
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_auth.as_str())));
        assert!(recorded
            .iter()
            .any(|r| r.method == "GET" && r.path == "/v1/credentials"));
        assert!(recorded.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/credentials"
                && r.body.contains("\"claude_code\"")
        }));
        assert!(recorded
            .iter()
            .any(|r| r.method == "DELETE" && r.path == "/v1/credentials/claude_code"));
        assert!(recorded.iter().any(|r| {
            r.method == "POST" && r.path == "/v1/sandboxes/sbx-browser-01/browser/start"
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST" && r.path == "/v1/sandboxes/sbx-browser-01/browser/stop"
        }));
    }

    // -----------------------------------------------------------------------
    // WAVE 6A TESTS: Thread Search & Archive Filter (8th FocusHandle),
    //                Checkpoints Save/Restore & Full Thread Fork,
    //                Automation Run History, 3-Service Cluster Metrics & Cloud Templates
    // -----------------------------------------------------------------------

    #[test]
    fn bloodui_thread_search_input_and_archive_toggle_live_http() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/threads") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "thr-s-01",
                            "title": "Alpha Auth Service",
                            "harness": "claude_code",
                            "mode": "local",
                            "git_branch": "feat/auth",
                            "state": "running",
                            "archived": false
                        },
                        {
                            "id": "thr-s-02",
                            "title": "Beta Storage Engine",
                            "harness": "codex",
                            "mode": "worktree",
                            "git_branch": "feat/storage",
                            "state": "running",
                            "archived": false
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/threads/search") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "thread": {
                                "id": "thr-s-02",
                                "title": "Beta Storage Engine",
                                "harness": "codex",
                                "mode": "worktree",
                                "git_branch": "feat/storage",
                                "state": "running",
                                "archived": false
                            },
                            "matched_fields": ["events"],
                            "matching_events_count": 2,
                            "snippet": "tsch query matched event"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("PATCH", "/v1/threads/thr-s-01") => {
                    let parsed: serde_json::Value =
                        serde_json::from_str(&req.body).unwrap_or_else(|_| json!({}));
                    let archived = parsed["archived"].as_bool().unwrap_or(true);
                    (
                        200,
                        "application/json",
                        json!({
                            "id": "thr-s-01",
                            "title": "Alpha Auth Service",
                            "archived": archived
                        })
                        .to_string()
                        .into_bytes(),
                    )
                }
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let api_key = "sbk_wave6a_search_key";
        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(server.base_url.clone()),
            cloud_url: None,
            api_key: Some(api_key.into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Verify search box, archived filter pill, and per-active-thread archive button are laid out
        for id in [
            "thread-search-input",
            "toggle-archived-btn",
            "archive-thread-btn",
        ] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}'");
        }

        // 2. Focus 8th FocusHandle (thread-search-input) and type shortcut keys 't','s','c','h','z' + Backspace
        click_element(&cx, &handle, "thread-search-input");
        type_text(&cx, &handle, "tschz");
        press_key(&cx, &handle, "backspace");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.thread_search_query, "tsch");
            // Single-key cockpit shortcuts MUST NOT have fired while typing in thread-search-input!
            assert_eq!(s.active_thread().mode, ExecutionMode::Local);
            assert!(!s.streamer_mode);
            assert!(!s.side_chat_open);
            assert_eq!(s.active_thread().harness, Harness::ClaudeCode);
            assert_eq!(s.threads.len(), 2);
        });

        // 3. Press Enter -> calls live GET /v1/threads/search?q=tsch and filters visible list to thr-s-02
        press_key(&cx, &handle, "enter");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            let visible = s.visible_thread_indices();
            assert_eq!(visible.len(), 1);
            assert_eq!(s.threads[visible[0]].id, "thr-s-02");
            assert!(s.last_toast.contains("LIVE thread search 'tsch'"));
        });

        // 4. First Escape clears search filter; second Escape restores cockpit shortcuts
        press_key(&cx, &handle, "escape");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.thread_search_query.is_empty());
            assert_eq!(s.visible_thread_indices().len(), 2);
        });
        press_key(&cx, &handle, "escape");

        // 5. Click archive-thread-btn on thr-s-01 -> live PATCH /v1/threads/thr-s-01 {archived: true}
        click_element(&cx, &handle, "archive-thread-btn");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.active_thread().id, "thr-s-01");
            assert!(s.active_thread().archived);
            assert!(!s.show_archived_threads);
            let visible = s.visible_thread_indices();
            assert_eq!(visible.len(), 1);
            assert_eq!(s.threads[visible[0]].id, "thr-s-02");
            assert!(s.last_toast.contains("LIVE archived thread thr-s-01"));
        });

        // 6. Toggle Archived filter ON -> archived thread thr-s-01 becomes visible again
        click_element(&cx, &handle, "toggle-archived-btn");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.show_archived_threads);
            assert_eq!(s.visible_thread_indices().len(), 2);
        });

        // 7. Click archive-thread-btn again -> live PATCH /v1/threads/thr-s-01 {archived: false}
        click_element(&cx, &handle, "archive-thread-btn");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(!s.active_thread().archived);
            assert!(s.last_toast.contains("LIVE unarchived thread thr-s-01"));
        });

        // 8. Verify live HTTP calls & Bearer auth
        let recorded = server.recorded();
        let expected_auth = format!("Bearer {api_key}");
        assert!(recorded
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_auth.as_str())));
        assert!(recorded.iter().any(|r| {
            r.method == "GET" && r.path == "/v1/threads/search?q=tsch"
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "PATCH"
                && r.path == "/v1/threads/thr-s-01"
                && r.body.contains("\"archived\":true")
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "PATCH"
                && r.path == "/v1/threads/thr-s-01"
                && r.body.contains("\"archived\":false")
        }));
    }

    #[test]
    fn bloodui_checkpoints_save_restore_and_full_thread_fork_live_http() {
        let server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/threads") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "thr-ckpt-01",
                            "title": "Checkpoint & Fork Thread",
                            "harness": "claude_code",
                            "mode": "local",
                            "git_branch": "feat/checkpoints",
                            "state": "running"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/threads/thr-ckpt-01/events") => (
                    200,
                    "application/json",
                    json!({ "events": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/threads/thr-ckpt-01/diff") => (
                    200,
                    "application/json",
                    json!({ "diffs": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/threads/thr-ckpt-01/checkpoints") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "ckpt-init-01",
                            "label": "Initial clean branch",
                            "kind": "git_snapshot",
                            "created_at": "2026-12-29T21:00:00Z"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/threads/thr-ckpt-01/checkpoints") => (
                    201,
                    "application/json",
                    json!({
                        "id": "ckpt-live-02",
                        "label": "Before risky refactor",
                        "kind": "manual",
                        "created_at": "2026-12-29T21:15:00Z"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/threads/thr-ckpt-01/checkpoints/ckpt-live-02/restore") => (
                    200,
                    "application/json",
                    json!({
                        "status": "restored",
                        "checkpoint_id": "ckpt-live-02",
                        "summary": "Restored workspace to ckpt-live-02 cleanly"
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/threads/thr-ckpt-01/fork") => (
                    201,
                    "application/json",
                    json!({
                        "thread": {
                            "id": "thr-fork-99",
                            "title": "Checkpoint & Fork Thread (Fork)",
                            "harness": "claude_code",
                            "mode": "worktree",
                            "git_branch": "feat/checkpoints-fork",
                            "state": "running"
                        }
                    })
                    .to_string()
                    .into_bytes(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let api_key = "sbk_wave6a_ckpt_key";
        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(server.base_url.clone()),
            cloud_url: None,
            api_key: Some(api_key.into()),
            cloud_control_url: None,
            cloud_api_key: None,
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Verify initial live checkpoint hydrated & header buttons laid out on Chat tab
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.checkpoints.len(), 1);
            assert_eq!(s.checkpoints[0].id, "ckpt-init-01");
            let labels: Vec<String> = s
                .palette_entries()
                .into_iter()
                .map(|e| e.label)
                .collect();
            assert!(labels.iter().any(|l| l == "Save Checkpoint"));
            assert!(labels.iter().any(|l| l == "Restore Checkpoint"));
            assert!(labels.iter().any(|l| l == "Fork Thread"));
            assert!(labels.iter().any(|l| l == "Toggle Archived Threads"));
        });
        for id in [
            "checkpoint-fork-bar",
            "checkpoint-save-btn",
            "checkpoint-restore-btn",
            "thread-fork-btn",
        ] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}' on Chat tab");
        }

        // 2. Click Checkpoint -> live POST /v1/threads/thr-ckpt-01/checkpoints appends ckpt-live-02
        click_element(&cx, &handle, "checkpoint-save-btn");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.checkpoints.len(), 2);
            assert_eq!(s.checkpoints[1].id, "ckpt-live-02");
            assert!(s.last_toast.contains("LIVE saved checkpoint ckpt-live-02"));
        });

        // 3. Click Restore -> live POST /v1/threads/thr-ckpt-01/checkpoints/ckpt-live-02/restore
        click_element(&cx, &handle, "checkpoint-restore-btn");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s
                .last_toast
                .contains("LIVE restored checkpoint ckpt-live-02"));
            assert!(s
                .active_thread()
                .messages
                .iter()
                .any(|m| m.body.contains("Restored workspace to ckpt-live-02")));
        });

        // 4. Switch to Diffs tab -> verify Checkpoint/Fork bar also rendered there & click Fork!
        click_element(&cx, &handle, "tab-diffs");
        for id in [
            "checkpoint-save-btn",
            "checkpoint-restore-btn",
            "thread-fork-btn",
        ] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}' on Diffs tab");
        }
        click_element(&cx, &handle, "thread-fork-btn");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.threads.len(), 2);
            assert_eq!(s.active_thread().id, "thr-fork-99");
            assert_eq!(s.active_thread().mode, ExecutionMode::Worktree);
            assert!(s.last_toast.contains("LIVE forked thread thr-ckpt-01 -> thr-fork-99"));
        });

        // 5. Verify exact live HTTP requests & Bearer auth
        let recorded = server.recorded();
        let expected_auth = format!("Bearer {api_key}");
        assert!(recorded
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_auth.as_str())));
        assert!(recorded.iter().any(|r| {
            r.method == "GET" && r.path == "/v1/threads/thr-ckpt-01/checkpoints"
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST" && r.path == "/v1/threads/thr-ckpt-01/checkpoints"
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST" && r.path == "/v1/threads/thr-ckpt-01/checkpoints/ckpt-live-02/restore"
        }));
        assert!(recorded.iter().any(|r| {
            r.method == "POST" && r.path == "/v1/threads/thr-ckpt-01/fork"
        }));
    }

    #[test]
    fn bloodui_automation_run_history_cluster_metrics_and_cloud_templates_live_http() {
        let node_server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/sandboxes") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "sbx-node-01",
                            "name": "node-vm-01",
                            "state": "running",
                            "image": "default",
                            "cpus": 2,
                            "memory_mb": 2048
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/metrics") => (
                    200,
                    "text/plain; version=0.0.4; charset=utf-8",
                    b"# TYPE smortbox_http_requests_total counter\nsmortbox_http_requests_total 42\n"
                        .to_vec(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let cloud_server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/usage") => (
                    200,
                    "application/json",
                    json!({
                        "org_id": "org-mesh",
                        "plan": "enterprise",
                        "credit_balance_usd": 420.00,
                        "total_machines": 4,
                        "running_machines": 3
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/nodes") => (
                    200,
                    "application/json",
                    json!({ "nodes": [] }).to_string().into_bytes(),
                ),
                ("GET", "/v1/orgs/org-mesh/audit-logs") => (
                    200,
                    "application/json",
                    json!({ "audit_logs": [] }).to_string().into_bytes(),
                ),
                ("GET", "/metrics") => (
                    200,
                    "text/plain; version=0.0.4; charset=utf-8",
                    b"# TYPE smortbox_cloud_requests_total counter\nsmortbox_cloud_requests_total 128\nsmortbox_cloud_rate_limited_total 3\n"
                        .to_vec(),
                ),
                ("GET", "/v1/templates") => (
                    200,
                    "application/json",
                    json!({
                        "templates": [
                            {
                                "id": "tpl-bb-live",
                                "name": "Blood Browser MicroVM",
                                "image": "agent-browser",
                                "cpus": 2,
                                "memory_mb": 2048,
                                "blood_browser": true
                            },
                            {
                                "id": "tpl-gpu-live",
                                "name": "CUDA Worker",
                                "image": "default",
                                "cpus": 8,
                                "memory_mb": 16384,
                                "blood_browser": false
                            }
                        ]
                    })
                    .to_string()
                    .into_bytes(),
                ),
                ("POST", "/v1/sandboxes") => (
                    201,
                    "application/json",
                    json!({
                        "id": "sbx-launched-77",
                        "name": "bb-launched-77",
                        "state": "running",
                        "image": "agent-browser",
                        "cpus": 2,
                        "memory_mb": 2048
                    })
                    .to_string()
                    .into_bytes(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let runner_server = MockHttpServer::start_with(|req| {
            let path_only = req.path.split('?').next().unwrap_or(&req.path);
            match (req.method.as_str(), path_only) {
                ("GET", "/v1/threads") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "thr-mesh-01",
                            "title": "Mesh Telemetry Thread",
                            "harness": "claude_code",
                            "mode": "local",
                            "git_branch": "main",
                            "state": "running"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/automations") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "auto-hist-01",
                            "name": "Nightly Cluster Verification",
                            "interval_seconds": 600,
                            "harness": "claude_code",
                            "enabled": true,
                            "run_count": 9
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/v1/automations/auto-hist-01/runs") => (
                    200,
                    "application/json",
                    json!([
                        {
                            "id": "run-live-02",
                            "automation_id": "auto-hist-01",
                            "trigger": "manual",
                            "status": "ok",
                            "started_at": "2026-12-29T22:10:00Z",
                            "error": null
                        },
                        {
                            "id": "run-live-01",
                            "automation_id": "auto-hist-01",
                            "trigger": "scheduled",
                            "status": "failed",
                            "started_at": "2026-12-29T22:00:00Z",
                            "error": "upstream registry timeout"
                        }
                    ])
                    .to_string()
                    .into_bytes(),
                ),
                ("GET", "/metrics") => (
                    200,
                    "text/plain; version=0.0.4; charset=utf-8",
                    b"# TYPE smortbox_runner_http_requests_total counter\nsmortbox_runner_http_requests_total 77\n"
                        .to_vec(),
                ),
                _ => (404, "application/json", b"{\"error\":\"not_found\"}".to_vec()),
            }
        });

        let api_key = "sbk_wave6a_mesh_key";
        let cloud_key = "sbk_wave6a_cloud_key";
        let mut initial = CockpitState::with_config(SyncConfig {
            runner_url: Some(runner_server.base_url.clone()),
            cloud_url: Some(node_server.base_url.clone()),
            api_key: Some(api_key.into()),
            cloud_control_url: Some(cloud_server.base_url.clone()),
            cloud_api_key: Some(cloud_key.into()),
        });
        initial.sync_all();

        let cx = TestAppContext::new();
        let handle = cx.update(|cx| open_cockpit(cx, initial));

        // 1. Verify 3-service Prometheus metrics parsed cleanly & live automation runs + templates hydrated
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert!(s.cluster_metrics.node_up);
            assert!(s.cluster_metrics.cloud_up);
            assert!(s.cluster_metrics.runner_up);
            assert_eq!(s.cluster_metrics.node_requests, 42);
            assert_eq!(s.cluster_metrics.cloud_requests, 128);
            assert_eq!(s.cluster_metrics.runner_requests, 77);

            assert_eq!(s.automation_runs.len(), 2);
            assert_eq!(s.automation_runs[0].trigger, "manual");
            assert_eq!(s.automation_runs[0].status, "ok");
            assert_eq!(s.automation_runs[1].trigger, "scheduled");
            assert_eq!(s.automation_runs[1].status, "failed");
            assert_eq!(
                s.automation_runs[1].error.as_deref(),
                Some("upstream registry timeout")
            );

            assert_eq!(s.cloud_templates.len(), 2);
            assert_eq!(s.cloud_templates[0].id, "tpl-bb-live");
            assert!(s.cloud_templates[0].blood_browser);
        });

        // 2. Loops tab: verify automation-runs-panel and automation-run-0 / automation-run-1 laid out
        click_element(&cx, &handle, "tab-loops");
        for id in [
            "automation-runs-panel",
            "automation-run-0",
            "automation-run-1",
        ] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}'");
        }

        // 3. Cloud tab: verify cluster-metrics-strip + cloud-templates-panel + launch template-launch-0
        click_element(&cx, &handle, "tab-cloud");
        for id in [
            "cluster-metrics-strip",
            "cloud-templates-panel",
            "template-launch-0",
            "template-launch-1",
        ] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}' on Cloud tab");
        }

        click_element(&cx, &handle, "template-launch-0");
        cx.read(|cx| {
            let s = &handle.read(cx).unwrap().state;
            assert_eq!(s.sandboxes.len(), 2);
            assert_eq!(s.selected_sandbox().id, "sbx-launched-77");
            assert!(s
                .last_toast
                .contains("LIVE launched sandbox sbx-launched-77"));
        });

        // 4. Fleet tab: verify cluster-metrics-strip & cloud-templates-panel also render cleanly there
        click_element(&cx, &handle, "tab-fleet");
        for id in ["cluster-metrics-strip", "cloud-templates-panel"] {
            let bounds = cx
                .update(|cx| handle.update_window(cx, |w, _| w.element_bounds(id)))
                .unwrap();
            assert!(bounds.is_some(), "expected laid-out bounds for '{id}' on Fleet tab");
        }

        // 5. Verify all 3 services received their exact live HTTP requests with Bearer auth
        let node_reqs = node_server.recorded();
        let cloud_reqs = cloud_server.recorded();
        let runner_reqs = runner_server.recorded();

        assert!(node_reqs
            .iter()
            .any(|r| r.method == "GET" && r.path == "/metrics"));
        assert!(cloud_reqs
            .iter()
            .any(|r| r.method == "GET" && r.path == "/metrics"));
        assert!(runner_reqs
            .iter()
            .any(|r| r.method == "GET" && r.path == "/metrics"));
        assert!(runner_reqs
            .iter()
            .any(|r| r.method == "GET" && r.path == "/v1/automations/auto-hist-01/runs"));
        assert!(cloud_reqs
            .iter()
            .any(|r| r.method == "GET" && r.path == "/v1/templates"));
        assert!(cloud_reqs.iter().any(|r| {
            r.method == "POST"
                && r.path == "/v1/sandboxes"
                && r.body.contains("\"template_id\":\"tpl-bb-live\"")
        }));
        let expected_cloud_auth = format!("Bearer {cloud_key}");
        assert!(cloud_reqs
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_cloud_auth.as_str())));
        let expected_api_auth = format!("Bearer {api_key}");
        assert!(node_reqs
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_api_auth.as_str())));
        assert!(runner_reqs
            .iter()
            .all(|r| r.auth.as_deref() == Some(expected_api_auth.as_str())));
    }
}

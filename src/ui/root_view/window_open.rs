//! Window launching, async initial file loading, and 50 ms background tick loop.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::{
    App, Bounds, Context, Pixels, WindowBounds, WindowOptions, point, prelude::*, px, size,
};

use ropey::Rope;

use crate::file_io;

use super::super::SharedHandle;
use super::{RootView, Tab, TabInit, WindowSpec};

pub fn open_window_from_paths(shared: &SharedHandle, paths: Vec<PathBuf>, cx: &mut App) {
    open_window_from_paths_with_warning(shared, paths, None, cx);
}

pub fn open_window_from_paths_with_warning(
    shared: &SharedHandle,
    paths: Vec<PathBuf>,
    warning: Option<String>,
    cx: &mut App,
) {
    let shared_bg = shared.clone();
    cx.spawn(async move |async_cx| {
        let results = async_cx
            .background_executor()
            .spawn(async move {
                paths
                    .iter()
                    .map(|p| (p.clone(), file_io::load_file(p).map_err(|e| e.to_string())))
                    .collect::<Vec<_>>()
            })
            .await;
        async_cx.update(|cx| {
            let mut tabs = Vec::new();
            let mut errors: Vec<String> = Vec::new();
            let mut recent_save: Option<(
                crate::session::SessionStore,
                crate::session::RecentState,
                u64,
            )> = None;
            let existing_roots: Vec<_> = {
                let s = crate::ui::lock_shared(&shared_bg);
                s.roots.clone()
            };
            let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            let mut seen: HashSet<PathBuf> = HashSet::new();
            let mut opened_existing = false;
            for (path, result) in results {
                let canon = canonical(&path);
                if !seen.insert(canon.clone()) {
                    continue;
                }
                let mut existing: Option<(usize, usize)> = None;
                for (root_idx, weak) in existing_roots.iter().enumerate() {
                    let Some(view) = weak.upgrade() else {
                        continue;
                    };
                    let found = view
                        .read(cx)
                        .tabs
                        .iter()
                        .position(|t| t.path.as_deref().is_some_and(|p| canonical(p) == canon));
                    if let Some(tab_idx) = found {
                        existing = Some((root_idx, tab_idx));
                        break;
                    }
                }
                if let Some((root_idx, tab_idx)) = existing {
                    opened_existing = true;
                    if result.is_ok() {
                        let mut s = crate::ui::lock_shared(&shared_bg);
                        if s.settings.recent_enabled {
                            s.recent.push(&path, 10);
                            recent_save = Some((
                                s.store.clone(),
                                s.recent.clone(),
                                s.store.claim_recent_generation(),
                            ));
                        }
                    }
                    if let Some(view) = existing_roots[root_idx].upgrade() {
                        let window_handle = view.read(cx).window_handle;
                        view.update(cx, |view, cx| view.set_active_tab(tab_idx, cx));
                        if let Some(handle) = window_handle {
                            let _ = handle.update(cx, |_view, window, _cx| {
                                window.activate_window();
                            });
                        }
                    }
                    continue;
                }
                match result {
                    Ok(loaded) => {
                        tabs.push(RootView::tab_init_from_loaded(path.clone(), loaded));
                        let mut s = crate::ui::lock_shared(&shared_bg);
                        if s.settings.recent_enabled {
                            s.recent.push(&path, 10);
                            recent_save = Some((
                                s.store.clone(),
                                s.recent.clone(),
                                s.store.claim_recent_generation(),
                            ));
                        }
                    }
                    Err(e) => errors.push(format!("Could not open {}: {e}", path.display())),
                }
            }
            if let Some((store, recent, generation)) = recent_save {
                cx.background_executor()
                    .spawn(async move {
                        let _ = store.save_recent_generation(generation, &recent);
                    })
                    .detach();
            }
            if tabs.is_empty() && !opened_existing {
                let (encoding, eol) = {
                    let s = crate::ui::lock_shared(&shared_bg);
                    (s.settings.default_encoding, s.settings.default_eol)
                };
                tabs.push(TabInit {
                    path: None,
                    text: Rope::new(),
                    saved_text: Rope::new(),
                    encoding,
                    eol,
                    saved_encoding: encoding,
                    saved_eol: eol,
                    cursor: 0,
                    scroll_line: 0,
                    disk_modified: None,
                    disk_len: 0,
                });
            }
            // One banner line: the first failure plus how many others
            // failed in the same batch, instead of hiding them. Preserve any
            // carried-over session restore warning alongside file-open errors.
            let file_error = errors.split_first().map(|(first, rest)| {
                if rest.is_empty() {
                    first.clone()
                } else {
                    format!("{first} (+{} more)", rest.len())
                }
            });
            let initial_error = match (warning, file_error) {
                (Some(w), Some(e)) => Some(format!("{w} {e}")),
                (Some(w), None) => Some(w),
                (None, e) => e,
            };
            if !tabs.is_empty() || initial_error.is_some() {
                let zoom = crate::ui::lock_shared(&shared_bg).settings.zoom;
                let (bounds, maximized) = last_window_bounds(&shared_bg, cx);
                open_app_window(
                    cx,
                    &shared_bg,
                    WindowSpec {
                        tabs,
                        active: 0,
                        sidebar_collapsed: false,
                        zoom,
                        bounds,
                        maximized,
                        initial_error,
                    },
                );
            }
        });
    })
    .detach();
}

/// Longest the app stays alive without a window to finish a clipboard write.
const CLIPBOARD_FLUSH_LIMIT: Duration = Duration::from_secs(30);
const CLIPBOARD_FLUSH_POLL: Duration = Duration::from_millis(50);

/// Quit when the last window closes, but only after any background copy has
/// reached the system clipboard. A launch that arrives during that wait is
/// opened here instead of being lost with the process.
pub fn quit_after_last_window(cx: &mut App, shared: &SharedHandle) {
    cx.set_quit_mode(gpui::QuitMode::Explicit);
    let shared = shared.clone();
    cx.on_window_closed(move |cx, _window| {
        if cx.windows().is_empty() {
            finish_copy_then_quit(cx, &shared);
        }
    })
    .detach();
}

fn finish_copy_then_quit(cx: &mut App, shared: &SharedHandle) {
    let hub = crate::ui::lock_shared(shared).clipboard.clone();
    if !hub.is_writing() {
        cx.quit();
        return;
    }
    let shared = shared.clone();
    cx.spawn(async move |async_cx| {
        let deadline = std::time::Instant::now() + CLIPBOARD_FLUSH_LIMIT;
        loop {
            async_cx
                .background_executor()
                .timer(CLIPBOARD_FLUSH_POLL)
                .await;
            let done = async_cx.update(|cx| {
                if !cx.windows().is_empty() {
                    return true;
                }
                let request = {
                    let s = crate::ui::lock_shared(&shared);
                    s.ipc_rx.as_ref().and_then(|rx| rx.try_recv().ok())
                };
                if let Some(request) = request {
                    if request.files.is_empty() {
                        let spec = RootView::fresh_untitled_spec(&shared, Some(cx));
                        open_app_window(cx, &shared, spec);
                    } else {
                        open_window_from_paths(&shared, request.files, cx);
                    }
                    return true;
                }
                if hub.is_writing() && std::time::Instant::now() < deadline {
                    return false;
                }
                hub.cancel_write();
                cx.quit();
                true
            });
            if done {
                break;
            }
        }
    })
    .detach();
}

/// Bounds + maximized state of the active live window (or the most
/// recently created live window if none is active, or the saved
/// session fallback when cold-start file-open dropped pristine empty
/// windows), for placing additional windows where the user was
/// working instead of GPUI's centered default.
pub(super) fn last_window_bounds(
    shared: &SharedHandle,
    cx: &App,
) -> (Option<Bounds<Pixels>>, bool) {
    let (roots, fallback) = {
        let s = crate::ui::lock_shared(shared);
        (s.roots.clone(), s.fallback_bounds)
    };
    let to_bounds = |[x, y, w, h]: [f32; 4]| Bounds {
        origin: point(px(x), px(y)),
        size: size(px(w), px(h)),
    };
    if let Some(active_id) = cx.active_window().map(|w| w.window_id()) {
        for weak in roots.iter().rev() {
            let Some(view) = weak.upgrade() else {
                continue;
            };
            let view = view.read(cx);
            if view.window_handle.map(|h| h.window_id()) == Some(active_id)
                && let Some(rect) = view.bounds_rect
            {
                return (Some(to_bounds(rect)), view.maximized);
            }
        }
    }
    for weak in roots.iter().rev() {
        let Some(view) = weak.upgrade() else {
            continue;
        };
        let view = view.read(cx);
        if let Some(rect) = view.bounds_rect {
            return (Some(to_bounds(rect)), view.maximized);
        }
    }
    match fallback {
        Some((bounds, maximized)) => (Some(bounds), maximized),
        None => (None, false),
    }
}

/// Extract the raw OS window handle (Win32 HWND) for Z-order hit-testing.
#[cfg(windows)]
pub(crate) fn window_hwnd_raw(window: &gpui::Window) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).ok()?.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        _ => None,
    }
}

#[cfg(not(windows))]
pub(crate) fn window_hwnd_raw(_window: &gpui::Window) -> Option<isize> {
    None
}

enum OpenPayload {
    Spec(WindowSpec),
    LiveTab {
        tab: Box<Tab>,
        zoom: f32,
        sidebar_collapsed: bool,
        bounds: Option<Bounds<Pixels>>,
    },
}

pub fn open_app_window(cx: &mut App, shared: &SharedHandle, spec: WindowSpec) {
    open_app_window_inner(cx, shared, OpenPayload::Spec(spec));
}

/// Open a new Scintilla window hosting an already-live `Tab` (zero-copy
/// detach: preserves undo stack, dirty state, and scroll position).
pub fn open_app_window_with_tab(
    cx: &mut App,
    shared: &SharedHandle,
    tab: Tab,
    zoom: f32,
    sidebar_collapsed: bool,
    bounds: Option<Bounds<Pixels>>,
) {
    open_app_window_inner(
        cx,
        shared,
        OpenPayload::LiveTab {
            tab: Box::new(tab),
            zoom,
            sidebar_collapsed,
            bounds,
        },
    );
}

fn open_app_window_inner(cx: &mut App, shared: &SharedHandle, payload: OpenPayload) {
    let shared_for_builder = shared.clone();
    let shared_for_handle = shared.clone();
    let default_bounds = Bounds::centered(None, size(px(1024.0), px(700.0)), cx);
    let (maximized, explicit_bounds) = match &payload {
        OpenPayload::Spec(spec) => (spec.maximized, spec.bounds),
        OpenPayload::LiveTab { bounds, .. } => (false, *bounds),
    };
    let bounds = match (maximized, explicit_bounds) {
        (true, Some(b)) => WindowBounds::Maximized(b),
        (true, None) => WindowBounds::Maximized(default_bounds),
        (false, Some(b)) => WindowBounds::Windowed(b),
        (false, None) => WindowBounds::Windowed(default_bounds),
    };
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(bounds),
            window_min_size: Some(size(px(400.0), px(360.0))),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some("Scintilla Notepad".into()),
                appears_transparent: true,
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx: &mut Context<RootView>| {
                cx.observe_window_bounds(window, move |view, window, cx| {
                    view.on_bounds(window, cx);
                })
                .detach();
                let mut root = match payload {
                    OpenPayload::Spec(spec) => RootView::new(cx, shared_for_builder.clone(), spec),
                    OpenPayload::LiveTab {
                        tab,
                        zoom,
                        sidebar_collapsed,
                        bounds,
                    } => {
                        let mut view = RootView::new_with_live_tabs(
                            cx,
                            shared_for_builder.clone(),
                            vec![*tab],
                            0,
                            sidebar_collapsed,
                            zoom,
                            bounds,
                            false,
                            None,
                        );
                        view.mark_session_dirty();
                        view
                    }
                };
                root.hwnd_raw = window_hwnd_raw(window);
                // The OS appearance decides `ThemeKind::System`; the
                // observer keeps following it while the window is open.
                root.appearance = window.appearance();
                root.refresh_palette();
                root._appearance_sub =
                    Some(cx.observe_window_appearance(window, |view, window, cx| {
                        view.sync_system_appearance(window.appearance(), cx);
                    }));
                root._activation_sub =
                    Some(cx.observe_window_activation(window, |view, window, cx| {
                        if !window.is_window_active() {
                            view.context_menu = None;
                            view.tab_menu = None;
                            view.tab_drop_target = None;
                            view.middle_autoscroll = None;
                            view.middle_autoscroll_animating = false;
                            view.stop_drag_selection();
                            view.pointer_pos = None;
                            // The release may go to another window.
                            view.track_hold = None;
                            let wid = window.window_handle().window_id();
                            let mut s = crate::ui::lock_shared(&view.shared);
                            if s.active_tab_drag
                                .is_some_and(|drag| drag.source_window_id == wid)
                            {
                                s.active_tab_drag = None;
                            }
                            drop(s);
                            cx.notify();
                        }
                    }));
                if root.bounds_rect.is_none() {
                    root.seed_bounds_from_window(window);
                }
                root
            });

            window.on_window_should_close(cx, {
                let weak = view.downgrade();
                move |window, cx| {
                    weak.update(cx, |view, cx| view.on_should_close(window, cx))
                        .unwrap_or(true)
                }
            });

            {
                let weak = view.downgrade();
                window
                    .spawn(cx, async move |async_cx| {
                        loop {
                            async_cx
                                .background_executor()
                                .timer(Duration::from_millis(50))
                                .await;
                            let alive = async_cx
                                .update(|window, cx| {
                                    weak.update(cx, |view, cx| {
                                        view.tick(window, cx);
                                    })
                                    .is_ok()
                                })
                                .unwrap_or(false);
                            if !alive {
                                break;
                            }
                        }
                    })
                    .detach();
            }

            {
                let mut s = crate::ui::lock_shared(&shared_for_builder);
                s.roots.push(view.downgrade());
            }
            let focus = view.read(cx).focus_handle.clone();
            window.focus(&focus, cx);
            view
        },
    );
    cx.spawn(async move |async_cx| {
        if let Ok(handle) = opening.await {
            {
                let mut s = crate::ui::lock_shared(&shared_for_handle);
                s.window_handles.push(handle);
            }
            let _ = handle.update(async_cx, |view, _window, _cx| {
                view.window_handle = Some(handle);
            });
            async_cx.update(|cx| cx.activate(true));
        }
    })
    .detach();
}

impl WindowSpec {
    #[allow(dead_code)]
    pub(super) fn with_shared_counter(mut self, shared: &SharedHandle) -> Self {
        let s = crate::ui::lock_shared(shared);
        self.zoom = s.settings.zoom;
        self.sidebar_collapsed = s.settings.sidebar_collapsed;
        self
    }
}

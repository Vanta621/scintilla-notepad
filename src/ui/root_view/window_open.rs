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
use super::{RootView, TabInit, WindowSpec};

pub fn open_window_from_paths(shared: &SharedHandle, paths: Vec<PathBuf>, cx: &mut App) {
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
            // failed in the same batch, instead of hiding them.
            let initial_error = errors.split_first().map(|(first, rest)| {
                if rest.is_empty() {
                    first.clone()
                } else {
                    format!("{first} (+{} more)", rest.len())
                }
            });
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

pub fn open_app_window(cx: &mut App, shared: &SharedHandle, spec: WindowSpec) {
    let shared_for_builder = shared.clone();
    let shared_for_handle = shared.clone();
    let default_bounds = Bounds::centered(None, size(px(1024.0), px(700.0)), cx);
    let bounds = match (spec.maximized, spec.bounds) {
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
                let mut root = RootView::new(cx, shared_for_builder.clone(), spec);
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

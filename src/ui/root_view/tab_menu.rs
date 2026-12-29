//! What the right-click menu of a tab offers and does. It acts on the tab
//! it was opened on, which need not be the active one.

use gpui::{Context, Pixels, Point, Window};

use super::{RootView, TabContextMenu};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TabMenuAction {
    NewTab,
    Close,
    CloseOthers,
    /// The tabs after this one: to the right in the top bar, below in the sidebar.
    CloseAfter,
}

pub(crate) struct TabMenuEntry {
    pub(crate) id: &'static str,
    pub(crate) action: TabMenuAction,
    pub(crate) label: &'static str,
    pub(crate) shortcut: &'static str,
    pub(crate) enabled: bool,
}

impl RootView {
    pub(crate) fn open_tab_menu(
        &mut self,
        tab_id: u64,
        pos: Point<Pixels>,
        is_sidebar: bool,
        cx: &mut Context<Self>,
    ) {
        if self.pending_confirm.is_some() {
            return;
        }
        self.open_menu = None;
        self.recent_sub_open = false;
        self.context_menu = None;
        self.status_menu = None;
        self.tab_menu = Some(TabContextMenu {
            tab_id,
            pos,
            is_sidebar,
        });
        cx.notify();
    }

    /// The tabs a closing action of this menu would take.
    fn tab_menu_targets(&self, tab_id: u64, action: TabMenuAction) -> Vec<u64> {
        let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return Vec::new();
        };
        let ids = self.tabs.iter().map(|t| t.id);
        match action {
            TabMenuAction::NewTab => Vec::new(),
            TabMenuAction::Close => vec![tab_id],
            TabMenuAction::CloseOthers => ids.filter(|id| *id != tab_id).collect(),
            TabMenuAction::CloseAfter => ids.skip(pos + 1).collect(),
        }
    }

    pub(crate) fn tab_menu_entries(&self, menu: TabContextMenu) -> [TabMenuEntry; 4] {
        let after = if menu.is_sidebar {
            "Close tabs below"
        } else {
            "Close tabs to the right"
        };
        let entry = |id, action, label, shortcut| TabMenuEntry {
            id,
            action,
            label,
            shortcut,
            enabled: action == TabMenuAction::NewTab
                || !self.tab_menu_targets(menu.tab_id, action).is_empty(),
        };
        [
            entry("tab-menu-new", TabMenuAction::NewTab, "New tab", "Ctrl+N"),
            entry(
                "tab-menu-close",
                TabMenuAction::Close,
                "Close tab",
                "Ctrl+W",
            ),
            entry(
                "tab-menu-close-others",
                TabMenuAction::CloseOthers,
                "Close other tabs",
                "",
            ),
            entry("tab-menu-close-after", TabMenuAction::CloseAfter, after, ""),
        ]
    }

    pub(crate) fn run_tab_menu_action(
        &mut self,
        tab_id: u64,
        action: TabMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            TabMenuAction::NewTab => self.new_tab(cx),
            TabMenuAction::Close => self.close_tab_by_id(tab_id, window, cx),
            TabMenuAction::CloseOthers | TabMenuAction::CloseAfter => {
                let ids = self.tab_menu_targets(tab_id, action);
                self.close_tabs_by_ids(ids, window, cx);
            }
        }
    }
}

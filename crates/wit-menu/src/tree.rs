//! Pure Explorer command-tree builder.
//!
//! [`MenuTree`] maps one secret-free [`MenuCache`] to the one-level menu the
//! COM server shows: a root item plus zero or more children. No I/O, no OS
//! calls, no COM — fully unit-testable on every platform.
//!
//! Mapping rules (mirrored by `tests/tree.rs`):
//!
//! - `enabled == false` → root [`NodeState::Hidden`], no children.
//! - zero providers → the root *is* the setup entry
//!   (`titles.setup`), no children, [`RootAction::InvokeSetup`].
//! - exactly one provider *with* a key → the root invokes it directly
//!   ([`RootAction::InvokeProvider`]), no children.
//! - exactly one provider *without* a key → the root hosts a submenu: the
//!   disabled provider child plus Settings (when `show_settings_item`).
//! - more than one provider → a submenu child per provider
//!   (`"{label} · {model}"`, enabled iff `has_key`) plus Settings last
//!   (when `show_settings_item`).
//!
//! All titles come from the cache's per-locale sets, selected by
//! [`titles_for_locale`]; the COM layer adds the visual separator before the
//! Settings child via `ECF_SEPARATORBEFORE`, so the tree carries no
//! separator node.
//!
//! [`MenuCache`]: wit_contract::menu::MenuCache

use wit_contract::menu::{MenuCache, MenuProvider, MenuTitleSet, MenuTitles, default_titles};

/// Separator between a provider label and its model in submenu titles.
pub const LABEL_MODEL_SEPARATOR: &str = " \u{b7} ";

fn provider_title(label: &str, model: &str) -> String {
    format!("{label}{LABEL_MODEL_SEPARATOR}{model}")
}

/// What a menu node invokes when activated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    /// One configured provider.
    Provider {
        /// Provider id as configured (goes into the launch request).
        id: String,
    },
    /// The Settings entry (opens the Settings view, no paths).
    Settings,
    /// The first-run setup entry (opens the setup wizard, no paths).
    Setup,
}

/// Visibility/clickability of a node, mirroring `EXPCMDSTATE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeState {
    /// Clickable (`ECS_ENABLED`).
    Enabled,
    /// Visible but greyed out (`ECS_DISABLED`): a provider without a key.
    Disabled,
    /// Not shown at all (`ECS_HIDDEN`): the root when the menu is disabled.
    Hidden,
}

/// One submenu entry: an exact title plus what it does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuNode {
    /// Exact title from the cache (or `"{label} · {model}"` for providers).
    pub title: String,
    /// What activating this node does.
    pub kind: NodeKind,
    /// Visibility/clickability.
    pub state: NodeState,
}

/// What a click on the root item does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootAction {
    /// The root directly invokes one provider (single usable provider).
    InvokeProvider {
        /// Provider id for the launch request.
        id: String,
    },
    /// The root opens the first-run setup wizard (zero providers).
    InvokeSetup,
    /// The root only hosts a submenu and is never invoked directly.
    Submenu,
}

/// Pure command tree built from one [`MenuCache`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MenuTree {
    root_title: String,
    root_state: NodeState,
    root_action: RootAction,
    children: Vec<MenuNode>,
}

impl MenuTree {
    /// Build the tree from a cache, selecting titles by `cache.locale`.
    #[must_use]
    pub fn from_cache(cache: &MenuCache) -> Self {
        Self::from_cache_with_locale(cache, cache.locale.as_str())
    }

    /// Build the tree from a cache, selecting titles by `locale`.
    ///
    /// The caller ([`crate::cache`]) passes the *effective* locale: the
    /// cache locale when supported, otherwise the OS UI language. An
    /// unsupported `locale` falls back to English.
    #[must_use]
    pub fn from_cache_with_locale(cache: &MenuCache, locale: &str) -> Self {
        let titles = titles_for_locale(&cache.titles, locale);
        if !cache.enabled {
            return Self {
                root_title: titles.root.clone(),
                root_state: NodeState::Hidden,
                root_action: RootAction::Submenu,
                children: Vec::new(),
            };
        }
        match cache.providers.as_slice() {
            [] => Self {
                root_title: titles.setup.clone(),
                root_state: NodeState::Enabled,
                root_action: RootAction::InvokeSetup,
                children: Vec::new(),
            },
            [only] if only.has_key => Self {
                root_title: titles.root.clone(),
                root_state: NodeState::Enabled,
                root_action: RootAction::InvokeProvider {
                    id: only.id.clone(),
                },
                children: Vec::new(),
            },
            [only] => {
                let mut children = vec![provider_node(only)];
                if cache.show_settings_item {
                    children.push(settings_node(titles));
                }
                Self {
                    root_title: titles.root.clone(),
                    root_state: NodeState::Enabled,
                    root_action: RootAction::Submenu,
                    children,
                }
            }
            _ => {
                let mut children: Vec<MenuNode> =
                    cache.providers.iter().map(provider_node).collect();
                if cache.show_settings_item {
                    children.push(settings_node(titles));
                }
                Self {
                    root_title: titles.root.clone(),
                    root_state: NodeState::Enabled,
                    root_action: RootAction::Submenu,
                    children,
                }
            }
        }
    }

    /// Fallback tree when the cache is missing or corrupt: a live
    /// "Set up…" root, never hidden, so a broken cache cannot make the menu
    /// silently disappear.
    #[must_use]
    pub fn setup_fallback(locale: &str) -> Self {
        let titles = default_titles();
        let set = titles_for_locale(&titles, locale);
        Self {
            root_title: set.setup.clone(),
            root_state: NodeState::Enabled,
            root_action: RootAction::InvokeSetup,
            children: Vec::new(),
        }
    }

    /// Exact root title from the cache.
    #[must_use]
    pub fn root_title(&self) -> &str {
        &self.root_title
    }

    /// Root visibility: [`NodeState::Hidden`] when the menu is disabled.
    #[must_use]
    pub fn root_state(&self) -> NodeState {
        self.root_state
    }

    /// What a click on the root item does.
    #[must_use]
    pub fn root_action(&self) -> &RootAction {
        &self.root_action
    }

    /// Submenu children in display order (Settings last when present).
    #[must_use]
    pub fn children(&self) -> &[MenuNode] {
        &self.children
    }

    /// Whether the root hosts a submenu (`ECF_HASSUBCOMMANDS`).
    #[must_use]
    pub fn root_has_subcommands(&self) -> bool {
        !self.children.is_empty()
    }

    /// Find a submenu child by provider id (the single-provider direct root
    /// lives in [`root_action`](Self::root_action), not in `children`).
    #[must_use]
    pub fn provider_for<'a>(&'a self, id: &str) -> Option<&'a MenuNode> {
        self.children.iter().find(|node| match &node.kind {
            NodeKind::Provider { id: node_id } => node_id == id,
            NodeKind::Settings | NodeKind::Setup => false,
        })
    }
}

/// Select the title set for a locale: `ru*` → Russian, `zh*` → Simplified
/// Chinese, anything else (including `en*` and unsupported tags) → English.
#[must_use]
pub fn titles_for_locale<'a>(titles: &'a MenuTitles, locale: &str) -> &'a MenuTitleSet {
    let lower = locale.to_ascii_lowercase();
    if lower.starts_with("ru") {
        &titles.ru
    } else if lower.starts_with("zh") {
        &titles.zh_cn
    } else {
        &titles.en
    }
}

fn provider_node(provider: &MenuProvider) -> MenuNode {
    MenuNode {
        title: provider_title(&provider.label, &provider.model),
        kind: NodeKind::Provider {
            id: provider.id.clone(),
        },
        state: if provider.has_key {
            NodeState::Enabled
        } else {
            NodeState::Disabled
        },
    }
}

fn settings_node(titles: &MenuTitleSet) -> MenuNode {
    MenuNode {
        title: titles.settings.clone(),
        kind: NodeKind::Settings,
        state: NodeState::Enabled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locale_selection_prefers_ru_and_zh_prefixes() {
        let titles = default_titles();
        assert_eq!(titles_for_locale(&titles, "ru").root, "Что это?");
        assert_eq!(titles_for_locale(&titles, "ru-RU").root, "Что это?");
        assert_eq!(titles_for_locale(&titles, "zh-CN").root, "这是什么？");
        assert_eq!(titles_for_locale(&titles, "zh-Hans-CN").root, "这是什么？");
        assert_eq!(titles_for_locale(&titles, "en-US").root, "What is this?");
        assert_eq!(titles_for_locale(&titles, "de-DE").root, "What is this?");
        assert_eq!(titles_for_locale(&titles, "").root, "What is this?");
    }

    #[test]
    fn provider_title_uses_middle_dot() {
        assert_eq!(provider_title("OpenCode Go", "m"), "OpenCode Go · m");
    }
}

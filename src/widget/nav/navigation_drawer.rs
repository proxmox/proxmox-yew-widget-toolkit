use std::collections::HashMap;
use std::rc::Rc;

use yew::html::{IntoEventCallback, IntoPropValue};
use yew::prelude::*;
use yew::virtual_dom::{Key, VComp, VNode};

use pwt_macros::builder;

use crate::css::{OverflowX, OverflowY};
use crate::props::{
    AsClassesMut, AsCssStylesMut, ContainerBuilder, CssBorderBuilder, CssPaddingBuilder, CssStyles,
    EventSubscriber, IntoOptionalKey, IntoStorageLocation, IntoVTag, StorageLocation,
    WidgetBuilder, WidgetStyleBuilder,
};
use crate::state::{NavigationContext, NavigationContextExt, PersistentState, Selection};
use crate::{impl_class_prop_builder, impl_yew_std_props_builder};

use crate::dom::focus::roving_tabindex_next_recursive;
use crate::widget::{Column, Container, Fa};

use super::{Menu, MenuEntry, MenuItem};

/// Navigation Menu Widget.
///
/// # Automatic routing.
///
/// [NavigationDrawer] supports fully automatic routing if you put the widget inside
/// a [NavigationContainer](crate::state::NavigationContainer) and
/// set the router flag.
#[derive(Clone, PartialEq, Properties)]
#[builder]
pub struct NavigationDrawer {
    /// The yew component key.
    #[prop_or_default]
    pub key: Option<Key>,

    /// CSS Class
    #[prop_or_default]
    pub class: Classes,

    /// CSS styles
    #[prop_or_default]
    pub styles: CssStyles,

    menu: Menu,

    /// Menu header.
    #[prop_or_default]
    pub header: Option<Html>,

    /// Selection object to store the currently selected tab key.
    ///
    /// The optional selction object allows you to control and observe the state from outside.
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub selection: Option<Selection>,

    /// Selection callback.
    #[builder_cb(IntoEventCallback, into_event_callback, Option<Key>)]
    #[prop_or_default]
    pub on_select: Option<Callback<Option<Key>>>,

    /// Default active key.
    #[prop_or_default]
    pub default_active: Option<Key>,

    /// ARIA label.
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub aria_label: Option<AttrValue>,

    /// Enable router functionality.
    ///
    /// Save/Load state from parent NavigationContainer
    #[builder]
    #[prop_or_default]
    router: bool,

    /// Enables animations
    ///
    /// If enabled, expanding/collapsing is animated
    #[builder]
    #[prop_or(true)]
    animated: bool,

    /// Store which submenus are open, so they keep their last state across page loads.
    ///
    /// Without it, every submenu starts from its default on each load.
    #[prop_or_default]
    pub state_id: Option<StorageLocation>,
}

impl AsClassesMut for NavigationDrawer {
    fn as_classes_mut(&mut self) -> &mut yew::Classes {
        &mut self.class
    }
}

impl AsCssStylesMut for NavigationDrawer {
    fn as_css_styles_mut(&mut self) -> &mut CssStyles {
        &mut self.styles
    }
}

impl CssBorderBuilder for NavigationDrawer {}
impl CssPaddingBuilder for NavigationDrawer {}
impl WidgetStyleBuilder for NavigationDrawer {}

impl NavigationDrawer {
    /// Create a new instance.
    pub fn new(menu: Menu) -> Self {
        yew::props!(Self { menu })
    }

    impl_yew_std_props_builder!();
    impl_class_prop_builder!();

    // Builder style method to set `default_active` property.
    pub fn default_active(mut self, default_active: impl IntoOptionalKey) -> Self {
        self.set_default_active(default_active);
        self
    }

    /// Method to set the yew `default_active` property.
    pub fn set_default_active(&mut self, default_active: impl IntoOptionalKey) {
        self.default_active = default_active.into_optional_key();
    }

    // Builder style method to set the menu header.
    pub fn header(mut self, header: impl Into<Html>) -> Self {
        self.set_header(header);
        self
    }

    /// Method to set the menu header
    pub fn set_header(&mut self, header: impl Into<Html>) {
        self.header = Some(header.into());
    }

    /// Builder style method to set the persistent state ID.
    pub fn state_id(mut self, state_id: impl IntoStorageLocation) -> Self {
        self.set_state_id(state_id);
        self
    }

    /// Method to set the persistent state ID.
    pub fn set_state_id(&mut self, state_id: impl IntoStorageLocation) {
        self.state_id = state_id.into_storage_location();
    }

    fn get_default_active(&self) -> Option<Key> {
        if self.default_active.is_some() {
            return self.default_active.clone();
        }

        for item in &self.menu.children {
            if let MenuEntry::Item(MenuItem { key: Some(key), .. }) = item {
                return Some(key.clone());
            }
        }

        None
    }
}

pub enum Msg {
    Select(Option<Key>, bool, bool),
    SelectionChange(Selection),
    MenuToggle(Key),
    MenuClose(Key),
    MenuOpen(Key),
}

fn find_menu_item<'a>(entries: &'a [MenuEntry], key: &Key) -> Option<&'a MenuItem> {
    entries.iter().find_map(|entry| match entry {
        MenuEntry::Item(item) if item.key.as_ref() == Some(key) => Some(item),
        MenuEntry::Item(item) => item
            .submenu
            .as_ref()
            .and_then(|submenu| find_menu_item(&submenu.children, key)),
        _ => None,
    })
}

#[doc(hidden)]
pub struct PwtNavigationDrawer {
    node_ref: NodeRef,
    active: Option<Key>,
    selection: Selection,
    menu_states: HashMap<Key, bool>, // true = open
    menu_cache: Option<PersistentState<HashMap<String, bool>>>,
    _nav_ctx_handle: Option<ContextHandle<NavigationContext>>,
}

impl PwtNavigationDrawer {
    fn render_single_item(
        &self,
        ctx: &yew::Context<PwtNavigationDrawer>,
        item: &MenuItem,
        active: &str,
        indent_level: usize,
        open: bool, // submenu open ?
        hidden: bool,
    ) -> Html {
        let is_active = Some(active) == item.key.as_deref();
        let is_menu = item.submenu.is_some();

        let onclick = Callback::from({
            let link = ctx.link().clone();
            let key = item.key.clone();
            move |_event: MouseEvent| {
                if key.is_some() {
                    link.send_message(Msg::Select(key.clone(), true, true));
                }
            }
        });

        let ontoggle = Callback::from({
            let link = ctx.link().clone();
            let key = item.key.clone();
            move |event: MouseEvent| {
                event.stop_propagation();
                if let Some(key) = &key {
                    link.send_message(Msg::MenuToggle(key.clone()));
                }
            }
        });

        let onkeydown = ctx.link().batch_callback({
            let key = item.key.clone();
            move |event: KeyboardEvent| {
                let key = match &key {
                    Some(key) => key,
                    None => return None,
                };
                match crate::dom::event_key(&event).as_str() {
                    " " => Some(Msg::Select(Some(key.clone()), true, true)),
                    "ArrowRight" if is_menu => Some(Msg::MenuOpen(key.clone())),
                    "ArrowLeft" if is_menu => Some(Msg::MenuClose(key.clone())),
                    _ => None,
                }
            }
        });

        let aria_expanded = if is_menu {
            Some(if open { "true" } else { "false" })
        } else {
            None
        };

        Container::from_tag("a")
            .key(item.key.clone())
            .attribute("role", "link")
            .attribute("aria-expanded", aria_expanded)
            .attribute(
                "tabindex",
                (!hidden).then_some(if is_active { "0" } else { "-1" }),
            )
            .class("pwt-nav-link")
            .class(crate::css::AlignItems::Baseline)
            .class(is_active.then_some("active"))
            .onclick(onclick)
            .onkeydown(onkeydown)
            // add indentation
            .with_optional_child((indent_level > 0).then(|| {
                html! {
                    <span class="pwt-flex-none" style={format!("width: calc(var(--pwt-nav-menu-icon-font-size) * {indent_level})")}/>
                }
            }))
            // add optional icon on the left
            .with_optional_child(item.icon_class.as_ref().map(|icon| {
                html! {
                    <i class={classes!(icon.to_string(), "pwt-nav-menu-icon", "pwt-flex-none")}/>
                }
            }))
            // add menu label
            .with_child(html! {<div class="pwt-text-truncate pwt-flex-fill">{&item.label}</div>})
            // add the optional trailer
            .with_optional_child(item.trailing.clone())
            // add optional menu-open icon
            .with_optional_child(is_menu.then(|| {
                Fa::new("caret-down")
                    .fixed_width()
                    .attribute("role", "none")
                    .class("pwt-nav-menu-item-arrow")
                    .class(crate::css::Flex::None)
                    .class(open.then_some("expanded"))
                    .onclick(ontoggle)
            }))
            .into()
    }

    fn render_menu_entry(
        &self,
        ctx: &yew::Context<PwtNavigationDrawer>,
        item: &MenuEntry,
        menu: &mut Column,
        active: &str,
        level: usize,
        hidden: bool,
    ) {
        match item {
            MenuEntry::Item(child) => {
                // An absent state means the user has not toggled this submenu yet, so fall back
                // to its default: open, unless the item opted into starting collapsed. A submenu
                // on the path to the active item is force-opened by open_ancestors, so a
                // deep-linked target stays visible even under default_collapsed.
                let open = match &child.key {
                    Some(key) => self
                        .menu_states
                        .get(key)
                        .copied()
                        .unwrap_or(!child.default_collapsed),
                    None => false,
                };

                menu.add_child(self.render_single_item(ctx, child, active, level, open, hidden));

                if let Some(submenu) = &child.submenu {
                    // without a min-width, the grid of the animation container would widen to
                    // the longest label instead of letting it be truncated
                    let mut items = Column::new().min_height(0).min_width(0);
                    // hide children when this submenu is collapsed or an ancestor already is
                    for sub in submenu.children.iter() {
                        self.render_menu_entry(
                            ctx,
                            sub,
                            &mut items,
                            active,
                            level + 1,
                            hidden || !open,
                        )
                    }
                    menu.add_child(
                        Container::new()
                            .class("pwt-nav-menu-animation-container")
                            .class(open.then_some("expanded"))
                            .with_child(items),
                    );
                }
            }
            MenuEntry::Component(comp) => {
                menu.add_optional_child((!hidden).then_some(comp.clone()));
            }
        }
    }

    fn find_selectable_key(&mut self, ctx: &Context<Self>, desired: &Key) -> Option<Key> {
        self.find_selectable_entry(ctx, desired)
            .and_then(|entry| match entry {
                MenuEntry::Item(item) => item.key.clone(),
                MenuEntry::Component(_) => None,
            })
    }

    fn find_selectable_entry<'a>(
        &'a mut self,
        ctx: &'a Context<Self>,
        desired: &Key,
    ) -> Option<&'a MenuEntry> {
        let props = ctx.props();

        fn find_first_key_recursive(menu: &[MenuEntry]) -> Option<&MenuEntry> {
            for menu in menu.iter() {
                let res = match menu {
                    MenuEntry::Item(item) => match &item.submenu {
                        None => Some(menu),
                        Some(submenu) => {
                            if item.key.is_none() || !item.selectable {
                                find_first_key_recursive(&submenu.children[..])
                            } else {
                                Some(menu)
                            }
                        }
                    },
                    _ => None,
                };
                if res.is_some() {
                    return res;
                }
            }
            None
        }

        fn find_item_recursive<'a>(menu: &'a [MenuEntry], desired: &Key) -> Option<&'a MenuEntry> {
            for menu in menu.iter() {
                if let MenuEntry::Item(item) = menu {
                    if item.key.as_ref() == Some(desired) {
                        return Some(menu);
                    }

                    if let Some(submenu) = &item.submenu {
                        let res = find_item_recursive(&submenu.children[..], desired);
                        if res.is_some() {
                            return res;
                        }
                    }
                };
            }
            None
        }

        match find_item_recursive(&props.menu.children, desired) {
            Some(entry @ MenuEntry::Item(item)) => match &item.submenu {
                None => item.selectable.then_some(entry),
                Some(submenu) => {
                    if item.selectable {
                        Some(entry)
                    } else {
                        self.set_menu_open(desired.clone(), true);
                        find_first_key_recursive(&submenu.children)
                    }
                }
            },
            _ => None,
        }
    }

    fn set_menu_open(&mut self, key: Key, open: bool) {
        self.menu_states.insert(key, open);
        if let Some(cache) = &mut self.menu_cache {
            cache.update(
                self.menu_states
                    .iter()
                    .map(|(key, open)| (key.to_string(), *open))
                    .collect(),
            );
        }
    }

    /// Whether the submenu of `key` shows: the last toggle, else the item's default.
    fn menu_open(&self, props: &NavigationDrawer, key: &Key) -> bool {
        self.menu_states.get(key).copied().unwrap_or_else(|| {
            !find_menu_item(&props.menu.children, key).is_some_and(|item| item.default_collapsed)
        })
    }

    /// Open every submenu on the path to `key`, so a selected or deep-linked item is not
    /// hidden inside a collapsed submenu.
    fn open_ancestors(&mut self, props: &NavigationDrawer, key: &Key) {
        fn collect(entries: &[MenuEntry], target: &Key, path: &mut Vec<Key>) -> bool {
            for entry in entries {
                if let MenuEntry::Item(item) = entry {
                    if item.key.as_ref() == Some(target) {
                        return true;
                    }
                    if let Some(submenu) = &item.submenu {
                        if collect(&submenu.children, target, path) {
                            if let Some(key) = &item.key {
                                path.push(key.clone());
                            }
                            return true;
                        }
                    }
                }
            }
            false
        }

        let mut path = Vec::new();
        if collect(&props.menu.children, key, &mut path) {
            for key in path {
                self.set_menu_open(key, true);
            }
        }
    }

    fn init_selection(
        ctx: &Context<Self>,
        selection: Option<Selection>,
        active: &Option<Key>,
    ) -> Selection {
        let selection = match selection {
            Some(selection) => selection,
            None => Selection::new(),
        }
        .on_select(ctx.link().callback(Msg::SelectionChange));

        if let Some(active) = &active {
            selection.select(active.clone());
        } else {
            selection.clear();
        }

        selection
    }

    fn emit_item_activate(&mut self, key: &Key, ctx: &Context<Self>) {
        if let Some(MenuEntry::Item(item)) = self.find_selectable_entry(ctx, key) {
            if let Some(on_activate) = &item.on_activate {
                on_activate.emit(());
            }
        }
    }
}

fn get_active_or_default(props: &NavigationDrawer, active: &Option<Key>) -> Option<Key> {
    if let Some(active_str) = active.as_deref() {
        if !active_str.is_empty() && active_str != "_" {
            return active.clone();
        }
    }
    props.get_default_active()
}

impl Component for PwtNavigationDrawer {
    type Message = Msg;
    type Properties = NavigationDrawer;

    fn create(ctx: &Context<Self>) -> Self {
        let props = ctx.props();

        let mut _nav_ctx_handle = None;
        let mut active = props.get_default_active();

        if props.router {
            let on_nav_ctx_change = Callback::from({
                let link = ctx.link().clone();
                move |nav_ctx: NavigationContext| {
                    //log::info!("CTX CHANGE {:?}", nav_ctx);
                    let path = nav_ctx.path();
                    let key = Some(Key::from(path));
                    link.send_message(Msg::Select(key, false, false));
                }
            });
            if let Some((nav_ctx, handle)) =
                ctx.link().context::<NavigationContext>(on_nav_ctx_change)
            {
                //log::info!("INIT CTX {:?}", nav_ctx);
                _nav_ctx_handle = Some(handle);
                let path = nav_ctx.path();
                active = get_active_or_default(props, &Some(Key::from(path)));
            }
        }

        let selection = Self::init_selection(ctx, props.selection.clone(), &active);

        if let Some(on_select) = &props.on_select {
            on_select.emit(active.clone());
        }

        let mut this = Self {
            node_ref: NodeRef::default(),
            active: active.clone(),
            selection,
            menu_states: HashMap::new(),
            menu_cache: None,
            _nav_ctx_handle,
        };
        if let Some(state_id) = &props.state_id {
            let cache = PersistentState::<HashMap<String, bool>>::new(state_id.clone());
            this.menu_states = cache
                .iter()
                .map(|(key, open)| (Key::from(key.as_str()), *open))
                .collect();
            this.menu_cache = Some(cache);
        }

        // expand the path to the initially active item, so a deep-linked entry is visible
        if let Some(active) = &active {
            this.open_ancestors(props, active);
        }

        this
    }

    fn update(&mut self, ctx: &yew::Context<Self>, msg: Self::Message) -> bool {
        let props = ctx.props();
        match msg {
            // Handle external selection changes
            Msg::SelectionChange(selection) => {
                let key = selection.selected_key();
                let key = get_active_or_default(props, &key);

                let key = if let Some(key) = key {
                    self.find_selectable_key(ctx, &key)
                } else {
                    None
                };

                if self.active == key {
                    return false;
                }

                //log::info!("SELCHANGE {:?}  {:?}", key, self.active);

                self.active = key.clone();

                if props.router {
                    ctx.link().push_relative_route(key.as_deref().unwrap_or(""));
                }

                if let Some(key) = &key {
                    self.open_ancestors(props, key);
                    self.emit_item_activate(key, ctx);
                }

                if let Some(on_select) = &props.on_select {
                    on_select.emit(key);
                }

                true
            }
            // Handle internal selection changes
            Msg::Select(key, update_route, toggle) => {
                let key = get_active_or_default(props, &key);
                let key = if let Some(key) = key {
                    self.find_selectable_key(ctx, &key)
                } else {
                    None
                };

                if key == self.active {
                    if let Some(key) = key {
                        // when using a router, navigate to key. this is necessary to
                        // allow navigation back to the parent navigation context if we
                        // are currently in a child navigation context, but are
                        // selecting the parent's navigation elements.
                        if props.router && update_route {
                            ctx.link().push_relative_route(&key);
                        }

                        if update_route {
                            self.emit_item_activate(&key, ctx);
                        }
                        if toggle {
                            let open = self.menu_open(props, &key);
                            self.set_menu_open(key, !open);
                        }
                    }
                    return true;
                }

                // set active to avoid Msg::SelectionChange
                self.active = key.clone();

                if let Some(key) = &key {
                    self.selection.select(key.clone());
                    self.open_ancestors(props, key);
                    self.emit_item_activate(key, ctx);
                } else {
                    self.selection.clear();
                }

                if props.router && update_route {
                    ctx.link().push_relative_route(key.as_deref().unwrap_or(""));
                }

                if let Some(on_select) = &props.on_select {
                    on_select.emit(key);
                }

                true
            }
            Msg::MenuToggle(key) => {
                let open = self.menu_open(props, &key);
                self.set_menu_open(key, !open);
                true
            }
            Msg::MenuClose(key) => {
                self.set_menu_open(key, false);
                true
            }
            Msg::MenuOpen(key) => {
                self.set_menu_open(key, true);
                true
            }
        }
    }

    fn changed(&mut self, ctx: &Context<Self>, old_props: &Self::Properties) -> bool {
        let props = ctx.props();
        if props.selection != old_props.selection {
            self.selection = Self::init_selection(ctx, props.selection.clone(), &self.active);
        }
        true
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();

        let menu_ref = self.node_ref.clone();
        let onkeydown = Callback::from(move |event: KeyboardEvent| {
            match crate::dom::event_key(&event).as_str() {
                "ArrowDown" => {
                    roving_tabindex_next_recursive(&menu_ref, false, false);
                }
                "ArrowUp" => {
                    roving_tabindex_next_recursive(&menu_ref, true, false);
                }
                _ => return,
            }
            event.prevent_default();
        });

        let menu = Column::new()
            .onkeydown(onkeydown)
            // avoid https://bugzilla.mozilla.org/show_bug.cgi?id=1069739
            .attribute("tabindex", "-1")
            .attribute("role", "navigation")
            .attribute("aria-label", props.aria_label.clone())
            .class("pwt-nav-menu")
            .class(props.animated.then_some("animated"))
            .class(OverflowX::Hidden)
            .class(OverflowY::Auto)
            .class(props.class.clone())
            .styles(props.styles.clone())
            .with_optional_child(props.header.clone());

        let active = get_active_or_default(props, &self.active);
        let active = active.as_deref().unwrap_or("");

        // inner container that can take the full height of the children,
        // so the outer one can scroll
        let mut column = Column::new();
        for item in props.menu.children.iter() {
            self.render_menu_entry(ctx, item, &mut column, active, 0, false);
        }

        menu.with_child(column)
            .into_html_with_ref(self.node_ref.clone())
    }
}

impl From<NavigationDrawer> for VNode {
    fn from(val: NavigationDrawer) -> Self {
        let key = val.key.clone();
        let comp = VComp::new::<PwtNavigationDrawer>(Rc::new(val), key);
        VNode::from(comp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_items_are_found_with_their_default_state() {
        let menu = Menu::new().with_item(
            MenuItem::new("Website")
                .key("website")
                .default_collapsed(true)
                .submenu(Menu::new().with_item(MenuItem::new("Partners").key("partners"))),
        );
        let find = |key: &str| find_menu_item(&menu.children, &Key::from(key));
        assert!(find("website").is_some_and(|item| item.default_collapsed));
        assert!(find("partners").is_some_and(|item| !item.default_collapsed));
        assert!(find("missing").is_none());
    }
}

use std::rc::Rc;

use gloo_events::{EventListener, EventListenerOptions};
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, Node};
use yew::html::IntoEventCallback;
use yew::virtual_dom::{Key, VComp, VNode};

use crate::dom::align::align_menu_to_point;
use crate::dom::focus::{FocusTracker, focus_node};
use crate::impl_yew_std_props_builder;
use crate::prelude::*;
use crate::state::SharedStateObserver;
use crate::widget::Container;

use super::{Menu, MenuController, MenuControllerMsg};

use pwt_macros::builder;

/// A popup menu anchored at viewport coordinates, usually the position of a context-menu event.
///
/// The menu opens below the pointer if it fits, otherwise above it. If neither side has enough
/// room, the menu scrolls on the roomier side. A gap keeps the pointer from hovering an item on
/// opening. Pressing Escape, clicking or scrolling outside the popup, or moving focus outside
/// dismisses it. The menu returns focus to the previously focused element unless focus has moved
/// elsewhere.
///
/// Mount the menu when needed and unmount it in [`on_close`](Self::on_close). Updating the menu at
/// the same position preserves the keyboard cursor while open and does not reopen a dismissed
/// menu. Change the position or remount the component (for example, with a new key) to open it
/// with a fresh cursor.
///
/// ```rust
/// # use pwt::prelude::*;
/// # use pwt::widget::{Container, menu::{Menu, MenuItem}};
/// # #[function_component]
/// # fn Example() -> Html {
/// let position = use_state(|| None::<(i32, i32)>);
/// let oncontextmenu = {
///     let position = position.clone();
///     move |event: MouseEvent| {
///         event.prevent_default();
///         position.set(Some((event.client_x(), event.client_y())));
///     }
/// };
/// Container::new()
///     .with_child(Container::new().with_child("File").oncontextmenu(oncontextmenu))
///     .with_optional_child((*position).map(|(x, y)| {
///         let menu = Menu::new().with_item(MenuItem::new("Open"));
///         menu.at_position(x, y).on_close(move |_| position.set(None))
///     }))
///     .into()
/// # }
/// ```
#[derive(Clone, PartialEq, Properties)]
#[builder]
pub struct ContextMenu {
    /// Menu entries to display in the popup.
    #[builder]
    pub menu: Menu,

    /// Anchor in CSS pixels relative to the viewport's top-left corner.
    #[builder]
    pub position: (i32, i32),

    /// Yew component key. Changing the key remounts the popup even at the same position.
    #[prop_or_default]
    pub key: Option<Key>,

    /// Called when the popup dismisses itself, not when the parent unmounts it.
    #[builder_cb(IntoEventCallback, into_event_callback, ())]
    #[prop_or_default]
    pub on_close: Option<Callback<()>>,
}

impl ContextMenu {
    impl_yew_std_props_builder!();

    /// Create a popup that opens `menu` at viewport coordinates `(x, y)` when mounted.
    pub fn new(menu: Menu, x: i32, y: i32) -> Self {
        yew::props!(Self {
            menu,
            position: (x, y),
        })
    }
}

impl Menu {
    /// Show this menu as a [`ContextMenu`] at viewport coordinates. For a pointer event, pass
    /// `event.client_x()` and `event.client_y()`, not page or screen coordinates.
    pub fn at_position(self, x: i32, y: i32) -> ContextMenu {
        ContextMenu::new(self, x, y)
    }
}

pub enum Msg {
    Close,
    FocusLost,
    Redraw,
}

#[derive(PartialEq)]
enum State {
    Opening,
    Open,
    Closed,
}

#[doc(hidden)]
pub struct PwtContextMenu {
    popup_ref: NodeRef,
    state: State,
    menu_generation: u64,
    previous_focus: Option<HtmlElement>,
    focus_tracker: FocusTracker,
    listeners: Vec<EventListener>,
    controller: MenuController,
    _controller_listener: SharedStateObserver<Vec<MenuControllerMsg>>,
}

impl PwtContextMenu {
    fn contains(&self, node: &Node) -> bool {
        self.popup_ref
            .get()
            .is_some_and(|popup| popup.contains(Some(node)))
    }

    fn remember_focus(&mut self) {
        let active = gloo_utils::document().active_element();
        if !active.as_ref().is_some_and(|active| self.contains(active)) {
            self.previous_focus = active.and_then(|active| active.dyn_into().ok());
        }
    }

    fn restore_focus(&mut self) {
        let document = gloo_utils::document();
        let can_restore = document.active_element().is_none_or(|active| {
            document.body().as_deref() == Some(&active) || self.contains(&active)
        });
        if let Some(element) = self.previous_focus.take().filter(|_| can_restore) {
            let _ = element.focus();
        }
    }
}

impl Component for PwtContextMenu {
    type Message = Msg;
    type Properties = ContextMenu;

    fn create(ctx: &Context<Self>) -> Self {
        let controller = MenuController::new();
        let close_on_collapse = ctx
            .link()
            .batch_callback(|messages: Vec<MenuControllerMsg>| {
                messages
                    .iter()
                    .any(|msg| matches!(msg, MenuControllerMsg::Collapse))
                    .then_some(Msg::Close)
            });
        let _controller_listener = controller.add_listener(close_on_collapse);
        Self {
            popup_ref: NodeRef::default(),
            state: State::Opening,
            menu_generation: 0,
            previous_focus: None,
            focus_tracker: FocusTracker::new(
                ctx.link()
                    .batch_callback(|focused: bool| (!focused).then_some(Msg::FocusLost)),
            ),
            listeners: Vec::new(),
            controller,
            _controller_listener,
        }
    }

    fn update(&mut self, ctx: &Context<Self>, msg: Self::Message) -> bool {
        if self.state == State::Closed {
            return false;
        }
        if matches!(msg, Msg::Redraw) {
            return true;
        }

        if matches!(msg, Msg::FocusLost)
            && (self.state == State::Opening
                || gloo_utils::document()
                    .active_element()
                    .is_some_and(|active| self.contains(&active)))
        {
            return false;
        }

        self.state = State::Closed;
        self.listeners.clear();
        self.restore_focus();
        if let Some(node) = self.popup_ref.get() {
            crate::hide_popover(node);
        }
        if let Some(on_close) = &ctx.props().on_close {
            on_close.emit(());
        }
        true
    }

    fn changed(&mut self, ctx: &Context<Self>, old_props: &Self::Properties) -> bool {
        let props = ctx.props();
        if props.position == old_props.position {
            return self.state != State::Closed && props.menu != old_props.menu;
        }

        self.remember_focus();
        self.state = State::Opening;
        self.menu_generation += 1;
        true
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        if self.state == State::Closed {
            return Html::default();
        }

        let close = ctx.link().callback(|_| Msg::Close);
        let mut menu = ctx
            .props()
            .menu
            .clone()
            .menubar(false)
            .autofocus(self.state == State::Open)
            .menu_controller(self.controller.clone())
            .on_close(close.clone());
        menu.key = Some(self.menu_generation.to_string().into());

        Container::new()
            .class("pwt-submenu")
            .attribute("role", "none")
            .attribute("popover", "manual")
            .attribute("tabindex", "-1")
            .style("border", "0")
            .style("padding", "0")
            .style("margin", "0")
            .oncontextmenu(|event: MouseEvent| {
                event.prevent_default();
                event.stop_propagation();
            })
            .onfocusin(self.focus_tracker.get_focus_callback(true))
            .onfocusout(self.focus_tracker.get_focus_callback(false))
            .onkeydown(move |event: KeyboardEvent| {
                if crate::dom::event_key(&event) == "Escape" {
                    event.stop_propagation();
                    event.prevent_default();
                    close.emit(());
                }
            })
            .with_child(menu)
            .into_html_with_ref(self.popup_ref.clone())
    }

    fn rendered(&mut self, ctx: &Context<Self>, first_render: bool) {
        if self.state == State::Closed {
            return;
        }

        if first_render {
            self.remember_focus();
        }
        let opening = self.state == State::Opening;
        if opening && let Some(node) = self.popup_ref.get() {
            crate::show_popover(node);
        }

        let (x, y) = ctx.props().position;
        if let Err(err) = align_menu_to_point(&self.popup_ref, x.into(), y.into()) {
            log::error!("could not position menu: {}", err.to_string());
        }

        if opening {
            // The menu items cannot take focus until the popover is visible.
            focus_node(&self.popup_ref);
            self.state = State::Open;
            ctx.link().send_message(Msg::Redraw);
        }

        if self.listeners.is_empty() {
            for event_type in ["pointerdown", "scroll", "click"] {
                let popup_ref = self.popup_ref.clone();
                let link = ctx.link().clone();
                self.listeners.push(EventListener::new_with_options(
                    &gloo_utils::document(),
                    event_type,
                    EventListenerOptions::run_in_capture_phase(),
                    move |event| {
                        // A pointer-generated click can finish the press that opened the menu.
                        if event_type == "click"
                            && event
                                .dyn_ref::<MouseEvent>()
                                .is_some_and(|e| e.detail() > 0)
                        {
                            return;
                        }
                        let target = event
                            .target()
                            .and_then(|target| target.dyn_into::<Node>().ok());
                        if !popup_ref
                            .get()
                            .is_some_and(|popup| popup.contains(target.as_ref()))
                        {
                            link.send_message(Msg::Close);
                        }
                    },
                ));
            }
            let link = ctx.link().clone();
            self.listeners.push(EventListener::new(
                &gloo_utils::window(),
                "resize",
                move |_| {
                    link.send_message(Msg::Redraw);
                },
            ));
        }
    }

    fn destroy(&mut self, _ctx: &Context<Self>) {
        self.restore_focus();
        if self.state != State::Closed
            && let Some(node) = self.popup_ref.get()
        {
            crate::hide_popover(node);
        }
    }
}

impl From<ContextMenu> for VNode {
    fn from(props: ContextMenu) -> Self {
        let key = props.key.clone();
        VComp::new::<PwtContextMenu>(Rc::new(props), key).into()
    }
}

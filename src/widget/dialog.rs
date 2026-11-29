use std::collections::HashMap;
use std::rc::Rc;

use gloo_events::EventListener;
use gloo_timers::callback::Timeout;
use wasm_bindgen::prelude::Closure;
use wasm_bindgen::{JsCast, UnwrapThrowExt};
use web_sys::HtmlElement;

use yew::html::{IntoEventCallback, IntoPropValue, Scope};
use yew::prelude::*;
use yew::virtual_dom::{Key, VComp, VNode};

use crate::dom::align::{Point, align_to_viewport, align_to_xy};
use crate::dom::{DomSizeObserver, IntoHtmlElement};
use crate::prelude::*;
use crate::props::{AsCssStylesMut, CssStyles};
use crate::widget::{ActionIcon, Container, Panel};

use pwt_macros::builder;

/// Modal Dialog.
///
/// This widget is implemented using the relatively new Html `<dialog>`
/// tag in order to get correct focus handling.
#[derive(Properties, Clone, PartialEq)]
#[builder]
pub struct Dialog {
    /// The yew component key.
    #[prop_or_default]
    pub key: Option<Key>,

    /// Dialog Title (also used as 'arial-label')
    pub title: AttrValue,

    /// Title as Html
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub html_title: Option<Html>,

    /// Dialog close callback.
    #[builder_cb(IntoEventCallback, into_event_callback, ())]
    #[prop_or_default]
    pub on_close: Option<Callback<()>>,

    /// Check Escape or title-bar close requests before changing native modal state. Return false to
    /// keep the dialog open, for example while asking whether to discard unsaved input. Direct DOM
    /// close calls and removal by the parent are not intercepted.
    #[builder(IntoPropValue, into_prop_value)]
    #[prop_or_default]
    pub before_close: Option<Callback<(), bool>>,

    #[prop_or_default]
    pub children: Vec<VNode>,

    /// Tools, displayed right aligned in the header.
    #[prop_or_default]
    pub tools: Vec<VNode>,

    /// CSS style for the dialog window
    #[prop_or_default]
    pub styles: CssStyles,

    /// Determines if the dialog can be moved
    ///
    /// Makes it draggable by the title bar (exclusive the title text/tools)
    #[prop_or(true)]
    #[builder]
    pub draggable: bool,

    /// Determines if the dialog can be resized
    ///
    /// Adds a resizer on each edge and corner
    #[prop_or_default]
    #[builder]
    pub resizable: bool,

    /// Determines if the dialog should be auto centered
    ///
    /// It will be centered on every window resize. Content size changes center it again until the
    /// user moves or resizes it, and afterwards only move it as far as needed to keep it within the
    /// viewport. This is enabled by default.
    #[prop_or(true)]
    #[builder]
    pub auto_center: bool,
}

impl ContainerBuilder for Dialog {
    fn as_children_mut(&mut self) -> &mut Vec<VNode> {
        &mut self.children
    }
}

impl AsCssStylesMut for Dialog {
    fn as_css_styles_mut(&mut self) -> &mut CssStyles {
        &mut self.styles
    }
}

impl WidgetStyleBuilder for Dialog {}

impl Dialog {
    pub fn new(title: impl Into<AttrValue>) -> Self {
        yew::props!(Self {
            title: title.into(),
        })
    }

    crate::impl_yew_std_props_builder!();

    /// Builder style method to add a tool.
    pub fn with_tool(mut self, tool: impl Into<VNode>) -> Self {
        self.add_tool(tool);
        self
    }

    /// Method to add a tool.
    pub fn add_tool(&mut self, tool: impl Into<VNode>) {
        self.tools.push(tool.into());
    }
}

pub enum Msg {
    Open,
    KeyDown(KeyboardEvent),
    RequestClose,
    Close,
    PointerDown(PointerEvent),
    PointerMove(PointerEvent),
    PointerUp(i32),
    ResizeStart(Point, PointerEvent),
    ResizeMove(Point, PointerEvent),
    ResizeUp(Point, i32),
    Center,
    ContentResize,
}

enum DragState {
    Idle,
    // we have to keep a reference to the event listeners, but never need to access them
    #[allow(dead_code)]
    Dragging(f64, f64, EventListener, EventListener, i32),
}

#[doc(hidden)]
pub struct PwtDialog {
    open: bool,
    dragging_state: DragState,
    last_active: Option<web_sys::HtmlElement>, // last focused element
    resizer_state: HashMap<Point, DragState>,
    center_function: Option<Closure<dyn FnMut()>>,
    node_ref: NodeRef,
    inner_ref: NodeRef,
    size_observer: Option<DomSizeObserver>,
    /// Whether the reader moved or resized the dialog, which then stays where they put it.
    placed_by_reader: bool,
}

impl PwtDialog {
    fn restore_focus(&mut self) {
        if let Some(el) = self.last_active.take() {
            let _ = el.focus();
        }
    }
}

impl Drop for PwtDialog {
    fn drop(&mut self) {
        if let Some(center_function) = self.center_function.take() {
            gloo_utils::window()
                .remove_event_listener_with_callback(
                    "resize",
                    center_function.as_ref().unchecked_ref(),
                )
                .unwrap_throw();
        }
    }
}

impl Component for PwtDialog {
    type Message = Msg;
    type Properties = Dialog;

    fn create(ctx: &Context<Self>) -> Self {
        ctx.link().send_message(Msg::Open);

        let last_active = gloo_utils::document()
            .active_element()
            .and_then(|el| el.dyn_into::<HtmlElement>().ok());

        let link = ctx.link().clone();
        let center_function = ctx.props().auto_center.then_some({
            let center_function = Closure::new(move || {
                link.send_message(Msg::Center);
            });

            gloo_utils::window()
                .add_event_listener_with_callback(
                    "resize",
                    center_function.as_ref().unchecked_ref(),
                )
                .unwrap_throw();

            center_function
        });

        Self {
            open: false,
            dragging_state: DragState::Idle,
            resizer_state: HashMap::new(),
            last_active,
            center_function,
            node_ref: NodeRef::default(),
            inner_ref: NodeRef::default(),
            size_observer: None,
            placed_by_reader: false,
        }
    }

    fn update(&mut self, ctx: &Context<Self>, msg: Self::Message) -> bool {
        let props = ctx.props();

        match msg {
            Msg::Open => {
                if !self.open {
                    if let Some(dialog_node) = self.node_ref.get() {
                        crate::show_modal_dialog(dialog_node);
                        self.open = true;
                    }
                }
            }
            Msg::KeyDown(event) => {
                // prevent autoclosing of modal windows that can't be closed
                if crate::dom::event_key(&event) == "Escape" && props.on_close.is_none() {
                    event.stop_propagation();
                    event.prevent_default();
                }
            }
            Msg::RequestClose => {
                if self.open
                    && props.on_close.is_some()
                    && props
                        .before_close
                        .as_ref()
                        .is_none_or(|check| check.emit(()))
                {
                    ctx.link().send_message(Msg::Close);
                }
            }
            Msg::Close => {
                if self.open {
                    if let Some(on_close) = &props.on_close {
                        if let Some(dialog_node) = self.node_ref.get() {
                            crate::close_dialog(dialog_node);
                        }

                        on_close.emit(());
                        self.open = false;

                        self.restore_focus();
                    }
                }
            }
            Msg::PointerDown(event) => {
                let mut is_draggable = false;

                if let Some(target) = event.target() {
                    if let Some(target) = target.dyn_ref::<HtmlElement>() {
                        is_draggable = target.class_list().contains("pwt-draggable");
                    }
                }

                if props.draggable && is_draggable {
                    if let Some(element) = self.node_ref.clone().into_html_element() {
                        let client = element.get_bounding_client_rect();
                        let x = event.client_x() as f64 - client.x();
                        let y = event.client_y() as f64 - client.y();

                        let onmousemove = ctx.link().callback(Msg::PointerMove);
                        let onpointerup = ctx
                            .link()
                            .callback(|event: PointerEvent| Msg::PointerUp(event.pointer_id()));

                        self.dragging_state = DragState::Dragging(
                            x,
                            y,
                            EventListener::new(
                                &gloo_utils::window(),
                                "pointermove",
                                move |event| {
                                    onmousemove.emit(event.clone().dyn_into().unwrap());
                                },
                            ),
                            EventListener::new(&gloo_utils::window(), "pointerup", move |event| {
                                onpointerup.emit(event.clone().dyn_into().unwrap());
                            }),
                            event.pointer_id(),
                        );
                        return true;
                    }
                }
            }
            Msg::PointerMove(event) => match &self.dragging_state {
                DragState::Dragging(offset_x, offset_y, _, _, id) if *id == event.pointer_id() => {
                    self.placed_by_reader = true;
                    let window = gloo_utils::window();
                    let width = window.inner_width().unwrap().as_f64().unwrap();
                    let height = window.inner_height().unwrap().as_f64().unwrap();
                    let x = (event.client_x() as f64).max(0.0).min(width) - offset_x;
                    let y = (event.client_y() as f64).max(0.0).min(height) - offset_y;
                    if let Err(err) = align_to_xy(self.node_ref.clone(), (x, y), Point::TopStart) {
                        log::error!("align_to_xy failed: {}", err.to_string());
                    }
                }
                _ => {}
            },
            Msg::PointerUp(pointer_id) => match &self.dragging_state {
                DragState::Dragging(_, _, _, _, id) if *id == pointer_id => {
                    self.dragging_state = DragState::Idle;
                    ctx.link().send_message(Msg::ContentResize);
                    return true;
                }
                _ => {}
            },
            Msg::ResizeStart(point, event) => {
                let onpointermove = ctx
                    .link()
                    .callback(move |event| Msg::ResizeMove(point, event));
                let onpointerup = ctx
                    .link()
                    .callback(move |event: PointerEvent| Msg::ResizeUp(point, event.pointer_id()));

                let offset = if let Some(element) = self.inner_ref.clone().into_html_element() {
                    let rect = element.get_bounding_client_rect();
                    let x = match point {
                        Point::TopStart | Point::Start | Point::BottomStart => {
                            event.client_x() as f64 - rect.x()
                        }
                        Point::BottomEnd | Point::End | Point::TopEnd => {
                            rect.right() - event.client_x() as f64
                        }
                        _ => 0.0,
                    };

                    let y = match point {
                        Point::TopStart | Point::Top | Point::TopEnd => {
                            event.client_y() as f64 - rect.y()
                        }
                        Point::BottomStart | Point::BottomEnd | Point::Bottom => {
                            rect.bottom() - event.client_y() as f64
                        }
                        _ => 0.0,
                    };
                    (x, y)
                } else {
                    (0.0, 0.0)
                };

                self.resizer_state.insert(
                    point,
                    DragState::Dragging(
                        offset.0,
                        offset.1,
                        EventListener::new(&gloo_utils::window(), "pointermove", move |event| {
                            onpointermove.emit(event.clone().dyn_into().unwrap());
                        }),
                        EventListener::new(&gloo_utils::window(), "pointerup", move |event| {
                            onpointerup.emit(event.clone().dyn_into().unwrap());
                        }),
                        event.pointer_id(),
                    ),
                );
                return true;
            }
            Msg::ResizeMove(point, event) => match self.resizer_state.get(&point) {
                Some(DragState::Dragging(x, y, _, _, id)) if *id == event.pointer_id() => {
                    self.placed_by_reader = true;
                    if let Some(element) = self.inner_ref.clone().into_html_element() {
                        let rect = element.get_bounding_client_rect();
                        let old_width = rect.width();
                        let old_height = rect.height();

                        let viewport_height = gloo_utils::window()
                            .inner_height()
                            .unwrap()
                            .as_f64()
                            .unwrap();
                        let viewport_width = gloo_utils::window()
                            .inner_width()
                            .unwrap()
                            .as_f64()
                            .unwrap();

                        // restrict to viewport
                        let client_x = (event.client_x() as f64).clamp(5.0, viewport_width - 5.0);
                        let client_y = (event.client_y() as f64).clamp(5.0, viewport_height - 5.0);

                        let mut pos = (rect.x(), rect.y());

                        let new_width = match point {
                            Point::TopStart | Point::Start | Point::BottomStart => {
                                Some(rect.right() - client_x + x)
                            }
                            Point::TopEnd | Point::End | Point::BottomEnd => {
                                Some(client_x - pos.0 + x)
                            }
                            _ => None,
                        };

                        let new_height = match point {
                            Point::TopStart | Point::Top | Point::TopEnd => {
                                Some(rect.bottom() - client_y + y)
                            }
                            Point::BottomStart | Point::Bottom | Point::BottomEnd => {
                                Some(client_y - pos.1 + y)
                            }
                            _ => None,
                        };

                        if let Some(val) = new_width {
                            let _ = element.style().set_property("width", &format!("{val}px"));
                        }

                        if let Some(val) = new_height {
                            let _ = element.style().set_property("height", &format!("{val}px"));
                        }

                        // we set the size, but the real size could have been limited by min/man
                        // width/height etc. so get the real values, set them back to the style,
                        // and reposition only if they have changed and we were resized
                        // from top/left
                        let rect = element.get_bounding_client_rect();
                        let new_width = rect.width();
                        let new_height = rect.height();

                        let _ = element
                            .style()
                            .set_property("width", &format!("{new_width}px"));
                        let _ = element
                            .style()
                            .set_property("height", &format!("{new_height}px"));

                        pos.0 += match point {
                            Point::TopStart | Point::Start | Point::BottomStart => {
                                old_width - new_width
                            }
                            _ => 0.0,
                        };

                        pos.1 += match point {
                            Point::TopStart | Point::Top | Point::TopEnd => old_height - new_height,
                            _ => 0.0,
                        };

                        if pos.0 != rect.x() || pos.1 != rect.y() {
                            if let Err(err) =
                                align_to_xy(self.node_ref.clone(), pos, Point::TopStart)
                            {
                                log::error!("could not align dialog: {}", err.to_string())
                            }
                        }
                    }
                }
                _ => {}
            },
            Msg::ResizeUp(point, pointer_id) => match self.resizer_state.get(&point) {
                Some(DragState::Dragging(_, _, _, _, id)) if *id == pointer_id => {
                    self.resizer_state.remove(&point);
                    ctx.link().send_message(Msg::ContentResize);
                    return true;
                }
                _ => {}
            },
            Msg::ContentResize => {
                if props.auto_center
                    && self.open
                    && matches!(self.dragging_state, DragState::Idle)
                    && self.resizer_state.is_empty()
                {
                    let window = gloo_utils::window();
                    if let (Some(element), Ok(width), Ok(height)) = (
                        self.node_ref.clone().into_html_element(),
                        window.inner_width(),
                        window.inner_height(),
                    ) && let (Some(width), Some(height)) = (width.as_f64(), height.as_f64())
                    {
                        // Centered until the reader places it, so a dialog that grows after opening
                        // grows on both sides rather than towards the bottom edge; once placed, it
                        // only moves as far as it has to to stay in view.
                        let rect = element.get_bounding_client_rect();
                        let position = if self.placed_by_reader {
                            (
                                visible_origin(rect.x(), rect.width(), width),
                                visible_origin(rect.y(), rect.height(), height),
                            )
                        } else {
                            (
                                ((width - rect.width()) / 2.0).max(0.0),
                                ((height - rect.height()) / 2.0).max(0.0),
                            )
                        };
                        if position != (rect.x(), rect.y())
                            && let Err(err) = align_to_xy(element, position, Point::TopStart)
                        {
                            log::error!("could not fit dialog to viewport: {}", err.to_string());
                        }
                    }
                }
            }
            Msg::Center => {
                if let Err(err) =
                    align_to_viewport(self.node_ref.clone(), Point::Center, Point::Center)
                {
                    log::error!("err: {}", err.to_string());
                }
            }
        }
        false
    }

    fn destroy(&mut self, _ctx: &Context<Self>) {
        self.size_observer = None;
        // always close the dialog before restoring the focus
        if let Some(dialog_node) = self.node_ref.get() {
            crate::close_dialog(dialog_node);
        }
        self.restore_focus();
    }

    fn view(&self, ctx: &Context<Self>) -> Html {
        let props = ctx.props();
        let link = ctx.link().clone();

        let onclose = link.callback(|event: Event| {
            event.stop_propagation();
            event.prevent_default();
            Msg::Close
        });

        let oncancel = link.callback(|event: Event| {
            event.stop_propagation();
            event.prevent_default();
            Msg::RequestClose
        });
        let onkeydown = link.callback(Msg::KeyDown);

        let mut panel = Panel::new()
            .class("pwt-overflow-auto")
            .class("pwt-flex-fill")
            .title(
                props
                    .html_title
                    .clone()
                    .unwrap_or(html! {props.title.clone()}),
            )
            .header_class(props.draggable.then_some("pwt-draggable"))
            .border(false);

        panel.tools.extend(props.tools.clone());

        if props.on_close.is_some() {
            panel.add_tool(
                ActionIcon::new("fa fa-close")
                    .tabindex(0)
                    .aria_label(tr!("Close"))
                    .on_activate(link.callback(|_| Msg::RequestClose)),
            );
        };

        for child in &props.children {
            panel.add_child(child.clone());
        }

        let onpointerdown = link.callback(|event: PointerEvent| {
            event.stop_propagation();
            Msg::PointerDown(event)
        });

        let resizable = props.resizable;

        let is_moving = !matches!(self.dragging_state, DragState::Idle);
        // WebKit lets a press on a resize handle anchor a text selection, which the drag then extends
        // over the content, as when moving the dialog
        let is_resizing = !self.resizer_state.is_empty();
        let classes = classes!(
            "pwt-dialog",
            (is_moving || is_resizing).then_some("pwt-user-select-none")
        );

        //let style = props.styles.compile_style_attribute(None);

        let mut inner = Container::new()
            .class(classes)
            .styles(props.styles.clone())
            .with_child(panel);

        if resizable {
            let mut add_handle = |link: &Scope<Self>, point, direction| {
                let callback = link.callback(move |e| Msg::ResizeStart(point, e));

                inner.add_child(
                    Container::new()
                        .onpointerdown(callback)
                        .class("dialog-resize-handle")
                        .class(direction),
                );
            };

            add_handle(&link, Point::Start, "west");
            add_handle(&link, Point::End, "east");
            add_handle(&link, Point::Top, "north");
            add_handle(&link, Point::Bottom, "south");
            add_handle(&link, Point::TopEnd, "north-east");
            add_handle(&link, Point::TopStart, "north-west");
            add_handle(&link, Point::BottomEnd, "south-east");
            add_handle(&link, Point::BottomStart, "south-west");
        }

        // Make sure we do not send touch event to other dialogs (as chrome, does by default)
        let cancel_event = Callback::from(|event: TouchEvent| {
            event.stop_propagation();
        });

        let dialog = Container::from_tag("dialog")
            .class("pwt-outer-dialog")
            .onpointerdown(onpointerdown)
            .onkeydown(onkeydown)
            .oncancel(oncancel)
            .onclose(onclose)
            .ontouchstart(cancel_event.clone())
            .ontouchend(cancel_event.clone())
            .ontouchmove(cancel_event.clone())
            .ontouchcancel(cancel_event.clone())
            .attribute("aria-label", props.title.clone())
            .with_child(inner.into_html_with_ref(self.inner_ref.clone()))
            .into_html_with_ref(self.node_ref.clone());

        create_portal(dialog, gloo_utils::body().into())
    }

    fn rendered(&mut self, ctx: &Context<Self>, first_render: bool) {
        if first_render {
            self.size_observer = self.inner_ref.cast::<web_sys::Element>().map(|element| {
                DomSizeObserver::new(&element, ctx.link().callback(|(_, _)| Msg::ContentResize))
            });
            let link = ctx.link().clone();
            // send the first center message in a timeout, so the browser has time to get
            // the sizes right first. The new position should be identical with
            // the automatic one, so this should not be visible anyway.
            Timeout::new(50, move || link.send_message(Msg::Center)).forget();
        }
    }
}

fn visible_origin(origin: f64, extent: f64, viewport: f64) -> f64 {
    origin.clamp(0.0, (viewport - extent).max(0.0))
}

impl From<Dialog> for VNode {
    fn from(val: Dialog) -> Self {
        let key = val.key.clone();
        let comp = VComp::new::<PwtDialog>(Rc::new(val), key);
        VNode::from(comp)
    }
}

#[cfg(test)]
mod tests {
    use super::visible_origin;

    #[test]
    fn bounded_dialog_growth_keeps_both_edges_visible() {
        assert_eq!(visible_origin(328.0, 900.0, 1000.0), 100.0);
        assert_eq!(visible_origin(853.0, 768.0, 1280.0), 512.0);
    }

    #[test]
    fn fitting_positions_survive_growth_and_shrinkage() {
        for size in [50.0, 400.0, 700.0] {
            assert_eq!(visible_origin(250.0, size, 1000.0), 250.0);
        }
    }

    #[test]
    fn oversized_or_offscreen_dialogs_keep_their_start_reachable() {
        assert_eq!(visible_origin(-10.0, 400.0, 1000.0), 0.0);
        assert_eq!(visible_origin(328.0, 1100.0, 1000.0), 0.0);
        assert_eq!(visible_origin(328.0, 400.0, 0.0), 0.0);
    }
}
